//! Loading and validating `config.yaml`.
//!
//! ```yaml
//! template_path: "~/projects/aoc/{{year}}/day{{pad day}}/{{language}}"
//! cookie: "<advent of code session cookie>"
//! editor: "code"
//! after:
//!   init: [open, code, samples]
//! samples:
//!   endpoint: "http://localhost:11434/v1"
//!   model: "qwen2.5-coder:14b"
//!   parameters: auto
//!   modified: keep
//!   attach_input: true
//! ```
//!
//! Only `template_path` is required. The template is parsed - and therefore
//! validated - at load time rather than on first use.
//!
//! The cookie may instead live in a [`COOKIE_FILE_NAME`] file in the
//! configuration directory, holding nothing but the cookie, so the
//! configuration itself carries no secret and can be committed alongside other
//! dotfiles. The key for the samples endpoint works the same way, through
//! [`LLM_KEY_FILE_NAME`] or `$AOC_LLM_KEY`, and never lives in the file.

use crate::{cli::Mode, env::Env, template::Template};
use serde::{Deserialize, de::IgnoredAny};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

/// The default editor launched by `aoc code`.
pub const DEFAULT_EDITOR: &str = "code";

/// The file read from [`Env::config_dir`] as a raw session cookie when the
/// configuration itself does not carry one.
pub const COOKIE_FILE_NAME: &str = "COOKIE";

/// The file read from [`Env::config_dir`] as the samples endpoint's API key
/// when the environment does not carry one.
pub const LLM_KEY_FILE_NAME: &str = "LLM_KEY";

/// Validated configuration.
#[derive(Clone)]
pub struct Config {
    /// The parsed project path template.
    pub template: Template,
    /// The Advent of Code session cookie, if one is available.
    pub cookie: Option<String>,
    /// The command launched by `aoc code`.
    pub editor: String,
    /// The directory the configuration was loaded from.
    pub config_dir: PathBuf,
    /// The modes to run, in order, once the mode they are listed under has
    /// succeeded.
    pub after: BTreeMap<Mode, Vec<Mode>>,
    /// How `aoc samples` reaches its LLM and what it keeps.
    pub samples: SamplesConfig,
}

/// How `aoc samples` treats a sample whose parameters differ from the real
/// input's, such as a smaller grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Parameters {
    /// Pass the parameters to the part's function, the sample's values in its
    /// test and the real ones from `main`.
    #[default]
    Auto,
    /// Write the sample as an ignored test, leaving its parameters to you.
    Skip,
}

/// What `aoc samples` does with a sample the LLM had to change, so that its
/// input or a parameter value does not appear in the puzzle text as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Modified {
    /// Write it, labelled as modified.
    #[default]
    Keep,
    /// Leave it out.
    Drop,
}

/// Settings for `aoc samples`.
#[derive(Clone, PartialEq, Eq)]
pub struct SamplesConfig {
    /// The base URL of an OpenAI-compatible API, such as
    /// `http://localhost:11434/v1`.
    pub endpoint: Option<String>,
    /// The model the endpoint should use.
    pub model: Option<String>,
    /// The endpoint's API key, if it needs one.
    pub key: Option<String>,
    /// How samples with parameters of their own are treated.
    pub parameters: Parameters,
    /// What happens to a sample that does not appear in the puzzle as it is.
    pub modified: Modified,
    /// Whether the opening lines of the real input are sent to the LLM, so it
    /// can see what an input has to look like.
    pub attach_input: bool,
}

impl Default for SamplesConfig {
    fn default() -> Self {
        Self {
            endpoint: None,
            model: None,
            key: None,
            parameters: Parameters::default(),
            modified: Modified::default(),
            attach_input: true,
        }
    }
}

/// Reports only whether a key is present, for the same reason [`Config`]
/// hides the cookie.
impl std::fmt::Debug for SamplesConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SamplesConfig")
            .field("endpoint", &self.endpoint)
            .field("model", &self.model)
            .field("has_key", &self.key.is_some())
            .field("parameters", &self.parameters)
            .field("modified", &self.modified)
            .field("attach_input", &self.attach_input)
            .finish()
    }
}

/// Reports only whether a cookie is present, so no `{:?}` of a [`Config`] -
/// or of anything holding one - can leak the session cookie into a log or a
/// panic message.
impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("template", &self.template)
            .field("has_cookie", &self.cookie.is_some())
            .field("editor", &self.editor)
            .field("config_dir", &self.config_dir)
            .field("after", &self.after)
            .field("samples", &self.samples)
            .finish()
    }
}

