//! The lines of a step's log that a later one replaces (#9800): a round's
//! `review` line, which a later call of the round gives again, and its `triage`
//! line, which a triage corrected before its first use does.
//!
//! Each writer of a log holds the file's own lock, so that no line is lost
//! while the file is replaced by a corrected one.

use super::{Run, checkpoint, read_optional_file, round_names, steps, write_atomic};
use larch_core::{
    HeldFile,
    implement_epic::{
        settle, timeline,
        timeline::{Review, Triage},
        utc_now,
    },
};
use std::{
    fs::{self, File},
    os::unix::fs::MetadataExt as _,
    path::Path,
};

/// The log at `path`, open to append to, and its lock. One replaced while the
/// lock was waited for is opened again.
///
/// # Errors
/// Names a log that can't be opened or locked.
pub(super) fn open(path: &Path) -> Result<(File, HeldFile), String> {
    let failed = |error: std::io::Error| format!("{}: {error}", path.display());
    loop {
        let file = File::options()
            .create(true)
            .append(true)
            .open(path)
            .map_err(failed)?;
        let held = HeldFile::lock(file.try_clone().map_err(failed)?).map_err(failed)?;
        let mine = file.metadata().map_err(failed)?;
        let there = match fs::metadata(path) {
            Ok(there) => there,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(failed(error)),
        };
        if (mine.dev(), mine.ino()) == (there.dev(), there.ino()) {
            return Ok((file, held));
        }
    }
}

/// The round of `line`, one of a log's `phase` lines, and its text. The phase
/// is one whose text starts with its round.
fn of_round<'a>(phase: &str, line: &'a str) -> Option<(u32, &'a str)> {
    let (had, text) = round_names::phase_and_text(line)?;
    let round = text.split(' ').next()?.parse().ok()?;
    (had == phase).then_some((round, text))
}

/// Write `text` into the step's log as round `round`'s one `phase` line. The
/// same line is left as it is, and another one of the round has its text
/// replaced.
///
/// # Errors
/// Names a log that can't be read or written.
fn put(run: &Run, step: &str, phase: &str, (round, text): (u32, &str)) -> Result<(), String> {
    let path = run.step_dir(step)?.join("log.md");
    let (mut file, _held) = open(&path)?;
    let log = read_optional_file(&path)?;
    let mut lines: Vec<&str> = log.lines().collect();
    let had = lines.iter().enumerate().rev().find_map(|(at, line)| {
        let (of, old) = of_round(phase, line)?;
        (of == round).then_some((at, old))
    });
    let Some((at, old)) = had else {
        let line = timeline::line(&utc_now(), phase, text);
        return std::io::Write::write_all(&mut file, format!("{line}\n").as_bytes())
            .map_err(|error| format!("{}: {error}", path.display()));
    };
    if old == text {
        return Ok(());
    }
    let line = format!("{}{text}", lines[at].strip_suffix(old).unwrap_or_default());
    lines[at] = &line;
    write_atomic(&path, &(lines.join("\n") + "\n"))
}

/// Write `triage` into the step's log: the round's one line.
///
/// # Errors
/// As [`put`].
pub(super) fn triage(run: &Run, step: &str, triage: &Triage) -> Result<(), String> {
    put(run, step, "triage", (triage.round, &triage.to_string()))
}

/// Write `review`, who answered a review or a check, into the step's log: the
/// round's one line.
///
/// # Errors
/// As [`put`].
pub(super) fn review(run: &Run, step: &str, review: &Review) -> Result<(), String> {
    put(run, step, "review", (review.round, &review.to_string()))
}

/// [`triage`] of round `round`, its counts those of the validated triage in the
/// step's directory. The caller knows that it is the one that counts on the PR.
///
/// # Errors
/// A triage `settle` refuses, and as [`triage`].
pub(super) fn triaged(run: &Run, step: &str, round: u32) -> Result<(), String> {
    let files = steps::settle_files(&run.step_dir(step)?)?;
    let (accepted, contested) =
        settle::triage_counts(round, &files, checkpoint::migrated(run, step))
            .map_err(|faults| faults.join("; "))?;
    let count = |n: usize| u32::try_from(n).map_err(|_| format!("{n} items of a triage"));
    let line = Triage {
        round,
        accepted: count(accepted)?,
        contested: count(contested)?,
    };
    triage(run, step, &line)
}
