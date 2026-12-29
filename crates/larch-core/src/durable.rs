//! Waiting until the disk has a file: the one owner of forced flushes.
//!
//! A release build asks the operating system for every flush, and nothing at run
//! time can change that. A build with debug assertions, which only tests and
//! development use, leaves out the wait and nothing else (docs/rust-testing.md).
//! `clippy.toml` refuses the calls below everywhere else.
//!
//! This file uses the standard library alone, since a test builds it by itself.

use std::{fs::File, io, path::Path};

/// What a build that ships passes to Cargo, so that no Cargo configuration of
/// the Mac it runs on can switch the debug assertions on, and the flushes off
/// or the settings that only tests may use on.
pub const RELEASE_ARGUMENTS: [&str; 6] = [
    "--config",
    "profile.release.debug-assertions=false",
    "--config",
    "profile.release.package.larch-core.debug-assertions=false",
    "--config",
    "profile.release.package.larch-cli.debug-assertions=false",
];

/// Wait until the disk has `file`: its bytes and its metadata.
///
/// # Errors
/// Returns the operating system's error.
pub fn flush(file: &File) -> io::Result<()> {
    #[cfg(debug_assertions)]
    return asked::record(file);
    #[cfg(not(debug_assertions))]
    #[expect(clippy::disallowed_methods, reason = "the owner of flushes")]
    file.sync_all()
}

/// Wait until the disk has the bytes of `file` and what is needed to read them.
///
/// # Errors
/// Returns the operating system's error.
pub fn flush_data(file: &File) -> io::Result<()> {
    #[cfg(debug_assertions)]
    return asked::record(file);
    #[cfg(not(debug_assertions))]
    #[expect(clippy::disallowed_methods, reason = "the owner of flushes")]
    file.sync_data()
}

/// Wait until the disk has the entries of the directory at `path`, so that a
/// rename in it outlasts a crash.
///
/// # Errors
/// Returns the operating system's error, also when `path` can't be opened.
pub fn flush_directory(path: &Path) -> io::Result<()> {
    flush(&File::open(path)?)
}

#[cfg(debug_assertions)]
pub use asked::flushes_asked;

/// What a build without flushes was asked to flush.
#[cfg(debug_assertions)]
mod asked {
    use std::{cell::RefCell, fs::File, io, os::unix::fs::MetadataExt as _};

    thread_local! {
        static ASKED: RefCell<Option<Vec<u64>>> = const { RefCell::new(None) };
    }

    pub(super) fn record(file: &File) -> io::Result<()> {
        ASKED.with_borrow_mut(|asked| {
            if let Some(asked) = asked {
                asked.push(file.metadata()?.ino());
            }
            Ok(())
        })
    }

    /// Run `action`, and give the inodes that this thread asked to flush in it,
    /// in order. A rename keeps a file's inode.
    pub fn flushes_asked<T>(action: impl FnOnce() -> T) -> (T, Vec<u64>) {
        ASKED.set(Some(Vec::new()));
        let result = action();
        (result, ASKED.take().unwrap_or_default())
    }
}
