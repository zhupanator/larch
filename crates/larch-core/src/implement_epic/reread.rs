//! One reader for the small files of a run that a command reads again and again.
//!
//! On a Mac an open costs many times an `lstat`, and most of these reads are of
//! a file nothing has touched since. So a text read before is given again while
//! `lstat` shows the very same file, unchanged. Each read still looks at the
//! disk, also after a wait, a forge call or a reviewer's, so a change by any
//! process is seen: a replaced file has another inode, one written in place
//! another time. What is missed is a change that alters none of [`Sign`]'s
//! parts, a risk the operator took (#10169).
//!
//! Never read through this a lock, a writer's mark, a `carried` list, or what
//! has to prove that something was written: these read the disk with `std::fs`,
//! [`super::read_optional`] or [`super::read_regular`].

use std::{fs, io, path::Path};

/// A file's text, for a file that is not one of those named above.
///
/// # Errors
/// As [`fs::read_to_string`].
#[cfg(not(target_os = "macos"))]
pub fn read_unchanged(path: &Path) -> io::Result<String> {
    // The clock of Linux's file systems can be too coarse to show each change.
    fs::read_to_string(path)
}

#[cfg(target_os = "macos")]
pub use kept::read_unchanged;

#[cfg(target_os = "macos")]
mod kept {
    use super::{Path, fs, io};
    use std::{
        collections::BTreeMap,
        os::unix::fs::MetadataExt as _,
        path::PathBuf,
        sync::{Arc, Mutex, PoisonError},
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
    fn fine_clock(path: &Path) -> bool {
        nix::sys::statfs::statfs(path).is_ok_and(|system| system.filesystem_type_name() == "apfs")
    }

    /// Texts by path, each with what `lstat` showed before and after its read.
    type Texts = BTreeMap<PathBuf, (Sign, Arc<str>)>;

    /// Those that this process read.
    static TEXTS: Mutex<Texts> = Mutex::new(Texts::new());

    /// A file's text, for a file that is not one of those the module names.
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
        let Some(before) = sign(path).filter(|_| path.is_absolute()) else {
            return read(path);
        };
        let texts = || TEXTS.lock().unwrap_or_else(PoisonError::into_inner);
        let had = texts()
            .get(path)
            .and_then(|(of, text)| (*of == before).then(|| Arc::clone(text)));
        if let Some(text) = had {
            return Ok(text.as_ref().to_owned());
        }
        let text = read(path)?;
        // One that changed meanwhile may have given its older text.
        if sign(path) == Some(before) && fine_clock(path) {
            texts().insert(path.to_owned(), (before, text.as_str().into()));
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
        let (path, link) = (dir.path().join("own"), dir.path().join("link"));
        fs::write(&path, "one").expect("write");
        symlink(&path, &link).expect("link");
        assert_eq!(text(&link), "one");
        fs::write(&path, "two").expect("write");
        assert_eq!(text(&link), "two");
        assert!(read_unchanged(dir.path()).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_unchanged_file_is_not_opened_again() {
        let dir = tempfile::tempdir().expect("a directory");
        let path = dir.path().join("state.tsv");
        fs::write(&path, "one").expect("write");
        assert_eq!(text(&path), "one");
        let kept = kept::read_with(&path, |_| panic!("it was read again"));
        assert_eq!(kept.expect("the kept text"), "one");
        assert!(
            kept::read_with(Path::new("Cargo.toml"), |_| Ok(String::new())).is_ok(),
            "a relative path is always read"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_file_changed_between_the_look_and_the_read_leaves_no_old_text() {
        let dir = tempfile::tempdir().expect("a directory");
        let path = dir.path().join("state.tsv");
        fs::write(&path, "one").expect("write");
        let change_after = |path: &Path| {
            let old = fs::read_to_string(path);
            fs::write(path, "two").expect("write");
            old
        };
        assert_eq!(kept::read_with(&path, change_after).expect("read"), "one");
        assert_eq!(text(&path), "two");

        let change_before = |path: &Path| {
            fs::write(path, "six").expect("write");
            fs::read_to_string(path)
        };
        fs::write(&path, "ten").expect("write");
        assert_eq!(kept::read_with(&path, change_before).expect("read"), "six");
        assert_eq!(text(&path), "six");
    }
}
