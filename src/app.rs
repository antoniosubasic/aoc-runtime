//! Executing resolved [`Step`]s.
//!
//! Steps are carried out one after another in the order they were resolved,
//! stopping when one asked for on the command line fails; nothing is passed
//! from one to the next.
//! Every outside dependency is injected, so each handler can be driven end to
//! end in a test with a fake runner, a fake client and a temporary directory.

mod clean;
mod init;
mod run;
mod samples;

use crate::{
    aoc::{AocClient, cache::AnswerCache, input::InputStore},
    build::BuildStore,
    config::Config,
    error::Error,
    llm::Llm,
    process::{CommandRunner, CommandSpec},
    puzzle::Puzzle,
    report::{Confirm, Reporter},
    resolve::{Plan, Step},
    samples::store::SampleStore,
};
use std::path::Path;

/// The file a solution reads its puzzle input from.
pub const INPUT_FILE_NAME: &str = "input.txt";

/// The link beside each language's project that generated tests read their
/// sample inputs through.
pub const SAMPLES_DIR_NAME: &str = "samples";

/// Everything a command handler needs.
pub struct App<'a> {
    /// Validated configuration.
    pub config: &'a Config,
    /// How child processes are executed.
    pub runner: &'a dyn CommandRunner,
    /// The Advent of Code client, absent when no session cookie is configured.
    pub client: Option<&'a dyn AocClient>,
    /// Where accepted answers are remembered.
    pub cache: &'a dyn AnswerCache,
    /// Where downloaded puzzle inputs are kept. Concrete rather than a trait,
    /// unlike its neighbours: linking a project at a cached file is what it
    /// does, and there is no linking without a filesystem to do it on.
    pub inputs: &'a InputStore,
    /// Where compiled solutions are built to. Concrete for the same reason as
    /// [`App::inputs`]: it names places on a filesystem.
    pub builds: &'a BuildStore,
    /// The LLM `aoc samples` asks, absent when no endpoint is configured.
    pub llm: Option<&'a dyn Llm>,
    /// Where puzzle pages and extracted samples are kept. Concrete for the
    /// same reason as [`App::inputs`].
    pub samples: &'a SampleStore,
    /// Where output goes.
    pub reporter: &'a mut dyn Reporter,
    /// How the user is asked to approve something irreversible.
    pub confirm: &'a mut dyn Confirm,
}

impl std::fmt::Debug for App<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App")
            .field("config", &self.config)
            .field("has_client", &self.client.is_some())
            .field("has_llm", &self.llm.is_some())
            .finish_non_exhaustive()
    }
}

impl App<'_> {
    /// Carries out steps in order.
    ///
    /// A step the configuration listed after another mode is an extra: what
    /// was asked for is already done by then, so its failure is a warning and
    /// the steps after it still run.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] from the first step asked for on the command line
    /// that could not be completed; the steps after it are not attempted.
    pub fn execute_all(&mut self, steps: Vec<Step>) -> Result<(), Error> {
        for Step { mode, after, plan } in steps {
            match (self.execute(plan), after) {
                (Err(error), Some(after)) => self.reporter.warn(&format!(
                    "`{mode}`, listed under `after.{after}`, failed: {error}"
                )),
                (result, _) => result?,
            }
        }

        Ok(())
    }

    /// Carries out a plan.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if the work cannot be completed.
    pub fn execute(&mut self, plan: Plan) -> Result<(), Error> {
        match plan {
            Plan::Run {
                puzzle,
                language,
                project,
                submit,
            } => self.run(puzzle, language, &project, submit),
            Plan::Init {
                puzzle,
                language,
                project,
            } => self.init(puzzle, language, &project),
            Plan::Path { project } => {
                self.reporter.data(&project.to_string_lossy());
                Ok(())
            }
            Plan::Code { project } => self.open_editor(&project),
            Plan::Url { puzzle } => {
                self.reporter.data(&puzzle.url());
                Ok(())
            }
            Plan::Open { puzzle } => open_in_browser(&puzzle.url()),
            Plan::Samples {
                puzzle,
                language,
                project,
                refresh,
            } => self.samples(puzzle, language, &project, refresh),
            Plan::Clean { all } => self.clean(all),
        }
    }

    fn open_editor(&mut self, project: &Path) -> Result<(), Error> {
        if !project.exists() {
            return Err(Error::ProjectMissing {
                path: project.to_path_buf(),
            });
        }

        let editor = CommandSpec::new(&self.config.editor).arg(project);
        self.runner.spawn_detached(&editor)?;
        Ok(())
    }

    /// Makes sure a solution has its `input.txt` to read.
    ///
    /// The input itself lives in the state directory and the file beside the
    /// project is a link to it, so a day is downloaded once and never again:
    /// a project that lost its `input.txt`, or never had one, is linked at the
    /// copy already on disk instead of costing another request.
    fn ensure_input(&mut self, puzzle: Puzzle, project: &Path) {
        let Some(parent) = project.parent() else {
            self.reporter
                .warn("project path has no parent directory, skipping input download");
            return;
        };

        let input = parent.join(INPUT_FILE_NAME);
        if input.exists() {
            return;
        }

        if !self.inputs.holds(puzzle) {
            let Some(client) = self.client else {
                self.reporter.warn(&format!(
                    "no session cookie configured, so {} was not downloaded",
                    input.display()
                ));
                return;
            };

            let downloaded = client
                .fetch_input(puzzle)
                .map_err(Error::from)
                .and_then(|text| self.inputs.store(puzzle, &text));

            if let Err(error) = downloaded {
                self.reporter
                    .warn(&format!("could not download puzzle input: {error}"));
                return;
            }
        }

        if let Err(error) = self.inputs.link(puzzle, &input) {
            self.reporter
                .warn(&format!("could not link puzzle input: {error}"));
        }
    }
}

