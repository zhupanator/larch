//! Giving a written file its name, where nothing may have that name yet.

use std::{fs, io, path::Path};

/// Give the file `written` the name `path`, in the same directory, unless an
/// entry has that name. Then `written` is removed, where that is allowed.
///
/// Of several writers one wins, no entry is replaced, and `path` never holds a
/// part of a file. A hard link has all this from the system, and on a local volume
/// of macOS so has a rename that replaces nothing. The rename is one step in place
/// of two and takes a third of the time, so it is tried first there, and whatever
/// refuses it leaves the answer to the link. Linux links always: its SMB client
/// takes such a rename and still lets the server replace the entry.
///
/// A writer that dies before leaves `written`; with the link it can leave both.
/// Nothing is flushed here: see [`crate::durable`].
///
/// # Errors
/// [`io::ErrorKind::AlreadyExists`] for an entry of any kind at `path`, a dangling
/// link too; else the system's error.
pub fn publish_new(written: &Path, path: &Path) -> io::Result<()> {
    publish_with(written, path, rename_new)
}

fn publish_with(
    written: &Path,
    path: &Path,
    rename: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    let published = match rename(written, path) {
        Ok(()) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
        Err(_) => fs::hard_link(written, path),
    };
    let _ = fs::remove_file(written);
    published
}

#[cfg(target_os = "macos")]
fn rename_new(written: &Path, path: &Path) -> io::Result<()> {
    use nix::{mount::MntFlags, sys::statfs::statfs};
    use rustix::fs::{CWD, RenameFlags, renameat_with};

    if !statfs(written)?.flags().contains(MntFlags::MNT_LOCAL) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    renameat_with(CWD, written, CWD, path, RenameFlags::NOREPLACE)?;
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn rename_new(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests;
