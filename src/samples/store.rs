//! Keeping a puzzle's samples, and the page they were read from.
//!
//! The page is kept so re-reading it - with a better model, or after changing
//! a setting - costs no request to the site, and so a rerun can tell from it
//! whether part two might have unlocked since. The samples are kept as JSON,
//! the record of what was extracted, and every distinct input is also written
//! as a file of its own under a directory each day's `samples` link points
//! at, where a generated test reads it. Both live in the state directory
//! rather than beside the solution because they are puzzle text, which does
//! not belong in a solution's repository.

use super::{SampleSet, SamplesError};
use crate::{
    error::{Error, IoResultExt as _},
    puzzle::Puzzle,
    store,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// The file a copy made in place of a link carries, so that a later run can
/// tell its own copy from a directory the user made.
const COPY_MARKER: &str = ".aoc-samples";

/// Pages and samples, one of each per puzzle under the state directory.
#[derive(Debug, Clone)]
pub struct SampleStore {
    pages: PathBuf,
    samples: PathBuf,
}

impl SampleStore {
    /// Creates a store rooted at the given state directory.
    #[must_use]
    pub fn new(state_dir: impl Into<PathBuf>) -> Self {
        let state_dir = state_dir.into();

        Self {
            pages: state_dir.join("pages"),
            samples: state_dir.join("samples"),
        }
    }

    /// Where a puzzle's page is kept.
    #[must_use]
    pub fn page_path(&self, puzzle: Puzzle) -> PathBuf {
        self.pages.join(format!("{}.html", puzzle.slug()))
    }

    /// The page kept for a puzzle, if there is one.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Io`] if the page exists and cannot be read.
    pub fn page(&self, puzzle: Puzzle) -> Result<Option<String>, Error> {
        let path = self.page_path(puzzle);
        match fs::read_to_string(&path) {
            Ok(page) => Ok(Some(page)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).io_context("read stored puzzle page", &path),
        }
    }

    /// Keeps a freshly downloaded page.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Io`] if the state directory cannot be written to.
    pub fn store_page(&self, puzzle: Puzzle, page: &str) -> Result<(), Error> {
        fs::create_dir_all(&self.pages).io_context("create page directory", &self.pages)?;

        let path = self.page_path(puzzle);
        fs::write(&path, page).io_context("store puzzle page", &path)
    }

    /// Where a puzzle's samples are recorded.
    #[must_use]
    pub fn set_path(&self, puzzle: Puzzle) -> PathBuf {
        self.samples.join(format!("{}.json", puzzle.slug()))
    }

    /// The directory a puzzle's sample inputs are written to.
    #[must_use]
    pub fn inputs_dir(&self, puzzle: Puzzle) -> PathBuf {
        self.samples.join(puzzle.slug())
    }

    /// A puzzle's samples, or an empty set if none were ever extracted.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Io`] if the record exists and cannot be read, or
    /// [`SamplesError::Corrupt`] if it is not one this tool wrote.
    pub fn load(&self, puzzle: Puzzle) -> Result<SampleSet, Error> {
        let path = self.set_path(puzzle);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(SampleSet::default());
            }
            Err(error) => return Err(error).io_context("read stored samples", &path),
        };

        serde_json::from_str(&text).map_err(|error| {
            SamplesError::Corrupt {
                path,
                reason: error.to_string(),
            }
            .into()
        })
    }

    /// Records a puzzle's samples and writes each distinct input to its own
    /// file, `1.txt` onwards, replacing whatever was written before.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Io`] if the state directory cannot be written to.
    pub fn save(&self, puzzle: Puzzle, set: &SampleSet) -> Result<(), Error> {
        fs::create_dir_all(&self.samples).io_context("create samples directory", &self.samples)?;

        let path = self.set_path(puzzle);
        let json = serde_json::to_string_pretty(set).map_err(|error| SamplesError::Corrupt {
            path: path.clone(),
            reason: error.to_string(),
        })?;
        fs::write(&path, json).io_context("store samples", &path)?;

        let dir = self.inputs_dir(puzzle);
        store::remove_tree(&dir, "replace sample inputs")?;
        fs::create_dir_all(&dir).io_context("create sample input directory", &dir)?;

        for (index, input) in set.inputs().into_iter().enumerate() {
            let file = dir.join(format!("{}.txt", index + 1));
            fs::write(&file, input).io_context("write sample input", &file)?;
        }

        Ok(())
    }

    /// Points `at` to the directory a puzzle's sample inputs are written to.
    ///
    /// Whatever sits at `at` already is an earlier link, or the copy that
    /// stood in for one, so it is replaced.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Io`] if the link cannot be created and the inputs
    /// cannot be copied into its place either.
    pub fn link(&self, puzzle: Puzzle, at: &Path) -> Result<(), Error> {
        let target = self.inputs_dir(puzzle);

        match fs::symlink_metadata(at) {
            // A link to a directory is a file to unix and a directory to
            // Windows, so whichever removal applies is the one that works.
            Ok(meta) if meta.file_type().is_symlink() => fs::remove_file(at)
                .or_else(|_| fs::remove_dir(at))
                .io_context("replace stale samples link", at)?,
            Ok(_) if Self::may_link(at) => {
                fs::remove_dir_all(at).io_context("replace copied sample inputs", at)?;
            }
            Ok(_) => {
                return Err(SamplesError::Occupied {
                    path: at.to_owned(),
                }
                .into());
            }
            Err(_) => {}
        }

        // As with inputs, a copy stands in where linking is refused.
        if symlink_dir(&target, at).is_err() {
            fs::create_dir_all(at).io_context("copy sample inputs", at)?;
            let marker = at.join(COPY_MARKER);
            fs::write(&marker, "").io_context("mark copied sample inputs", &marker)?;
            for entry in fs::read_dir(&target).io_context("read sample inputs", &target)? {
                let entry = entry.io_context("read sample inputs", &target)?;
                let copy = at.join(entry.file_name());
                fs::copy(entry.path(), &copy)
                    .map(drop)
                    .io_context("copy sample input", &copy)?;
            }
        }

        Ok(())
    }

    /// Whether [`link`](Self::link) may put the samples at `at`: nothing is
    /// there yet, or only a link or copy it made itself.
    #[must_use]
    pub fn may_link(at: &Path) -> bool {
        fs::symlink_metadata(at).map_or(true, |meta| {
            meta.file_type().is_symlink() || (meta.is_dir() && at.join(COPY_MARKER).is_file())
        })
    }

    /// How many puzzles have a page stored.
    #[must_use]
    pub fn count(&self) -> usize {
        fs::read_dir(&self.pages).map_or(0, |entries| entries.flatten().count())
    }

    /// Removes every stored page and sample.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Io`] if either directory exists and cannot be removed.
    pub fn clear(&self) -> Result<(), Error> {
        store::remove_tree(&self.pages, "remove stored puzzle pages")?;
        store::remove_tree(&self.samples, "remove stored samples")
    }
}

