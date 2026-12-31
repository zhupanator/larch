//! One reader for the small files of a run that a command reads again and again.
//!
//! On a Mac an open costs many times an `lstat`, and most of these reads are of
//! a file nothing has touched since. So a text read before is given again while
//! `lstat` shows the very same file, unchanged. Each read still looks at the
//! disk, also after a wait, a forge call or a reviewer's, so a change by any
//! process is seen: a replaced file has another inode, one written in place
//! another time. What is missed is a change that alters none of the parts of
//! the file's `Sign`, a risk the operator took (#10169).
//!
//! A command that has taken a lock calls [`forget`], so what it checks again
//! under the lock comes from the disk. Each function that takes one does
//! so, but for the lock of a step's log, which guards that file alone.
//!
//! Only the files declared below are read so. Any other name, a new file's too,
//! is read in full each time. Never declare a lock, a writer's mark, a `carried`
//! list, or what has to prove that something was written.

#[cfg(target_os = "macos")]
use super::publishing::Kind;
use std::{fs, io, path::Path};

/// The run's own files read so, by name.
#[cfg(target_os = "macos")]
const RUN_FILES: [&str; 8] = [
    "epic",
    "finished",
    "protocol",
    "run.tsv",
    "running",
    "session",
    "started",
    "state.tsv",
];
/// Whether the file at `path` is declared: one of [`RUN_FILES`], or review
/// evidence of one of these kinds. A new kind has to be put on a side here.
#[cfg(target_os = "macos")]
fn declared(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    RUN_FILES.contains(&name)
        || match Kind::of(name) {
            Some(
                Kind::Findings(_)
                | Kind::Reviewer(..)
                | Kind::Triage(_)
                | Kind::Thread(..)
                | Kind::Vote(..)
                | Kind::Answers(_)
                | Kind::Decisions(_)
                | Kind::Session
                | Kind::Inputs(_)
                | Kind::Sort(_),
            ) => true,
            Some(
                Kind::Outage(..)
                | Kind::Decided(_)
                | Kind::After(_)
                | Kind::Exhausted(_)
                | Kind::Usage(_)
                | Kind::Remainder(_),
            )
            | None => false,
        }
}

/// A file's text, as [`fs::read_to_string`] gives it.
///
/// # Errors
/// As [`fs::read_to_string`].
#[cfg(not(target_os = "macos"))]
pub fn read_unchanged(path: &Path) -> io::Result<String> {
    // The clock of Linux's file systems can be too coarse to show each change.
    fs::read_to_string(path)
}

/// Read each file from the disk the next time.
#[cfg(not(target_os = "macos"))]
pub const fn forget() {}

/// Whether this thread keeps a text of `path`; the tests ask it.
#[cfg(not(target_os = "macos"))]
#[must_use]
pub const fn keeps(_: &Path) -> bool {
    false
}

#[cfg(target_os = "macos")]
pub use kept::{forget, keeps, read_unchanged};

#[cfg(target_os = "macos")]
mod kept {
    use super::{Path, declared, fs, io};
    use std::{
        cell::RefCell, collections::BTreeMap, os::unix::fs::MetadataExt as _, path::PathBuf,
    };

    /// What `lstat` shows of a regular file: device, inode, size, and the times
    /// of the last change of its text and of its entry, to the nanosecond.
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    struct Sign([u64; 3], [(i64, i64); 2]);

    /// `None` for what is no regular file or can't be looked at.
    fn sign(path: &Path) -> Option<Sign> {
        let entry = fs::symlink_metadata(path)
            .ok()
            .filter(fs::Metadata::is_file)?;
        Some(Sign(
            [entry.dev(), entry.ino(), entry.size()],
            [
                (entry.mtime(), entry.mtime_nsec()),
                (entry.ctime(), entry.ctime_nsec()),
            ],
        ))
    }

    /// Whether `path` is on APFS. Other file systems can have a coarse clock,
    /// and a network's can show an old `lstat`.
    pub(super) fn fine_clock(path: &Path) -> bool {
        nix::sys::statfs::statfs(path).is_ok_and(|system| system.filesystem_type_name() == "apfs")
    }

    thread_local! {
        /// The texts this thread read, by path, each with what `lstat` showed
        /// before and after its read. A thread of its own waits for no other,
        /// and what it [`forget`]s no other one gives it again.
        static TEXTS: RefCell<BTreeMap<PathBuf, (Sign, String)>> =
            const { RefCell::new(BTreeMap::new()) };
    }

    /// Read each file from the disk the next time: for a thread that has taken
    /// a lock, or that reads the proof of a write.
    pub fn forget() {
        TEXTS.with_borrow_mut(BTreeMap::clear);
    }

    /// Whether this thread keeps a text of `path`; the tests ask it.
    #[must_use]
    pub fn keeps(path: &Path) -> bool {
        TEXTS.with_borrow(|texts| texts.contains_key(path))
    }

    /// A file's text, as [`fs::read_to_string`] gives it.
    ///
    /// # Errors
    /// As [`fs::read_to_string`].
    pub fn read_unchanged(path: &Path) -> io::Result<String> {
        read_with(path, |path| fs::read_to_string(path))
    }

