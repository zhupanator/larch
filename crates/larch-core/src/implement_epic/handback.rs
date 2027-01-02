//! Hand-backs (section 1, The step owner): the owner's report and its recording in one
//! operation, and the workers' counts checked against their files.
//!
//! A hand-back is untrusted text in a fixed `key: value` form. It is checked
//! whole before anything changes; any fault changes nothing.

use super::answers::numbered;
use super::table::{Step, WaitingKind, WaitingRow};
use std::collections::{BTreeMap, BTreeSet};

pub mod compiled;

/// An owner's verdict.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Verdict {
    Merged,
    ReviewRequired,
    Agreed,
    Escalate,
    More,
    AlreadyDone,
}

impl Verdict {
    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "merged" => Self::Merged,
            "review-required" => Self::ReviewRequired,
            "agreed" => Self::Agreed,
            "escalate" => Self::Escalate,
            "more" => Self::More,
            "already-done" => Self::AlreadyDone,
            _ => return None,
        })
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Merged => "merged",
            Self::ReviewRequired => "review-required",
            Self::Agreed => "agreed",
            Self::Escalate => "escalate",
            Self::More => "more",
            Self::AlreadyDone => "already-done",
        }
    }
}

/// A validated owner hand-back.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OwnerHandback {
    pub step: String,
    pub verdict: Verdict,
    pub mr: Vec<String>,
    pub head: Vec<String>,
    pub merged: Vec<String>,
    pub landing: Option<String>,
    pub done_by: Option<String>,
    pub red_after: u32,
    pub rounds: u32,
    pub blocking: Option<u32>,
    pub other: Option<u32>,
    pub capped: u32,
    pub escalate: Vec<String>,
    pub found: Vec<String>,
}

/// Single and repeated keys' values.
type Split = (BTreeMap<String, String>, BTreeMap<String, Vec<String>>);

/// Split `key: value` lines, each value's copied annotation dropped:
/// `single` keys once each and all of them, `repeated` keys any number of
/// times, `none` meaning no line.
///
/// # Errors
/// Names a line that is not `key: value`, an unknown or duplicate key, and a
/// missing single key.
fn split_keys(text: &str, single_keys: &[&str], repeated_keys: &[&str]) -> Result<Split, String> {
    let mut single = BTreeMap::new();
    let mut repeated: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (key, value) in key_value_lines(text)? {
        // A declined call is kept whole: another one may differ in that part alone.
        let value = if value.starts_with("declined ") {
            value
        } else {
            strip_comment(value)
        };
        if repeated_keys.contains(&key) {
            if value != "none" {
                repeated
                    .entry(key.to_owned())
                    .or_default()
                    .push(value.to_owned());
            }
        } else if single_keys.contains(&key) {
            if single.insert(key.to_owned(), value.to_owned()).is_some() {
                return Err(format!("duplicate key `{key}`"));
            }
        } else {
            return Err(format!("unknown key `{key}`"));
        }
    }
    if let Some(missing) = single_keys.iter().find(|key| !single.contains_key(**key)) {
        return Err(format!("missing key `{missing}`"));
    }
    Ok((single, repeated))
}

/// Split every non-blank line of a hand-back into a trimmed key and value.
///
/// # Errors
/// Names a line that is not `key: value`.
pub(crate) fn key_value_lines(text: &str) -> Result<Vec<(&str, &str)>, String> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            line.split_once(':')
                .map(|(key, value)| (key.trim(), value.trim()))
                .ok_or_else(|| format!("`{line}` is not `key: value`"))
        })
        .collect()
}

/// Drop a trailing `(first review only)`-style annotation an agent copied.
fn strip_comment(value: &str) -> &str {
    value.split("   (").next().unwrap_or(value).trim()
}

fn refs(value: &str) -> Vec<String> {
    if value == "-" || value.is_empty() {
        return Vec::new();
    }
    value
        .split(',')
        .map(|item| item.trim().to_owned())
        .collect()
}

/// Check a hand-back's `step` names `step` and parse its `verdict`.
fn step_verdict(named: &str, verdict: &str, step: &str) -> Result<Verdict, String> {
    if named != step {
        return Err(format!("the hand-back is for step `{named}`, not `{step}`"));
    }
    Verdict::parse(verdict).ok_or_else(|| format!("unknown verdict `{verdict}`"))
}

