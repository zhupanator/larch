//! Deleting just what was inspected (#9995).
//!
//! A cleaning reads a clone, checks it, and only then deletes it, each by its
//! path. [`Entry::find`] keeps which directory stood at each name on the way
//! from the scratch root when the entry was found, and [`Entry::open`] walks
//! down again through open directories, following no link, and refuses when
//! one is another now. What [`Opened::remove`] deletes hangs on those open
//! directories, so a name that changes meanwhile leads it nowhere else.

use super::leftover::Item;
use nix::{
    dir::Dir,
    errno::Errno,
    fcntl::{AtFlags, OFlag, openat},
    sys::stat::{Mode, SFlag, fstatat},
    unistd::{UnlinkatFlags, unlinkat},
};
use std::{
    collections::HashSet,
    ffi::{OsStr, OsString},
    fs, io,
    os::unix::{ffi::OsStrExt as _, fs::MetadataExt as _},
    path::{Component, Path, PathBuf},
};

/// The device and inode of a directory entry.
type Id = (u64, u64);

/// A path to delete, and the clone it is or is in, under the scratch root it
/// was found in: a process working anywhere in the clone keeps it.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) root: PathBuf,
    pub(super) clone: PathBuf,
    pub(super) path: PathBuf,
    /// What stood at the root and at each name below it down to `path`.
    ids: Vec<Id>,
}

/// An entry that is still the one found, held open.
pub(super) struct Opened {
    parent: fs::File,
    name: OsString,
    /// The directory itself, unless the entry is a file or a link.
    dir: Option<fs::File>,
}

fn another() -> io::Error {
    io::Error::other("another directory took its place")
}

fn id_of(meta: &fs::Metadata) -> Id {
    (meta.dev(), meta.ino())
}

/// The names from `root` down to `path`.
fn names<'a>(root: &Path, path: &'a Path) -> io::Result<Vec<&'a OsStr>> {
    let below = path.strip_prefix(root).map_err(io::Error::other)?;
    let names: Option<Vec<_>> = below
        .components()
        .map(|part| match part {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect();
    names
        .filter(|names| !names.is_empty())
        .ok_or_else(|| io::Error::other("not below its scratch root"))
}

fn open_dir(parent: &fs::File, name: &OsStr) -> io::Result<fs::File> {
    let flags = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    Ok(openat(parent, name, flags, Mode::empty()).map(fs::File::from)?)
}

impl Entry {
    /// The clone at `clone` under the scratch root `root`, to delete whole.
    ///
    /// # Errors
    /// The `kept` line of one that can't be looked at.
    pub(super) fn find(root: &Path, clone: &Path) -> Result<Self, String> {
        let look = || -> io::Result<Vec<Id>> {
            let mut ids = vec![id_of(&fs::symlink_metadata(root)?)];
            let mut path = root.to_path_buf();
            for name in names(root, clone)? {
                path.push(name);
                ids.push(id_of(&fs::symlink_metadata(&path)?));
            }
            Ok(ids)
        };
        Ok(Self {
            root: root.to_path_buf(),
            clone: clone.to_path_buf(),
            path: clone.to_path_buf(),
            ids: look().map_err(|error| format!("kept {} {error}", clone.display()))?,
        })
    }

    /// The part `name` of this entry, in the same clone.
    ///
    /// # Errors
    /// The `kept` line of one that can't be looked at.
    pub(super) fn part(&self, name: &OsStr) -> Result<Self, String> {
        let mut part = self.clone();
        part.path.push(name);
        let meta = fs::symlink_metadata(&part.path)
            .map_err(|error| format!("kept {} {error}", part.path.display()))?;
        part.ids.push(id_of(&meta));
        Ok(part)
    }

    /// The clone this entry is or is in, as it was found.
    pub(super) fn whole(&self) -> Self {
        let mut whole = self.clone();
        let below = self.path.components().count() - self.clone.components().count();
        whole.path.clone_from(&self.clone);
        whole.ids.truncate(self.ids.len() - below);
        whole
    }

    /// Open what this entry names, once each directory on the way is the one
    /// found.
    ///
    /// # Errors
    /// The `kept` line of an entry that is another now, or can't be opened.
    pub(super) fn open(&self) -> Result<Opened, String> {
        let walk = || -> io::Result<Opened> {
            let names = names(&self.root, &self.path)?;
            let mut ids = self.ids.iter();
            let mut same = |dir: &fs::File| -> io::Result<()> {
                if ids.next() == Some(&id_of(&dir.metadata()?)) {
                    Ok(())
                } else {
                    Err(another())
                }
            };
            let mut parent = fs::File::open(&self.root)?;
            same(&parent)?;
            let (last, above) = names.split_last().ok_or_else(another)?;
            for name in above {
                parent = open_dir(&parent, name)?;
                same(&parent)?;
            }
            let stat = fstatat(&parent, *last, AtFlags::AT_SYMLINK_NOFOLLOW)?;
            let dir = if is_dir(stat.st_mode) {
                let dir = open_dir(&parent, last)?;
                same(&dir)?;
                Some(dir)
            } else if self.ids.last().is_some_and(|id| id.1 == stat.st_ino) {
                None
            } else {
                return Err(another());
            };
            Ok(Opened {
                parent,
                name: (*last).to_owned(),
                dir,
            })
        };
        walk().map_err(|error| format!("kept {} {error}", self.path.display()))
    }
}

fn is_dir(mode: nix::libc::mode_t) -> bool {
    SFlag::from_bits_truncate(mode) & SFlag::S_IFMT == SFlag::S_IFDIR
}

/// Delete everything in the open directory `dir`, following no link. With
/// `only`, stop at anything whose inode is not in it.
fn empty(dir: &fs::File, only: Option<&HashSet<u64>>) -> io::Result<()> {
    let listed = |inode| {
        if only.is_none_or(|only| only.contains(&inode)) {
            Ok(())
        } else {
            Err(io::Error::other(
                "something in it was put there after it was looked at",
            ))
        }
    };
    let mut found = Vec::new();
    for entry in Dir::from_fd(dir.try_clone()?.into())?.iter() {
        let name = OsStr::from_bytes(entry?.file_name().to_bytes()).to_owned();
        if name != "." && name != ".." {
            found.push(name);
        }
    }
    for name in found {
        let removed = fstatat(dir, name.as_os_str(), AtFlags::AT_SYMLINK_NOFOLLOW)
            .map_err(io::Error::from)
            .and_then(|stat| {
                let how = if is_dir(stat.st_mode) {
                    let below = open_dir(dir, &name)?;
                    listed(below.metadata()?.ino())?;
                    empty(&below, only)?;
                    UnlinkatFlags::RemoveDir
                } else {
                    listed(stat.st_ino)?;
                    UnlinkatFlags::NoRemoveDir
                };
                Ok(unlinkat(dir, name.as_os_str(), how)?)
            });
        match removed {
            Err(error) if error.raw_os_error() != Some(Errno::ENOENT as i32) => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

impl Opened {
    /// Delete the entry; of a clone, nothing but what is in its listing `seen`.
    ///
    /// # Errors
    /// Names what could not be deleted; the rest of it may be gone.
    pub(super) fn remove(self, seen: Option<&[Item]>) -> io::Result<()> {
        let only = seen.map(|seen| seen.iter().map(|item| item.inode).collect());
        let how = match &self.dir {
            Some(dir) => {
                empty(dir, only.as_ref())?;
                UnlinkatFlags::RemoveDir
            }
            None => UnlinkatFlags::NoRemoveDir,
        };
        Ok(unlinkat(&self.parent, self.name.as_os_str(), how)?)
    }
}