/// Hands a URL to whatever the system has registered for links.
///
/// This is the user's own browser visiting the site, not a request the tool
/// makes, so it needs no throttling and reports nothing on success. Detached,
/// because some launchers only return once the browser is closed, which would
/// hold up every mode after this one.
fn open_in_browser(url: &str) -> Result<(), Error> {
    open::that_detached(url).map_err(|source| Error::Browser {
        url: url.to_owned(),
        source,
    })
}

#[cfg(test)]
pub(crate) mod testing {
    use super::App;
    use crate::{
        aoc::{cache::memory::MemoryCache, fake::FakeClient, input::InputStore},
        build::BuildStore,
        config::Config,
        env::Env,
        llm::fake::FakeLlm,
        process::fake::FakeRunner,
        report::{recording::RecordingReporter, scripted::ScriptedConfirm},
        samples::store::SampleStore,
    };
    use std::path::Path;

    pub(crate) struct Harness {
        pub(crate) config: Config,
        pub(crate) runner: FakeRunner,
        pub(crate) client: Option<FakeClient>,
        pub(crate) cache: MemoryCache,
        pub(crate) inputs: InputStore,
        pub(crate) builds: BuildStore,
        pub(crate) llm: Option<FakeLlm>,
        pub(crate) samples: SampleStore,
        pub(crate) reporter: RecordingReporter,
        pub(crate) confirm: ScriptedConfirm,
    }

    impl Harness {
        pub(crate) fn new(root: &Path) -> Self {
            Self {
                config: config_for(root),
                runner: FakeRunner::new(),
                client: None,
                cache: MemoryCache::new(),
                inputs: InputStore::new(root.join("state")),
                builds: BuildStore::new(root.join("state")),
                llm: None,
                samples: SampleStore::new(root.join("state")),
                reporter: RecordingReporter::new(),
                // Nobody to ask unless a test says otherwise, so an
                // unexpected prompt fails loudly instead of being approved.
                confirm: ScriptedConfirm::unattended(),
            }
        }

        pub(crate) fn with_client(mut self, client: FakeClient) -> Self {
            self.client = Some(client);
            self
        }

        pub(crate) fn with_llm(mut self, llm: FakeLlm) -> Self {
            self.llm = Some(llm);
            self
        }

        pub(crate) fn with_cache(mut self, cache: MemoryCache) -> Self {
            self.cache = cache;
            self
        }

        pub(crate) fn with_confirm(mut self, confirm: ScriptedConfirm) -> Self {
            self.confirm = confirm;
            self
        }

        pub(crate) fn app(&mut self) -> App<'_> {
            App {
                config: &self.config,
                runner: &self.runner,
                client: self.client.as_ref().map(|client| client as _),
                cache: &self.cache,
                inputs: &self.inputs,
                builds: &self.builds,
                llm: self.llm.as_ref().map(|llm| llm as _),
                samples: &self.samples,
                reporter: &mut self.reporter,
                confirm: &mut self.confirm,
            }
        }
    }

    fn config_for(root: &Path) -> Config {
        let env = Env {
            home: root.to_path_buf(),
            config_dir: root.join("config"),
            config_file: root.join("config").join("config.yaml"),
            state_dir: root.join("state"),
            cwd: root.to_path_buf(),
            session_cookie: None,
            llm_key: None,
        };

        // Assembled component by component, and quoted as a single-quoted YAML
        // scalar: a Windows path carries backslashes, which a double-quoted
        // scalar would read as escape sequences.
        let template = root
            .join("{{year}}")
            .join("day{{pad day}}")
            .join("{{language}}");

        let yaml = format!(
            "template_path: '{}'",
            template.to_string_lossy().replace('\'', "''")
        );

        let (config, _) = Config::from_yaml(&yaml, &env).expect("fixture config should load");
        config
    }
}

#[cfg(test)]
mod tests {
    use super::{testing::Harness, *};
    use crate::{
        cli::Mode,
        puzzle::{Day, Year},
        report::Event,
    };
    use std::fs;

    fn puzzle() -> Puzzle {
        Puzzle::new(
            Year::new(2024).expect("valid year"),
            Day::new(7).expect("valid day"),
        )
        .expect("2024 has a day 7")
    }

