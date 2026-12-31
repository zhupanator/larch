//! The PR that did a step's work before the step (`step already-done`), kept
//! in the step's note (#9971).
//!
//! The entry is saved with the step's move to `done`, so an operation whose
//! comment or status failed can be made again and finish them. A step moved so
//! by an earlier larch has none, and its operation made again is refused.

use super::{
    lift::{note_parts, with_note},
    ops::Op,
    table::{Step, StepState, is_change_ref},
};

const ENTRY: &str = "already done by ";

fn parse(part: &str) -> Option<&str> {
    part.strip_prefix(ENTRY).filter(|pr| is_change_ref(pr))
}

/// Whether `part` of a note is such an entry.
#[must_use]
pub fn is_entry(part: &str) -> bool {
    parse(part).is_some()
}

/// The PR that `note` names.
#[must_use]
pub fn of(note: &str) -> Option<&str> {
    note_parts(note).find_map(parse)
}

/// `note` with `pr` as the one that did the work.
#[must_use]
pub fn noted(note: &str, pr: &str) -> String {
    let entry = format!("{ENTRY}{pr}");
    if is_entry(&entry) {
        with_note(note, &entry)
    } else {
        note.to_owned()
    }
}

/// Whether `op` is the one that `step` is already done by.
#[must_use]
pub fn again(step: &Step, op: &Op) -> bool {
    matches!(op, Op::AlreadyDone(pr) if step.state == StepState::Done
        && of(&step.note).is_some_and(|saved| saved.eq_ignore_ascii_case(pr)))
}

/// The note of `step`, whose saved row is `saved`, with the entry of that one
/// while the step stays done: a note is free text that many commands write.
#[must_use]
pub fn kept(saved: Option<&Step>, step: &Step) -> String {
    match saved.and_then(|saved| of(&saved.note)) {
        Some(pr) if step.state == StepState::Done && of(&step.note) != Some(pr) => {
            noted(&step.note, pr)
        }
        _ => step.note.clone(),
    }
}
