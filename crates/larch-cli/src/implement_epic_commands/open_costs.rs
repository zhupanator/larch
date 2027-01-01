//! The sessions of an epic whose last costs are not on record yet (#10696).
//!
//! Each has a file in the place that outlasts the loop's temporary directory, from its
//! start until its last checkpoint has published what it cost or a later session has
//! recorded it. So a session that broke off is known though its directory is gone.

use super::{Run, lasting, late_costs, lifting::loop_dir, write_atomic};
use larch_core::implement_epic::{protocol::names_reviewers, records::is_session_key};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

/// In the place: a file for each such session, by its key, with its number.
const OPEN: &str = "open-costs";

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

/// Keep that the last costs of `run`'s session are still to come.
///
/// # Errors
/// What can't be written.
pub(super) fn begin(run: &Run) -> Result<(), String> {
    let Some(folder) = loop_dir(run).as_deref().and_then(folder) else {
        return Ok(());
    };
    let (session, key) = run.session();
    fs::create_dir_all(&folder).map_err(|error| failed(&folder, &error))?;
    write_atomic(&folder.join(key), &format!("{session}\n"))
}

/// The last costs of the session `key` of the loop in `dir` are on record.
///
/// # Errors
/// What can't be removed.
pub(super) fn end(dir: &Path, key: &str) -> Result<(), String> {
    folder(dir).map_or(Ok(()), |folder| {
        super::ledger::remove_file(&folder.join(key))
    })
}

/// Those of the epic of the loop in `dir`, the oldest first.
///
/// # Errors
/// Names a file that can't be read, or that holds no number.
pub(super) fn all(dir: &Path) -> Result<Vec<Open>, String> {
    let Some(folder) = folder(dir) else {
        return Ok(Vec::new());
    };
    let names = match super::all_file_names(&folder) {
        Ok(names) => names,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failed(&folder, &error)),
    };
    let mut open = Vec::new();
    for key in names.into_iter().filter(|name| is_session_key(name)) {
        let path = folder.join(&key);
        let text = fs::read_to_string(&path).map_err(|error| failed(&path, &error))?;
        let session = (text.trim().parse()).map_err(|error| failed(&path, &error))?;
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
