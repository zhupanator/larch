//! Whether a file is as an entry of the index says.

use std::{fs, io, path::Path};

use git2::{IndexEntry, IndexTime, ObjectType, Oid};

/// What `git` compares to tell that a file didn't change.
pub struct Stat {
    ctime: IndexTime,
    mtime: IndexTime,
    dev: u32,
    ino: u32,
    uid: u32,
    gid: u32,
    file_size: u32,
}

impl Stat {
    /// The index keeps the low 32 bits of each.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the index stores the low 32 bits"
    )]
    pub fn of(path: &Path) -> io::Result<Self> {
        use std::os::unix::fs::MetadataExt as _;

        let found = path.symlink_metadata()?;
        Ok(Self {
            ctime: IndexTime::new(found.ctime() as i32, found.ctime_nsec() as u32),
            mtime: IndexTime::new(found.mtime() as i32, found.mtime_nsec() as u32),
            dev: found.dev() as u32,
            ino: found.ino() as u32,
            uid: found.uid(),
            gid: found.gid(),
            file_size: found.size() as u32,
        })
    }

    pub fn is_of(&self, entry: &IndexEntry) -> bool {
        entry.mtime == self.mtime && entry.ino == self.ino && entry.file_size == self.file_size
    }

    pub const fn write(&self, entry: &mut IndexEntry) {
        entry.ctime = self.ctime;
        entry.mtime = self.mtime;
        entry.dev = self.dev;
        entry.ino = self.ino;
        entry.uid = self.uid;
        entry.gid = self.gid;
        entry.file_size = self.file_size;
    }
}

/// Whether the file at `path` has the bytes and the mode of `entry`. Dates can't
/// tell: another text of the same length may have the same.
pub fn holds(path: &Path, entry: &IndexEntry) -> io::Result<bool> {
    use std::os::unix::{ffi::OsStrExt as _, fs::PermissionsExt as _};

    let found = match path.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        found => found?,
    };
    let (mode, bytes) = if found.is_symlink() {
        let target = fs::read_link(path)?;
        (0o120_000, target.as_os_str().as_bytes().to_vec())
    } else if found.is_file() {
        let runs = found.permissions().mode() & 0o100 != 0;
        (if runs { 0o100_755 } else { 0o100_644 }, fs::read(path)?)
    } else {
        return Ok(false);
    };
    let id = Oid::hash_object(ObjectType::Blob, &bytes).map_err(io::Error::other)?;
    Ok(mode == entry.mode && id == entry.id)
}