/// The merge commits and the landing line of a `merged`, `review-required`
/// or `agreed` hand-back; `merged_fault` refuses merge commits that are not
/// one per PR.
fn check_landing(handback: &OwnerHandback, merged_fault: &str) -> Result<(), String> {
    let landing = handback.landing.as_deref().unwrap_or("-");
    match handback.verdict {
        Verdict::Merged if handback.merged.len() != handback.mr.len() => {
            Err(merged_fault.to_owned())
        }
        Verdict::ReviewRequired => {
            let named = landing
                .strip_prefix("review-required ")
                .and_then(|rest| rest.split_whitespace().next());
            if named.is_some_and(|pr| handback.mr.iter().any(|item| item == pr)) {
                Ok(())
            } else {
                Err("review-required's landing line names no PR of the step".to_owned())
            }
        }
        Verdict::Agreed if landing != "-" && !landing.starts_with("blocked") => {
            Err("agreed's landing line is neither `-` nor `blocked`".to_owned())
        }
        _ => Ok(()),
    }
}

/// What recording an owner hand-back asks the caller to do next.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Recorded {
    /// Output lines: `landed`, `escalate`, `found`, then `next <verdict>`.
    pub lines: Vec<String>,
    /// The PR an already-done step names, for the forge comment and close.
    pub already_done: Option<String>,
    /// A waiting row to add for a review-required landing.
    pub approval: Option<WaitingRow>,
}

/// Set `mr` and `head` when given, and the counts never fewer than the
/// row's; `red_after` is the caller's.
fn set_kept_fields(step: &mut Step, handback: &OwnerHandback) {
    if !handback.mr.is_empty() {
        step.mr.clone_from(&handback.mr);
    }
    if !handback.head.is_empty() {
        step.head.clone_from(&handback.head);
    }
    step.rounds = step.rounds.max(handback.rounds);
    step.blocking = step.blocking.max(handback.blocking.unwrap_or(0));
    step.other = step.other.max(handback.other.unwrap_or(0));
    step.capped = step.capped.max(handback.capped);
}

fn approval_row(handback: &OwnerHandback, since: &str) -> WaitingRow {
    let landing = handback.landing.as_deref().unwrap_or("");
    let rest = landing.strip_prefix("review-required ").unwrap_or(landing);
    let (pr, why) = rest.split_once(' ').unwrap_or((rest, ""));
    WaitingRow {
        kind: WaitingKind::Approval,
        reference: pr.to_owned(),
        holds: vec![handback.step.clone()],
        since: since.to_owned(),
        why: why.to_owned(),
    }
}

fn record_lines(handback: &OwnerHandback) -> Vec<String> {
    let mut lines = Vec::new();
    if handback.verdict == Verdict::Merged {
        for (pr, commit) in handback.mr.iter().zip(&handback.merged) {
            let repo = super::table::project_of(pr).unwrap_or(pr);
            lines.push(format!("landed {repo} {commit}"));
        }
    }
    lines.extend(
        handback
            .escalate
            .iter()
            .map(|item| format!("escalate {item}")),
    );
    lines.extend(handback.found.iter().map(|item| format!("found {item}")));
    lines.push(format!("next {}", handback.verdict.as_str()));
    lines
}

/// A worker hand-back's claimed counts, checked against its file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkerClaim {
    /// A reviewer's or checker's `findings <file> <blocking> <not-blocking>`.
    Findings {
        blocking: usize,
        not_blocking: usize,
    },
}

/// Check a worker file against its hand-back.
///
/// The numbered `## <n>. ...` headings must match
/// the claimed counts, kind by kind, with no duplicate number and no unknown
/// kind. Any other line, a `## Summary` heading included, is text, as in
/// protocol 2's answers grammar (#9363). An empty file is valid when every
/// count is zero.
///
/// # Errors
/// Names the mismatch.
pub fn check_worker(text: &str, claim: WorkerClaim) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    for (line, (number, rest)) in text
        .lines()
        .filter_map(|line| Some((line, numbered(line)?)))
    {
        if !seen.insert(number) {
            return Err(format!("finding {number} appears twice"));
        }
        let kind = heading_kind(rest, claim)
            .ok_or_else(|| format!("heading `{line}` has an unknown kind"))?;
        *counts.entry(kind).or_default() += 1;
    }
    let expected: Vec<(&str, usize)> = match claim {
        WorkerClaim::Findings {
            blocking,
            not_blocking,
        } => {
            vec![("blocking", blocking), ("not blocking", not_blocking)]
        }
    };
    for (kind, claimed) in expected {
        let found = counts.get(kind).copied().unwrap_or(0);
        if found != claimed {
            return Err(format!(
                "{kind}: the hand-back says {claimed}, the file has {found}"
            ));
        }
    }
    Ok(())
}

fn heading_kind(rest: &str, claim: WorkerClaim) -> Option<&'static str> {
    match claim {
        WorkerClaim::Findings { .. } => {
            if rest.starts_with("not blocking:") {
                Some("not blocking")
            } else if rest.starts_with("blocking:") {
                Some("blocking")
            } else {
                None
            }
        }
    }
}

pub mod fixer;
pub mod recording;
pub mod remainder;
pub mod reply;
pub mod short;
pub mod unfinished;
pub mod v2;

#[cfg(test)]
mod tests;
