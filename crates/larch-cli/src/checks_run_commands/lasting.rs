//! A long check that outlives the turn of the agent that started it (#9558). It
//! may wait an hour for its turn on the machine, so it notes which commit it is
//! for: whoever stops the jobs of an ended turn leaves it alone while that
//! commit is the head of its checkout.

use super::{Place, open_file, subject::head_of, write_json};
use crate::bgjob_commands::ENV_JOB;
use larch_adapters::GixRepository;
use larch_core::RegistryEntry;
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Note {
    repo_root: PathBuf,
    head: String,
}

fn file_name(job: &str) -> String {
    format!("long-check-{job}.json")
}

/// The note of a long check under way, which goes with it.
pub(super) struct Noted(PathBuf);

impl Drop for Noted {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Note a long check at `place` that is a job of `tmpdir`; `None` for one that
/// is no such job, or whose note can't be written: it ends with the turn.
pub(super) fn note(place: &Place, tmpdir: &Path) -> Option<Noted> {
    let job = PathBuf::from(env::var_os(ENV_JOB)?);
    let real = |path: &Path| path.canonicalize().ok();
    if real(job.parent()?)? != real(tmpdir)? {
        return None;
    }
    note_as(place, tmpdir, job.file_name()?.to_str()?)
}

fn note_as(place: &Place, tmpdir: &Path, job: &str) -> Option<Noted> {
    let note = Note {
        repo_root: place.repo_root.clone(),
        head: head_of(&place.repository)?.to_hex(),
    };
    let name = file_name(job);
    write_json(tmpdir, &name, &note).ok()?;
    Some(Noted(tmpdir.join(name)))
}

/// Whether the job of `entry` is a long check whose commit still is the head of
/// its checkout. What can't be read is none.
pub fn goes_on(entry: &RegistryEntry) -> bool {
    is_wanted(&entry.tmpdir, &entry.step).unwrap_or(false)
}

fn is_wanted(tmpdir: &Path, job: &str) -> Option<bool> {
    let file = open_file(&tmpdir.join(file_name(job))).ok()?;
    let note: Note = serde_json::from_reader(file).ok()?;
    let repository = GixRepository::open(&note.repo_root).ok()?;
    Some(head_of(&repository)?.to_hex() == note.head)
}
