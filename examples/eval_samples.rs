//! Measures how well an LLM extracts samples, over a folder of saved puzzle
//! pages.
//!
//! ```console
//! $ AOC_LLM_KEY=... cargo run --example eval_samples -- \
//!     <pages-dir> <endpoint> <model> [--inputs <dir>] [--truth <file>] [--only 2024/14]
//! ```
//!
//! `<pages-dir>` holds `<year>/dayNN.html`, each a puzzle page saved while
//! logged in. `--inputs` points at a folder of `<year>-<NN>.txt` inputs (the
//! state directory's `inputs`), sent as an excerpt the way `attach_input`
//! does. The report goes to standard output as JSON, keyed `<year>/<NN>/<part>`
//! with the answers each part's kept samples expect; once checked by hand it
//! can be passed back as `--truth`, and every later run is scored against it.
//!
//! The pages and the report are puzzle text, so neither belongs in a
//! repository.

use aoc_runtime::{
    aoc::live,
    config::SamplesConfig,
    llm::live::LiveLlm,
    samples::{self, Checked, SampleSet},
};
use serde_json::{Map, Value, json};
use std::{
    env,
    error::Error,
    fs,
    path::{Path, PathBuf},
};

/// A saved page: its year, its two-digit day and where it is.
type Page = (String, String, PathBuf);

struct Args {
    pages: PathBuf,
    endpoint: String,
    model: String,
    inputs: Option<PathBuf>,
    truth: Option<PathBuf>,
    only: Option<String>,
}

fn args() -> Result<Args, Box<dyn Error>> {
    let mut positional = Vec::new();
    let (mut inputs, mut truth, mut only) = (None, None, None);
    let mut rest = env::args().skip(1);

    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--inputs" => inputs = rest.next().map(PathBuf::from),
            "--truth" => truth = rest.next().map(PathBuf::from),
            "--only" => only = rest.next(),
            _ => positional.push(arg),
        }
    }

    let [pages, endpoint, model] = <[String; 3]>::try_from(positional)
        .map_err(|_| "usage: eval_samples <pages-dir> <endpoint> <model> [--inputs <dir>] [--truth <file>] [--only YYYY/DD]")?;

    Ok(Args {
        pages: PathBuf::from(pages),
        endpoint,
        model,
        inputs,
        truth,
        only,
    })
}

fn main() -> Result<(), Box<dyn Error>> {
    let args = args()?;
    let key = env::var("AOC_LLM_KEY").ok();
    let llm = LiveLlm::new(&args.endpoint, &args.model, key.as_deref())?;
    let config = SamplesConfig::default();
    let truth: Map<String, Value> = match &args.truth {
        Some(path) => serde_json::from_str(&fs::read_to_string(path)?)?,
        None => Map::new(),
    };

    let pages = pages(&args.pages)?;

    let mut report = Map::new();
    let (mut kept_total, mut dropped_total, mut parts_total) = (0, 0, 0);
    let (mut matched, mut scored) = (0, 0);

    for (year, day, path) in pages {
        if args
            .only
            .as_ref()
            .is_some_and(|only| *only != format!("{year}/{day}"))
        {
            continue;
        }

        let articles = live::articles(&fs::read_to_string(&path)?);
        let real_input = args
            .inputs
            .as_ref()
            .and_then(|dir| fs::read_to_string(dir.join(format!("{year}-{day}.txt"))).ok());
        let excerpt = real_input.as_deref().map(samples::excerpt);
        let mut set = SampleSet::default();

        for article in &articles {
            let key = format!("{year}/{day}/{}", article.part.number());
            parts_total += 1;

            let checked = match samples::extract(
                &llm,
                article.part,
                &articles,
                &set.earlier_params(article.part),
                excerpt.as_deref(),
            ) {
                Ok(candidates) => samples::check(
                    article.part,
                    &articles,
                    real_input.as_deref(),
                    candidates,
                    &config,
                ),
                Err(error) => {
                    eprintln!("{key}: {error}");
                    report.insert(key, json!({ "error": error.to_string() }));
                    continue;
                }
            };

            let (expected, dropped) = labels(&checked);
            kept_total += expected.len();
            dropped_total += dropped.len();

            // A truth file is either plain answer lists or an earlier report,
            // whose `kept` lists carry labels after the answer.
            let wanted = truth
                .get(&key)
                .map(|value| value.get("kept").unwrap_or(value))
                .and_then(Value::as_array);
            if let Some(wanted) = wanted {
                scored += 1;
                let answers: Vec<&str> = expected.iter().map(|label| answer(label)).collect();
                let wanted: Vec<&str> = wanted
                    .iter()
                    .filter_map(Value::as_str)
                    .map(answer)
                    .collect();
                if answers == wanted {
                    matched += 1;
                } else {
                    eprintln!("{key}: expected {wanted:?}, got {answers:?}");
                }
            }

            eprintln!("{key}: kept {expected:?}, dropped {}", dropped.len());
            let samples: Vec<_> = checked
                .iter()
                .filter_map(|outcome| match outcome {
                    Checked::Kept(sample) => Some(sample),
                    Checked::Dropped { .. } => None,
                })
                .collect();
            set.replace(article.part, samples.iter().copied().cloned().collect());
            report.insert(
                key,
                json!({ "kept": expected, "dropped": dropped, "samples": samples }),
            );
        }
    }

    eprintln!("\n{parts_total} parts: {kept_total} samples kept, {dropped_total} dropped");
    if scored > 0 {
        eprintln!("{matched}/{scored} parts match the truth file exactly");
    }

    println!("{}", serde_json::to_string_pretty(&Value::Object(report))?);
    Ok(())
}

/// Every saved page under `dir`, as year, day and path, in order.
fn pages(dir: &Path) -> Result<Vec<Page>, Box<dyn Error>> {
    let mut pages: Vec<Page> = Vec::new();
    for year in fs::read_dir(dir)? {
        let year = year?;
        for day in fs::read_dir(year.path())? {
            let day = day?.path();
            let name = day
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or_default();
            if let Some(number) = name.strip_prefix("day") {
                let year = year.file_name().to_string_lossy().into_owned();
                pages.push((year, number.to_owned(), day.clone()));
            }
        }
    }
    pages.sort();
    Ok(pages)
}

/// Each kept sample's answer, noting whether it was modified or takes
/// parameters, and each dropped one's answer with the reason.
fn labels(checked: &[Checked]) -> (Vec<String>, Vec<String>) {
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for outcome in checked {
        match outcome {
            Checked::Kept(sample) => {
                let mut label = sample.expected.clone();
                if sample.modified {
                    label.push_str(" (modified)");
                }
                if !sample.params.is_empty() {
                    label.push_str(" (params)");
                }
                kept.push(label);
            }
            Checked::Dropped { expected, reason } => {
                dropped.push(format!("{expected}: {reason}"));
            }
        }
    }
    (kept, dropped)
}

/// A report label without the notes after the answer.
fn answer(label: &str) -> &str {
    label
        .trim_end_matches(" (params)")
        .trim_end_matches(" (modified)")
}
