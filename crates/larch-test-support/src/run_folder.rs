//! Folders of tests that are removed together after the run, not one by one.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process,
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

/// Set by `isolation/run-test.sh`: where each process makes its own folder.
const VARIABLE: &str = "LARCH_TEST_RUN_FOLDER";

/// A new, empty folder of a test, to use in place of `tempfile::TempDir`.
///
/// Each deleted file costs about as much as a new one, so nothing deletes this
/// folder when it is dropped. A later run removes it, once this process has ended
/// or was killed (`isolation/run-test.sh`). A test of deletion deletes its own.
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

/// The folder of this process: its pid and the time. The runner removes it when no
/// process has the pid. The time keeps a later process with the same pid from
/// getting the same folder, so what was found ended stays so.
fn of_process() -> &'static Path {
    static FOLDER: OnceLock<PathBuf> = OnceLock::new();
    FOLDER.get_or_init(|| {
        let given = env::var_os(VARIABLE).unwrap_or_else(|| {
            panic!("start the tests with Cargo: {VARIABLE} is unset (docs/rust-testing.md)")
        });
        let all = PathBuf::from(given);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        let folder = all.join(format!("{}-{now}", process::id()));
        create(&folder)
            .and_then(|()| check(&all, &folder))
            .unwrap_or_else(|error| panic!("{}: {error}", folder.display()));
        folder
    })
}

/// That only this user can change what is in `all`, where `mine` was just made.
fn check(all: &Path, mine: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;

        let (all, mine) = (all.symlink_metadata()?, mine.symlink_metadata()?);
        if !all.is_dir() || all.uid() != mine.uid() || all.mode() & 0o077 != 0 {
            return Err(io::Error::other(
                "the folder above must be a directory of yours alone, with mode 700",
            ));
        }
    }
    Ok(())
}

/// Like `tempfile`, for the user alone.
fn create(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}
