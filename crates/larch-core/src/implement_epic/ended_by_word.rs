//! A step under way that ends on the operator's word alone (#10700).
//!
//! The question is made of references, so the whole of it is one of a fixed form, and
//! another check of what the step repairs makes another question. The word ends the
//! step: it says nothing of the step's Done-when, and a finding stays open.

use super::{
    fell_short::is_check,
    lift::{note_parts, note_without, with_note},
    operator_answers::END_STEP,
    table::{Step, WaitingRow},
    unreviewed::asked_by,
    waiting::question_number,
};

const ASKS: &str = "end-step ";
const OF_ISSUE: &str = ": its issue is ";
const INSUFFICIENT: &str = " found it insufficient";
const ENTRY: &str = "ended by the operator ";
const OF: &str = " of ";

/// The question whether to end `step` of `issue`, which `check` found insufficient, if one
/// did: [`FellShort::check`](super::fell_short::FellShort::check).
#[must_use]
pub fn question(step: &str, issue: &str, check: Option<&str>) -> String {
    let found = check.map_or_else(
        || format!("No check{INSUFFICIENT}"),
        |check| format!("The {check}{INSUFFICIENT}"),
    );
    format!(
        "{ASKS}{step}{OF_ISSUE}{issue}. {found}. End this step as it is, with no pull request? \"{END_STEP}\" ends it, and a finding that it was to repair stays open until a check reads what is there; \"hold\" or any other answer leaves the step as it is."
    )
}

/// The step that `why` asks about, where it is a [`question`], whole.
#[must_use]
pub fn asks_of(why: &str) -> Option<&str> {
    let (step, rest) = why.strip_prefix(ASKS)?.split_once(OF_ISSUE)?;
    let (issue, rest) = rest.split_once(". ")?;
    let (check, _) = rest.split_once(INSUFFICIENT)?;
    let check = check.strip_prefix("The ").filter(|it| is_check(it));
    let plain = |it: &str| !it.contains(char::is_whitespace);
    (plain(step) && plain(issue) && question(step, issue, check) == why).then_some(step)
}

/// The step that the listed `row` asks about: only a question does.
#[must_use]
pub fn asked(row: &WaitingRow) -> Option<&str> {
    asked_by(row, asks_of)
}

/// What a step's note keeps of its end: the question whose answer ended it, and the
/// issue that this named.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Ended {
    pub question: String,
    pub issue: String,
}

impl Ended {
    fn parse(part: &str) -> Option<Self> {
        let (question, issue) = part.strip_prefix(ENTRY)?.split_once(OF)?;
        question_number(question)?;
        (!issue.contains(char::is_whitespace)).then(|| Self {
            question: question.to_owned(),
            issue: issue.to_owned(),
        })
    }

    /// `note` with this entry.
    #[must_use]
    pub fn noted(&self, note: &str) -> String {
        with_note(note, &format!("{ENTRY}{}{OF}{}", self.question, self.issue))
    }
}

/// Whether `part` of a note is such an entry.
#[must_use]
pub fn is_entry(part: &str) -> bool {
    Ended::parse(part).is_some()
}

/// How the operator ended `step`.
#[must_use]
pub fn of(step: &Step) -> Option<Ended> {
    note_parts(&step.note).find_map(Ended::parse)
}

/// `text`, the new note of the step that `saved` is the row of, with the entry of that
/// row and no other: only the operator's answer adds one.
#[must_use]
pub fn kept(saved: Option<&Step>, text: &str) -> String {
    let had = saved.and_then(of);
    if note_parts(text).filter_map(Ended::parse).eq(had.clone()) {
        return text.to_owned();
    }
    let own = note_without(text, is_entry);
    had.map_or_else(|| own.clone(), |had| had.noted(&own))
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
        let checks = [
            "check of the repairs of cycle 2",
            "check of operation 2 of the resolution",
        ];
        for check in [None, Some(checks[0]), Some(checks[1])] {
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
            question("b23", "a/app#7", Some(checks[0])),
            question("b23", "a/app#7", Some(checks[1]))
        );
        let other = question("b23", "a/app#7", Some("check of its words"));
        assert_eq!(asks_of(&other), None);
    }
}
