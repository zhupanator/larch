//! Folders of tests that are removed together after the run, not one by one.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process,
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};

/// Set by `isolation/run-test.sh`: where this process may make its folders.
const VARIABLE: &str = "LARCH_TEST_RUN_FOLDER";

/// A new, empty folder of a test, to use in place of `tempfile::TempDir`.
///
/// Each deleted file costs about as much as a new one, so nothing deletes this
/// folder when it is dropped. `isolation/run-test.sh` removes the folders of a run once the
/// run has ended, also when it was killed. A test of deletion deletes its own.
#[derive(Debug)]
pub struct RunFolder {
    path: PathBuf,
}

impl RunFolder {
    /// Make a folder that no other test has.
    ///
    /// # Panics
    /// When it can't be made, or when the runner didn't start this process.
    #[must_use]
    pub fn new() -> Self {
        let path = Self::unmade();
        create(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        Self { path }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The path of a folder that isn't there yet.
    pub(crate) fn unmade() -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        of_process().join(NEXT.fetch_add(1, Ordering::Relaxed).to_string())
    }

    pub(crate) const fn at(path: PathBuf) -> Self {
        Self { path }
    }
}

impl Default for RunFolder {
    fn default() -> Self {
        Self::new()
    }
}

impl AsRef<Path> for RunFolder {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

/// The folder of this process. A program that a test starts inherits the
/// variable, so each process has its own folder below that of the test.
fn of_process() -> &'static Path {
    static FOLDER: OnceLock<PathBuf> = OnceLock::new();
    FOLDER.get_or_init(|| {
        let given = env::var_os(VARIABLE).unwrap_or_else(|| {
            panic!("start the tests with Cargo: {VARIABLE} is unset (docs/rust-testing.md)")
        });
        let folder = PathBuf::from(given).join(process::id().to_string());
        // An ended process may have had the same pid.
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap_or_else(|error| panic!("{}: {error}", folder.display()));
        folder
    })
}

/// Like `tempfile`, for the user alone.
fn create(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}
