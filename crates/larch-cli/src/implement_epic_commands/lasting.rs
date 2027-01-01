//! Where the records of an epic are that outlast the loop's temporary directory
//! (#10677, #10678): those of its final review, and the words that runs withheld.
//!
//! They are in `records` of the epic's folder in larch's state directory, for the
//! user alone. `loop-start` of protocol 3 names it in the loop's file [`LASTING`],
//! and whoever needs it reads it there. A loop that an earlier larch began with the
//! records of its review has no such file, and keeps them in its own directory.

use super::{Run, bindings::state_dir, epic_snapshot, lifting::loop_dir, write_atomic};
use larch_core::{
    implement_epic::{ledger::state_name, relocation::RELOCATIONS},
    read_optional_text,
};
use std::{
    fs,
    io::{self, ErrorKind},
    os::unix::fs::DirBuilderExt as _,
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
    match fs::read_to_string(&file) {
        Ok(text) => Some(PathBuf::from(text.trim_end_matches('\n'))),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        // Nothing can be read below a file: whoever tries names it, and takes no
        // record for lost.
        Err(_) => Some(file),
    }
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
    let place = match of_loop(dir) {
        Some(place) => place,
        None if epic_snapshot::in_loop(dir).exists() => return Ok(()),
        None => state_dir()?.join(state_name(key)).join(RECORDS),
    };
    (fs::DirBuilder::new().recursive(true).mode(0o700))
        .create(&place)
        .map_err(|error| failed(&place, &error))?;
    super::ledger::remove_file(&place.join(DONE))?;
    keep_moves(dir, &place)?;
    write_atomic(&dir.join(LASTING), &format!("{}\n", place.display()))
}

/// Have the changes of name that the loop `dir` records in `place` too. A loop that has
/// none gets those of the one before it: the records name the epic as it was then.
fn keep_moves(dir: &Path, place: &Path) -> Result<(), String> {
    let (own, lasting) = (dir.join(RELOCATIONS), place.join(RELOCATIONS));
    let (from, to) = if own.exists() {
        (own, lasting)
    } else {
        (lasting, own)
    };
    read_optional_text(&from)?.map_or(Ok(()), |text| write_atomic(&to, &text))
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
    of_loop(dir)
        .filter(|place| place.is_dir())
        .map_or(Ok(()), |place| {
            write_atomic(&place.join(DONE), &format!("{now}\n"))
        })
}

/// Remove the records of each epic that was done [`KEPT_S`] before `now`. What can't be
/// removed is named, and tried again when the next loop ends.
pub(super) fn sweep(now: i64) -> Vec<String> {
    let Ok(epics) = state_dir().and_then(|dir| fs::read_dir(dir).map_err(|it| it.to_string()))
    else {
        return Vec::new();
    };
    // A file there is another owner's.
    let epics = epics.flatten().map(|epic| epic.path());
    let places = epics
        .filter(|epic| epic.is_dir())
        .map(|epic| epic.join(RECORDS));
    places
        .filter_map(|place| {
            let mark = place.join(DONE);
            let done = match read_optional_text(&mark) {
                Ok(text) => text?,
                Err(why) => return Some(why),
            };
            let Ok(done) = done.trim().parse::<i64>() else {
                return Some(format!("{} holds no time", mark.display()));
            };
            (now - done > KEPT_S)
                .then(|| remove(&place).err())
                .flatten()
        })
        .collect()
}

/// Remove `place`. It gets another name first, so a loop that starts meanwhile finds
/// all of it or nothing.
fn remove(place: &Path) -> Result<(), String> {
    let aside = place.with_file_name(format!("{RECORDS}-removed"));
    let gone = |result: io::Result<()>, path: &Path| match result {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(failed(path, &error)),
        _ => Ok(()),
    };
    gone(fs::remove_dir_all(&aside), &aside)?;
    gone(fs::rename(place, &aside), place)?;
    gone(fs::remove_dir_all(&aside), &aside)
}

fn failed(path: &Path, error: &io::Error) -> String {
    format!("{}: {error}", path.display())
}
