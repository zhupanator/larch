//! The one lock for changes of a run log.
//!
//! A log is read, changed and written back, so its writers take turns. The turn
//! is an advisory system lock on `<log>.lock`, which the system releases when
//! its holder ends, also when it is killed (#9945).
//!
//! The holder removes the file before it unlocks, since a log's directory is
//! published. A writer that waited for a removed file therefore opens the path
//! again: only the lock of the file that is at the path counts.

use crate::HeldFile;
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

#[cfg(unix)]
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};

const ATTEMPTS: usize = 100;
const PAUSE: Duration = Duration::from_millis(50);

/// The turn to change one run log. It ends when this is dropped.
#[derive(Debug)]
pub struct RunLogLock {
    path: PathBuf,
    _held: HeldFile,
}

impl RunLogLock {
    /// Where the lock of `log` is.
    #[must_use]
    pub fn path_for(log: &Path) -> PathBuf {
        let mut name = log.file_name().unwrap_or_default().to_owned();
        name.push(".lock");
        log.with_file_name(name)
    }

    /// Wait for the turn to change `log`, about five seconds at most.
    ///
    /// The caller has checked that no symlink leads to `log`.
    ///
    /// # Errors
    /// Another writer kept the lock, or the lock file can't be opened or locked.
    pub fn acquire(log: &Path) -> Result<Self, String> {
        Self::acquire_within(log, ATTEMPTS)
    }

    fn acquire_within(log: &Path, attempts: usize) -> Result<Self, String> {
        let path = Self::path_for(log);
        let failed = |error: io::Error| format!("{}: {error}", path.display());
        for attempt in 0..attempts {
            if attempt > 0 {
                thread::sleep(PAUSE);
            }
            match HeldFile::try_lock(open(&path).map_err(failed)?) {
                Ok(held) if is_at(&held, &path).map_err(failed)? => {
                    return Ok(Self { path, _held: held });
                }
                Ok(_) | Err((_, TryLockError::WouldBlock)) => {}
                Err((_, TryLockError::Error(error))) => return Err(failed(error)),
            }
        }
        Err(format!("could not acquire lock: {}", path.display()))
    }
}

impl Drop for RunLogLock {
    fn drop(&mut self) {
        // A file that stays is harmless: the next writer locks it.
        let _ = fs::remove_file(&self.path);
    }
}

fn open(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    options.mode(0o600).custom_flags(nix::libc::O_NOFOLLOW);
    options.open(path)
}

/// Whether `file` is still the one at `path`.
#[cfg(unix)]
fn is_at(file: &File, path: &Path) -> io::Result<bool> {
    let opened = file.metadata()?;
    match fs::symlink_metadata(path) {
        Ok(there) => Ok((there.dev(), there.ino()) == (opened.dev(), opened.ino())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// An open file can't be removed here, so the path still names it.
#[cfg(not(unix))]
fn is_at(_file: &File, _path: &Path) -> io::Result<bool> {
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::{RunLogLock, is_at, open};
    use crate::HeldFile;
    use std::fs;

    #[test]
    fn one_writer_at_a_time_and_nothing_stays_behind() {
        let root = tempfile::tempdir().expect("root");
        let log = root.path().join("issues.md");
        let held = RunLogLock::acquire(&log).expect("free lock");
        let refused = RunLogLock::acquire_within(&log, 2).expect_err("held lock");
        assert!(refused.starts_with("could not acquire lock: "), "{refused}");
        drop(held);
        assert_eq!(fs::read_dir(root.path()).expect("entries").count(), 0);
        drop(RunLogLock::acquire(&log).expect("free again"));
    }

    /// What a killed writer leaves: the file of the lock, or the directory that
    /// an older larch made. Neither holds anything.
    #[test]
    fn what_a_killed_writer_left_holds_no_lock() {
        let root = tempfile::tempdir().expect("root");
        let log = root.path().join("issues.md");
        fs::write(RunLogLock::path_for(&log), "").expect("left file");
        fs::create_dir(root.path().join("issues.md.lock.d")).expect("left directory");
        drop(RunLogLock::acquire_within(&log, 1).expect("nobody holds it"));
    }

    /// The writer that opened the file before its holder removed it.
    #[test]
    fn the_lock_of_a_removed_file_does_not_count() {
        let root = tempfile::tempdir().expect("root");
        let log = root.path().join("issues.md");
        let path = RunLogLock::path_for(&log);
        let first = RunLogLock::acquire(&log).expect("first");
        let waiting = open(&path).expect("opened while held");
        drop(first);
        let late = HeldFile::try_lock(waiting).expect("free, but of no file");
        assert!(!is_at(&late, &path).expect("look"));
        let next = RunLogLock::acquire_within(&log, 1).expect("the path's own lock");
        assert!(!is_at(&late, &path).expect("look"));
        drop(next);
    }

    #[test]
    fn a_lock_path_that_is_no_file_of_its_own_is_refused() {
        let root = tempfile::tempdir().expect("root");
        let log = root.path().join("issues.md");
        let other = root.path().join("other");
        fs::write(&other, "kept").expect("other");
        std::os::unix::fs::symlink(&other, RunLogLock::path_for(&log)).expect("link");
        RunLogLock::acquire(&log).expect_err("a link is refused");
        assert_eq!(fs::read_to_string(&other).expect("other"), "kept");
    }
}
