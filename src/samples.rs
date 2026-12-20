//! A puzzle's worked examples, as test cases.
//!
//! The puzzle text is written for people, and nothing in its markup says which
//! block is an input, which inline value is its answer, or whether the example
//! runs on a smaller grid than the real thing. Reading that is left to an LLM
//! ([`extract`]); what it returns is then held against the page before anything
//! is written ([`check`]). A sample the page cannot back up is dropped rather
//! than written, because a test that expects the wrong answer is worse than no
//! test at all.

pub mod rust;
pub mod store;

use crate::{
    aoc::Article,
    config::{Modified, Parameters, SamplesConfig},
    language::Language,
    llm::{Llm, LlmError, Prompt, unfenced},
    puzzle::{Part, Puzzle},
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use std::{fmt::Write as _, path::PathBuf};

/// Errors produced while extracting samples.
#[derive(Debug, thiserror::Error)]
pub enum SamplesError {
    /// No endpoint or model is configured, so there is no LLM to ask.
    #[error(
        "no samples endpoint is configured\n\n\
         set `samples.endpoint` and `samples.model` in config.yaml"
    )]
    NotConfigured,

    /// Tests cannot be generated for this language yet.
    #[error("`aoc samples` writes tests for rust only so far, not {language}")]
    Unsupported {
        /// The language that was asked for.
        language: Language,
    },

    /// Neither a stored page nor a client to download one with.
    #[error(
        "{puzzle}'s page has not been downloaded and there is no session cookie to download it with"
    )]
    NoPage {
        /// The puzzle whose page is missing.
        puzzle: Puzzle,
    },

    /// The page holds no puzzle description.
    #[error("{puzzle}'s page holds no puzzle description")]
    NoArticles {
        /// The puzzle whose page is empty.
        puzzle: Puzzle,
    },

    /// Something this tool did not write is where it would write.
    #[error(
        "{path} was not written by `aoc samples`, so it is left alone\n\n\
         move it elsewhere and run `aoc samples` again"
    )]
    Occupied {
        /// What is in the way.
        path: PathBuf,
    },

    /// A stored record is not one this tool wrote.
    #[error("the stored samples at {path} cannot be read: {reason}")]
    Corrupt {
        /// The record.
        path: PathBuf,
        /// What is wrong with it.
        reason: String,
    },

    /// The LLM could not be asked, or did not answer usefully.
    #[error(transparent)]
    Llm(#[from] LlmError),
}

/// The type of a parameter a sample sets differently from the real input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ParamKind {
    /// A whole number.
    Integer,
    /// Text.
    String,
}

/// A value a sample uses differently from the real input, such as the size of
/// a grid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Param {
    /// A `snake_case` name, usable as a Rust identifier.
    pub name: String,
    /// What kind of value it is.
    pub kind: ParamKind,
    /// The sample's value.
    pub sample: String,
    /// The real input's value.
    pub real: String,
}

/// A checked sample, as stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sample {
    /// The part whose answer the sample states.
    #[serde(with = "part_number")]
    pub part: Part,
    /// The sample's input.
    pub input: String,
    /// The answer the puzzle states for it.
    pub expected: String,
    /// Values the sample sets differently from the real input.
    #[serde(default)]
    pub params: Vec<Param>,
    /// What the LLM had to say about the sample.
    #[serde(default)]
    pub note: Option<String>,
    /// Whether the input or a parameter value does not appear in the puzzle
    /// as it is.
    #[serde(default)]
    pub modified: bool,
    /// Why the sample's test is ignored, if it is.
    #[serde(default)]
    pub ignored: Option<String>,
}

/// A parameter of a part's function, with the value `main` passes for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignatureParam {
    /// The parameter's name.
    pub name: String,
    /// What kind of value it is.
    pub kind: ParamKind,
    /// The real input's value.
    pub real: String,
}

/// What a part's function takes beyond its input, and what it returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signature {
    /// The part.
    #[serde(with = "part_number")]
    pub part: Part,
    /// Its parameters, in order.
    pub params: Vec<SignatureParam>,
    /// What kind of value its answers are: an integer only when every
    /// sample's answer is one.
    pub answer: ParamKind,
}

/// Everything known about one puzzle's samples.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleSet {
    /// The parts samples have been extracted for, even where none survived,
    /// so a rerun does not ask about them again.
    #[serde(default, with = "part_numbers")]
    pub extracted: Vec<Part>,
    /// The samples that were kept.
    #[serde(default)]
    pub samples: Vec<Sample>,
    /// The signatures the solution was last adapted to.
    #[serde(default)]
    pub contract: Option<Vec<Signature>>,
}

impl SampleSet {
    /// Replaces whatever is stored for `part` with `samples`.
    pub fn replace(&mut self, part: Part, samples: Vec<Sample>) {
        self.samples.retain(|sample| sample.part != part);
        self.samples.extend(samples);
        self.samples.sort_by_key(|sample| sample.part);

        if !self.extracted.contains(&part) {
            self.extracted.push(part);
            self.extracted.sort();
        }
    }