/// A non-fatal problem noticed while loading configuration.
pub type Warning = String;

#[derive(Debug, Deserialize)]
struct RawConfig {
    template_path: String,
    #[serde(default)]
    cookie: Option<String>,
    #[serde(default)]
    editor: Option<String>,
    #[serde(default)]
    after: Option<BTreeMap<Mode, Vec<Mode>>>,
    #[serde(default)]
    samples: Option<RawSamples>,
    // Only the keys are wanted, to warn about them; `IgnoredAny` skips each value.
    #[allow(clippy::zero_sized_map_values)]
    #[serde(flatten)]
    unknown: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Deserialize)]
struct RawSamples {
    #[serde(default)]
    endpoint: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    parameters: Option<Parameters>,
    #[serde(default)]
    modified: Option<Modified>,
    #[serde(default)]
    attach_input: Option<bool>,
    #[allow(clippy::zero_sized_map_values)]
    #[serde(flatten)]
    unknown: BTreeMap<String, IgnoredAny>,
}

impl Config {
    /// Loads and validates the configuration described by `env`.
    ///
    /// Returns the configuration together with any non-fatal warnings, such as
    /// unrecognised keys - a misspelled `cookies:` would otherwise silently
    /// disable submission.
    ///
    /// With no cookie in the environment or the file itself, the
    /// [`COOKIE_FILE_NAME`] file in [`Env::config_dir`] is read as one. A cookie
    /// file that exists but cannot be read is a warning rather than an error,
    /// so it cannot stop `aoc path`, `aoc code` or any other command that
    /// needs no cookie at all.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError`] if the file is missing, unreadable, not valid
    /// YAML, or contains a relative or otherwise invalid `template_path`.
    pub fn load(env: &Env) -> Result<(Self, Vec<Warning>), ConfigError> {
        let contents = read_config(&env.config_file)?;
        let (mut config, mut warnings) = Self::from_yaml(&contents, env)?;

        if config.cookie.is_none() {
            config.cookie = read_secret(
                &env.config_dir.join(COOKIE_FILE_NAME),
                "cookie file",
                &mut warnings,
            );
        }

        if config.samples.key.is_none() {
            config.samples.key = read_secret(
                &env.config_dir.join(LLM_KEY_FILE_NAME),
                "LLM key file",
                &mut warnings,
            );
        }

        Ok((config, warnings))
    }

    /// Parses configuration from a YAML document, resolving paths and the
    /// session cookie against `env`. Unlike [`Config::load`], this does not
    /// fall back to the cookie or LLM key files.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError`] if the document is not valid YAML, or the
    /// `template_path` is relative or not a valid template.
    pub fn from_yaml(contents: &str, env: &Env) -> Result<(Self, Vec<Warning>), ConfigError> {
        let raw: RawConfig =
            serde_saphyr::from_str(contents).map_err(|source| ConfigError::Parse {
                path: env.config_file.clone(),
                source: Box::new(source),
            })?;

        let mut warnings = Vec::new();
        let nested = raw
            .samples
            .iter()
            .flat_map(|samples| samples.unknown.keys().map(|key| format!("samples.{key}")));
        for key in raw.unknown.keys().cloned().chain(nested) {
            warnings.push(format!(
                "ignoring unknown key `{key}` in {}",
                env.config_file.display()
            ));
        }

        let template_path = expand_home(&raw.template_path, &env.home);
        // Everything a solution does happens with the project as the working
        // directory, so a relative template would be resolved against the
        // project it just named - and would never match the working directory
        // it is supposed to recover a puzzle from either.
        if !Path::new(&template_path).is_absolute() {
            return Err(ConfigError::RelativeTemplate {
                path: env.config_file.clone(),
                template: raw.template_path,
            });
        }

        let template = Template::parse(&template_path).map_err(|source| ConfigError::Template {
            path: env.config_file.clone(),
            source,
        })?;

        let cookie = trimmed(env.session_cookie.clone().or(raw.cookie));

        Ok((
            Self {
                template,
                cookie,
                editor: trimmed(raw.editor).unwrap_or_else(|| DEFAULT_EDITOR.to_owned()),
                config_dir: env.config_dir.clone(),
                after: raw.after.unwrap_or_default(),
                samples: samples_config(raw.samples, env),
            },
            warnings,
        ))
    }
}

