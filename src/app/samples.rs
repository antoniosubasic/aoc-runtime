//! `aoc samples`: extract a puzzle's examples and write them as tests.
//!
//! The page is downloaded only when there is no stored copy, or when the
//! stored copy shows part one alone and the answer cache says part one has
//! since been solved. So a puzzle costs at most two page requests: one for
//! part one, one once part two unlocks. Parts that
//! already have samples are left as they are unless `--refresh` asks for them
//! again, so part one's tests do not change under the user's feet when part
//! two's arrive.

use super::{App, SAMPLES_DIR_NAME};
use crate::{
    aoc::live,
    error::{Error, IoResultExt as _},
    language::Language,
    llm::Llm,
    puzzle::{Part, Puzzle},
    samples::{
        self, Checked, SampleSet, SamplesError,
        rust::{self, Solve},
        store::SampleStore,
    },
};
use std::{fs, io, path::Path};

impl App<'_> {
    pub(super) fn samples(
        &mut self,
        puzzle: Puzzle,
        language: Language,
        project: &Path,
        refresh: bool,
    ) -> Result<(), Error> {
        if language != Language::Rust {
            return Err(SamplesError::Unsupported { language }.into());
        }
        let Some(llm) = self.llm else {
            return Err(SamplesError::NotConfigured.into());
        };
        if !project.exists() {
            return Err(Error::ProjectMissing {
                path: project.to_path_buf(),
            });
        }

        // Both are rewritten once the samples are in, so anything there that
        // this tool did not write stops the run before a request is spent.
        let link = project.parent().map(|day| day.join(SAMPLES_DIR_NAME));
        let tests = rust::test_file(project);
        if let Some(link) = &link
            && !SampleStore::may_link(link)
        {
            return Err(SamplesError::Occupied { path: link.clone() }.into());
        }
        if fs::read_to_string(&tests).is_ok_and(|text| !rust::is_generated(&text)) {
            return Err(SamplesError::Occupied { path: tests }.into());
        }
        if !self.may_have_solve(&rust::main_file(project))? {
            self.reporter
                .info("left src/main.rs and its own `solve` as they are");
            return Ok(());
        }

        let page = self.page(puzzle, refresh)?;
        let articles = live::articles(&page);
        if articles.is_empty() {
            return Err(SamplesError::NoArticles { puzzle }.into());
        }

        let mut set = self.samples.load(puzzle)?;
        let parts: Vec<Part> = articles
            .iter()
            .map(|article| article.part)
            .filter(|part| refresh || !set.extracted.contains(part))
            .collect();

        if parts.is_empty() {
            self.reporter.info(if articles.len() == 1 {
                "part 1 already has its samples; part 2's follow once `aoc run` has part 1 accepted"
            } else {
                "both parts already have their samples; pass --refresh to extract them again"
            });
        }

        let real_input = fs::read_to_string(self.inputs.path(puzzle)).ok();
        let excerpt = real_input
            .as_deref()
            .filter(|_| self.config.samples.attach_input)
            .map(samples::excerpt);
        for part in parts {
            let known = set.earlier_params(part);
            let candidates = samples::extract(llm, part, &articles, &known, excerpt.as_deref())
                .map_err(SamplesError::from)?;
            let kept = self.report_checked(
                part,
                samples::check(
                    part,
                    &articles,
                    real_input.as_deref(),
                    candidates,
                    &self.config.samples,
                ),
            );
            set.replace(part, kept);
        }

        self.samples.save(puzzle, &set)?;
        if let Some(link) = &link {
            self.samples.link(puzzle, link)?;
        }

        fs::write(&tests, rust::tests(&set)).io_context("write sample tests", &tests)?;

        if set.samples.is_empty() {
            return Ok(());
        }
        self.fit_solution(llm, puzzle, project, &mut set)
    }

    /// Whether `main` may be given the `solve` the tests call, which is up to
    /// the user when a function of their own already has the name.
    fn may_have_solve(&mut self, main: &Path) -> Result<bool, Error> {
        let Solve::Own(signature) = rust::solve_in(&read_solution(main)?) else {
            return Ok(true);
        };

        let question = format!(
            "src/main.rs already has a `solve` of its own, which the tests cannot call:\n\n    \
             {signature}\n\n\
             let the LLM rename it and add the `solve` the tests need?"
        );
        match self.confirm.confirm(&question) {
            Err(Error::ConfirmationRequired) => Err(SamplesError::OwnSolve {
                path: main.to_path_buf(),
                signature,
            }
            .into()),
            answer => answer,
        }
    }

    /// Makes sure `src/main.rs` has the `solve` the tests call and declares
    /// them, asking the LLM only if there is no such `solve` yet.
    fn fit_solution(
        &mut self,
        llm: &dyn Llm,
        puzzle: Puzzle,
        project: &Path,
        set: &mut SampleSet,
    ) -> Result<(), Error> {
        let main = rust::main_file(project);
        let current = read_solution(&main)?;
        let params = set.params();

        // The project may have been created anew since it was last fitted, so
        // the record alone does not say what its `solve` takes. The author may
        // have renamed a parameter, so only their number is compared.
        let fits = set.fitted == params
            && matches!(rust::solve_in(&current), Solve::Callable(names) if names.len() == params.len());

        if fits {
            let declared = rust::declared(current.clone());
            if declared != current {
                fs::write(&main, declared).io_context("declare sample tests", &main)?;
                self.reporter
                    .info("src/main.rs already has a `solve`, so only the tests were declared");
            }
            return Ok(());
        }

        let reply = llm
            .complete(&rust::edit_prompt(&current, &params))
            .map_err(SamplesError::from)?;
        let code = rust::edited(&reply, &params).map_err(SamplesError::from)?;
        // A model can take minutes, and the author may have saved something in
        // the meantime that the rewritten code knows nothing about.
        if read_solution(&main)? != current {
            return Err(SamplesError::Edited { path: main }.into());
        }
        fs::write(&main, code).io_context("write adapted solution", &main)?;

        set.fitted = params;
        self.samples.save(puzzle, set)?;
        self.reporter
            .info("adapted src/main.rs: `solve` now returns the answers `main` prints");
        Ok(())
    }

    /// The puzzle's page, downloaded only if the stored one is out of date.
    fn page(&mut self, puzzle: Puzzle, refresh: bool) -> Result<String, Error> {
        let stored = self.samples.page(puzzle)?;

        // A page that shows both parts has nothing more to show, one that
        // shows part one alone cannot show more until part one is solved, and
        // `--refresh` asks for the stored page to be read again rather than
        // downloaded again.
        if let Some(page) = &stored
            && (refresh
                || live::articles(page).len() >= 2
                || self.cache.correct(puzzle, Part::One).is_none())
        {
            return Ok(page.clone());
        }

        let Some(client) = self.client else {
            return match stored {
                Some(page) => {
                    self.reporter.warn(
                        "no session cookie configured, so part 2 was looked for on the stored page only",
                    );
                    Ok(page)
                }
                None => Err(SamplesError::NoPage { puzzle }.into()),
            };
        };

        match client.fetch_page(puzzle) {
            Ok(page) => {
                self.samples.store_page(puzzle, &page)?;
                Ok(page)
            }
            Err(error) => match stored {
                Some(page) => {
                    self.reporter.warn(&format!(
                        "could not download the puzzle page, so the stored one was used: {error}"
                    ));
                    Ok(page)
                }
                None => Err(error.into()),
            },
        }
    }

    /// Reports what became of each candidate and hands back the ones kept.
    fn report_checked(&mut self, part: Part, checked: Vec<Checked>) -> Vec<samples::Sample> {
        if checked.is_empty() {
            self.reporter.info(&format!(
                "{part}: the puzzle states no answer for an example"
            ));
        }

        let mut kept = Vec::new();
        for outcome in checked {
            match outcome {
                Checked::Kept(sample) => {
                    let how = match (&sample.ignored, sample.modified) {
                        (Some(reason), _) => format!(" as an ignored test: {reason}"),
                        (None, true) => " as reworded by the LLM".to_owned(),
                        (None, false) => String::new(),
                    };
                    self.reporter.info(&format!(
                        "{part}: wrote a sample expecting `{}`{how}",
                        sample.expected
                    ));
                    kept.push(sample);
                }
                Checked::Dropped { expected, reason } => {
                    self.reporter.info(&format!(
                        "{part}: dropped a sample expecting `{expected}`: {reason}"
                    ));
                }
            }
        }

        kept
    }
}

