//! A round's calls that were cut off after their launch (#9799, #10100).
//!
//! Whether such a call's CLI ran and was paid for is not known, so neither
//! `review-first` nor `review-panel` makes it again by itself: it is held as
//! `uncertain` until the owner counts it as a failed attempt. One whose answer
//! was saved is recorded as answered instead.

use super::sorting::NO_WORD;
use crate::implement_epic_commands::{
    outstanding::{self, Known, Outstanding},
    read_optional_file,
    round_files::write_durable,
    work::usage_rows,
};
use larch_core::implement_epic::{
    calls::Calls,
    checks::Files,
    cost::cli::{LOST, UsageRow},
    inputs::{self, Inputs},
    panel_answer,
    panel_pins::{Cli, Role},
    panel_sessions::{Writer, writer_file},
};
use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

/// How long a round waits for a call another command has under way.
const UNDER_WAY: Duration = Duration::from_mins(30);

/// A call of the round whose process ended with no word of its outcome.
pub struct Lost {
    /// The reviewer whose part it fills, or the judge.
    pub who: String,
    pub row: UsageRow,
}

impl Lost {
    /// The attempt's number.
    fn attempt(&self) -> Result<u8, String> {
        let attempt = &self.row.attempt;
        attempt
            .parse()
            .map_err(|_| format!("attempt `{attempt}` of {} is no number", self.who))
    }

    /// Its `uncertain` line; `how` is the way on.
    pub fn line(&self, how: &str) -> String {
        format!(
            "uncertain {} attempt {} of {}: {NO_WORD}, so its CLI may have run and been paid for: count it as a failed attempt {how}, which goes on with what is left",
            self.who, self.row.attempt, self.row.start
        )
    }
}

/// Why a `--spent` that names `who` is refused.
pub fn none_uncertain(who: &str, round: u32) -> String {
    format!("{who} has no uncertain call in round {round}: leave its --spent out")
}

/// Write how the lost call `one` of a reviewer in round `round` ended, in the
/// round's own evidence, so that every reader counts it once.
///
/// # Errors
/// The round has no record, or the file could not be written.
pub fn write_end(
    dir: &Path,
    files: &Files,
    round: u32,
    one: &Lost,
    result: &str,
) -> Result<(), String> {
    let record = files
        .get(&Inputs::file(round))
        .ok_or_else(|| format!("round {round} has no {}", Inputs::file(round)))?;
    let (file, text) = inputs::ended_call(
        record,
        (round, &one.who),
        (one.row.reviewer.as_str(), one.attempt()?),
        (&one.row.start, &one.row.end),
        result,
    );
    write_durable(dir, &file, text.as_bytes(), None)
}

/// A reviewer's lost call that no ended call's file settles.
pub struct Cut {
    pub row: UsageRow,
    /// Whose part it filled; each whose it may be, where nothing says which.
    pub fits: Vec<String>,
}

impl Cut {
    /// It as `who`'s.
    pub fn of(&self, who: &str) -> Lost {
        Lost {
            who: who.to_owned(),
            row: self.row.clone(),
        }
    }
}