    /// The signature of every extracted part's function.
    ///
    /// A part takes the parameters its tested samples share; [`check`] has
    /// already made sure they all share the same ones.
    #[must_use]
    pub fn signatures(&self) -> Vec<Signature> {
        self.extracted
            .iter()
            .map(|&part| Signature {
                part,
                params: self
                    .samples
                    .iter()
                    .find(|sample| sample.part == part && sample.ignored.is_none())
                    .map(|sample| {
                        sample
                            .params
                            .iter()
                            .map(|param| SignatureParam {
                                name: param.name.clone(),
                                kind: param.kind,
                                real: param.real.clone(),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                answer: if self
                    .samples
                    .iter()
                    .filter(|sample| sample.part == part)
                    .all(|sample| sample.expected.parse::<i128>().is_ok())
                {
                    ParamKind::Integer
                } else {
                    ParamKind::String
                },
            })
            .collect()
    }

    /// Every distinct sample input, in the order they first appear. The
    /// `n`th is written to `n.txt`, counting from one.
    #[must_use]
    pub fn inputs(&self) -> Vec<&str> {
        let mut inputs: Vec<&str> = Vec::new();
        for sample in &self.samples {
            if !inputs.contains(&sample.input.as_str()) {
                inputs.push(&sample.input);
            }
        }
        inputs
    }
}

/// A sample as the LLM described it, before [`check`] has looked at it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Candidate {
    /// The sample's input.
    pub input: String,
    /// The answer the LLM read for it.
    #[serde(deserialize_with = "scalar")]
    pub expected: String,
    /// Values the sample sets differently from the real input.
    #[serde(default)]
    pub params: Vec<RawParam>,
    /// What the LLM had to say about it.
    #[serde(default)]
    pub note: Option<String>,
}

/// A parameter as the LLM described it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RawParam {
    /// Its name.
    pub name: String,
    /// `integer` or `string`.
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    /// The sample's value.
    #[serde(deserialize_with = "scalar")]
    pub sample: String,
    /// The real input's value.
    #[serde(deserialize_with = "scalar")]
    pub real: String,
}

/// What became of one candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checked {
    /// It is written, perhaps as an ignored test.
    Kept(Sample),
    /// It is left out.
    Dropped {
        /// The answer it claimed, to tell it apart in a report.
        expected: String,
        /// Why it was left out.
        reason: String,
    },
}

const EXTRACT_SYSTEM: &str = "\
You read Advent of Code puzzle descriptions and extract their worked examples, \
so that each one can become an automated test.

For the part you are asked about, return every example whose final answer to \
that part's question is stated in the text:
- \"input\": the example's puzzle input exactly as a solution would receive it: \
every line, in order, with its spacing, and nothing added. When the text shows \
the example in a <pre><code> block, copy that block. When it gives the example \
inline or in prose, write it in the same format as the real puzzle input.
- \"expected\": what a solver would submit as this part's answer if the \
example were their whole puzzle input, exactly as the text states it, with \
numbers in digits. Never the answer for the real input.
- \"params\": when the example only works with a value that differs from the \
real puzzle (a smaller grid, fewer steps, another target row), one entry per \
value: a snake_case \"name\", its \"type\" (\"integer\" or \"string\"), the \
example's value as \"sample\" and the real puzzle's value as \"real\", both \
exactly as the text states them. Otherwise an empty list. A parameter is a \
value the puzzle text gives, never one the puzzle input holds: the solution \
reads whatever is in the input. When some examples of a part need a parameter, give every example of that part the same \
parameters, each with the value that example uses, even when it equals the \
real one.
- \"note\": one short sentence when something about the example needs saying, \
such as what its parameters mean; otherwise null.

Leave out examples whose answer is drawn as a picture or spelled in letters on \
a grid, examples without a stated answer, and intermediate states that are not \
inputs. Leave out results that are not the answer the question asks for: a \
verdict on one line (nice or naughty, valid or not), a program's memory or a \
grid after some step when the question asks for something else, or a value of \
another register or quantity. When the question totals something over the \
input, an example of a single item whose own value is stated is fine, since \
the total over one item is that value. An example from part one counts again for part two when part two \
states its answer for it.

Reply with JSON only, in the form {\"samples\": [...]}.";

/// How many lines of the real input an excerpt shows.
const EXCERPT_LINES: usize = 10;

/// How many characters of each line an excerpt keeps.
const EXCERPT_WIDTH: usize = 200;

/// The opening of a real input, short enough to send along with a prompt yet
/// enough to show what an input looks like.
#[must_use]
pub fn excerpt(input: &str) -> String {
    let total = input.lines().count();
    let mut excerpt = format!(
        "The real puzzle input has {total} {} and begins like this \
         (long lines are cut short):\n<input>\n",
        if total == 1 { "line" } else { "lines" }
    );

    for line in input.lines().take(EXCERPT_LINES) {
        excerpt.extend(line.chars().take(EXCERPT_WIDTH));
        excerpt.push('\n');
    }

    excerpt.push_str("</input>\n");
    excerpt
}

/// The prompt asking for `part`'s samples.
///
/// Every visible article goes along, so part two's examples can refer back to
/// part one's.
#[must_use]
pub fn extract_prompt(part: Part, articles: &[Article], excerpt: Option<&str>) -> Prompt {
    let mut user = format!("Extract the examples for part {}.\n\n", part.number());

    for article in articles {
        let number = article.part.number();
        let _ = write!(
            user,
            "<part{number}>\n{}\n</part{number}>\n\n",
            article.html
        );
    }

    if let Some(excerpt) = excerpt {
        user.push_str(excerpt);
    }

    Prompt {
        system: EXTRACT_SYSTEM.to_owned(),
        user,
        schema_name: "samples",
        schema: extract_schema(),
    }
}

fn extract_schema() -> Value {
    // Every property is required and nothing else is allowed, which is what
    // the strictest structured-output servers accept.
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["samples"],
        "properties": {
            "samples": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["input", "expected", "params", "note"],
                    "properties": {
                        "input": { "type": "string" },
                        "expected": { "type": "string" },
                        "params": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "additionalProperties": false,
                                "required": ["name", "type", "sample", "real"],
                                "properties": {
                                    "name": { "type": "string" },
                                    "type": { "type": "string", "enum": ["integer", "string"] },
                                    "sample": { "type": "string" },
                                    "real": { "type": "string" },
                                },
                            },
                        },
                        "note": { "type": ["string", "null"] },
                    },
                },
            },
        },
    })
}

