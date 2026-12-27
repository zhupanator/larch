//! Saving the work a clone alone holds before the clone goes (#9995).
//!
//! The whole clone, less the build output already deleted, is written to
//! `steps/<step>/leftover/<clone>/clone.tar.gz`: its files, ignored ones too,
//! and its `.git`, so its refs, stash, index and conflicts. `tar -xzf` gives
//! the clone back. The archive is compared with the clone byte by byte before
//! it takes its place, and it never takes an earlier one's. It is private to
//! the user and stays on this machine: nothing carries, posts or uploads the
//! directory.

use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use std::{
    ffi::OsStr,
    fs, io,
    io::Read,
    os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _},
    path::{Path, PathBuf},
};

/// The directory under a step directory that holds its saved clones.
pub(super) const LEFTOVER: &str = "leftover";
/// The archive in one saved clone's directory.
pub(super) const ARCHIVE: &str = "clone.tar.gz";
/// How the directory of a save under way is named.
const PARTIAL: &str = ".partial-";

/// One entry of a clone, as [`listing`] found it. Two equal listings are of a
/// clone nobody wrote to between them.
#[derive(PartialEq, Eq)]
pub(super) struct Item {
    /// Its path in the clone, empty for the clone's own directory.
    path: PathBuf,
    /// Where a symlink leads.
    link: Option<PathBuf>,
    is_dir: bool,
    /// Whether it is a socket, a pipe or a device, which no archive holds.
    is_special: bool,
    mode: u32,
    len: u64,
    changed: (i64, i64),
    pub(super) inode: u64,
}

/// A checked archive that has not taken its place yet. Dropped before
/// [`Saved::keep`], it is deleted.
pub(super) struct Saved {
    partial: PathBuf,
    name: std::ffi::OsString,
    pub(super) listing: Vec<Item>,
}

fn at<E: std::fmt::Display>(path: &Path) -> impl Fn(E) -> String + '_ {
    move |error| format!("{}: {error}", path.display())
}

/// What stands at `path`, following no link: `None` only when it is sure that
/// nothing does.
///
/// # Errors
/// Why it can't be told.
pub(super) fn kind_at(path: &Path) -> io::Result<Option<fs::FileType>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta.file_type())),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// The names in `dir`, in order.
pub(super) fn names_in(dir: &Path) -> io::Result<Vec<std::ffi::OsString>> {
    let mut names = fs::read_dir(dir)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<io::Result<Vec<_>>>()?;
    names.sort();
    Ok(names)
}

/// Every entry of the clone, each directory before what is in it, by name. No
/// symlink is followed.
///
/// # Errors
/// Names an entry that can't be read, or that is no file, directory or link.
pub(super) fn listing(clone: &Path) -> Result<Vec<Item>, String> {
    let mut items = Vec::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(path) = pending.pop() {
        let full = if path.as_os_str().is_empty() {
            clone.to_path_buf()
        } else {
            clone.join(&path)
        };
        let meta = fs::symlink_metadata(&full).map_err(at(&full))?;
        let kind = meta.file_type();
        let link = if kind.is_symlink() {
            Some(fs::read_link(&full).map_err(at(&full))?)
        } else {
            None
        };
        if kind.is_dir() {
            let names = names_in(&full).map_err(at(&full))?;
            pending.extend(names.into_iter().rev().map(|name| path.join(name)));
        }
        items.push(Item {
            path,
            is_special: !kind.is_dir() && !kind.is_file() && link.is_none(),
            link,
            is_dir: kind.is_dir(),
            mode: meta.mode() & 0o7777,
            len: if kind.is_file() { meta.len() } else { 0 },
            changed: (meta.ctime(), meta.ctime_nsec()),
            inode: meta.ino(),
        });
    }
    Ok(items)
}