    pub(super) fn read_with(
        path: &Path,
        read: impl FnOnce(&Path) -> io::Result<String>,
    ) -> io::Result<String> {
        // A relative path names another file once the process changes its folder.
        if !path.is_absolute() || !declared(path) {
            return read(path);
        }
        let Some(before) = sign(path) else {
            return read(path);
        };
        let had = TEXTS.with_borrow(|texts| {
            let (_, text) = texts.get(path).filter(|(of, _)| *of == before)?;
            Some(text.clone())
        });
        if let Some(text) = had {
            return Ok(text);
        }
        let text = read(path)?;
        // One that changed meanwhile may have given its older text.
        if sign(path) == Some(before) && fine_clock(path) {
            TEXTS.with_borrow_mut(|texts| texts.insert(path.to_owned(), (before, text.clone())));
        }
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::ErrorKind, os::unix::fs::symlink};

    fn text(path: &Path) -> String {
        read_unchanged(path).expect("the file's text")
    }

    #[test]
    fn each_change_of_a_file_is_seen() {
        let dir = tempfile::tempdir().expect("a directory");
        let path = dir.path().join("findings-1.md");
        fs::write(&path, "one").expect("write");
        assert_eq!([text(&path), text(&path)], ["one", "one"]);

        // Another file of the same size in its place.
        let next = dir.path().join("next");
        fs::write(&next, "two").expect("write");
        fs::rename(&next, &path).expect("rename");
        assert_eq!([text(&path), text(&path)], ["two", "two"]);

        // Written in place, each time with the same size.
        for number in 100..400 {
            fs::write(&path, number.to_string()).expect("write");
            assert_eq!(text(&path), number.to_string());
        }

        // Removed, and made again.
        fs::remove_file(&path).expect("remove");
        let gone = read_unchanged(&path).expect_err("no file").kind();
        assert_eq!(gone, ErrorKind::NotFound);
        fs::write(&path, "400").expect("write");
        assert_eq!(text(&path), "400");
    }

    #[test]
    fn a_link_and_a_directory_are_read_as_before() {
        let dir = tempfile::tempdir().expect("a directory");
        let (path, link) = (dir.path().join("own"), dir.path().join("epic"));
        fs::write(&path, "one").expect("write");
        symlink(&path, &link).expect("link");
        assert_eq!(text(&link), "one");
        fs::write(&path, "two").expect("write");
        assert_eq!(text(&link), "two");
        assert!(read_unchanged(dir.path()).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_unchanged_file_is_opened_again_only_once_forgotten() {
        let dir = tempfile::tempdir().expect("a directory");
        if !kept::fine_clock(dir.path()) {
            return;
        }
        let path = dir.path().join("state.tsv");
        fs::write(&path, "one").expect("write");
        assert_eq!(text(&path), "one");
        let read = |path: &Path| kept::read_with(path, |_| Ok("read".to_owned())).expect("read");
        assert_eq!(read(&path), "one");
        forget();
        assert_eq!(read(&path), "read");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_file_changed_between_the_look_and_the_read_leaves_no_text() {
        let dir = tempfile::tempdir().expect("a directory");
        let path = dir.path().join("state.tsv");
        fs::write(&path, "one").expect("write");
        let change_after = |path: &Path| {
            let old = fs::read_to_string(path);
            fs::write(path, "two").expect("write");
            old
        };
        assert_eq!(kept::read_with(&path, change_after).expect("read"), "one");
        assert!(!keeps(&path));
        assert_eq!(text(&path), "two");

        forget();
        let change_before = |path: &Path| {
            fs::write(path, "six").expect("write");
            fs::read_to_string(path)
        };
        assert_eq!(kept::read_with(&path, change_before).expect("read"), "six");
        assert!(!keeps(&path));
        assert_eq!(text(&path), "six");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_file_that_is_not_declared_is_always_read() {
        for name in [
            "state.tsv",
            "inputs-2-codex.md",
            "vote-1-2-owner.md",
            "session-codex-2.md",
        ] {
            assert!(declared(Path::new(name)), "{name}");
        }
        let dir = tempfile::tempdir().expect("a directory");
        for name in [
            "landing.lock",
            "state.lock",
            "carried",
            "epic-checkpoint",
            ".findings-1-codex.md.writer",
            "record.json",
            "recorded.tsv",
            "round-1",
            "session-new.md",
            "findings-new.md",
            "inputs-1-receipt.md",
            "findings-1.tsv",
            "a-new-file",
        ] {
            let path = dir.path().join(name);
            fs::write(&path, "text").expect("write");
            assert_eq!([text(&path), text(&path)], ["text", "text"]);
            assert!(!keeps(&path), "{name}");
        }
        // Another directory makes a relative path another file's.
        let relative = |_: &Path| Ok("text".to_owned());
        let own = dir.path().join("epic");
        fs::write(&own, "text").expect("write");
        let up = "../".repeat(40);
        let from_here = Path::new(&up).join(own.strip_prefix("/").expect("absolute"));
        assert!(from_here.is_file());
        assert_eq!(kept::read_with(&from_here, relative).expect("read"), "text");
        assert!(!keeps(&from_here));
    }
}