/// Asks `llm` for `part`'s samples.
///
/// # Errors
///
/// Returns [`LlmError`] if the request fails or the reply is not the JSON
/// that was asked for.
pub fn extract(
    llm: &dyn Llm,
    part: Part,
    articles: &[Article],
    excerpt: Option<&str>,
) -> Result<Vec<Candidate>, LlmError> {
    #[derive(Deserialize)]
    struct Reply {
        samples: Vec<Candidate>,
    }

    let reply = llm.complete(&extract_prompt(part, articles, excerpt))?;
    let reply: Reply = serde_json::from_str(unfenced(&reply)).map_err(|error| {
        LlmError::Reply(format!("the samples are not the JSON asked for: {error}"))
    })?;

    Ok(reply.samples)
}

/// Holds `part`'s candidates against the page and applies `config`.
///
/// The answer and every value have to appear in the puzzle text. An input
/// that matches one of the page's blocks once spacing is ignored takes the
/// block's exact text, because models drop the spaces that line a block up.
/// An input or parameter value found nowhere on the page counts as modified.
/// A parameter whose real value comes from `real_input` rather than the page
/// is dropped: the solution reads that value itself, and `main` would carry
/// part of the input written out in its code. Every tested sample of a part
/// has to take the same parameters, since they all call one function.
#[must_use]
pub fn check(
    part: Part,
    articles: &[Article],
    real_input: Option<&str>,
    candidates: Vec<Candidate>,
    config: &SamplesConfig,
) -> Vec<Checked> {
    let own_text = articles
        .iter()
        .find(|article| article.part == part)
        .map_or("", |article| article.text.as_str());

    let mut checked: Vec<Checked> = Vec::new();
    for candidate in candidates {
        let outcome = match check_one(part, articles, own_text, real_input, candidate, config) {
            Checked::Kept(sample) if is_duplicate(&checked, &sample) => continue,
            outcome => outcome,
        };
        checked.push(outcome);
    }

    agree_on_params(checked)
}

fn check_one(
    part: Part,
    articles: &[Article],
    own_text: &str,
    real_input: Option<&str>,
    candidate: Candidate,
    config: &SamplesConfig,
) -> Checked {
    let expected = candidate.expected.trim().to_owned();
    let drop = |reason: String| Checked::Dropped {
        expected: expected.clone(),
        reason,
    };

    if expected.is_empty() {
        return drop("it has no answer".to_owned());
    }
    if expected.contains('\n') {
        return drop("its answer is a picture, which a test cannot compare".to_owned());
    }
    // The site only takes letters, digits and commas, so a space or nothing
    // to type at all means a verdict or a stray piece of input.
    if expected.contains(char::is_whitespace)
        || !expected.contains(|character: char| character.is_ascii_alphanumeric())
    {
        return drop(format!("`{expected}` is not an answer the site would take"));
    }
    if !mentions(own_text, &expected) {
        return drop(format!("`{expected}` does not appear in {part}'s text"));
    }

    let input = candidate.input.replace("\r\n", "\n");
    let input = input.trim_end_matches('\n');
    if input.trim().is_empty() {
        return drop("it has no input".to_owned());
    }
    let (input, mut modified) = match on_page(articles, input) {
        Some(input) => (input, false),
        None => (input.to_owned(), true),
    };

    let mut params: Vec<Param> = Vec::new();
    for raw in candidate.params {
        let param = match param(&raw) {
            Ok(param) => param,
            Err(reason) => return drop(reason),
        };
        if params.iter().any(|other| other.name == param.name) {
            return drop(format!("it names the parameter `{}` twice", param.name));
        }
        let on_page = |value: &str| {
            articles
                .iter()
                .any(|article| mentions(&article.text, value))
        };
        if !on_page(&param.real) && real_input.is_some_and(|input| mentions(input, &param.real)) {
            return drop(format!(
                "its parameter `{}` is a value from the real input, which the solution reads itself",
                param.name
            ));
        }
        if !on_page(&param.sample) || !on_page(&param.real) {
            modified = true;
        }
        params.push(param);
    }

    if modified && config.modified == Modified::Drop {
        return drop("it does not appear in the puzzle as it is".to_owned());
    }

    let note = candidate
        .note
        .map(|note| note.trim().to_owned())
        .filter(|note| !note.is_empty());
    let ignored = (!params.is_empty() && config.parameters == Parameters::Skip).then(|| {
        note.clone()
            .unwrap_or_else(|| "it uses values that differ from the real input".to_owned())
    });

    Checked::Kept(Sample {
        part,
        input,
        expected,
        params,
        note,
        modified,
        ignored,
    })
}

