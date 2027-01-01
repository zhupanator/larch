//! The sessions of an epic whose last costs are not on record yet (#10696).
//!
//! Each has a file in the place that outlasts the loop's temporary directory, from before
//! its agent starts until it has ended with its costs published, or a later session has
//! recorded them. So a session that broke off is known though its directory is gone.

use super::{Run, lasting, late_costs, lifting::loop_dir, write_atomic};
use larch_core::implement_epic::{protocol::names_reviewers, records::is_session_key};
use std::{
    fs,
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

/// In the place: a file for each such session, by its key, with its number.
const OPEN: &str = "open-costs";

/// The run file that is there while the costs of the run's last checkpoint are published.
const PUBLISHED: &str = "costs-published";

/// The most of a session's file that is read: a number is shorter.
const MOST: u64 = 32;

/// A session whose last costs are not on record.
pub(super) struct Open {
    pub key: String,
    pub session: u32,
}

fn folder(dir: &Path) -> Option<PathBuf> {
    Some(lasting::of_loop(dir)?.join(OPEN))
}

fn failed(path: &Path, why: &dyn std::fmt::Display) -> String {
    format!("{}: {why}", path.display())
}

/// The file of the session `key` in `folder`.
fn file(folder: &Path, key: &str) -> Result<PathBuf, String> {
    if is_session_key(key) {
        Ok(folder.join(key))
    } else {
        Err(format!("`{key}` is no session key"))
    }
}

/// Keep that the costs of the session `key`, `session` of the loop in `dir`, are still to
/// come.
///
/// # Errors
/// What can't be written, or a folder that is a link.
pub(super) fn begin(dir: &Path, key: &str, session: u32) -> Result<(), String> {
    let Some(folder) = folder(dir) else {
        return Ok(());
    };
    lasting::own_folder(&folder)?;
    write_atomic(&file(&folder, key)?, &format!("{session}\n"))
}

/// The last costs of the session `key` of the loop in `dir` are on record.
///
/// # Errors
/// What can't be removed, or a folder that is a link.
pub(super) fn end(dir: &Path, key: &str) -> Result<(), String> {
    match folder(dir) {
        Some(folder) if lasting::is_folder(&folder)? => {
            super::ledger::remove_file(&file(&folder, key)?)
        }
        _ => Ok(()),
    }
}

/// Note whether the costs of `run`'s newest checkpoint are on the epic.
///
/// # Errors
/// What can't be written.
pub(super) fn published(run: &Run, are: bool) -> Result<(), String> {
    if are {
        run.write(PUBLISHED, "")
    } else {
        super::ledger::remove_file(&run.dir.join(PUBLISHED))
    }
}

/// `run`'s session has ended. With its newest costs on the epic none are still to come.
///
/// # Errors
/// As [`end`].
pub(super) fn ended(run: &Run) -> Result<(), String> {
    let (_, key) = run.session();
    let dir = loop_dir(run).filter(|_| run.exists(PUBLISHED));
    dir.map_or(Ok(()), |dir| end(&dir, &key))
}

/// The number in the session's file at `path`, which is no link and no other kind of file.
fn number(path: &Path) -> Result<u32, String> {
    let flags = nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK;
    let opened = (fs::OpenOptions::new().read(true).custom_flags(flags)).open(path);
    let opened = opened.map_err(|error| failed(path, &error))?;
    let found = opened.metadata().map_err(|error| failed(path, &error))?;
    if !found.is_file() {
        return Err(failed(path, &"it is no file"));
    }
    let mut text = String::new();
    let read = opened.take(MOST).read_to_string(&mut text);
    read.map_err(|error| failed(path, &error))?;
    text.trim().parse().map_err(|error| failed(path, &error))
}

/// Those of the epic of the loop in `dir`, the oldest first.
///
/// # Errors
/// Names a file that can't be read, or that holds no number.
pub(super) fn all(dir: &Path) -> Result<Vec<Open>, String> {
    let folder = match folder(dir) {
        Some(folder) if lasting::is_folder(&folder)? => folder,
        _ => return Ok(Vec::new()),
    };
    let names = super::all_file_names(&folder).map_err(|error| failed(&folder, &error))?;
    let mut open = Vec::new();
    for key in names.into_iter().filter(|name| is_session_key(name)) {
        let session = number(&folder.join(&key))?;
        open.push(Open { key, session });
    }
    open.sort_by(|one, other| one.key.cmp(&other.key));
    Ok(open)
}

/// The keys of [`all`], under a `protocol` that keeps them.
///
/// # Errors
/// As [`all`].
pub(super) fn keys(dir: &Path, protocol: u8) -> Result<Option<Vec<String>>, String> {
    let keeps = names_reviewers(protocol).then(|| all(dir));
    let open = keeps.transpose()?;
    Ok(open.map(|open| open.into_iter().map(|one| one.key).collect()))
}

/// Those that began before `run`'s own session.
///
/// # Errors
/// As [`all`].
pub(super) fn before(run: &Run, dir: &Path) -> Result<Vec<Open>, String> {
    let (_, own) = run.session();
    let mut open = all(dir)?;
    open.retain(|one| one.key < own);
    Ok(open)
}

/// The words for costs that are incomplete from the session `key` on.
pub(super) fn from_session(key: &str) -> String {
    format!("incomplete from session {key} on")
}

/// What the hand-back of `run` says of earlier sessions' costs that it lacks.
///
/// # Errors
/// Names a run file that can't be read.
pub(super) fn told(run: &Run) -> Result<Option<String>, String> {
    Ok(
        late_costs::first_gap(run)?
            .map(|(key, why)| format!("costs {}: {why}", from_session(&key))),
    )
}
