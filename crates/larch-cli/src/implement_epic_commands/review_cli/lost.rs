//! A round's calls that were cut off after their launch (#9799, #10100).
//!
//! Whether such a call's CLI ran and was paid for is not known, so neither
//! `review-first` nor `review-panel` makes it again by itself: it is held as
//! `uncertain` until the owner counts it as a failed attempt.

use super::sorting::NO_WORD;
use crate::implement_epic_commands::{
    outstanding::{self, Outstanding},
    round_files::write_durable,
    work::usage_rows,
};
use larch_core::implement_epic::{
    checks::Files,
    cost::cli::{LOST, UsageRow},
    inputs::{self, Inputs},
    panel_pins::Role,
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

/// The lost calls among `rows` of round `round` and `role`, a review or a
/// check, that no ended call's file settles, the oldest first. A row names the
/// CLI that ran and not whose part it filled, so two calls of one CLI that
/// began in one second are told apart by their number alone.
pub fn unended<'a>(
    rows: &'a [UsageRow],
    files: &Files,
    (role, round): (Role, u32),
) -> Vec<&'a UsageRow> {
    let named = round.to_string();
    let key = |row: &UsageRow| (row.reviewer, row.attempt.clone(), row.start.clone());
    let of: Vec<&UsageRow> = rows
        .iter()
        .filter(|row| row.role == role && row.round == named)
        .collect();
    let mut left: Vec<&UsageRow> = Vec::new();
    for row in of.iter().filter(|row| row.status == LOST) {
        let same = of.iter().filter(|one| key(one) == key(row)).count();
        let ended = inputs::ended(files, round)
            .filter(|call| {
                !call.ran_none
                    && call.by == row.reviewer.as_str()
                    && call.attempt == row.attempt
                    && call.start == row.start
            })
            .count();
        let taken = left.iter().filter(|one| key(one) == key(row)).count();
        if taken + ended < same {
            left.push(row);
        }
    }
    left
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