/// The page's own text for `input`, if the page shows it.
fn on_page(articles: &[Article], input: &str) -> Option<String> {
    let blocks = || articles.iter().flat_map(|article| &article.code_blocks);

    if let Some(block) = blocks().find(|block| block.as_str() == input) {
        return Some(block.clone());
    }

    let spacing_aside = squeezed(input);
    if let Some(block) = blocks().find(|block| squeezed(block) == spacing_aside) {
        return Some(block.clone());
    }

    // An inline example, such as `(())`, sits in the text rather than in a
    // block of its own.
    articles
        .iter()
        .any(|article| article.text.contains(input))
        .then(|| input.to_owned())
}

/// `text` with the spacing at either end of each line, and blank lines at
/// either end of the whole, taken away.
fn squeezed(text: &str) -> Vec<&str> {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let start = lines
        .iter()
        .position(|line| !line.is_empty())
        .unwrap_or(lines.len());
    let end = lines
        .iter()
        .rposition(|line| !line.is_empty())
        .map_or(start, |end| end + 1);

    lines[start..end].to_vec()
}

/// Whether `text` holds `needle` as a value of its own rather than as part of
/// a longer word or number, so `1` is not found in `11`.
fn mentions(text: &str, needle: &str) -> bool {
    let (first, last) = (needle.chars().next(), needle.chars().next_back());

    text.match_indices(needle).any(|(start, _)| {
        let before = text[..start].chars().next_back();
        let after = text[start + needle.len()..].chars().next();

        !runs_on(before, first) && !runs_on(after, last)
    })
}

/// Whether a character beside a value would make the two read as one.
fn runs_on(beside: Option<char>, edge: Option<char>) -> bool {
    matches!((beside, edge), (Some(beside), Some(edge)) if beside.is_alphanumeric() && edge.is_alphanumeric())
}

/// A parameter with a name Rust accepts and a value of the kind it claims.
fn param(raw: &RawParam) -> Result<Param, String> {
    let name = identifier(&raw.name);
    let kind = match raw.kind.as_deref().map(str::trim) {
        Some("string") => ParamKind::String,
        _ => ParamKind::Integer,
    };

    let (sample, real) = (raw.sample.trim().to_owned(), raw.real.trim().to_owned());
    if kind == ParamKind::Integer
        && (sample.parse::<i64>().is_err() || real.parse::<i64>().is_err())
    {
        return Err(format!("its parameter `{name}` is not a whole number"));
    }

    Ok(Param {
        name,
        kind,
        sample,
        real,
    })
}

/// Names a parameter cannot have: `input` is what every part's function
/// already calls its first argument, and the rest are Rust keywords.
const RESERVED: &[&str] = &[
    "input", "as", "async", "await", "box", "break", "const", "continue", "crate", "dyn", "else",
    "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod",
    "move", "mut", "pub", "ref", "return", "self", "static", "struct", "super", "trait", "true",
    "type", "unsafe", "use", "where", "while",
];

/// `name` as a `snake_case` Rust identifier.
fn identifier(name: &str) -> String {
    let mut identifier: String = name
        .trim()
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();

    if identifier.is_empty() || identifier.starts_with(|character: char| character.is_ascii_digit())
    {
        identifier.insert(0, 'p');
    }
    if RESERVED.contains(&identifier.as_str()) {
        identifier.push('_');
    }

    identifier
}

fn is_duplicate(checked: &[Checked], sample: &Sample) -> bool {
    checked.iter().any(|other| {
        matches!(other, Checked::Kept(other)
            if other.input == sample.input
                && other.expected == sample.expected
                && other.params == sample.params)
    })
}

