//! The final review of an epic whose records are lost (#10677).
//!
//! Its records are on one machine alone. Without them nobody can say what was met, so
//! larch begins the review anew, with its first cycle, as often as they are lost. Steps
//! that land a repair stay what they are, steps of the epic. What the epic shows of the
//! lost review is handed to the new one.

use super::{
    Run, epic_snapshot::folder, progress, recording::StateLock, repair_children::of_lost_review,
    steps, write_atomic,
};
use larch_core::{
    implement_epic::{
        phases::{Phase, Position, lost},
        repair_children::retired,
    },
    read_optional_text,
};
use std::{fs, io::ErrorKind, path::Path};

/// The file in the folder of the records that says which review they are of.
const REVIEW: &str = "review";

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

/// Begin the review of `run` anew, which lost its records at `at`. Done again after a
/// break, it does what is left.
///
/// # Errors
/// What can't be read, moved or written.
pub(super) fn again(run: &Run, at: Position) -> Result<(), String> {
    let (folder, review) = (folder(run), progress::review(run)?);
    // What is left of it counts for nothing.
    for number in 1.. {
        let aside = folder.with_file_name(format!("epic-review-lost-{number}"));
        if !is_there(&folder)? {
            break;
        }
        if !is_there(&aside)? {
            let moved = fs::rename(&folder, &aside);
            moved.map_err(|error| format!("{}: {error}", folder.display()))?;
        }
    }
    {
        let _lock = StateLock::take(run, "repairs")?;
        of_lost_review(run, review)?;
        let mut table = run.table()?;
        for step in &mut table.steps {
            step.note = retired(&step.note, review);
        }
        let mut moved = run.moved()?;
        for row in &mut moved {
            row.repairs = row.repairs.as_ref().map(|it| retired(it, review));
        }
        run.save_moved(&moved)?;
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