fn read_config(path: &Path) -> Result<String, ConfigError> {
    match fs::read_to_string(path) {
        Ok(contents) => Ok(contents),
        Err(source) if source.kind() == io::ErrorKind::NotFound => Err(ConfigError::NotFound {
            path: path.to_path_buf(),
        }),
        Err(source) => Err(ConfigError::Read {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn samples_config(raw: Option<RawSamples>, env: &Env) -> SamplesConfig {
    let defaults = SamplesConfig::default();
    let key = trimmed(env.llm_key.clone());

    let Some(raw) = raw else {
        return SamplesConfig { key, ..defaults };
    };

    SamplesConfig {
        // The endpoint is a base URL that paths are appended to, so a trailing
        // slash would double up.
        endpoint: trimmed(raw.endpoint).map(|endpoint| endpoint.trim_end_matches('/').to_owned()),
        model: trimmed(raw.model),
        key,
        parameters: raw.parameters.unwrap_or(defaults.parameters),
        modified: raw.modified.unwrap_or(defaults.modified),
        attach_input: raw.attach_input.unwrap_or(defaults.attach_input),
    }
}

fn read_secret(path: &Path, what: &str, warnings: &mut Vec<Warning>) -> Option<String> {
    match fs::read_to_string(path) {
        Ok(contents) => trimmed(Some(contents)),
        Err(source) if source.kind() == io::ErrorKind::NotFound => None,
        Err(source) => {
            warnings.push(format!(
                "ignoring unreadable {what} {}: {source}",
                path.display()
            ));
            None
        }
    }
}

/// Trims a configured value, treating a blank one as absent. Applied to every
/// source a cookie can come from, so they cannot drift apart.
fn trimmed(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn expand_home(path: &str, home: &Path) -> String {
    let expanded = match path {
        "~" => home.to_path_buf(),
        _ => match path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
            Some(rest) => home.join(rest),
            None => return path.to_owned(),
        },
    };

    expanded.to_string_lossy().into_owned()
}

/// Errors produced while loading configuration.
///
/// Non-exhaustive: a future release may add a variant without that being a
/// breaking change, so match with a catch-all arm.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ConfigError {
    /// No configuration file exists.
    #[error(
        "no config file at {path}\n\n\
         create it with at least a project path template, for example:\n  \
         template_path: \"~/projects/aoc/{{{{year}}}}/day{{{{pad day}}}}/{{{{language}}}}\""
    )]
    NotFound {
        /// Where the file was expected.
        path: PathBuf,
    },
    /// The configuration file could not be read.
    #[error("failed to read config file {path}")]
    Read {
        /// The file that could not be read.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// The configuration file is not valid YAML, or is missing a required key.
    #[error("failed to parse config file {path}")]
    Parse {
        /// The offending file.
        path: PathBuf,
        /// The underlying deserialisation error, boxed because it is large
        /// enough to bloat every `Result` carrying a [`ConfigError`].
        #[source]
        source: Box<serde_saphyr::Error>,
    },
    /// The `template_path` does not start at the root of the filesystem.
    #[error(
        "`template_path` in {path} is relative: `{template}`\n\n\
         it must be absolute - a leading `~/` is expanded to your home \
         directory - because a solution runs with its project as the working \
         directory, and a relative template would be read against whichever \
         directory that happens to be"
    )]
    RelativeTemplate {
        /// The offending file.
        path: PathBuf,
        /// The template as it was written, before `~` was expanded.
        template: String,
    },
    /// The `template_path` is not a valid template.
    #[error("invalid `template_path` in {path}")]
    Template {
        /// The offending file.
        path: PathBuf,
        /// The underlying template error.
        #[source]
        source: crate::template::TemplateError,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        env::CONFIG_FILE_NAME, language::Language, puzzle::Day, puzzle::Year, template::Params,
    };
    use clap::ValueEnum as _;

    /// The drive the paths in these tests sit on. A path that merely starts
    /// with a separator is drive-relative on Windows, and a template that is
    /// not absolute is refused.
    const DRIVE: &str = if cfg!(windows) { "C:" } else { "" };

    /// A path below `DRIVE`, spelled the way these tests spell one.
    fn rooted(path: &str) -> PathBuf {
        PathBuf::from(format!("{DRIVE}{path}"))
    }

    /// A configuration document naming `template` below `DRIVE`, with `rest`
    /// following it as further keys.
    fn document(template: &str, rest: &str) -> String {
        format!("template_path: \"{DRIVE}{template}\"\n{rest}")
    }

    fn env() -> Env {
        Env {
            home: rooted("/home/tester"),
            config_dir: rooted("/home/tester/.config/aoc"),
            config_file: rooted("/home/tester/.config/aoc/config.yaml"),
            state_dir: rooted("/home/tester/.local/state/aoc"),
            cwd: rooted("/home/tester"),
            session_cookie: None,
            llm_key: None,
        }
    }

    fn load(yaml: &str) -> Result<(Config, Vec<Warning>), ConfigError> {
        Config::from_yaml(yaml, &env())
    }

    /// Writes `config.yaml`, and a cookie file when one is given, into a
    /// throwaway configuration directory, and points an [`Env`] at it. The
    /// directory is handed back so it outlives the load.
    fn fixture(yaml: &str, cookie_file: Option<&str>) -> (tempfile::TempDir, Env) {
        let dir = tempfile::tempdir().expect("temp dir");
        fs::write(dir.path().join(CONFIG_FILE_NAME), yaml).expect("write config");
        if let Some(cookie) = cookie_file {
            fs::write(dir.path().join(COOKIE_FILE_NAME), cookie).expect("write cookie file");
        }

        let mut env = env();
        env.config_dir = dir.path().to_path_buf();
        env.config_file = dir.path().join(CONFIG_FILE_NAME);

        (dir, env)
    }

    /// Loads a configuration written to a throwaway directory by [`fixture`].
    fn load_from_disk(
        yaml: &str,
        cookie_file: Option<&str>,
    ) -> Result<(Config, Vec<Warning>), ConfigError> {
        let (_dir, env) = fixture(yaml, cookie_file);

        Config::load(&env)
    }

    fn project_path(config: &Config) -> PathBuf {
        config.template.render(Params {
            year: Year::new(2024).expect("valid year"),
            day: Day::new(7).expect("valid day"),
            language: Language::Rust,
        })
    }

    #[test]
    fn loads_a_minimal_config() {
        let (config, warnings) = load(&document("/aoc/{{year}}/day{{pad day}}/{{language}}", ""))
            .expect("config should load");

        assert_eq!(warnings, Vec::<String>::new());
        assert_eq!(config.cookie, None);
        assert_eq!(config.editor, DEFAULT_EDITOR);
        assert_eq!(project_path(&config), rooted("/aoc/2024/day07/rust"));
    }

    #[test]
    fn expands_a_leading_tilde() {
        let (config, _) = load("template_path: \"~/aoc/{{year}}/day{{pad day}}/{{language}}\"")
            .expect("config should load");

        assert_eq!(
            project_path(&config),
            rooted("/home/tester/aoc/2024/day07/rust")
        );
    }

    #[test]
    fn refuses_a_relative_template() {
        // A solution runs with its project as the working directory, so a
        // relative template is read against the very path it just named.
        for source in [
            "aoc/{{year}}/day{{pad day}}/{{language}}",
            "./aoc/{{year}}/day{{pad day}}",
            "../aoc/{{year}}/day{{pad day}}",
        ] {
            let error = load(&format!("template_path: \"{source}\""))
                .expect_err("a relative template cannot be resolved");

            assert!(
                matches!(&error, ConfigError::RelativeTemplate { template, .. } if template == source),
                "{source}: {error:?}"
            );
            assert!(error.to_string().contains("absolute"), "{error}");
        }
    }

    #[test]
    fn a_relative_template_is_refused_before_its_placeholders_are_read() {
        // The path being unusable is the more actionable of the two problems.
        let error = load("template_path: \"aoc/{{year}}\"").expect_err("relative, and dayless");

        assert!(
            matches!(error, ConfigError::RelativeTemplate { .. }),
            "{error:?}"
        );
    }

    #[test]
    fn leaves_a_tilde_elsewhere_alone() {
        let (config, _) =
            load(&document("/aoc/~backup/{{year}}/day{{day}}", "")).expect("config should load");

        assert_eq!(project_path(&config), rooted("/aoc/~backup/2024/day7"));
    }

    #[test]
    fn reads_the_cookie_and_editor() {
        let (config, _) = load(&document(
            "/aoc/{{year}}/day{{day}}",
            "cookie: \"  abc123  \"\neditor: nvim\n",
        ))
        .expect("config should load");

        assert_eq!(config.cookie.as_deref(), Some("abc123"));
        assert_eq!(config.editor, "nvim");
    }

    #[test]
    fn an_empty_cookie_is_no_cookie() {
        let (config, _) = load(&document("/aoc/{{year}}/day{{day}}", "cookie: \"\"\n"))
            .expect("config should load");

        assert_eq!(config.cookie, None);
    }

    #[test]
    fn debug_output_redacts_the_cookie() {
        let (config, _) = load(&document(
            "/aoc/{{year}}/day{{day}}",
            "cookie: super-secret\n",
        ))
        .expect("config should load");

        let debug = format!("{config:?}");

        assert!(!debug.contains("super-secret"), "{debug}");
        assert!(debug.contains("has_cookie: true"), "{debug}");
    }

    #[test]
    fn the_environment_cookie_wins() {
        let mut env = env();
        env.session_cookie = Some("from-env".to_owned());

        let (config, _) = Config::from_yaml(
            &document("/aoc/{{year}}/day{{day}}", "cookie: from-file\n"),
            &env,
        )
        .expect("config should load");

        assert_eq!(config.cookie.as_deref(), Some("from-env"));
    }

    #[test]
    fn the_cookie_file_stands_in_for_a_missing_cookie_key() {
        let (config, _) = load_from_disk(
            &document("/aoc/{{year}}/day{{day}}", ""),
            Some("from-file\n"),
        )
        .expect("config should load");

        assert_eq!(config.cookie.as_deref(), Some("from-file"));
    }

    #[test]
    fn the_configured_cookie_wins_over_the_cookie_file() {
        let (config, _) = load_from_disk(
            &document("/aoc/{{year}}/day{{day}}", "cookie: from-config\n"),
            Some("from-file"),
        )
        .expect("config should load");

        assert_eq!(config.cookie.as_deref(), Some("from-config"));
    }

    #[test]
    fn the_environment_cookie_wins_over_the_cookie_file() {
        let (_dir, mut env) = fixture(&document("/aoc/{{year}}/day{{day}}", ""), Some("from-file"));
        env.session_cookie = Some("from-env".to_owned());

        let (config, _) = Config::load(&env).expect("config should load");

        assert_eq!(config.cookie.as_deref(), Some("from-env"));
    }

    #[test]
    fn a_blank_cookie_file_is_no_cookie() {
        let (config, _) = load_from_disk(&document("/aoc/{{year}}/day{{day}}", ""), Some("  \n"))
            .expect("config should load");

        assert_eq!(config.cookie, None);
    }

    #[test]
    fn no_cookie_file_is_no_cookie() {
        let (config, _) = load_from_disk(&document("/aoc/{{year}}/day{{day}}", ""), None)
            .expect("config should load");

        assert_eq!(config.cookie, None);
    }

    #[test]
    fn an_unreadable_cookie_file_warns_instead_of_stopping_every_command() {
        let (dir, env) = fixture(&document("/aoc/{{year}}/day{{day}}", ""), None);
        fs::create_dir(dir.path().join(COOKIE_FILE_NAME)).expect("create cookie directory");

        let (config, warnings) = Config::load(&env).expect("an unreadable cookie is not fatal");

        assert_eq!(config.cookie, None);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains(COOKIE_FILE_NAME), "{warnings:?}");
    }

    #[test]
    fn unknown_keys_produce_a_warning_instead_of_silence() {
        let (config, warnings) = load(&document("/aoc/{{year}}/day{{day}}", "cookies: oops\n"))
            .expect("config should load");

        assert_eq!(config.cookie, None);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("cookies"), "{warnings:?}");
    }

    #[test]
    fn nothing_runs_after_a_mode_by_default() {
        for rest in ["", "after:\n"] {
            let (config, warnings) =
                load(&document("/aoc/{{year}}/day{{day}}", rest)).expect("config should load");

            assert!(config.after.is_empty(), "{rest:?}: {:?}", config.after);
            assert!(warnings.is_empty(), "{warnings:?}");
        }
    }

    #[test]
    fn modes_listed_after_another_keep_their_order() {
        let (config, warnings) = load(&document(
            "/aoc/{{year}}/day{{day}}",
            "after:\n  init: [open, code, samples]\n  run:\n    - samples\n",
        ))
        .expect("config should load");

        assert_eq!(
            config.after,
            BTreeMap::from([
                (Mode::Init, vec![Mode::Open, Mode::Code, Mode::Samples]),
                (Mode::Run, vec![Mode::Samples]),
            ])
        );
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn every_mode_goes_by_its_command_line_name_under_after() {
        for &mode in Mode::value_variants() {
            let (config, _) = load(&document(
                "/aoc/{{year}}/day{{day}}",
                &format!("after:\n  {mode}: [{mode}]\n"),
            ))
            .expect("config should load");

            assert_eq!(config.after, BTreeMap::from([(mode, vec![mode])]));
        }
    }

    #[test]
    fn an_unknown_mode_under_after_is_an_error_naming_it() {
        for rest in ["after:\n  innit: [open]\n", "after:\n  init: [innit]\n"] {
            let error = load(&document("/aoc/{{year}}/day{{day}}", rest))
                .expect_err("there is no such mode");

            let ConfigError::Parse { source, .. } = &error else {
                panic!("got {error:?}");
            };
            assert!(source.to_string().contains("innit"), "{source}");
        }
    }

    #[test]
    fn samples_are_off_and_send_the_input_excerpt_by_default() {
        let (config, warnings) =
            load(&document("/aoc/{{year}}/day{{day}}", "")).expect("config should load");

        assert_eq!(config.samples, SamplesConfig::default());
        assert_eq!(config.samples.endpoint, None);
        assert_eq!(config.samples.parameters, Parameters::Auto);
        assert_eq!(config.samples.modified, Modified::Keep);
        assert!(config.samples.attach_input);
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn reads_every_samples_setting() {
        let (config, warnings) = load(&document(
            "/aoc/{{year}}/day{{day}}",
            "samples:\n  endpoint: \"http://localhost:11434/v1/\"\n  model: small\n  \
             parameters: skip\n  modified: drop\n  attach_input: false\n",
        ))
        .expect("config should load");

        assert_eq!(
            config.samples,
            SamplesConfig {
                endpoint: Some("http://localhost:11434/v1".to_owned()),
                model: Some("small".to_owned()),
                key: None,
                parameters: Parameters::Skip,
                modified: Modified::Drop,
                attach_input: false,
            }
        );
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn an_unknown_samples_key_produces_a_warning() {
        let (_, warnings) = load(&document(
            "/aoc/{{year}}/day{{day}}",
            "samples:\n  send_input: false\n",
        ))
        .expect("config should load");

        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("`samples.send_input`"), "{warnings:?}");
    }

    #[test]
    fn the_llm_key_comes_from_the_environment_before_the_key_file() {
        let (dir, mut env) = fixture(&document("/aoc/{{year}}/day{{day}}", ""), None);
        fs::write(dir.path().join(LLM_KEY_FILE_NAME), "from-file\n").expect("write key file");

        let (from_file, _) = Config::load(&env).expect("config should load");
        env.llm_key = Some("from-env".to_owned());
        let (from_env, _) = Config::load(&env).expect("config should load");

        assert_eq!(from_file.samples.key.as_deref(), Some("from-file"));
        assert_eq!(from_env.samples.key.as_deref(), Some("from-env"));
    }

    #[test]
    fn debug_output_redacts_the_llm_key() {
        let mut env = env();
        env.llm_key = Some("sk-secret".to_owned());
        let (config, _) = Config::from_yaml(&document("/aoc/{{year}}/day{{day}}", ""), &env)
            .expect("config should load");

        let debug = format!("{config:?} {env:?}");

        assert!(!debug.contains("sk-secret"), "{debug}");
        assert!(debug.contains("has_key: true"), "{debug}");
        assert!(debug.contains("has_llm_key: true"), "{debug}");
    }

    #[test]
    fn a_missing_template_path_is_an_error() {
        let error = load("cookie: abc123").expect_err("template_path is required");

        assert!(matches!(error, ConfigError::Parse { .. }), "got {error:?}");
    }

    #[test]
    fn an_invalid_template_names_the_config_file() {
        let error = load(&document("/aoc/{{year}}", "")).expect_err("day is missing");

        assert!(
            matches!(error, ConfigError::Template { .. }),
            "got {error:?}"
        );
        assert!(error.to_string().contains("config.yaml"), "{error}");
    }

    #[test]
    fn malformed_yaml_is_an_error() {
        let error = load("template_path: [unclosed").expect_err("yaml is malformed");

        assert!(matches!(error, ConfigError::Parse { .. }), "got {error:?}");
    }

    #[test]
    fn a_missing_file_explains_how_to_create_one() {
        let error = read_config(Path::new("/nonexistent/aoc/config.yaml"))
            .expect_err("file should not exist");

        assert!(
            matches!(error, ConfigError::NotFound { .. }),
            "got {error:?}"
        );
        assert!(error.to_string().contains("template_path"), "{error}");
    }
}