/// The cut-off calls among `rows` of round `round` and `role`, a review or a
/// check, the oldest first, whose part each filled by `parts` ([`lost_parts`]).
/// One those do not name, an older larch's or one carried from another run,
/// fits each of `asked`, a reviewer and the CLI that answers for it, whose due
/// attempt by `calls` it is; one that fits none is left out.
pub(in crate::implement_epic_commands) fn cut_off(
    (rows, parts): (&[UsageRow], &[Known]),
    (files, calls): (&Files, &Calls<'_>),
    (role, round): (Role, u32),
    asked: &[(&str, Cli)],
) -> Vec<Cut> {
    let mut cut = Vec::new();
    for (row, who) in unended((rows, parts), files, (role, round)) {
        let fits: Vec<String> = who.map_or_else(
            || {
                (asked.iter())
                    .filter(|(of, by)| {
                        *by == row.reviewer
                            && (calls.due(of, by.as_str()))
                                .is_some_and(|due| due.to_string() == row.attempt)
                    })
                    .map(|(of, _)| (*of).to_owned())
                    .collect()
            },
            |who| vec![who],
        );
        if !fits.is_empty() {
            let row = row.clone();
            cut.push(Cut { row, fits });
        }
    }
    // Calls cut off together are settled in no order.
    cut.sort_by(|one, other| one.row.start.cmp(&other.row.start));
    cut
}

/// The lost calls that no ended call's file settles, and whose part each
/// filled, where that is known: a review's row names it. Two calls of one CLI
/// that began in one second are told apart by that alone, and where it is not
/// known by their number.
fn unended<'a>(
    (rows, parts): (&'a [UsageRow], &[Known]),
    files: &Files,
    (role, round): (Role, u32),
) -> Vec<(&'a UsageRow, Option<String>)> {
    let named = round.to_string();
    let same = |one: &UsageRow, row: &UsageRow| {
        (one.reviewer, &one.attempt, &one.start) == (row.reviewer, &row.attempt, &row.start)
    };
    let of_round = |row: &UsageRow| row.role == role && row.round == named;
    let of: Vec<&UsageRow> = rows.iter().filter(|row| of_round(row)).collect();
    let ended = |row: &UsageRow| -> Vec<&str> {
        inputs::ended(files, round)
            .filter(|call| {
                !call.ran_none
                    && call.by == row.reviewer.as_str()
                    && call.attempt == row.attempt
                    && call.start == row.start
            })
            .map(|call| call.reviewer)
            .collect()
    };
    let mut parts: Vec<&Known> = (parts.iter())
        .filter(|part| of_round(&part.row) && !ended(&part.row).contains(&part.reviewer.as_str()))
        .collect();
    let mut left: Vec<(&UsageRow, Option<String>)> = Vec::new();
    for row in of.iter().filter(|row| row.status == LOST) {
        let all = of.iter().filter(|one| same(one, row)).count();
        let taken = left.iter().filter(|(one, _)| same(one, row)).count();
        if taken + ended(row).len() < all {
            let who = if role == Role::Review {
                Some(row.reviewer.as_str().to_owned())
            } else {
                (parts.iter().position(|part| same(&part.row, row)))
                    .map(|at| parts.remove(at).reviewer.clone())
            };
            left.push((row, who));
        }
    }
    left
}

/// Those of `cut` whose own answer is saved, each reviewer's newest: the answer
/// is there, its writer record names the CLI, and no call of `calls` that began
/// as late gave it: one that began before gave an answer since set aside.
/// A CLI starts only where no answer is, so it is the newest lost call's.
///
/// # Errors
/// A writer record that can't be read.
pub fn saved(
    dir: &Path,
    (files, calls): (&Files, &Calls<'_>),
    round: u32,
    cut: &[Cut],
) -> Result<Vec<Lost>, String> {
    let mut saved: Vec<Lost> = Vec::new();
    for one in cut.iter().rev() {
        let by = one.row.reviewer.as_str();
        for who in &one.fits {
            let answer = panel_answer::file_name(Role::Review, &round.to_string(), who);
            if saved.iter().any(|had| had.who == *who)
                || !files.contains_key(&answer)
                || calls
                    .answer_started(who, by)
                    .is_some_and(|start| start >= one.row.start.as_str())
            {
                continue;
            }
            let writer = read_optional_file(&dir.join(writer_file(&answer)))?;
            if Writer::parse(&writer).is_some_and(|writer| writer.cli == by) {
                saved.push(one.of(who));
                break;
            }
        }
    }
    Ok(saved)
}

/// Record each of the `saved` calls as answered: its answer is there, and is
/// then posted with no CLI started.
///
/// # Errors
/// As [`write_end`].
pub fn keep_saved(dir: &Path, files: &Files, round: u32, saved: &[Lost]) -> Result<(), String> {
    for one in saved {
        write_end(dir, files, round, one, "ok")?;
    }
    Ok(())
}

/// Whose part each lost check call filled, the lost calls that `left` could not
/// record among them. A failed one of the same CLI, attempt and second is
/// another's.
///
/// # Errors
/// As [`outstanding::lost_parts`].
pub(in crate::implement_epic_commands) fn lost_parts(
    dir: &Path,
    left: &Outstanding,
) -> Result<Vec<Known>, String> {
    let mut parts = outstanding::lost_parts(dir)?;
    for call in &left.unrecorded {
        if call.row.status == LOST && !parts.contains(call) {
            parts.push(call.clone());
        }
    }
    Ok(parts)
}

/// The step's usage rows, those `left` could not record among them.
///
/// # Errors
/// A call's record or the usage that can't be read: it may be a lost call.
pub(in crate::implement_epic_commands) fn all_rows(
    dir: &Path,
    left: Outstanding,
) -> Result<Vec<UsageRow>, String> {
    if left.unread {
        return Err(format!(
            "nobody is called while an earlier call's record can't be read: {}",
            left.unsettled.join("; ")
        ));
    }
    let mut rows = usage_rows(dir)?;
    rows.extend(left.unrecorded.into_iter().map(|call| call.row));
    Ok(rows)
}

/// Settle the usage of the calls that ended, once none of the round is under
/// way: another command's call may still answer. What could not be settled.
///
/// # Errors
/// A call still under way after [`UNDER_WAY`], `verb` then being the command
/// to run again.
pub(in crate::implement_epic_commands) fn settled(
    dir: &Path,
    round: u32,
    verb: &str,
) -> Result<Outstanding, String> {
    let until = Instant::now()
        + if cfg!(test) {
            Duration::ZERO
        } else {
            UNDER_WAY
        };
    let named = round.to_string();
    loop {
        let left = outstanding::settle(dir);
        let Some(call) = left.running.iter().find(|call| call.row.round == named) else {
            return Ok(left);
        };
        if Instant::now() >= until {
            return Err(format!(
                "a call of {} for round {round} is still under way, started {}: run {verb} again once it ended",
                call.reviewer, call.row.start
            ));
        }
        thread::sleep(Duration::from_secs(2));
    }
}
