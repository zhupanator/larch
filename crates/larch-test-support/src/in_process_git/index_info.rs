//! `update-index --index-info`: entries of the index that have no file.

use std::{ffi::OsStr, os::unix::ffi::OsStrExt as _, path::Path};

use git2::{Index, IndexEntry, IndexTime, Oid};

use super::{Call, said};

/// `git update-index --index-info` with `lines`, each `<mode> <id> <stage>\t<path>`:
/// entries that no plain command leaves, such as those of a conflict or of a path
/// that isn't UTF-8.
///
/// The mode 0 removes the path. The object of an entry need not be there.
///
/// # Panics
/// For a line of another form, or when the index can't be written.
#[track_caller]
pub fn index_info(directory: &Path, lines: &[&[u8]]) {
    let write = || -> Result<(), String> {
        let repository = Call::new(directory, &[]).open_to_change()?;
        // By itself, since the one of a repository asks for the objects.
        let mut index = Index::open(&repository.path().join("index")).map_err(said)?;
        for line in lines {
            let (mode, id, stage, path) =
                parts_of(line).ok_or_else(|| format!("`{}`", line.escape_ascii()))?;
            let path_of = Path::new(OsStr::from_bytes(path));
            // `git` settles a conflict then, and keeps what it was.
            if stage == 0 && (1..4).any(|stage| index.get_path(path_of, stage).is_some()) {
                return Err(format!("`{}` settles a conflict", line.escape_ascii()));
            }
            if mode == 0 {
                index.remove_path(path_of).map_err(said)?;
                continue;
            }
            index
                .add(&IndexEntry {
                    ctime: IndexTime::new(0, 0),
                    mtime: IndexTime::new(0, 0),
                    dev: 0,
                    ino: 0,
                    mode,
                    uid: 0,
                    gid: 0,
                    file_size: 0,
                    id,
                    flags: stage << 12,
                    flags_extended: 0,
                    path: path.to_vec(),
                })
                .map_err(said)?;
        }
        index.write().map_err(said)
    };
    write().unwrap_or_else(|error| panic!("update-index --index-info: {error}"));
}

fn parts_of(line: &[u8]) -> Option<(u32, Oid, u16, &[u8])> {
    let tab = line.iter().position(|byte| *byte == b'\t')?;
    let mut words = std::str::from_utf8(&line[..tab]).ok()?.split(' ');
    let mode = u32::from_str_radix(words.next()?, 8).ok()?;
    let id = words.next().filter(|id| id.len() == 40)?;
    let id = Oid::from_str(id).ok()?;
    let stage = ["0", "1", "2", "3"].iter().zip(0..);
    let word = words.next()?;
    let (_, stage) = stage.into_iter().find(|(name, _)| **name == word)?;
    // An entry has an object, and one that goes has none and no stage.
    if (mode == 0) != id.is_zero() || (mode == 0 && stage != 0) {
        return None;
    }
    let path = &line[tab + 1..];
    // `git` ends an entry at a newline and unquotes a path that begins with a quote.
    let plain = !path.is_empty() && path[0] != b'"' && !path.contains(&b'\n');
    (words.next().is_none() && plain).then_some((mode, id, stage, path))
}
