//! The one line of a step's log that a later one replaces (#9800): a round's
//! `triage` line, which a triage corrected before its first use gives again.
//!
//! Each writer of a log holds the file's own lock, so that no line is lost
//! while the file is replaced by a corrected one.

use super::{Run, checkpoint, read_optional_file, steps, write_atomic};
use larch_core::{
    HeldFile,
    implement_epic::{
        settle, timeline,
        timeline::{Text, Triage},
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

/// The round of the `triage` log line `line`, and its text.
fn triage_of(line: &str) -> Option<(u32, &str)> {
    let (_, text) = line.strip_prefix("- ")?.split_once(" triage: ")?;
    match timeline::parse("triage", text) {
        Ok(Some(Text::Triage(triage))) => Some((triage.round, text)),
        _ => None,
    }
}

/// Write `triage` into the step's log: the round's one line. The same line is
/// left as it is, and another outcome of the round takes its place.
///
/// # Errors
/// Names a log that can't be read or written.
pub(super) fn triage(run: &Run, step: &str, triage: &Triage) -> Result<(), String> {
    let path = run.step_dir(step)?.join("log.md");
    let text = triage.to_string();
    let (mut file, _held) = open(&path)?;
    let log = read_optional_file(&path)?;
    let lines: Vec<&str> = log.lines().collect();
    let had = (lines.iter())
        .rposition(|line| triage_of(line).is_some_and(|(round, _)| round == triage.round));
    let Some(at) = had else {
        let line = timeline::line(&utc_now(), "triage", &text);
        return std::io::Write::write_all(&mut file, format!("{line}\n").as_bytes())
            .map_err(|error| format!("{}: {error}", path.display()));
    };
    let old = triage_of(lines[at]).map_or("", |(_, old)| old);
    if old == text {
        return Ok(());
    }
    let line = format!("{}{text}", lines[at].strip_suffix(old).unwrap_or_default());
    let mut kept: Vec<&str> = lines;
    kept[at] = &line;
    write_atomic(&path, &(kept.join("\n") + "\n"))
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