    /// A step asked for on the command line.
    fn asked(mode: Mode, plan: Plan) -> Step {
        Step {
            mode,
            after: None,
            plan,
        }
    }

    /// A step the configuration listed after `init`.
    fn listed(mode: Mode, plan: Plan) -> Step {
        Step {
            after: Some(Mode::Init),
            ..asked(mode, plan)
        }
    }

    #[test]
    fn path_prints_the_project_directory_to_stdout() {
        let root = tempfile::tempdir().expect("temp dir");
        let mut harness = Harness::new(root.path());
        let project = root.path().join("2024").join("day07").join("rust");

        harness
            .app()
            .execute(Plan::Path {
                project: project.clone(),
            })
            .expect("path should succeed");

        assert_eq!(
            harness.reporter.events,
            [Event::Data(project.to_string_lossy().into_owned())]
        );
    }

    #[test]
    fn url_prints_the_puzzle_link_to_stdout() {
        let root = tempfile::tempdir().expect("temp dir");
        let mut harness = Harness::new(root.path());

        harness
            .app()
            .execute(Plan::Url { puzzle: puzzle() })
            .expect("url should succeed");

        assert_eq!(
            harness.reporter.events,
            [Event::Data(
                "https://adventofcode.com/2024/day/7".to_owned()
            )]
        );
    }

    #[test]
    fn execute_all_carries_out_steps_in_order() {
        let root = tempfile::tempdir().expect("temp dir");
        let mut harness = Harness::new(root.path());
        let project = root.path().join("2024").join("day07").join("rust");

        harness
            .app()
            .execute_all(vec![
                asked(
                    Mode::Path,
                    Plan::Path {
                        project: project.clone(),
                    },
                ),
                asked(Mode::Url, Plan::Url { puzzle: puzzle() }),
            ])
            .expect("both steps should succeed");

        assert_eq!(
            harness.reporter.events,
            [
                Event::Data(project.to_string_lossy().into_owned()),
                Event::Data("https://adventofcode.com/2024/day/7".to_owned()),
            ]
        );
    }

    #[test]
    fn execute_all_stops_at_the_first_failure() {
        let root = tempfile::tempdir().expect("temp dir");
        let mut harness = Harness::new(root.path());
        let project = root.path().join("2024").join("day07").join("rust");

        let error = harness
            .app()
            .execute_all(vec![
                asked(
                    Mode::Code,
                    Plan::Code {
                        project: project.clone(),
                    },
                ),
                listed(Mode::Path, Plan::Path { project }),
            ])
            .expect_err("the project does not exist");

        assert!(matches!(error, Error::ProjectMissing { .. }), "{error:?}");
        assert!(
            harness.reporter.events.is_empty(),
            "the step after a failure must not run"
        );
    }

    #[test]
    fn a_listed_step_that_fails_is_a_warning_and_the_rest_still_run() {
        let root = tempfile::tempdir().expect("temp dir");
        let mut harness = Harness::new(root.path());
        let project = root.path().join("2024").join("day07").join("rust");

        harness
            .app()
            .execute_all(vec![
                asked(Mode::Url, Plan::Url { puzzle: puzzle() }),
                listed(
                    Mode::Code,
                    Plan::Code {
                        project: project.clone(),
                    },
                ),
                listed(
                    Mode::Path,
                    Plan::Path {
                        project: project.clone(),
                    },
                ),
            ])
            .expect("only what was asked for decides the outcome");

        let warnings = harness.reporter.warnings();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].starts_with("`code`, listed under `after.init`, failed: project does not"),
            "{warnings:?}"
        );
        assert_eq!(
            harness.reporter.events.last(),
            Some(&Event::Data(project.to_string_lossy().into_owned()))
        );
    }

    #[test]
    fn code_launches_the_configured_editor_without_waiting() {
        let root = tempfile::tempdir().expect("temp dir");
        let project = root.path().join("2024").join("day07").join("rust");
        fs::create_dir_all(&project).expect("create project");
        let mut harness = Harness::new(root.path());

        harness
            .app()
            .execute(Plan::Code {
                project: project.clone(),
            })
            .expect("code should succeed");

        let spawned = harness.runner.spawned();
        assert_eq!(spawned.len(), 1);
        assert_eq!(spawned[0].program(), "code");
        assert_eq!(spawned[0].arguments(), [project.as_os_str()]);
        assert!(
            harness.runner.executed().is_empty(),
            "the editor must not be waited on"
        );
    }

    #[test]
    fn code_refuses_to_open_a_project_that_does_not_exist() {
        let root = tempfile::tempdir().expect("temp dir");
        let mut harness = Harness::new(root.path());

        let error = harness
            .app()
            .execute(Plan::Code {
                project: root.path().join("2024").join("day07").join("rust"),
            })
            .expect_err("project does not exist");

        assert!(matches!(error, Error::ProjectMissing { .. }), "{error:?}");
    }
}