/// The solution's code, empty if there is none yet.
fn read_solution(main: &Path) -> Result<String, Error> {
    match fs::read_to_string(main) {
        Ok(code) => Ok(code),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(error).io_context("read solution", main),
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        aoc::{cache::AnswerCache as _, fake::FakeClient},
        app::{SAMPLES_DIR_NAME, testing::Harness},
        error::Error,
        language::Language,
        llm::{Llm, LlmError, Prompt, fake::FakeLlm},
        puzzle::{Day, Part, Puzzle, Year},
        report::scripted::ScriptedConfirm,
        resolve::Plan,
        samples::SamplesError,
    };
    use std::{fs, path::PathBuf};

    const PART_ONE: &str = "<article class=\"day-desc\"><h2>--- Day 1 ---</h2>\
        <p>For example:</p><pre><code>3   4\n4   3\n</code></pre>\
        <p>the total distance is <code><em>11</em></code>!</p></article>";
    const PART_TWO: &str = "<article class=\"day-desc\"><h2 id=\"part2\">--- Part Two ---</h2>\
        <p>the similarity score is <code><em>31</em></code>.</p></article>";

    const EXTRACTED_ONE: &str = "{\"samples\": [{\"input\": \"3   4\\n4   3\", \"output\": \"11\", \
        \"params\": [], \"note\": null}]}";
    const EXTRACTED_TWO: &str = "{\"samples\": [{\"input\": \"3   4\\n4   3\", \"output\": \"31\", \
        \"params\": [], \"note\": null}]}";
    const EDITED: &str = "{\"code\": \"fn solve(input: &str) -> String { todo!() }\\n\
        fn main() { println!(\\\"{}\\\", solve(\\\"\\\")); }\\n\"}";
    const SOLVE: &str = "fn solve(input: &str) -> String { todo!() }\n\
        fn main() { println!(\"{}\", solve(\"\")); }\n";
    const DECLARATION: &str = "\n#[cfg(test)]\nmod samples;\n";

    fn puzzle() -> Puzzle {
        Puzzle::new(
            Year::new(2024).expect("valid year"),
            Day::new(1).expect("valid day"),
        )
        .expect("2024 has a day 1")
    }

    fn unsolved() -> String {
        format!("<main>{PART_ONE}<form></form></main>")
    }

    fn solved_once() -> String {
        format!(
            "<main>{PART_ONE}<p>Your puzzle answer was <code>1110981</code>.</p>{PART_TWO}</main>"
        )
    }

    /// A harness with a scaffolded Rust project, and that project's path.
    fn scaffolded(root: &std::path::Path, client: FakeClient, llm: FakeLlm) -> (Harness, PathBuf) {
        let project = root.join("2024").join("day01").join("rust");
        fs::create_dir_all(project.join("src")).expect("create project");
        fs::write(project.join("src").join("main.rs"), "fn main() {}\n").expect("write main");

        let harness = Harness::new(root).with_client(client).with_llm(llm);
        (harness, project)
    }

    fn main_rs(project: &std::path::Path) -> String {
        fs::read_to_string(project.join("src").join("main.rs")).expect("main")
    }

    fn write_main(project: &std::path::Path, code: &str) {
        fs::write(project.join("src").join("main.rs"), code).expect("write main");
    }

    fn samples(
        harness: &mut Harness,
        project: &std::path::Path,
        refresh: bool,
    ) -> Result<(), Error> {
        harness.app().execute(Plan::Samples {
            puzzle: puzzle(),
            language: Language::Rust,
            project: project.to_path_buf(),
            refresh,
        })
    }

    fn prompts(harness: &Harness) -> Vec<String> {
        harness
            .llm
            .as_ref()
            .expect("an llm")
            .prompts()
            .into_iter()
            .map(|prompt| prompt.user)
            .collect()
    }

    fn page_requests(harness: &Harness) -> usize {
        harness.client.as_ref().expect("a client").page_requests()
    }

    #[test]
    fn a_samples_file_of_the_authors_own_stops_the_run_before_any_request() {
        let root = tempfile::tempdir().expect("temp dir");
        let client = FakeClient::new();
        client.push_page(&unsolved());
        let (mut harness, project) = scaffolded(root.path(), client, FakeLlm::new());
        let own = project.join("src").join("samples.rs");
        fs::write(&own, "pub fn mine() {}\n").expect("write own module");

        let error = samples(&mut harness, &project, false).expect_err("in the way");

        assert!(
            matches!(error, Error::Samples(SamplesError::Occupied { .. })),
            "{error}"
        );
        assert_eq!(
            fs::read_to_string(&own).expect("kept"),
            "pub fn mine() {}\n"
        );
        assert_eq!(page_requests(&harness), 0);
        assert_eq!(prompts(&harness), Vec::<String>::new());
    }

    #[test]
    fn a_first_run_writes_the_tests_and_fits_the_solution_to_them() {
        let root = tempfile::tempdir().expect("temp dir");
        let client = FakeClient::new();
        client.push_page(&unsolved());
        let llm = FakeLlm::new();
        llm.push(EXTRACTED_ONE).push(EDITED);
        let (mut harness, project) = scaffolded(root.path(), client, llm);

        samples(&mut harness, &project, false).expect("samples should succeed");

        assert_eq!(page_requests(&harness), 1);
        let tests = fs::read_to_string(project.join("src").join("samples.rs")).expect("tests");
        assert!(tests.contains("fn part1_sample_1()"), "{tests}");
        assert!(tests.contains("\"11\""), "{tests}");
        let input = project
            .parent()
            .expect("day directory")
            .join(SAMPLES_DIR_NAME)
            .join("1.txt");
        assert_eq!(
            fs::read_to_string(input).expect("sample input"),
            "3   4\n4   3"
        );
        assert_eq!(main_rs(&project), format!("{SOLVE}{DECLARATION}"));
        assert!(
            harness
                .reporter
                .infos()
                .contains(&"part 1: wrote a sample expecting `11`"),
            "{:?}",
            harness.reporter.infos()
        );
        let prompts = prompts(&harness);
        assert!(prompts[0].starts_with("Extract the examples for part 1."));
        assert!(
            prompts[1].contains("`fn solve(input: &str) -> String`"),
            "{}",
            prompts[1]
        );
    }

    #[test]
    fn a_rerun_before_part_one_is_solved_asks_nothing_of_the_site() {
        let root = tempfile::tempdir().expect("temp dir");
        let client = FakeClient::new();
        client.push_page(&unsolved());
        let llm = FakeLlm::new();
        llm.push(EXTRACTED_ONE).push(EDITED);
        let (mut harness, project) = scaffolded(root.path(), client, llm);

        samples(&mut harness, &project, false).expect("first run");
        samples(&mut harness, &project, false).expect("second run");

        assert_eq!(page_requests(&harness), 1);
        assert_eq!(prompts(&harness).len(), 2);
        assert!(
            harness
                .reporter
                .infos()
                .iter()
                .any(|info| info.contains("part 2's follow once")),
            "{:?}",
            harness.reporter.infos()
        );
    }

    #[test]
    fn a_rerun_after_part_one_adds_part_two_and_leaves_the_solution_alone() {
        let root = tempfile::tempdir().expect("temp dir");
        let client = FakeClient::new();
        client.push_page(&unsolved()).push_page(&solved_once());
        let llm = FakeLlm::new();
        llm.push(EXTRACTED_ONE).push(EDITED).push(EXTRACTED_TWO);
        let (mut harness, project) = scaffolded(root.path(), client, llm);

        samples(&mut harness, &project, false).expect("first run");
        harness.cache.record(puzzle(), Part::One, "1110981");
        samples(&mut harness, &project, false).expect("second run");

        assert_eq!(page_requests(&harness), 2);
        let prompts = prompts(&harness);
        assert_eq!(prompts.len(), 3, "`solve` answers part two as it is");
        assert!(prompts[2].starts_with("Extract the examples for part 2."));
        assert_eq!(main_rs(&project), format!("{SOLVE}{DECLARATION}"));
        let tests = fs::read_to_string(project.join("src").join("samples.rs")).expect("tests");
        assert!(tests.contains("fn part1_sample_1()"), "{tests}");
        assert!(tests.contains("fn part2_sample_1()"), "{tests}");
    }

    #[test]
    fn a_page_that_shows_both_parts_is_never_downloaded_again() {
        let root = tempfile::tempdir().expect("temp dir");
        let client = FakeClient::new();
        client.push_page(&solved_once());
        let llm = FakeLlm::new();
        llm.push(EXTRACTED_ONE).push(EXTRACTED_TWO).push(EDITED);
        let (mut harness, project) = scaffolded(root.path(), client, llm);

        samples(&mut harness, &project, false).expect("first run");
        samples(&mut harness, &project, false).expect("second run");

        assert_eq!(page_requests(&harness), 1);
        assert_eq!(prompts(&harness).len(), 3, "nothing new to extract or fit");
        assert!(
            harness
                .reporter
                .infos()
                .iter()
                .any(|info| info.contains("both parts already have their samples")),
            "{:?}",
            harness.reporter.infos()
        );
    }

    #[test]
    fn a_solution_that_already_has_solve_only_gets_the_tests_declared() {
        let root = tempfile::tempdir().expect("temp dir");
        let client = FakeClient::new();
        client.push_page(&unsolved());
        let llm = FakeLlm::new();
        llm.push(EXTRACTED_ONE);
        let (mut harness, project) = scaffolded(root.path(), client, llm);
        write_main(&project, SOLVE);

        samples(&mut harness, &project, false).expect("samples should succeed");

        assert_eq!(prompts(&harness).len(), 1, "there is nothing to edit");
        assert_eq!(main_rs(&project), format!("{SOLVE}{DECLARATION}"));
        assert!(
            harness
                .reporter
                .infos()
                .iter()
                .any(|info| info.contains("already has a `solve`")),
            "{:?}",
            harness.reporter.infos()
        );
    }

    #[test]
    fn a_solve_that_lacks_a_parameter_is_given_it() {
        const PAGE: &str = "<main><article class=\"day-desc\"><h2>--- Day 1 ---</h2>\
            <p>This space is 11 tiles wide, yours is 101.</p><pre><code>p=0,4\n</code></pre>\
            <p>the safety factor is <code><em>12</em></code>.</p></article></main>";
        const EXTRACTED: &str = "{\"samples\": [{\"input\": \"p=0,4\", \"output\": \"12\", \
            \"params\": [{\"name\": \"width\", \"type\": \"integer\", \"sample\": \"11\", \
            \"real\": \"101\"}], \"note\": null}]}";
        const WIDER: &str = "{\"code\": \"fn solve(input: &str, width: usize) -> String { todo!() }\\n\
            fn main() { solve(\\\"\\\", 101); }\\n\"}";
        let root = tempfile::tempdir().expect("temp dir");
        let client = FakeClient::new();
        client.push_page(PAGE);
        let llm = FakeLlm::new();
        llm.push(EXTRACTED).push(WIDER);
        let (mut harness, project) = scaffolded(root.path(), client, llm);
        write_main(&project, SOLVE);

        samples(&mut harness, &project, false).expect("first run");
        samples(&mut harness, &project, false).expect("second run");

        let prompts = prompts(&harness);
        assert_eq!(prompts.len(), 2, "fitted once");
        assert!(prompts[1].contains("solve(&input, 101)"), "{}", prompts[1]);
        assert!(main_rs(&project).contains("width: usize"));
    }

    #[test]
    fn a_project_created_anew_is_fitted_again() {
        let root = tempfile::tempdir().expect("temp dir");
        let client = FakeClient::new();
        client.push_page(&unsolved());
        let llm = FakeLlm::new();
        llm.push(EXTRACTED_ONE).push(EDITED).push(EDITED);
        let (mut harness, project) = scaffolded(root.path(), client, llm);

        samples(&mut harness, &project, false).expect("first run");
        write_main(&project, "fn main() {}\n");
        samples(&mut harness, &project, false).expect("second run");

        assert_eq!(main_rs(&project), format!("{SOLVE}{DECLARATION}"));
        assert_eq!(page_requests(&harness), 1);
    }

    const OWN_SOLVE: &str = "fn solve(grid: &Grid, remove: bool) -> i32 {\n    0\n}\n\
        fn main() {}\n";

    #[test]
    fn a_solve_of_the_authors_own_is_renamed_only_if_they_agree() {
        let root = tempfile::tempdir().expect("temp dir");
        let client = FakeClient::new();
        client.push_page(&unsolved());
        let llm = FakeLlm::new();
        llm.push(EXTRACTED_ONE).push(EDITED);
        let (harness, project) = scaffolded(root.path(), client, llm);
        let mut harness = harness.with_confirm(ScriptedConfirm::approving());
        write_main(&project, OWN_SOLVE);

        samples(&mut harness, &project, false).expect("samples should succeed");

        assert!(
            harness.confirm.questions[0].contains("fn solve(grid: &Grid, remove: bool) -> i32"),
            "{:?}",
            harness.confirm.questions
        );
        let edit = &prompts(&harness)[1];
        assert!(edit.contains("another function called `solve`"), "{edit}");
        assert_eq!(main_rs(&project), format!("{SOLVE}{DECLARATION}"));
    }

    #[test]
    fn declining_the_rename_changes_nothing_and_asks_nobody_else() {
        let root = tempfile::tempdir().expect("temp dir");
        let client = FakeClient::new();
        client.push_page(&unsolved());
        let (harness, project) = scaffolded(root.path(), client, FakeLlm::new());
        let mut harness = harness.with_confirm(ScriptedConfirm::declining());
        write_main(&project, OWN_SOLVE);

        samples(&mut harness, &project, false).expect("no is an answer, not a failure");

        assert_eq!(main_rs(&project), OWN_SOLVE);
        assert!(!project.join("src").join("samples.rs").exists());
        assert_eq!(page_requests(&harness), 0);
        assert_eq!(prompts(&harness), Vec::<String>::new());
    }

    #[test]
    fn a_solve_of_the_authors_own_is_an_error_with_nobody_to_ask() {
        let root = tempfile::tempdir().expect("temp dir");
        let client = FakeClient::new();
        client.push_page(&unsolved());
        let (mut harness, project) = scaffolded(root.path(), client, FakeLlm::new());
        write_main(&project, OWN_SOLVE);

        let error = samples(&mut harness, &project, false).expect_err("nobody can answer");

        assert!(
            matches!(error, Error::Samples(SamplesError::OwnSolve { .. })),
            "{error}"
        );
        assert_eq!(main_rs(&project), OWN_SOLVE);
        assert_eq!(page_requests(&harness), 0);
    }

    #[test]
    fn an_edit_the_tests_could_not_call_leaves_the_solution_untouched() {
        let root = tempfile::tempdir().expect("temp dir");
        let client = FakeClient::new();
        client.push_page(&unsolved());
        let llm = FakeLlm::new();
        llm.push(EXTRACTED_ONE)
            .push("{\"code\": \"fn main() {}\\nfn part1(input: &str) -> u32 { 0 }\"}")
            .push(EDITED);
        let (mut harness, project) = scaffolded(root.path(), client, llm);

        let error = samples(&mut harness, &project, false).expect_err("no `solve`");
        assert!(
            error.to_string().contains("fn solve(input: &str)"),
            "{error}"
        );
        assert_eq!(main_rs(&project), "fn main() {}\n");

        samples(&mut harness, &project, false).expect("the next run tries again");
        assert_eq!(main_rs(&project), format!("{SOLVE}{DECLARATION}"));
    }

    #[test]
    fn refresh_reads_the_stored_page_again_without_downloading_it() {
        let root = tempfile::tempdir().expect("temp dir");
        let client = FakeClient::new();
        client.push_page(&unsolved());
        let llm = FakeLlm::new();
        llm.push(EXTRACTED_ONE).push(EDITED).push(EXTRACTED_ONE);
        let (mut harness, project) = scaffolded(root.path(), client, llm);

        samples(&mut harness, &project, false).expect("first run");
        samples(&mut harness, &project, true).expect("refresh");

        assert_eq!(page_requests(&harness), 1);
        let prompts = prompts(&harness);
        assert_eq!(
            prompts.len(),
            3,
            "same samples, so the solution is not fitted again"
        );
        assert!(prompts[2].starts_with("Extract the examples for part 1."));
    }

    #[test]
    fn the_real_input_goes_along_only_when_attach_input_is_on() {
        let root = tempfile::tempdir().expect("temp dir");
        let send = |attach_input: bool| {
            let client = FakeClient::new();
            client.push_page(&unsolved());
            let llm = FakeLlm::new();
            llm.push(EXTRACTED_ONE).push(EDITED);
            let dir = tempfile::tempdir_in(root.path()).expect("temp dir");
            let (mut harness, project) = scaffolded(dir.path(), client, llm);
            harness.config.samples.attach_input = attach_input;
            harness
                .inputs
                .store(puzzle(), "71   18\n12   56")
                .expect("store input");

            samples(&mut harness, &project, false).expect("samples");
            prompts(&harness).remove(0)
        };

        assert!(send(true).contains("71   18\n12   56\n</input>"));
        assert!(!send(false).contains("71   18"));
    }

    #[test]
    fn only_rust_projects_get_tests_so_far() {
        let root = tempfile::tempdir().expect("temp dir");
        let (mut harness, project) = scaffolded(root.path(), FakeClient::new(), FakeLlm::new());

        let error = harness
            .app()
            .execute(Plan::Samples {
                puzzle: puzzle(),
                language: Language::Python,
                project,
                refresh: false,
            })
            .expect_err("python has no test generator yet");

        assert!(
            matches!(error, Error::Samples(SamplesError::Unsupported { .. })),
            "{error}"
        );
        assert_eq!(page_requests(&harness), 0);
    }

    #[test]
    fn without_an_llm_nothing_is_asked_of_the_site_either() {
        let root = tempfile::tempdir().expect("temp dir");
        let (mut harness, project) = scaffolded(root.path(), FakeClient::new(), FakeLlm::new());
        harness.llm = None;

        let error = samples(&mut harness, &project, false).expect_err("no endpoint");

        assert!(
            matches!(error, Error::Samples(SamplesError::NotConfigured)),
            "{error}"
        );
        assert_eq!(page_requests(&harness), 0);
        assert!(!project.join("src").join("samples.rs").exists());
    }

    #[test]
    fn without_a_cookie_or_a_stored_page_there_is_nothing_to_read() {
        let root = tempfile::tempdir().expect("temp dir");
        let (mut harness, project) = scaffolded(root.path(), FakeClient::new(), FakeLlm::new());
        harness.client = None;

        let error = samples(&mut harness, &project, false).expect_err("no page");

        assert!(
            matches!(error, Error::Samples(SamplesError::NoPage { .. })),
            "{error}"
        );
    }

    #[test]
    fn an_llm_failure_leaves_the_solution_untouched() {
        let root = tempfile::tempdir().expect("temp dir");
        let client = FakeClient::new();
        client.push_page(&unsolved());
        let llm = FakeLlm::new();
        llm.push(EXTRACTED_ONE)
            .push_error(LlmError::Transport("offline".to_owned()));
        let (mut harness, project) = scaffolded(root.path(), client, llm);

        let error = samples(&mut harness, &project, false).expect_err("the edit failed");

        assert!(error.to_string().contains("offline"), "{error}");
        assert_eq!(main_rs(&project), "fn main() {}\n");
    }

    /// An LLM slow enough for the author to save the solution before every
    /// reply.
    struct SlowLlm {
        replies: FakeLlm,
        main: PathBuf,
    }

    impl Llm for SlowLlm {
        fn complete(&self, prompt: &Prompt) -> Result<String, LlmError> {
            let code = fs::read_to_string(&self.main).expect("main");
            fs::write(&self.main, code + "// typed meanwhile\n").expect("save main");
            self.replies.complete(prompt)
        }
    }

    #[test]
    fn an_edit_saved_while_the_llm_is_working_is_kept() {
        let root = tempfile::tempdir().expect("temp dir");
        let client = FakeClient::new();
        client.push_page(&unsolved());
        let (mut harness, project) = scaffolded(root.path(), client, FakeLlm::new());
        let llm = SlowLlm {
            replies: FakeLlm::new(),
            main: project.join("src").join("main.rs"),
        };
        llm.replies.push(EXTRACTED_ONE).push(EDITED);

        let mut app = harness.app();
        app.llm = Some(&llm);
        let error = app
            .execute(Plan::Samples {
                puzzle: puzzle(),
                language: Language::Rust,
                project: project.clone(),
                refresh: false,
            })
            .expect_err("the reply is out of date");

        assert!(
            matches!(error, Error::Samples(SamplesError::Edited { .. })),
            "{error}"
        );
        assert_eq!(
            main_rs(&project),
            "fn main() {}\n// typed meanwhile\n// typed meanwhile\n"
        );

        // The samples themselves were kept, so a rerun only has to adapt the
        // solution.
        harness.llm.as_ref().expect("an llm").push(EDITED);
        samples(&mut harness, &project, false).expect("the rerun should succeed");

        assert_eq!(main_rs(&project), format!("{SOLVE}{DECLARATION}"));
        assert_eq!(page_requests(&harness), 1);
        assert_eq!(prompts(&harness).len(), 1);
    }

    #[test]
    fn init_writes_sample_tests_when_on_init_is_set() {
        let root = tempfile::tempdir().expect("temp dir");
        let client = FakeClient::new();
        client.push_page(&unsolved());
        let llm = FakeLlm::new();
        llm.push(EXTRACTED_ONE).push(EDITED);
        let mut harness = Harness::new(root.path()).with_client(client).with_llm(llm);
        harness.config.samples.on_init = true;
        let project = root.path().join("2024").join("day01").join("rust");
        // `cargo init` is faked, so the file it would create is written by
        // the base file instead.
        let base = Language::Rust.base_file(&harness.config.config_dir);
        fs::create_dir_all(base.parent().expect("base dir")).expect("create base dir");
        fs::write(&base, "fn main() {}\n").expect("write base");

        harness
            .app()
            .execute(Plan::Init {
                puzzle: puzzle(),
                language: Language::Rust,
                project: project.clone(),
            })
            .expect("init should succeed");

        assert!(project.join("src").join("samples.rs").is_file());
        assert_eq!(page_requests(&harness), 1);
    }

    #[test]
    fn init_without_an_llm_warns_instead_of_failing() {
        let root = tempfile::tempdir().expect("temp dir");
        let mut harness = Harness::new(root.path());
        harness.config.samples.on_init = true;
        let project = root.path().join("2024").join("day01").join("python");

        harness
            .app()
            .execute(Plan::Init {
                puzzle: puzzle(),
                language: Language::Python,
                project: project.clone(),
            })
            .expect("init itself succeeds");

        assert!(project.join("main.py").is_file());
        assert!(
            harness
                .reporter
                .warnings()
                .iter()
                .any(|warning| warning.starts_with("could not write sample tests")),
            "{:?}",
            harness.reporter.warnings()
        );
    }
}