/// Refuse a clone that is not as `seen` lists it.
///
/// # Errors
/// That refusal, or why the clone can't be read.
pub(super) fn same(clone: &Path, seen: &[Item]) -> Result<(), String> {
    if listing(clone)? == seen {
        Ok(())
    } else {
        Err("it changed meanwhile".to_owned())
    }
}

/// Refuse a clone whose repository is not whole in its own directory: a copy
/// of the directory would not give it back, and another worktree may need it.
///
/// # Errors
/// That refusal, or why the repository can't be read.
pub(super) fn self_contained(clone: &Path) -> Result<(), String> {
    let git = clone.join(".git");
    if !kind_at(&git)
        .map_err(at(&git))?
        .is_some_and(|kind| kind.is_dir())
    {
        return Err("its `.git` is no directory".to_owned());
    }
    for item in listing(&git)? {
        let outside = item.link.is_some()
            || item.path.ends_with("objects/info/alternates") && item.len > 0
            || item.path == Path::new("commondir")
            || item.path.parent() == Some(Path::new("worktrees"));
        if outside {
            return Err(format!(
                "{} ties its repository to another place",
                Path::new(".git").join(&item.path).display()
            ));
        }
    }
    for name in ["config", "config.worktree"] {
        let path = git.join(name);
        let text = match fs::read(&path) {
            Ok(text) => String::from_utf8_lossy(&text).to_ascii_lowercase(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(at(&path)(error)),
        };
        if text.lines().any(|line| {
            line.trim_start()
                .strip_prefix("worktree")
                .is_some_and(|rest| rest.trim_start().starts_with('='))
        }) {
            return Err("its git configuration names another worktree".to_owned());
        }
    }
    Ok(())
}

/// The step's private `leftover/`, made when it is not there.
fn leftover_dir(step_dir: &Path) -> Result<PathBuf, String> {
    let dir = step_dir.join(LEFTOVER);
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
            return Err(at(&dir)(error));
        }
        _ => {}
    }
    if fs::symlink_metadata(&dir).is_ok_and(|meta| meta.file_type().is_dir()) {
        Ok(dir)
    } else {
        Err(format!("{} is no directory of the run", dir.display()))
    }
}

fn write_archive(clone: &Path, name: &OsStr, items: &[Item], file: &Path) -> io::Result<()> {
    let out = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(file)?;
    let mut tar = tar::Builder::new(GzEncoder::new(io::BufWriter::new(out), Compression::fast()));
    tar.follow_symlinks(false);
    tar.sparse(false);
    for item in items {
        // Joining an empty path would add a slash, which a file system takes
        // for the directory itself.
        tar.append_path_with_name(clone.join(&item.path), Path::new(name).join(&item.path))?;
    }
    let out = tar.into_inner()?.finish()?;
    out.into_inner()
        .map_err(io::IntoInnerError::into_error)?
        .sync_all()
}

/// Whether both readers give the same bytes to their ends.
fn same_bytes(mut one: impl Read, mut two: impl Read) -> io::Result<bool> {
    let (mut left, mut right) = (vec![0_u8; 1 << 16], vec![0_u8; 1 << 16]);
    loop {
        let read = one.read(&mut left)?;
        if read == 0 {
            return Ok(two.read(&mut right[..1])? == 0);
        }
        match two.read_exact(&mut right[..read]) {
            Ok(()) if left[..read] == right[..read] => {}
            Ok(()) => return Ok(false),
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(false),
            Err(error) => return Err(error),
        }
    }
}

