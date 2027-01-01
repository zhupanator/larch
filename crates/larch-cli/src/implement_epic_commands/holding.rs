//! What holds a step back from its merge (#10708): a row of the waiting list, or the
//! operator's hold that the session hasn't read yet. Each look of a landing asks here.

use super::{
    Run,
    granting::read_ledger,
    handles::{NO_LOOP, loop_of},
    ledger::{CANCELLATION, is_cancelled},
};
use larch_core::implement_epic::{
    evidence::Evidence,
    operator_answers::{self, Answered},
    origins::{HOLD, WORDS, parse_words},
    scheduler,
    table::{StateTable, Step, WaitingKind, WaitingRow},
};
use std::path::Path;

/// How the reason of a landing begins that a hold ended.
const HELD: &str = "it is held: ";

/// Why `step` of `table` may not merge now.
///
/// # Errors
/// The waiting list, or a record of the operator's words, can't be read: nobody knows then
/// whether it is held, so nothing merges.
pub(super) fn holds(run: &Run, table: &StateTable, step: &Step) -> Result<Option<String>, String> {
    let dir = loop_of(run)?;
    let dir = (dir != NO_LOOP).then(|| Path::new(&dir));
    if let Some(what) = dir.map(unread).transpose()?.flatten() {
        return Ok(Some(format!("{HELD}{what}")));
    }
    let mut rows = Vec::new();
    for row in run.waiting()? {
        if !is_own(dir, step, &row)? {
            rows.push(row);
        }
    }
    if !scheduler::held(table, &rows).contains(step.name.as_str()) {
        return Ok(None);
    }
    let by = rows.iter().filter(|row| row.holds.contains(&step.name));
    let by: Vec<&str> = by.map(|row| row.reference.as_str()).collect();
    let by = if by.is_empty() {
        "a person's step".to_owned()
    } else {
        by.join(", ")
    };
    Ok(Some(format!("{HELD}{by}")))
}

/// The operator's hold in the loop `dir` that no session has read yet.
///
/// # Errors
/// Names the record that can't be read.
pub(super) fn unread(dir: &Path) -> Result<Option<String>, String> {
    // A loop that isn't there has no words that are known to be none.
    if !dir.is_dir() {
        return Err(format!("{}: it is no directory", dir.display()));
    }
    let words = parse_words(&read_ledger(&dir.join(WORDS))?)?;
    let word = (words.iter()).find(|word| word.kind == HOLD && word.done == "-");
    Ok(word.map(|word| format!("the session hasn't read the operator's hold {}", word.word)))
}

/// Why nothing of the run in `dir` may merge now, whatever its step: the operator
/// cancelled its session, or the session hasn't read a hold of theirs.
///
/// # Errors
/// As [`holds`].
pub fn stops(dir: &Path) -> Result<Option<String>, String> {
    let run = Run {
        dir: dir.to_owned(),
    };
    if !dir.is_dir() {
        return Err(format!("{}: it is no directory", dir.display()));
    }
    if is_cancelled(&run)? {
        return Ok(Some(CANCELLATION.to_owned()));
    }
    let dir = loop_of(&run)?;
    if dir == NO_LOOP {
        return Ok(None);
    }
    Ok(unread(Path::new(&dir))?.map(|what| format!("{HELD}{what}")))
}

/// Whether a landing of `step` asked `row` itself: the approval, or the lift of it, that
/// one of its PRs owes. The forge, or the authorization, decides on those.
fn is_own(dir: Option<&Path>, step: &Step, row: &WaitingRow) -> Result<bool, String> {
    if row.kind == WaitingKind::Approval {
        return Ok(step.mr.contains(&row.reference));
    }
    let Some(pr) = operator_answers::lift_asked(&row.why) else {
        return Ok(false);
    };
    if row.kind != WaitingKind::Question || !step.mr.iter().any(|own| own == pr) {
        return Ok(false);
    }
    // The operator's "hold" in answer to it is no longer the landing's.
    let Some(dir) = dir else { return Ok(true) };
    let answered = Evidence::<Answered>::read(dir)?;
    Ok(!answered.is_held(pr))
}

/// Whether the reason `why` of a blocked landing is a hold: the step lands again, by
/// itself, once that has ended.
pub(super) fn is_held(why: &str) -> bool {
    why.starts_with(HELD)
}
