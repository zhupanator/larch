//! Where the records of an epic are that outlast the loop's temporary directory
//! (#10677, #10678): those of its final review, and the words that runs withheld.
//!
//! They are in `records` of the epic's folder in larch's state directory, for the
//! user alone. `loop-start` of protocol 3 names it in the loop's file [`LASTING`],
//! and whoever needs it reads it there. A loop that an earlier larch began with the
//! records of its review has no such file, and keeps them in its own directory.

use super::{
    Run, bindings::state_dir, epic_snapshot, lifting::loop_dir, recording::RecordLock,
    relocating::relocations, write_atomic,
};
use larch_core::{
    implement_epic::{
        ledger::state_name,
        relocation::{RELOCATIONS, Relocation},
    },
    read_optional_text,
};
use std::{
    ffi::OsStr,
    fs,
    io::{self, ErrorKind},
    os::unix::fs::{DirBuilderExt as _, PermissionsExt as _},
    path::{Path, PathBuf},
};

/// The loop's file that names the place.
const LASTING: &str = "lasting";
/// The place, in the epic's folder of larch's state directory.
const RECORDS: &str = "records";
/// In the place: a folder for each run that withheld words, by the run's name.
const WORDS: &str = "words";
/// In the place: when the epic was done, in Unix seconds.
const DONE: &str = "done";
/// How long the records stay after that: the final report names files among them.
const KEPT_S: i64 = 30 * 24 * 60 * 60;

/// The place that the loop in `dir` names, if it names one.
pub(super) fn of_loop(dir: &Path) -> Option<PathBuf> {
    let file = dir.join(LASTING);
    let place = match fs::read_to_string(&file) {
        Ok(text) => PathBuf::from(text.trim_end_matches('\n')),
        Err(error) if error.kind() == ErrorKind::NotFound => return None,
        Err(_) => PathBuf::new(),
    };
    // Nothing can be read below a file: whoever tries names it, and takes no record for
    // lost.
    Some(if is_place(&place) { place } else { file })
}

/// Whether `path` is where an epic's records are, and no link to another folder.
fn is_place(path: &Path) -> bool {
    path.is_absolute()
        && path.file_name().is_some_and(|name| name == RECORDS)
        && path.parent().and_then(Path::file_name).is_some_and(is_epic)
        && !path.is_symlink()
}

/// Whether `name` is one that [`state_name`] gives.
fn is_epic(name: &OsStr) -> bool {
    let name = name.to_str().unwrap_or_default();
    name.len() == 32 && name.bytes().all(|it| it.is_ascii_hexdigit())
}

/// The place that `run`'s loop names, if it names one.
pub(super) fn of(run: &Run) -> Option<PathBuf> {
    of_loop(&loop_dir(run)?)
}

/// Where `run` keeps the words that it withholds from the epic.
pub(super) fn words(run: &Run) -> Run {
    let name = run.dir.file_name().unwrap_or_default();
    let dir = of(run).map_or_else(|| run.dir.clone(), |place| place.join(WORDS).join(name));
    Run { dir }
}

/// The folder in the place of the loop `dir` with one for each run's words.
pub(super) fn all_words(dir: &Path) -> Option<PathBuf> {
    Some(of_loop(dir)?.join(WORDS))
}

/// Name the place of the epic with `key` in the loop `dir`, where a new loop finds
/// what an earlier one kept. Records that are in `dir` stay there.
///
/// # Errors
/// What can't be read or written.
pub(super) fn begin(dir: &Path, key: &str) -> Result<(), String> {
    let epic = state_dir()?.join(state_name(key));
    let place = match of_loop(dir) {
        Some(place) if place != epic.join(RECORDS) => {
            let file = dir.join(LASTING).display().to_string();
            return Err(format!("{file} doesn't name the records of this epic"));
        }
        None if epic_snapshot::in_loop(dir).exists() => return Ok(()),
        _ => epic.join(RECORDS),
    };
    (fs::DirBuilder::new().recursive(true).mode(0o700))
        .create(&place)
        .and_then(|()| fs::set_permissions(&place, fs::Permissions::from_mode(0o700)))
        .map_err(|error| failed(&place, &error))?;
    let _lock = lock(&epic)?;
    super::ledger::remove_file(&place.join(DONE))?;
    keep_moves(dir, &place)?;
    write_atomic(&dir.join(LASTING), &format!("{}\n", place.display()))
}

/// Have the loop `dir` and `place` record the same changes of name: those of the one
/// that knows more, since the records name the epic as it was when they were written.
fn keep_moves(dir: &Path, place: &Path) -> Result<(), String> {
    let (own, lasting) = (relocations(dir)?, relocations(place)?);
    let names = |all: &[Relocation]| -> Vec<(String, String)> {
        let done = all.iter().filter(|one| one.done);
        done.map(|one| (one.from.clone(), one.to.clone())).collect()
    };
    let (ours, theirs) = (names(&own), names(&lasting));
    let (all, to) = if ours == theirs {
        return Ok(());
    } else if ours.starts_with(&theirs) {
        (own, place)
    } else if theirs.starts_with(&ours) {
        (lasting, dir)
    } else {
        return Err(format!(
            "{} and {} record other changes of name: nobody can tell which are the epic's",
            dir.join(RELOCATIONS).display(),
            place.join(RELOCATIONS).display()
        ));
    };
    let text: String = all.iter().map(Relocation::line).collect();
    write_atomic(&to.join(RELOCATIONS), &text)
}