/// Read the archive to its end: whether it holds just `items`, each with the
/// bytes the clone has.
fn holds(clone: &Path, name: &OsStr, items: &[Item], file: &Path) -> io::Result<bool> {
    let mut archive = tar::Archive::new(GzDecoder::new(io::BufReader::new(fs::File::open(file)?)));
    let mut expected = items.iter();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let Some(item) = expected.next() else {
            return Ok(false);
        };
        let kind = entry.header().entry_type();
        let plain = !item.is_dir && item.link.is_none();
        let alike = entry
            .path()?
            .components()
            .eq(Path::new(name).join(&item.path).components())
            && kind.is_dir() == item.is_dir
            && kind.is_symlink() == item.link.is_some()
            && kind.is_file() == plain
            && entry.header().mode()? & 0o7777 == item.mode
            && entry.link_name()?.as_deref() == item.link.as_deref();
        if !alike || plain && !same_bytes(&mut entry, fs::File::open(clone.join(&item.path))?)? {
            return Ok(false);
        }
    }
    // What follows the last entry holds the checksum of the whole.
    io::copy(&mut archive.into_inner(), &mut io::sink())?;
    Ok(expected.next().is_none())
}

/// Write the clone to a private archive under `step_dir` and check that it
/// reads back as the clone. The caller holds the lock on the step's clones.
///
/// # Errors
/// Why the clone can't be saved, or that it changed meanwhile.
pub(super) fn save(step_dir: &Path, clone: &Path) -> Result<Saved, String> {
    let name = clone
        .file_name()
        .ok_or_else(|| format!("{} has no name", clone.display()))?;
    let items = listing(clone)?;
    if let Some(item) = items.iter().find(|item| item.is_special) {
        return Err(format!(
            "{} is no file, directory or link",
            clone.join(&item.path).display()
        ));
    }
    self_contained(clone)?;
    let dir = leftover_dir(step_dir)?;
    for entry in fs::read_dir(&dir).map_err(at(&dir))? {
        let entry = entry.map_err(at(&dir))?;
        // One cut short: under the lock no other save is under way.
        if entry.file_name().to_string_lossy().starts_with(PARTIAL) {
            fs::remove_dir_all(entry.path()).map_err(at(&entry.path()))?;
        }
    }
    let mut partial_name = std::ffi::OsString::from(PARTIAL);
    partial_name.push(name);
    let partial = dir.join(partial_name);
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&partial)
        .map_err(at(&partial))?;
    let saved = Saved {
        partial,
        name: name.to_owned(),
        listing: items,
    };
    let file = saved.partial.join(ARCHIVE);
    write_archive(clone, name, &saved.listing, &file).map_err(at(&file))?;
    if !holds(clone, name, &saved.listing, &file).map_err(at(&file))? {
        return Err("its archive does not read back as the clone".to_owned());
    }
    saved.unchanged(clone)?;
    Ok(saved)
}

impl Saved {
    /// Refuse a clone written to since its archive was begun.
    ///
    /// # Errors
    /// That refusal, or why the clone can't be read.
    pub(super) fn unchanged(&self, clone: &Path) -> Result<(), String> {
        same(clone, &self.listing)
    }

    /// Give the archive its place, `leftover/<clone>`, or with an earlier one
    /// there the first free of `<clone>.2`, `<clone>.3` and so on. A rename
    /// replaces no directory that holds something.
    ///
    /// # Errors
    /// Names a place that can't be taken.
    pub(super) fn keep(&self) -> Result<PathBuf, String> {
        let dir = self.partial.parent().unwrap_or(&self.partial);
        let sync = |path: &Path| fs::File::open(path).and_then(|open| open.sync_all());
        sync(&self.partial).map_err(at(&self.partial))?;
        for number in 1_u32.. {
            let mut name = self.name.clone();
            if number > 1 {
                name.push(format!(".{number}"));
            }
            let place = dir.join(name);
            if kind_at(&place).map_err(at(&place))?.is_some() {
                continue;
            }
            match fs::rename(&self.partial, &place) {
                Ok(()) => {
                    sync(dir).map_err(at(dir))?;
                    return Ok(place.join(ARCHIVE));
                }
                Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => {}
                Err(error) => return Err(at(&place)(error)),
            }
        }
        Err(format!("{}: no free name", dir.display()))
    }
}

impl Drop for Saved {
    fn drop(&mut self) {
        // Renamed away once kept; one that can't go now goes at the next save.
        let _ = fs::remove_dir_all(&self.partial);
    }
}
