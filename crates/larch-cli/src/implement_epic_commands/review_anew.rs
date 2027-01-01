//! The final review of an epic whose records are lost (#10677).
//!
//! Its records are on one machine alone. Without them nobody can say what was met, so
//! larch begins the review anew, with its first cycle, as often as they are lost. Steps
//! that land a repair stay what they are, steps of the epic. What the epic shows of the
//! lost review is handed to the new one.

use super::{Run, epic_snapshot::folder, progress, recording::StateLock, steps, write_atomic};
use crate::review_engine_commands::keeping::REVIEWS;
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

/// The file in such a folder with the number of the session that met the loss.
const MET_IN: &str = "lost-in";

/// The folders beside `folder`, that of the epic's review, with what was left of its lost
/// reviews, each with the number of its review. One of which nothing was left is there too.
///
/// # Errors
/// What can't be read.
pub(super) fn lost_ones(folder: &Path) -> Result<Vec<(u32, PathBuf)>, String> {
    let beside = folder.parent().unwrap_or(folder);
    let failed = |error| format!("{}: {error}", beside.display());
    let entries = match fs::read_dir(beside) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failed(error)),
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.map_err(failed)?;
        let name = entry.file_name();
        let named = name.to_str().and_then(|name| name.strip_prefix(LOST));
        let number = named.and_then(|it| it.split('.').next()?.parse().ok());
        if let Some(number) = number
            && entry.file_type().map_err(failed)?.is_dir()
        {
            found.push((number, entry.path()));
        }
    }
    found.sort();
    Ok(found)
}

/// Whether launches that the session `session` made in the epic's review may be on no
/// record: nothing is left of the conversations of a review that was lost in it or later.
///
/// # Errors
/// What can't be read.
pub(super) fn launches_gone(run: &Run, session: u32) -> Result<bool, String> {
    let (folder, lost) = (folder(run), lost_ones(&folder(run))?);
    for (_, aside) in &lost {
        let met = read_optional_text(&aside.join(MET_IN))?;
        let met: Option<u32> = met.and_then(|text| text.trim().parse().ok());
        if met.is_none_or(|met| met >= session) && !is_there(&aside.join(REVIEWS))? {
            return Ok(true);
        }
    }
    let Some(progress) = progress::of_run(run)? else {
        return Ok(false);
    };
    // A loss that this session has still to act on.
    Ok(is_lost(run, progress.position)?
        && !is_there(&folder.join(REVIEWS))?
        && lost.iter().all(|(number, _)| *number != progress.review))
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

/// Set aside what is left in `folder` of the lost `review` of `run`. It counts for nothing
/// but what its launches cost.
fn set_aside(run: &Run, folder: &Path, review: u32) -> Result<(), String> {
    let failed = |error| format!("{}: {error}", folder.display());
    let of_it = |(number, at)| (number == review).then_some(at);
    let mut asides: Vec<PathBuf> = (lost_ones(folder)?.into_iter()).filter_map(of_it).collect();
    if asides.is_empty() || is_there(folder)? {
        let mut aside = folder.with_file_name(format!("{LOST}{review}"));
        for more in 2.. {
            if !is_there(&aside)? {
                break;
            }
            aside = folder.with_file_name(format!("{LOST}{review}.{more}"));
        }
        if is_there(folder)? {
            fs::rename(folder, &aside).map_err(failed)?;
        } else {
            fs::create_dir_all(&aside).map_err(failed)?;
        }
        asides.push(aside);
    }
    for aside in asides {
        let met = aside.join(MET_IN);
        if !is_there(&met)? {
            write_atomic(&met, &format!("{}\n", run.session().0))?;
        }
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
    set_aside(run, &folder, review)?;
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
