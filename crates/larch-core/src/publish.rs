//! Giving a written file its name, where nothing may have that name yet.

use rustix::{
    fs::{CWD, RenameFlags, renameat_with},
    io::Errno,
};
use std::{fs, io, path::Path};

/// Give the file `written` the name `path`, in the same directory, unless an
/// entry has that name. `written` is gone afterwards, also after an error.
///
/// One rename of the system's does it, which refuses to replace an entry
/// (`renameatx_np` with `RENAME_EXCL`, `renameat2` with `RENAME_NOREPLACE`). So of
/// several writers one wins, and `path` never holds a part of a file. A file
/// system without such a rename gets a hard link, which refuses the same, and then
/// `written` is removed. A writer that dies before leaves `written` alone, and
/// with a hard link, also `written` beside `path`.
///
/// Nothing is flushed here: see [`crate::durable`].
///
/// # Errors
/// [`io::ErrorKind::AlreadyExists`] for an entry of any kind at `path`, a dangling
/// link too; else the system's error.
pub fn publish_new(written: &Path, path: &Path) -> io::Result<()> {
    publish_with(written, path, |written, path| {
        renameat_with(CWD, written, CWD, path, RenameFlags::NOREPLACE)
    })
}

fn publish_with(
    written: &Path,
    path: &Path,
    rename: impl FnOnce(&Path, &Path) -> Result<(), Errno>,
) -> io::Result<()> {
    let published = match rename(written, path) {
        Ok(()) => return Ok(()),
        // Linux says EINVAL for a file system without this rename, and ENOSYS where
        // the kernel has none; macOS says ENOTSUP.
        Err(Errno::INVAL | Errno::NOSYS | Errno::NOTSUP | Errno::OPNOTSUPP) => {
            fs::hard_link(written, path)
        }
        Err(error) => Err(error.into()),
    };
    let _ = fs::remove_file(written);
    published
}

#[cfg(test)]
mod tests;
