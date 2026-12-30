//! What an epic migrated from protocol 1 (#9141) still needs.
//!
//! That is the rounds version 58 counted, the state block's migration line, and the rules of
//! `migrate --step --head`, which answers a head the migration held. larch
//! 61.4.0 is the last that migrates an epic.

use super::rounds::{after_of, is_check};
use super::table::{Review, Step, StepKind, StepState};

/// Whether `text` is a short head: 7 to 39 hexadecimal digits (rule 8).
#[must_use]
pub fn is_short_head(text: &str) -> bool {
    (7..=39).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// What an agreed step not yet landed becomes (rule 11).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AgreedMove {
    /// An issue step with no panel evidence: back to `review`, PRs and heads kept.
    BackToReview,
    /// Stays `agreed`: a reformat step, or an issue step the `reviewed` gate passes.
    Keep,
    /// A skill, chore or person step: untouched.
    Untouched,
}

/// Rule 11 for `step`; `None` when the step is not agreed, or is held by a
/// disputed review (rule 9). `panel_evidence` is whether `reviewed` passed.
#[must_use]
pub fn agreed_move(step: &Step, panel_evidence: bool) -> Option<AgreedMove> {
    if step.state != StepState::Agreed || step.review == Review::Disputed {
        return None;
    }
    Some(match step.kind {
        StepKind::Issue if panel_evidence => AgreedMove::Keep,
        StepKind::Issue => AgreedMove::BackToReview,
        StepKind::Reformat => AgreedMove::Keep,
        StepKind::Skill | StepKind::Chore | StepKind::Person => AgreedMove::Untouched,
    })
}

/// Apply [`AgreedMove::BackToReview`] to `step`: state `review`, review `-`,
/// PRs, heads and `rounds` (its version-58 meaning, rule 10) kept.
pub const fn send_back_to_review(step: &mut Step) {
    step.state = StepState::Review;
    step.review = Review::None;
}

/// Whether a version-58 findings file counts one review round (rule 10).
///
/// It does unless every finding is the recorder's own `blocking: CI failed
/// after agreement` or `blocking: <PR> conflicts at landing`. A file with no
/// finding heading counts one.
#[must_use]
pub fn counts_review_round(findings: &str) -> bool {
    let headings: Vec<&str> = finding_titles(findings).collect();
    headings.is_empty() || !headings.iter().all(|title| recorder_finding(title))
}

/// A migrated step's version-58 review rounds (rule 10): each
/// `findings-<n>.md` that is no protocol-2 round's file and
/// [`counts_review_round`]. `read` gives a file's text.
///
/// A round is protocol 2's when it has a reviewer's
/// `findings-<n>-<reviewer>.md`, a `triage-<n>.md` or an `after-<n>.md`, or
/// when its `findings-<n>.md` is a check's, is marked `after:`, or is a red
/// pipeline's or a conflict's list: every finding `blocking: the job <name>
/// failed` or `blocking: a conflict with …` (protocol 2 checks a conflict's
/// finding by that prefix alone).
#[must_use]
pub fn version_58_rounds(names: &[String], read: impl Fn(&str) -> Option<String>) -> Vec<u32> {
    let has = |name: &str| names.iter().any(|other| other == name);
    let mut ran = std::collections::BTreeSet::new();
    for name in names {
        let Some(number) = name
            .strip_prefix("findings-")
            .and_then(|rest| rest.strip_suffix(".md"))
            .and_then(|number| number.parse::<u32>().ok())
        else {
            continue;
        };
        let reviewer = format!("findings-{number}-");
        if has(&format!("triage-{number}.md"))
            || has(&format!("after-{number}.md"))
            || names.iter().any(|other| {
                other
                    .strip_prefix(&reviewer)
                    .and_then(|rest| rest.strip_suffix(".md"))
                    .is_some_and(|reviewer| !reviewer.is_empty())
            })
        {
            continue;
        }
        let text = read(name).unwrap_or_default();
        if !is_check(&text)
            && after_of(&text).is_none()
            && !protocol_two_list(&text)
            && counts_review_round(&text)
        {
            ran.insert(number);
        }
    }
    ran.into_iter().collect()
}

