//! The final review of an epic whose records are lost (#10677).
//!
//! Its records are on one machine alone. Without them nobody can say what was met, so
//! larch begins the review anew, with its first cycle, as often as they are lost. Steps
//! that land a repair stay what they are, steps of the epic. What the epic shows of the
//! lost review is handed to the new one.

use super::{Run, epic_snapshot::folder, progress, recording::StateLock, steps, write_atomic};
use crate::review_engine_commands::child_rounds::names;
use larch_core::{
    implement_epic::{
        phases::{Phase, Position, lost},
        repair_children::retired,
    },
    read_optional_text,
};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

/// The file in the folder of the records that says which review they are of.
const REVIEW: &str = "review";

/// How the folder is named, before the number of its review, that has what was left of a
/// lost one.
const LOST: &str = "epic-review-lost-";

/// The run file of the reviews whose records its session had, a number each line.
const HAD: &str = "reviews-had";

/// The number in the name of a folder that [`set_aside`] made.
fn set_aside_as(name: &str) -> Option<u32> {
    let named = name.strip_prefix(LOST)?;
    let (number, again) = named.split_once('.').unwrap_or((named, "2"));
    again.parse::<u32>().ok()?;
    number.parse().ok()
}

/// The folders of the lost reviews beside `folder`, that of the present one, by number.
fn lost_ones(folder: &Path) -> Result<Vec<(u32, PathBuf)>, String> {
    let beside = folder.parent().unwrap_or(folder);
    let found = names(beside)?.into_iter();
    Ok(found
        .filter_map(|name| Some((set_aside_as(&name)?, beside.join(name))))
        .filter(|(_, at)| at.is_dir() && !at.is_symlink())
        .collect())
}

/// The number that the records in `folder` give their review, if they do.
fn own_number(folder: &Path) -> Result<Option<u32>, String> {
    let text = read_optional_text(&folder.join(REVIEW))?;
    Ok(text.and_then(|text| text.trim().parse().ok()))
}

/// The folders with records of the epic's reviews, each with the number of its review:
/// `folder`, of the `present` one, and those set aside (#10725).
///
/// # Errors
/// What can't be read.
pub(super) fn all(folder: &Path, present: u32) -> Result<Vec<(u32, PathBuf)>, String> {
    let mut found = lost_ones(folder)?;
    found.push((present, folder.to_owned()));
    // A launch goes by the same number before its review is set aside and after.
    for (number, at) in &mut found {
        *number = own_number(at)?.unwrap_or(*number);
    }
    Ok(found)
}

/// The session of `run` has the records of the epic's present review at hand.
///
/// # Errors
/// What can't be read or written.
pub(super) fn had(run: &Run) -> Result<(), String> {
    let (known, review) = (run.read_kept(HAD)?, progress::review(run)?.to_string());
    if known.lines().any(|line| line == review) {
        return Ok(());
    }
    run.write(HAD, &format!("{known}{review}\n"))
}

/// Whether nothing is left of a review whose records the session of `run` had: what it
/// launched there is on no record then.
///
/// # Errors
/// What can't be read.
pub(super) fn launches_gone(run: &Run) -> Result<bool, String> {
    let (folder, had) = (folder(run), run.read_kept(HAD)?);
    let mut left: Vec<u32> = (lost_ones(&folder)?.into_iter())
        .map(|(number, _)| number)
        .collect();
    if is_there(&folder)? {
        left.push(own_number(&folder)?.unwrap_or(progress::review(run)?));
    }
    let mut had = had.lines().filter_map(|line| line.parse().ok());
    Ok(had.any(|number| !left.contains(&number)))
}

/// Whether anything is at `path`.
fn is_there(path: &Path) -> Result<bool, String> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// The records of the epic's review begin in `run`: kept right before the epic leaves its
/// children, so that from then on their absence is a loss.
///
/// # Errors
/// What can't be read or written.
pub(super) fn begins(run: &Run) -> Result<(), String> {
    let folder = folder(run);
    fs::create_dir_all(&folder).map_err(|error| format!("{}: {error}", folder.display()))?;
    let review = progress::review(run)?;
    write_atomic(&folder.join(REVIEW), &format!("{review}\n"))
}

/// Whether the records of the review that the epic of `run` is in, at `at`, are gone.
///
/// # Errors
/// They are there and can't be read. That is damage, and no loss.
pub(super) fn is_lost(run: &Run, at: Position) -> Result<bool, String> {
    if at.phase == Phase::Children {
        return Ok(false);
    }
    let (folder, review) = (folder(run), progress::review(run)?);
    let path = folder.join(REVIEW);
    if let Some(text) = read_optional_text(&path)? {
        let of: u32 =
            (text.trim().parse()).map_err(|_| format!("{} names no review", path.display()))?;
        return Ok(of != review);
    }
    // An earlier larch wrote no such file.
    Ok(review > 1 || !is_there(&folder.join("cycle-1"))?)
}

/// What each hand-back says of the reviews of `run` that were lost, if any was. The
/// number of the present one tells of them, so no break between two sessions hides one.
///
/// # Errors
/// As [`progress::review`].
pub(super) fn told(run: &Run) -> Result<Vec<String>, String> {
    Ok((1..progress::review(run)?).map(lost).collect())
}

/// Set aside what is left in `folder` of the lost `review`. It counts for nothing but what
/// its launches cost.
fn set_aside(folder: &Path, review: u32) -> Result<(), String> {
    let mut aside = folder.with_file_name(format!("{LOST}{review}"));
    for again in 2.. {
        if !is_there(folder)? {
            break;
        }
        if !is_there(&aside)? {
            let moved = fs::rename(folder, &aside);
            moved.map_err(|error| format!("{}: {error}", folder.display()))?;
        }
        aside = folder.with_file_name(format!("{LOST}{review}.{again}"));
    }
    Ok(())
}

/// Begin the review of `run` anew, which lost its records at `at`. Done again after a
/// break, it does what is left.
///
/// # Errors
/// What can't be read, moved or written.
pub(super) fn again(run: &Run, at: Position) -> Result<(), String> {
    let (folder, review) = (folder(run), progress::review(run)?);
    set_aside(&folder, review)?;
    {
        let _lock = StateLock::take(run, "repairs")?;
        let mut table = run.table()?;
        for step in &mut table.steps {
            step.note = retired(&step.note, review);
        }
        run.save_table(&table)?;
    }
    let place = format!("the final review, review {review} at {at}");
    let anomalies = run.read_kept("anomalies.md")?;
    if !anomalies.contains(&format!("Where: {place}\n")) {
        steps::log_anomaly(
            run,
            &lost(review),
            &place,
            "begins the review anew",
            "- the machine lost them, no bug of the skill",
        )?;
    }
    progress::again(run)
}