/// Drops the tested samples whose parameters differ from the first tested
/// sample that has any, because every test of a part calls the same function.
fn agree_on_params(checked: Vec<Checked>) -> Vec<Checked> {
    let shape = |sample: &Sample| -> Vec<(String, ParamKind, String)> {
        sample
            .params
            .iter()
            .map(|param| (param.name.clone(), param.kind, param.real.clone()))
            .collect()
    };

    let wanted = checked.iter().find_map(|outcome| match outcome {
        Checked::Kept(sample) if sample.ignored.is_none() && !sample.params.is_empty() => {
            Some(shape(sample))
        }
        _ => None,
    });

    let Some(wanted) = wanted else {
        return checked;
    };

    checked
        .into_iter()
        .map(|outcome| match outcome {
            Checked::Kept(sample) if sample.ignored.is_none() && shape(&sample) != wanted => {
                Checked::Dropped {
                    expected: sample.expected,
                    reason: "its parameters differ from the other samples' for this part"
                        .to_owned(),
                }
            }
            outcome => outcome,
        })
        .collect()
}

/// Reads a string or a number as text, for models that answer `11` where
/// `"11"` was asked for.
fn scalar<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    match Value::deserialize(deserializer)? {
        Value::String(text) => Ok(text),
        Value::Number(number) => Ok(number.to_string()),
        Value::Bool(flag) => Ok(flag.to_string()),
        other => Err(serde::de::Error::custom(format!(
            "expected a string or a number, found {other}"
        ))),
    }
}

/// Stores a [`Part`] as its number.
mod part_number {
    use crate::puzzle::Part;
    use serde::{Deserialize as _, Deserializer, Serializer};

    // serde hands a field to its serializer by reference, however small it is.
    #[allow(clippy::trivially_copy_pass_by_ref)]
    pub(super) fn serialize<S: Serializer>(part: &Part, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(part.number())
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Part, D::Error> {
        match u8::deserialize(deserializer)? {
            1 => Ok(Part::One),
            2 => Ok(Part::Two),
            other => Err(serde::de::Error::custom(format!(
                "there is no part {other}"
            ))),
        }
    }
}

/// Stores a list of [`Part`]s as their numbers.
mod part_numbers {
    use crate::puzzle::Part;
    use serde::{Deserialize as _, Deserializer, Serializer, ser::SerializeSeq as _};