#[cfg(unix)]
fn symlink_dir(target: &Path, at: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, at)
}

#[cfg(windows)]
fn symlink_dir(target: &Path, at: &Path) -> io::Result<()> {
    std::os::windows::fs::symlink_dir(target, at)
}

#[cfg(not(any(unix, windows)))]
fn symlink_dir(_target: &Path, _at: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "symbolic links are not supported on this platform",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        puzzle::{Day, Part, Year},
        samples::Sample,
    };

    fn puzzle() -> Puzzle {
        Puzzle::new(
            Year::new(2024).expect("valid year"),
            Day::new(1).expect("valid day"),
        )
        .expect("2024 has a day 1")
    }

    fn sample(part: Part, input: &str, expected: &str) -> Sample {
        Sample {
            part,
            input: input.to_owned(),
            expected: expected.to_owned(),
            params: Vec::new(),
            note: None,
            modified: false,
            ignored: None,
        }
    }

    #[test]
    fn a_puzzle_without_samples_has_an_empty_set() {
        let state = tempfile::tempdir().expect("temp dir");
        let store = SampleStore::new(state.path());

        assert_eq!(store.load(puzzle()).expect("load"), SampleSet::default());
        assert_eq!(store.page(puzzle()).expect("read"), None);
    }

    #[test]
    fn a_saved_set_loads_back_as_it_was() {
        let state = tempfile::tempdir().expect("temp dir");
        let store = SampleStore::new(state.path());
        let mut set = SampleSet::default();
        set.replace(Part::One, vec![sample(Part::One, "3   4\n4   3", "11")]);

        store.save(puzzle(), &set).expect("save");

        assert_eq!(store.load(puzzle()).expect("load"), set);
    }

    #[test]
    fn each_distinct_input_is_written_once() {
        let state = tempfile::tempdir().expect("temp dir");
        let store = SampleStore::new(state.path());
        let mut set = SampleSet::default();
        set.replace(Part::One, vec![sample(Part::One, "3   4", "11")]);
        set.replace(
            Part::Two,
            vec![
                sample(Part::Two, "3   4", "31"),
                sample(Part::Two, "    [D]    ", "MCD"),
            ],
        );

        store.save(puzzle(), &set).expect("save");

        let dir = store.inputs_dir(puzzle());
        assert_eq!(
            fs::read_to_string(dir.join("1.txt")).expect("first"),
            "3   4"
        );
        assert_eq!(
            fs::read_to_string(dir.join("2.txt")).expect("second"),
            "    [D]    "
        );
        assert!(!dir.join("3.txt").exists());
    }

    #[test]
    fn saving_again_leaves_no_input_from_before() {
        let state = tempfile::tempdir().expect("temp dir");
        let store = SampleStore::new(state.path());
        let mut set = SampleSet::default();
        set.replace(
            Part::One,
            vec![sample(Part::One, "a", "1"), sample(Part::One, "b", "2")],
        );
        store.save(puzzle(), &set).expect("save");

        set.replace(Part::One, vec![sample(Part::One, "a", "1")]);
        store.save(puzzle(), &set).expect("save again");

        assert!(!store.inputs_dir(puzzle()).join("2.txt").exists());
    }

    #[test]
    fn a_record_this_tool_did_not_write_is_reported_rather_than_guessed_at() {
        let state = tempfile::tempdir().expect("temp dir");
        let store = SampleStore::new(state.path());
        fs::create_dir_all(state.path().join("samples")).expect("create dir");
        fs::write(store.set_path(puzzle()), "not json").expect("write");

        let error = store.load(puzzle()).expect_err("the record is not json");

        assert!(
            matches!(error, Error::Samples(SamplesError::Corrupt { .. })),
            "{error}"
        );
    }

    #[test]
    fn the_link_shows_the_inputs_and_follows_later_saves() {
        let state = tempfile::tempdir().expect("temp dir");
        let day = tempfile::tempdir().expect("day dir");
        let store = SampleStore::new(state.path());
        let mut set = SampleSet::default();
        set.replace(Part::One, vec![sample(Part::One, "first", "1")]);
        store.save(puzzle(), &set).expect("save");
        let at = day.path().join("samples");

        store.link(puzzle(), &at).expect("link");
        store
            .link(puzzle(), &at)
            .expect("linking again replaces the link");

        assert_eq!(
            fs::read_to_string(at.join("1.txt")).expect("input"),
            "first"
        );
    }

    #[test]
    fn a_samples_directory_of_the_users_own_is_never_replaced() {
        let state = tempfile::tempdir().expect("temp dir");
        let day = tempfile::tempdir().expect("day dir");
        let store = SampleStore::new(state.path());
        store.save(puzzle(), &SampleSet::default()).expect("save");
        let at = day.path().join("samples");
        fs::create_dir_all(&at).expect("create dir");
        fs::write(at.join("mine.txt"), "mine").expect("write");

        let error = store.link(puzzle(), &at).expect_err("not ours");

        assert!(
            matches!(error, Error::Samples(SamplesError::Occupied { .. })),
            "{error}"
        );
        assert_eq!(
            fs::read_to_string(at.join("mine.txt")).expect("kept"),
            "mine"
        );
    }

    #[test]
    fn only_a_copy_this_store_made_may_be_replaced() {
        let day = tempfile::tempdir().expect("day dir");
        let at = day.path().join("samples");
        assert!(SampleStore::may_link(&at));

        fs::create_dir_all(&at).expect("create dir");
        assert!(!SampleStore::may_link(&at));

        fs::write(at.join(COPY_MARKER), "").expect("mark");
        assert!(SampleStore::may_link(&at));
    }

    #[test]
    fn a_page_is_kept_until_the_store_is_cleared() {
        let state = tempfile::tempdir().expect("temp dir");
        let store = SampleStore::new(state.path());

        store
            .store_page(puzzle(), "<article></article>")
            .expect("store");
        assert_eq!(
            store.page(puzzle()).expect("read").as_deref(),
            Some("<article></article>")
        );
        assert_eq!(store.count(), 1);

        store.clear().expect("clear");
        assert_eq!(store.page(puzzle()).expect("read"), None);
        assert_eq!(store.count(), 0);
    }
}
