//! A step under way that ends on the operator's word alone (#10700).
//!
//! The question is made of references, so the whole of it is one of a fixed form, and
//! another check of what the step repairs makes another question. The word ends the
//! step: it says nothing of the step's Done-when, and a finding stays open.

use super::{
    lift::{note_parts, with_note},
    operator_answers::END_STEP,
    table::{Step, WaitingKind, WaitingRow},
    waiting::question_number,
};

const ASKS: &str = "end-step ";
const ENTRY: &str = "ended by the operator ";

/// The question whether to end `step` of `issue`, which the check of the repairs of
/// cycle `check` found insufficient, if one did.
#[must_use]
pub fn question(step: &str, issue: &str, check: Option<u8>) -> String {
    let found = check.map_or_else(
        || "No check found it insufficient".to_owned(),
        |cycle| format!("The check of the repairs of cycle {cycle} found it insufficient"),
    );
    format!(
        "{ASKS}{step}: its issue is {issue}. {found}. End this step as it is, with no pull request? \"{END_STEP}\" ends it, and a finding that it was to repair stays open until a check reads what is there; \"hold\" or any other answer leaves the step as it is."
    )
}

/// The step that `why` asks about, where it is a [`question`], whole.
#[must_use]
pub fn asks_of(why: &str) -> Option<&str> {
    let (step, rest) = why.strip_prefix(ASKS)?.split_once(": its issue is ")?;
    let (issue, rest) = rest.split_once(". ")?;
    let cycle = rest
        .strip_prefix("The check of the repairs of cycle ")
        .and_then(|rest| rest.split_once(' '))
        .and_then(|(cycle, _)| cycle.parse().ok());
    let plain = |it: &str| !it.contains(char::is_whitespace);
    (plain(step) && plain(issue) && question(step, issue, cycle) == why).then_some(step)
}

/// The step that the listed `row` asks about: only a question does.
#[must_use]
pub fn asked(row: &WaitingRow) -> Option<&str> {
    (row.kind == WaitingKind::Question)
        .then(|| asks_of(&row.why))
        .flatten()
}

fn parse(part: &str) -> Option<&str> {
    let question = part.strip_prefix(ENTRY)?;
    question_number(question).map(|_| question)
}

/// Whether `part` of a note is such an entry.
#[must_use]
pub fn is_entry(part: &str) -> bool {
    parse(part).is_some()
}

/// The question whose answer ended `step`.
#[must_use]
pub fn of(step: &Step) -> Option<&str> {
    note_parts(&step.note).find_map(parse)
}

/// `note` with `question` as the one whose answer ended the step.
#[must_use]
pub fn noted(note: &str, question: &str) -> String {
    with_note(note, &format!("{ENTRY}{question}"))
}

/// What the step's issue and its log are told: that, and nothing of what was said.
#[must_use]
pub fn told(step: &str, question: &str) -> String {
    format!(
        "The operator ended step {step} ({question}), with no pull request. That doesn't say that its Done-when holds: a finding that it was to repair stays open until a check reads what is there."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_whole_question_is_one() {
        for check in [None, Some(2)] {
            let asked = question("b23", "a/app#7", check);
            assert_eq!(asks_of(&asked), Some("b23"));
            assert_eq!(asks_of(&format!("{asked} And?")), None);
            assert_eq!(
                asks_of(&asked.replace("a/app#7", "a/app#7 (its words)")),
                None
            );
            assert_eq!(asks_of(&asked.replace("insufficient", "lacking")), None);
        }
        assert_ne!(
            question("b23", "a/app#7", Some(1)),
            question("b23", "a/app#7", Some(2))
        );
    }
}
