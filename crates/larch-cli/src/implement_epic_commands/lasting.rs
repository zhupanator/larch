//! Where the records of an epic are that outlast the loop's temporary directory
//! (#10677, #10678): those of its final review, the words that runs withheld, and what no
//! forge may hold of a step (#10719).
//!
//! They are in `records` of the epic's folder in larch's state directory, for the
//! user alone. `loop-start` of protocol 3 names it in the loop's file [`LASTING`],
//! and whoever needs it reads it there. A loop that an earlier larch began with the
//! records of its review has no such file, and keeps them in its own directory.

use super::{
    Run, all_file_names, bindings::state_dir, epic_snapshot, lifting::loop_dir,
    recording::RecordLock, relocating::relocations, removing::Entry, write_atomic,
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
    os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _},
    path::{Path, PathBuf},
};

/// The loop's file that names the place.
const LASTING: &str = "lasting";
/// The place, in the epic's folder of larch's state directory.
const RECORDS: &str = "records";
/// In the place: a folder for each run that withheld words, by the run's name.
const WORDS: &str = "words";
/// In the place: a folder for each step that has what no forge may hold of it, by its name.
const STEPS: &str = "steps";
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

/// Whether `path` is where an epic's records are in larch's state directory, and no link
/// to another folder.
fn is_place(path: &Path) -> bool {
    let epic = path.parent();
    path.file_name().is_some_and(|name| name == RECORDS)
        && epic.and_then(Path::file_name).is_some_and(is_epic)
        && state_dir().is_ok_and(|state| epic.and_then(Path::parent) == Some(state.as_path()))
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

/// As [`steps`], of the loop in `dir`.
pub(super) fn all_steps(dir: &Path) -> Option<PathBuf> {
    Some(of_loop(dir)?.join(STEPS))
}

/// The folder with one for each step that [`keep`] has files of.
pub(super) fn steps(run: &Run) -> Option<PathBuf> {
    Some(of(run)?.join(STEPS))
}

/// Keep `text`, which no forge may hold, as the file `name` of `step` for later runs too:
/// where it is. `None` for a loop that an earlier larch began.
///
/// # Errors
/// It can't be written.
pub(super) fn keep(
    run: &Run,
    step: &str,
    (name, text): (&str, &str),
) -> Result<Option<PathBuf>, String> {
    let Some(steps) = steps(run) else {
        return Ok(None);
    };
    let (own, file) = (steps.join(step), steps.join(step).join(name));
    for folder in [&steps, &own] {
        own_folder(folder)?;
    }
    write_atomic(&file, text)?;
    Ok(Some(file))
}

/// The files that [`keep`] has of `step`, whichever run kept them.
///
/// # Errors
/// Nobody can tell which there are.
pub(super) fn kept(run: &Run, step: &str) -> Result<Vec<PathBuf>, String> {
    let Some(steps) = steps(run) else {
        return Ok(Vec::new());
    };
    let own = steps.join(step);
    if !is_folder(&steps)? || !is_folder(&own)? {
        return Ok(Vec::new());
    }
    let names = all_file_names(&own).map_err(|error| failed(&own, &error))?;
    Ok(names.iter().map(|name| own.join(name)).collect())
}

/// Name the place of the epic with `key` in the loop `dir`, where a new loop finds
/// what an earlier one kept. Records that are in `dir` stay there.
///
/// # Errors
/// What can't be read or written.
pub(super) fn begin(dir: &Path, key: &str) -> Result<(), String> {
    let epic = state_dir()?.join(state_name(key));
    let place = epic.join(RECORDS);
    match of_loop(dir) {
        Some(named) if named != place => return Err(misnamed(dir)),
        None if epic_snapshot::in_loop(dir).exists() => return Ok(()),
        _ => {}
    }
    own_folder(&epic)?;
    let _lock = lock(&epic)?;
    own_folder(&place)?;
    super::ledger::remove_file(&place.join(DONE))?;
    keep_moves(dir, &place, true)?;
    write_atomic(&dir.join(LASTING), &format!("{}\n", place.display()))
}

fn misnamed(dir: &Path) -> String {
    let file = dir.join(LASTING);
    format!("{} doesn't name the records of this epic", file.display())
}

/// Whether there is a folder at `path`.
///
/// # Errors
/// Nobody can tell, or anything else is there: a link leads to what isn't larch's.
pub(super) fn is_folder(path: &Path) -> Result<bool, String> {
    match path.symlink_metadata() {
        Ok(found) if found.is_dir() => Ok(true),
        Ok(_) => Err(format!("{} is no folder", path.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(failed(path, &error)),
    }
}

/// Have a folder at `path` that is the user's alone.
pub(super) fn own_folder(path: &Path) -> Result<(), String> {
    if !is_folder(path)? {
        let made = (fs::DirBuilder::new().recursive(true).mode(0o700)).create(path);
        made.map_err(|error| failed(path, &error))?;
    }
    // The folder that was opened gets them, whatever stands at its name by then.
    let flags = nix::libc::O_DIRECTORY | nix::libc::O_NOFOLLOW;
    (fs::OpenOptions::new().read(true).custom_flags(flags))
        .open(path)
        .and_then(|folder| folder.set_permissions(fs::Permissions::from_mode(0o700)))
        .map_err(|error| failed(path, &error))
}

/// See that the loop `dir` and `place` record the same changes of name: those of the one
/// that knows more, since the records name the epic as it was when they were written. Only
/// with `write` the other one gets them.
///
/// # Errors
/// They contradict each other, or one can't be read or written.
fn keep_moves(dir: &Path, place: &Path, write: bool) -> Result<(), String> {
    let (own, lasting) = (relocations(dir)?, relocations(place)?);
    let moves = |all: &[Relocation]| -> Vec<(String, String, u64)> {
        let done = all.iter().filter(|one| one.done);
        done.map(|one| (one.from.clone(), one.to.clone(), one.id))
            .collect()
    };
    let (ours, theirs) = (moves(&own), moves(&lasting));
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
    if !write {
        return Ok(());
    }
    let text: String = all.iter().map(Relocation::line).collect();
    write_atomic(&to.join(RELOCATIONS), &text)
}

/// Held while the records in `epic`, its folder of larch's state directory, are begun or
/// removed.
fn lock(epic: &Path) -> Result<RecordLock, String> {
    RecordLock::take(epic.join(format!("{RECORDS}.lock")), RECORDS, "-")
}

/// Where the records of the loop `dir` go when its epic, with the key `old`, gets the key
/// `new`: from and to. None when nothing is to be moved, or was before.
///
/// # Errors
/// The loop names another place, or there are records under `new` already.
pub(super) fn to_move(
    dir: &Path,
    (old, new): (&str, &str),
) -> Result<Option<(PathBuf, PathBuf)>, String> {
    let Some(from) = of_loop(dir) else {
        return Ok(None);
    };
    let state = state_dir()?;
    let of = |key| state.join(state_name(key)).join(RECORDS);
    let to = of(new);
    if from == to {
        return Ok(None);
    }
    if from != of(old) {
        return Err(misnamed(dir));
    }
    if is_folder(&from)? && is_folder(&to)? {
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
        own_folder(to.parent().unwrap_or(to))?;
        fs::rename(from, to).map_err(|error| failed(from, &error))?;
        super::relocating::wrote()?;
    }
    write_atomic(&dir.join(LASTING), &format!("{}\n", to.display()))
}

/// Whether an earlier [`relocate`] broke off once the records were at `to`, and before the
/// loop named that.
///
/// # Errors
/// Nobody can tell whether one of them is there.
pub(super) fn broke_off((from, to): (&Path, &Path)) -> Result<bool, String> {
    Ok(!is_folder(from)? && is_folder(to)?)
}

/// As [`keep_moves`], for the place that the loop `dir` names.
///
/// # Errors
/// As [`keep_moves`].
pub(super) fn note_moves(dir: &Path, write: bool) -> Result<(), String> {
    of_loop(dir).map_or(Ok(()), |place| keep_moves(dir, &place, write))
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
    if !is_folder(place.parent().unwrap_or(place))? || !is_folder(place)? {
        return Ok(());
    }
    let mark = place.join(DONE);
    match mark.symlink_metadata() {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            write_atomic(&mark, &format!("{now}\n"))
        }
        Err(error) => Err(failed(&mark, &error)),
    }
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
    let epics = all.iter().filter(|epic| is_epic(&epic.file_name()));
    epics
        .filter_map(|epic| match epic.file_type() {
            Ok(kind) if kind.is_dir() => clear(&epic.path(), now).err(),
            Ok(_) => None,
            Err(error) => Some(failed(&epic.path(), &error)),
        })
        .collect()
}

/// Remove the records in the folder `epic` once they are due at `now`, and what is left of
/// an earlier removal. They get another name first, so a loop that starts meanwhile finds
/// all of them or nothing.
fn clear(epic: &Path, now: i64) -> Result<(), String> {
    let (place, aside) = (epic.join(RECORDS), epic.join(format!("{RECORDS}-removed")));
    let is_due = || {
        let mark = place.join(DONE);
        if !is_folder(&place)? {
            return Ok(false);
        }
        if mark.is_symlink() {
            return Err(format!("{} is a link", mark.display()));
        }
        let Some(done) = read_optional_text(&mark)? else {
            return Ok(false);
        };
        let done = done.trim().parse::<i64>();
        let done = done.map_err(|_| format!("{} holds no time", mark.display()))?;
        Ok::<_, String>(now.saturating_sub(done) > KEPT_S)
    };
    if !is_folder(&aside)? && !is_due()? {
        return Ok(());
    }
    let _lock = lock(epic)?;
    let remove = || {
        let found = Entry::find(epic.parent().unwrap_or(epic), &aside)?.open()?;
        found.remove(None).map_err(|error| failed(&aside, &error))
    };
    if is_folder(&aside)? {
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