/// Whether every finding of a findings file is a red job's or a conflict's
/// in protocol 2's words, and it has one.
fn protocol_two_list(text: &str) -> bool {
    let titles: Vec<&str> = finding_titles(text).collect();
    !titles.is_empty()
        && titles
            .iter()
            .all(|title| job_finding(title) || title.starts_with("blocking: a conflict with "))
}

/// A red pipeline's finding as protocol 2's `checks red` writes it, whole:
/// `blocking: the job <name> failed`, `<name>` one word.
fn job_finding(title: &str) -> bool {
    title
        .trim_end()
        .strip_prefix("blocking: the job ")
        .and_then(|rest| rest.strip_suffix(" failed"))
        .is_some_and(|name| !name.is_empty() && !name.contains(char::is_whitespace))
}

/// The titles of a findings file's numbered headings, `## <i>. <title>`.
fn finding_titles(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .filter_map(|line| line.strip_prefix("## "))
        .filter_map(|rest| {
            let (number, title) = rest.split_once(". ")?;
            number
                .bytes()
                .all(|byte| byte.is_ascii_digit())
                .then_some(title)
        })
}

fn recorder_finding(title: &str) -> bool {
    let title = title.trim_end();
    title == "blocking: CI failed after agreement"
        || title
            .strip_prefix("blocking: ")
            .and_then(|rest| rest.strip_suffix(" conflicts at landing"))
            .is_some_and(|pr| !pr.is_empty() && !pr.contains(char::is_whitespace))
}

/// How the state block's migration line begins.
pub const MIGRATED_PREFIX: &str = "Migrated from protocol 1 at ";

/// The state block's line naming the migrated steps (rule 10).
#[must_use]
pub fn migrated_line(utc: &str, steps: &[String]) -> String {
    let steps = if steps.is_empty() {
        "-".to_owned()
    } else {
        steps.join(" ")
    };
    format!("{MIGRATED_PREFIX}{utc}: {steps}")
}

/// The migration line of a `state` block's content, read before its first
/// table.
#[must_use]
pub fn read_migrated_line(content: &str) -> Option<String> {
    content
        .lines()
        .map(str::trim)
        .take_while(|line| !line.starts_with("```"))
        .find(|line| line.starts_with(MIGRATED_PREFIX))
        .map(str::to_owned)
}

/// The steps a migration line names; none for `-` or no line.
#[must_use]
pub fn migrated_steps(line: Option<&str>) -> Vec<String> {
    line.and_then(|line| line.strip_prefix(MIGRATED_PREFIX))
        .and_then(|rest| rest.split_once(": "))
        .map_or_else(Vec::new, |(_, steps)| {
            steps
                .split_whitespace()
                .filter(|step| *step != "-")
                .map(str::to_owned)
                .collect()
        })
}

/// One line of `migration.md`, also printed by `migrate`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Line {
    Head {
        step: String,
        pr: String,
        short: String,
        full: String,
    },
    Review {
        step: String,
    },
    Kept {
        step: String,
        why: String,
    },
    /// A warning, kept as it is.
    Note(String),
}

impl Line {
    /// The line as written.
    #[must_use]
    pub fn render(&self) -> String {
        match self {
            Self::Head {
                step,
                pr,
                short,
                full,
            } => format!("head {step} {pr} {short} {full}"),
            Self::Review { step } => {
                format!("review {step}: agreed under protocol 1, no panel evidence")
            }
            Self::Kept { step, why } => format!("kept {step} {why}"),
            Self::Note(text) => text.clone(),
        }
    }
}

/// `migrate`'s tab-separated summary line: the path of `migration.md`, then
/// the hand-backs recorded, the steps changed and the steps held. An answer
/// records and holds none.
#[must_use]
pub fn summary(file: &str, lines: &[Line]) -> String {
    let changed: std::collections::BTreeSet<&str> = lines
        .iter()
        .filter_map(|line| match line {
            Line::Head { step, .. } | Line::Review { step } => Some(step.as_str()),
            _ => None,
        })
        .collect();
    format!("migration\t{file}\t0\t{}\t0", changed.len())
}

#[cfg(test)]
mod tests;