/// Held while the records in `epic`, its folder of larch's state directory, are begun or
/// removed.
fn lock(epic: &Path) -> Result<RecordLock, String> {
    RecordLock::take(epic.join(format!("{RECORDS}.lock")), RECORDS, "-")
}

/// Where the records of the loop `dir` go when its epic gets `key`: from and to. None
/// when nothing is to be moved, or was before.
///
/// # Errors
/// There are records under `key` already.
pub(super) fn to_move(dir: &Path, key: &str) -> Result<Option<(PathBuf, PathBuf)>, String> {
    let Some(from) = of_loop(dir) else {
        return Ok(None);
    };
    let epics = from.parent().and_then(Path::parent);
    let epics = epics.ok_or_else(|| format!("{} is no folder of an epic", from.display()))?;
    let to = epics.join(state_name(key)).join(RECORDS);
    if from == to {
        return Ok(None);
    }
    if from.exists() && to.exists() {
        return Err(format!(
            "{} holds records already: those in {} can't go there",
            to.display(),
            from.display()
        ));
    }
    Ok(Some((from, to)))
}

/// Move the records as [`to_move`] says, and have the loop `dir` name their place. Done
/// again after a break, it does what is left.
///
/// # Errors
/// What can't be moved or written.
pub(super) fn relocate(dir: &Path, (from, to): (&Path, &Path)) -> Result<(), String> {
    if from.exists() {
        let parent = to.parent().unwrap_or(to);
        (fs::DirBuilder::new().recursive(true).mode(0o700))
            .create(parent)
            .map_err(|error| failed(parent, &error))?;
        fs::rename(from, to).map_err(|error| failed(from, &error))?;
    }
    write_atomic(&dir.join(LASTING), &format!("{}\n", to.display()))
}

/// As [`keep_moves`], for the place that the loop `dir` names.
pub(super) fn note_moves(dir: &Path) -> Result<(), String> {
    of_loop(dir).map_or(Ok(()), |place| keep_moves(dir, &place))
}

/// The epic of the loop `dir` is done at `now`: [`sweep`] removes its records in time.
///
/// # Errors
/// The mark can't be written.
pub(super) fn done(dir: &Path, now: i64) -> Result<(), String> {
    of_loop(dir).map_or(Ok(()), |place| mark(&place, now))
}

/// As [`done`], for the epic with `key`, whose loop may be gone.
///
/// # Errors
/// The mark can't be written.
pub(super) fn closed(key: &str, now: i64) -> Result<(), String> {
    mark(&state_dir()?.join(state_name(key)).join(RECORDS), now)
}

/// Say in `place`, if it is there, that the epic is done. The first time counts.
fn mark(place: &Path, now: i64) -> Result<(), String> {
    let mark = place.join(DONE);
    if !place.is_dir() || mark.exists() {
        return Ok(());
    }
    write_atomic(&mark, &format!("{now}\n"))
}

/// Remove the records of each epic that was done [`KEPT_S`] before `now`. What can't be
/// removed is named, and tried again when the next loop ends.
pub(super) fn sweep(now: i64) -> Vec<String> {
    let all = state_dir().and_then(|dir| match fs::read_dir(&dir) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(failed(&dir, &error)),
        Ok(all) => (all.collect::<Result<Vec<_>, _>>()).map_err(|error| failed(&dir, &error)),
    });
    let all = match all {
        Ok(all) => all,
        Err(why) => return vec![why],
    };
    // Anything else there, and what a link leads to, is another owner's.
    let epics = all.iter().filter(|epic| {
        is_epic(&epic.file_name()) && epic.file_type().is_ok_and(|kind| kind.is_dir())
    });
    epics
        .filter_map(|epic| clear(&epic.path(), now).err())
        .collect()
}

/// Remove the records in the folder `epic` once they are due at `now`, and what is left of
/// an earlier removal. They get another name first, so a loop that starts meanwhile finds
/// all of them or nothing.
fn clear(epic: &Path, now: i64) -> Result<(), String> {
    let (place, aside) = (epic.join(RECORDS), epic.join(format!("{RECORDS}-removed")));
    let is_due = || {
        let mark = place.join(DONE);
        let Some(done) = read_optional_text(&mark)? else {
            return Ok(false);
        };
        let done = done.trim().parse::<i64>();
        let done = done.map_err(|_| format!("{} holds no time", mark.display()))?;
        Ok::<_, String>(now.saturating_sub(done) > KEPT_S)
    };
    let is_left = || aside.symlink_metadata().is_ok();
    if !is_due()? && !is_left() {
        return Ok(());
    }
    let _lock = lock(epic)?;
    let remove = || fs::remove_dir_all(&aside).map_err(|error| failed(&aside, &error));
    if is_left() {
        remove()?;
    }
    // The epic may have gone on before the lock was had.
    if is_due()? {
        fs::rename(&place, &aside).map_err(|error| failed(&place, &error))?;
        remove()?;
    }
    Ok(())
}

fn failed(path: &Path, error: &io::Error) -> String {
    format!("{}: {error}", path.display())
}