    pub(super) fn serialize<S: Serializer>(
        parts: &[Part],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut sequence = serializer.serialize_seq(Some(parts.len()))?;
        for part in parts {
            sequence.serialize_element(&part.number())?;
        }
        sequence.end()
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<Part>, D::Error> {
        Vec::<u8>::deserialize(deserializer)?
            .into_iter()
            .map(|number| match number {
                1 => Ok(Part::One),
                2 => Ok(Part::Two),
                other => Err(serde::de::Error::custom(format!(
                    "there is no part {other}"
                ))),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::fake::FakeLlm;

    fn article(part: Part, text: &str, blocks: &[&str]) -> Article {
        Article {
            part,
            html: format!("<article>{text}</article>"),
            text: text.to_owned(),
            code_blocks: blocks.iter().map(|block| (*block).to_owned()).collect(),
        }
    }

    /// 2022 day 5's opening: a block whose spacing is part of the input.
    fn crates() -> Vec<Article> {
        let block = "    [D]    \n[N] [C]    \n[Z] [M] [P]\n 1   2   3 \n\nmove 1 from 2 to 1";
        vec![article(
            Part::One,
            &format!("For example:\n{block}\nThe top crates are CMZ, so the answer is CMZ."),
            &[block],
        )]
    }

    fn candidate(input: &str, expected: &str) -> Candidate {
        Candidate {
            input: input.to_owned(),
            expected: expected.to_owned(),
            params: Vec::new(),
            note: None,
        }
    }

    fn width(sample: &str, real: &str) -> RawParam {
        RawParam {
            name: "Grid Width".to_owned(),
            kind: Some("integer".to_owned()),
            sample: sample.to_owned(),
            real: real.to_owned(),
        }
    }

    fn kept(checked: &[Checked]) -> Vec<&Sample> {
        checked
            .iter()
            .filter_map(|outcome| match outcome {
                Checked::Kept(sample) => Some(sample),
                Checked::Dropped { .. } => None,
            })
            .collect()
    }

    fn reasons(checked: &[Checked]) -> Vec<&str> {
        checked
            .iter()
            .filter_map(|outcome| match outcome {
                Checked::Dropped { reason, .. } => Some(reason.as_str()),
                Checked::Kept(_) => None,
            })
            .collect()
    }

    #[test]
    fn a_block_copied_exactly_is_kept_as_it_is() {
        let articles = crates();
        let block = articles[0].code_blocks[0].clone();

        let checked = check(
            Part::One,
            &articles,
            None,
            vec![candidate(&block, "CMZ")],
            &SamplesConfig::default(),
        );

        let sample = kept(&checked)[0];
        assert_eq!(sample.input, block);
        assert!(!sample.modified);
    }

    #[test]
    fn spacing_the_llm_dropped_is_put_back_from_the_page() {
        let articles = crates();
        let squeezed = "[D]\n[N] [C]\n[Z] [M] [P]\n1   2   3\n\nmove 1 from 2 to 1\n";

        let checked = check(
            Part::One,
            &articles,
            None,
            vec![candidate(squeezed, "CMZ")],
            &SamplesConfig::default(),
        );

        let sample = kept(&checked)[0];
        assert_eq!(sample.input, articles[0].code_blocks[0]);
        assert!(!sample.modified);
    }

    #[test]
    fn an_inline_example_counts_as_on_the_page() {
        let articles = vec![article(
            Part::One,
            "(()) and ()() both result in floor 0.",
            &[],
        )];

        let checked = check(
            Part::One,
            &articles,
            None,
            vec![candidate("(())", "0")],
            &SamplesConfig::default(),
        );

        assert!(!kept(&checked)[0].modified);
    }

    #[test]
    fn a_parameter_read_from_the_real_input_is_dropped() {
        let articles = vec![article(
            Part::One,
            "With 10 players and a last marble worth 1618 points, the high score is 8317.",
            &[],
        )];
        let mut rebuilt = candidate("10 players; last marble is worth 1618 points", "8317");
        rebuilt.params = vec![RawParam {
            name: "players".to_owned(),
            kind: Some("integer".to_owned()),
            sample: "10".to_owned(),
            real: "419".to_owned(),
        }];

        let checked = check(
            Part::One,
            &articles,
            Some("419 players; last marble is worth 71052 points\n"),
            vec![rebuilt],
            &SamplesConfig::default(),
        );

        assert!(
            matches!(&checked[..], [Checked::Dropped { reason, .. }] if reason.contains("real input")),
            "{checked:?}"
        );
    }

    #[test]
    fn a_value_the_page_states_may_also_appear_in_the_real_input() {
        let articles = vec![article(
            Part::One,
            "Here the space is only 11 tiles wide, so the safety factor is 12. \
             The real space is 101 tiles wide.",
            &["p=0,4 v=3,-3"],
        )];
        let mut example = candidate("p=0,4 v=3,-3", "12");
        example.params = vec![width("11", "101")];

        let checked = check(
            Part::One,
            &articles,
            Some("p=101,4 v=3,-3\n"),
            vec![example],
            &SamplesConfig::default(),
        );

        assert_eq!(kept(&checked)[0].params[0].real, "101");
    }

    #[test]
    fn a_rebuilt_input_is_kept_labelled_or_dropped_as_configured() {
        let articles = vec![article(
            Part::One,
            "With 10 players and a last marble worth 1618 points, the high score is 8317.",
            &[],
        )];
        let rebuilt = || {
            vec![candidate(
                "10 players; last marble is worth 1618 points\n",
                "8317",
            )]
        };

        let lenient = check(
            Part::One,
            &articles,
            None,
            rebuilt(),
            &SamplesConfig::default(),
        );
        let strict = check(
            Part::One,
            &articles,
            None,
            rebuilt(),
            &SamplesConfig {
                modified: Modified::Drop,
                ..SamplesConfig::default()
            },
        );

        assert!(kept(&lenient)[0].modified);
        assert_eq!(
            reasons(&strict),
            ["it does not appear in the puzzle as it is"]
        );
    }

    #[test]
    fn an_answer_the_part_does_not_state_is_dropped() {
        let articles = vec![article(Part::One, "the total distance is 11", &["3   4"])];

        let checked = check(
            Part::One,
            &articles,
            None,
            vec![candidate("3   4", "1"), candidate("3   4", "12")],
            &SamplesConfig::default(),
        );

        assert_eq!(
            reasons(&checked),
            [
                "`1` does not appear in part 1's text",
                "`12` does not appear in part 1's text"
            ]
        );
    }

    #[test]
    fn an_answer_stated_only_for_the_other_part_is_dropped() {
        let articles = vec![
            article(Part::One, "the total is 11", &["3   4"]),
            article(Part::Two, "the similarity score is 31", &[]),
        ];

        let checked = check(
            Part::Two,
            &articles,
            None,
            vec![candidate("3   4", "11"), candidate("3   4", "31")],
            &SamplesConfig::default(),
        );

        assert_eq!(kept(&checked).len(), 1);
        assert_eq!(kept(&checked)[0].expected, "31");
        assert_eq!(kept(&checked)[0].part, Part::Two);
    }

    #[test]
    fn a_picture_is_not_an_answer_a_test_can_compare() {
        let articles = vec![article(Part::Two, "##..\n#..#", &["noop"])];

        let checked = check(
            Part::Two,
            &articles,
            None,
            vec![candidate("noop", "##..\n#..#")],
            &SamplesConfig::default(),
        );

        assert_eq!(
            reasons(&checked),
            ["its answer is a picture, which a test cannot compare"]
        );
    }

    #[test]
    fn a_verdict_or_a_stray_piece_of_input_is_not_an_answer() {
        let articles = vec![article(
            Part::One,
            "abba[mnop]qrst supports TLS. In ???.### 1,1,3 there is 1 arrangement.",
            &[],
        )];

        let checked = check(
            Part::One,
            &articles,
            None,
            vec![
                candidate("abba[mnop]qrst", "supports TLS"),
                candidate("???.### 1,1,3", "???"),
                candidate("???.### 1,1,3", "1"),
            ],
            &SamplesConfig::default(),
        );

        assert_eq!(
            reasons(&checked),
            [
                "`supports TLS` is not an answer the site would take",
                "`???` is not an answer the site would take",
            ]
        );
        assert_eq!(kept(&checked)[0].expected, "1");
    }

    #[test]
    fn parameters_are_passed_on_in_auto_mode() {
        let articles = vec![article(
            Part::One,
            "a space 11 tiles wide; the safety factor is 12. Your space is 101 tiles wide.",
            &["p=0,4 v=3,-3"],
        )];
        let mut with_width = candidate("p=0,4 v=3,-3", "12");
        with_width.params = vec![width("11", "101")];

        let checked = check(
            Part::One,
            &articles,
            None,
            vec![with_width],
            &SamplesConfig::default(),
        );

        let sample = kept(&checked)[0];
        assert_eq!(sample.ignored, None);
        assert!(!sample.modified);
        assert_eq!(
            sample.params,
            [Param {
                name: "grid_width".to_owned(),
                kind: ParamKind::Integer,
                sample: "11".to_owned(),
                real: "101".to_owned(),
            }]
        );
    }

    #[test]
    fn parameters_make_an_ignored_test_in_skip_mode() {
        let articles = vec![article(Part::One, "11 wide, factor 12, really 101", &["p"])];
        let mut with_width = candidate("p", "12");
        with_width.params = vec![width("11", "101")];
        with_width.note = Some("the example grid is 11 wide".to_owned());

        let checked = check(
            Part::One,
            &articles,
            None,
            vec![with_width],
            &SamplesConfig {
                parameters: Parameters::Skip,
                ..SamplesConfig::default()
            },
        );

        assert_eq!(
            kept(&checked)[0].ignored.as_deref(),
            Some("the example grid is 11 wide")
        );
    }

    #[test]
    fn a_parameter_value_the_page_does_not_show_counts_as_modified() {
        let articles = vec![article(
            Part::One,
            "coordinates 0 to 6, answer 22",
            &["5,4"],
        )];
        let mut with_size = candidate("5,4", "22");
        with_size.params = vec![width("7", "71")];

        let checked = check(
            Part::One,
            &articles,
            None,
            vec![with_size],
            &SamplesConfig::default(),
        );

        assert!(kept(&checked)[0].modified);
    }

    #[test]
    fn an_integer_parameter_has_to_be_a_whole_number() {
        let articles = vec![article(Part::One, "answer 22", &["5,4"])];
        let mut with_size = candidate("5,4", "22");
        with_size.params = vec![width("seven", "71")];

        let checked = check(
            Part::One,
            &articles,
            None,
            vec![with_size],
            &SamplesConfig::default(),
        );

        assert_eq!(
            reasons(&checked),
            ["its parameter `grid_width` is not a whole number"]
        );
    }

    #[test]
    fn samples_of_one_part_have_to_agree_on_their_parameters() {
        let articles = vec![article(
            Part::Two,
            "expanded 10 times: 1030; 100 times: 8410; really 1000000. Without: 374",
            &["...#"],
        )];
        let expansion = |sample: &str| RawParam {
            name: "expansion".to_owned(),
            kind: Some("integer".to_owned()),
            sample: sample.to_owned(),
            real: "1000000".to_owned(),
        };
        let mut ten = candidate("...#", "1030");
        ten.params = vec![expansion("10")];
        let mut hundred = candidate("...#", "8410");
        hundred.params = vec![expansion("100")];

        let checked = check(
            Part::Two,
            &articles,
            None,
            vec![ten, hundred, candidate("...#", "374")],
            &SamplesConfig::default(),
        );

        assert_eq!(kept(&checked).len(), 2);
        assert_eq!(
            reasons(&checked),
            ["its parameters differ from the other samples' for this part"]
        );
    }

    #[test]
    fn the_same_sample_twice_is_kept_once() {
        let articles = vec![article(Part::One, "answer 11", &["3   4"])];

        let checked = check(
            Part::One,
            &articles,
            None,
            vec![candidate("3   4", "11"), candidate("3   4\n", "11")],
            &SamplesConfig::default(),
        );

        assert_eq!(checked.len(), 1);
    }

    #[test]
    fn a_parameter_name_becomes_an_identifier() {
        assert_eq!(identifier("Grid Width"), "grid_width");
        assert_eq!(identifier("2nd"), "p2nd");
        assert_eq!(identifier("steps"), "steps");
        assert_eq!(identifier("type"), "type_");
        assert_eq!(identifier("input"), "input_");
    }

    #[test]
    fn a_value_is_found_only_on_its_own() {
        assert!(mentions("a total distance of 11!", "11"));
        assert!(mentions("11", "11"));
        assert!(!mentions("a total of 110", "11"));
        assert!(!mentions("x11", "11"));
        assert!(mentions("the answer is co,de,ka,ta.", "co,de,ka,ta"));
    }

    #[test]
    fn an_excerpt_shows_the_opening_lines_cut_short() {
        let input = format!(
            "{}\n{}",
            "x".repeat(250),
            (0..20)
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join("\n")
        );

        let excerpt = excerpt(&input);

        assert!(
            excerpt.starts_with("The real puzzle input has 21 lines"),
            "{excerpt}"
        );
        assert!(
            excerpt.contains(&format!("\n{}\n", "x".repeat(200))),
            "{excerpt}"
        );
        assert!(!excerpt.contains(&"x".repeat(201)), "{excerpt}");
        assert!(excerpt.contains("\n8\n</input>"), "{excerpt}");
    }

    #[test]
    fn the_prompt_carries_every_article_and_the_excerpt_when_given() {
        let articles = vec![
            article(Part::One, "one", &[]),
            article(Part::Two, "two", &[]),
        ];

        let with = extract_prompt(Part::Two, &articles, Some("EXCERPT"));
        let without = extract_prompt(Part::Two, &articles, None);

        assert!(with.user.starts_with("Extract the examples for part 2."));
        assert!(
            with.user
                .contains("<part1>\n<article>one</article>\n</part1>")
        );
        assert!(
            with.user
                .contains("<part2>\n<article>two</article>\n</part2>")
        );
        assert!(with.user.contains("EXCERPT"));
        assert!(!without.user.contains("EXCERPT"));
        assert_eq!(with.schema_name, "samples");
    }

    #[test]
    fn a_reply_with_numbers_for_answers_is_still_read() {
        let llm = FakeLlm::new();
        llm.push(
            "```json\n{\"samples\": [{\"input\": \"3   4\", \"expected\": 11, \
             \"params\": [{\"name\": \"w\", \"type\": \"integer\", \"sample\": 7, \"real\": 71}], \
             \"note\": null}]}\n```",
        );

        let candidates = extract(&llm, Part::One, &[], None).expect("a readable reply");

        assert_eq!(candidates[0].expected, "11");
        assert_eq!(candidates[0].params[0].sample, "7");
    }

    #[test]
    fn a_reply_that_is_not_the_json_asked_for_is_an_error() {
        let llm = FakeLlm::new();
        llm.push("Here are the samples: 11 and 31");

        let error = extract(&llm, Part::One, &[], None).expect_err("not json");

        assert!(matches!(error, LlmError::Reply(_)), "{error}");
    }

    #[test]
    fn a_set_survives_a_round_trip_through_json() {
        let mut set = SampleSet::default();
        set.replace(
            Part::Two,
            vec![Sample {
                part: Part::Two,
                input: "x".to_owned(),
                expected: "1".to_owned(),
                params: Vec::new(),
                note: Some("n".to_owned()),
                modified: true,
                ignored: None,
            }],
        );
        set.contract = Some(set.signatures());

        let json = serde_json::to_string(&set).expect("serialise");

        assert!(json.contains("\"extracted\":[2]"), "{json}");
        assert_eq!(
            serde_json::from_str::<SampleSet>(&json).expect("parse"),
            set
        );
    }

    #[test]
    fn a_part_takes_the_parameters_its_tested_samples_share() {
        let mut set = SampleSet::default();
        set.replace(
            Part::One,
            vec![Sample {
                part: Part::One,
                input: "x".to_owned(),
                expected: "1".to_owned(),
                params: vec![Param {
                    name: "width".to_owned(),
                    kind: ParamKind::Integer,
                    sample: "11".to_owned(),
                    real: "101".to_owned(),
                }],
                note: None,
                modified: false,
                ignored: None,
            }],
        );
        set.replace(Part::Two, Vec::new());

        let signatures = set.signatures();

        assert_eq!(signatures.len(), 2);
        assert_eq!(signatures[0].params[0].real, "101");
        assert_eq!(signatures[1].params, Vec::new());
    }

    #[test]
    fn a_part_answers_with_text_unless_every_answer_is_an_integer() {
        let answer = |part, expected: &str| Sample {
            part,
            input: expected.to_owned(),
            expected: expected.to_owned(),
            params: Vec::new(),
            note: None,
            modified: false,
            ignored: None,
        };
        let mut set = SampleSet::default();
        set.replace(
            Part::One,
            vec![answer(Part::One, "-12"), answer(Part::One, "31")],
        );
        set.replace(
            Part::Two,
            vec![answer(Part::Two, "31"), answer(Part::Two, "CMZ")],
        );

        let answers: Vec<_> = set.signatures().iter().map(|s| s.answer).collect();

        assert_eq!(answers, [ParamKind::Integer, ParamKind::String]);
    }
}
