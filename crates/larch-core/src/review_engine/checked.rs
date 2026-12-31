//! What a reviewer found when it checked repairs (#9830).
//!
//! Its judgment of each repair and the new claims it raises stay apart: a new
//! claim goes to the judge once, as a claim of any review does, and changes no
//! judgment of what was settled before.

use super::{
    call::{CallId, Duty},
    claims::{Claim, Inventory, Sorting},
    conversation::review_of,
    left::Cause,
    record::{Record, RecordRef},
    repairs::{Answer, Due, Repairs, place_of},
    subject::{ClaimId, FindingRef, Revision, distinct, filled},
};
use crate::{
    implement_epic::panel_answer::{CLOSE, Fault, OPEN, between_markers, check_heads, quoted},
    text::balanced_fence_line_indices,
};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

/// One reviewer's check of one round's repairs.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Checked {
    pub call: CallId,
    /// The [`Repairs`] it checked.
    pub repairs: RecordRef,
    pub revisions: Vec<Revision>,
    /// One for each repair, in the order of [`Repairs::due`].
    pub verdicts: Vec<Verdict>,
    pub raised: Vec<Raised>,
}

/// Whether one repair meets its agreed condition.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Verdict {
    pub cause: Cause,
    pub done: bool,
    /// What shows it, or what is missing.
    pub why: String,
}

/// A new claim, as the checker wrote it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Raised {
    pub title: String,
    /// `file:line`, or the unmet requirement.
    pub at: String,
    pub text: String,
    /// The evidence that the defect is older than the change.
    pub older: Option<String>,
}

impl Record for Checked {
    const KIND: &'static str = "review-checked";
    const VERSION: u32 = 1;
    type Id = CallId;

    fn id(&self) -> CallId {
        self.call.clone()
    }

    fn check(&self) -> Result<(), String> {
        self.call.check()?;
        if self.call.duty != Duty::Check {
            return Err(format!("{} checks no repairs", self.call));
        }
        if !self.repairs.names::<Repairs>()
            || review_of(&self.repairs.place) != review_of(&self.call.place)
        {
            return Err("it names no repairs of its review".to_owned());
        }
        if self.revisions.is_empty() {
            return Err("the check is bound to no revision".to_owned());
        }
        distinct("a revision", self.revisions.iter().map(|it| &it.of))?;
        distinct("a verdict", self.verdicts.iter().map(|it| &it.cause))?;
        for verdict in &self.verdicts {
            filled(&verdict.cause.to_string(), "reason", &verdict.why)?;
        }
        for (at, raised) in self.raised.iter().enumerate() {
            let what = format!("new claim {}", at + 1);
            filled(&what, "title", &raised.title)?;
            filled(&what, "place", &raised.at)?;
            filled(&what, "text", &raised.text)?;
            if let Some(older) = &raised.older {
                filled(&what, "evidence of its age", older)?;
            }
        }
        Ok(())
    }
}

impl Checked {
    /// What is still to be repaired of `repairs`, each with the condition it
    /// was agreed with. A job that was left is neither checked nor done.
    #[must_use]
    pub fn still_due(&self, repairs: &Repairs) -> Vec<Due> {
        let open = |due: &&Due| {
            (self.verdicts.iter()).any(|verdict| verdict.cause == due.cause && !verdict.done)
        };
        repairs.due.iter().filter(open).cloned().collect()
    }

    /// Its new claims as the judge gets them, undecided. The same check always
    /// gives the same inventory, so they are judged once.
    #[must_use]
    pub fn inventory(&self) -> Inventory {
        let claims = (1..).zip(&self.raised).filter_map(|(number, raised)| {
            Some(Claim {
                id: ClaimId::new(&format!("B{number:03}")).ok()?,
                title: raised.title.clone(),
                at: raised.at.clone(),
                texts: vec![raised.text.clone()],
                from: vec![FindingRef {
                    place: self.call.place.clone(),
                    finder: self.call.reviewer.clone(),
                    assignment: self.call.assignment.clone(),
                    number,
                }],
                older: raised.older.clone(),
            })
        });
        Inventory {
            place: self.call.place.clone(),
            revisions: self.revisions.clone(),
            answered: vec![self.call.clone()],
            coverage: Vec::new(),
            claims: claims.collect(),
            sorting: Sorting::Pending,
        }
    }
}

/// The repairs a checker judges: all but the jobs that were left.
fn judged(repairs: &Repairs) -> Vec<Due> {
    let answered = repairs.due.iter().zip(&repairs.answers);
    answered
        .filter(|(_, answer)| matches!(answer, Answer::Fixed(_)))
        .map(|(due, _)| due.clone())
        .collect()
}

/// The form of the answer to a check of `repairs`, for its brief.
#[must_use]
pub fn form(repairs: &Repairs, revisions: &[Revision]) -> String {
    let heads: Vec<&str> = revisions.iter().map(|it| it.head.as_str()).collect();
    let mut text = format!("{OPEN}\nheads: {}\n", heads.join(","));
    for due in judged(repairs) {
        let _ = writeln!(
            text,
            "## {}. <done or not done>: <what shows it, or what is missing>",
            due.cause
        );
    }
    let _ = write!(
        text,
        "## new 1. <what is wrong, in one line>\nat: <file>:<line>\nolder: <only for a defect older than the change: the evidence>\n<the situation, what should happen, and how the code does otherwise>\nnew: <how many new claims, 0 without one>\n{CLOSE}\n"
    );
    text
}

/// Read a checker's `answer` to `call`.
///
/// # Errors
/// The first fault, in words that can be told to the checker.
pub fn read_answer(
    call: &CallId,
    (repairs, named): (&Repairs, &RecordRef),
    revisions: &[Revision],
    answer: &str,
) -> Result<Checked, Fault> {
    crate::implement_epic::panel_answer::no_key_mark(answer)?;
    let lines = between_markers(answer).map_err(Fault::new)?;
    let heads: Vec<Option<String>> = (revisions.iter())
        .map(|it| Some(it.head.to_string()))
        .collect();
    check_heads(lines[0], &heads).map_err(Fault::new)?;
    let (body, count) = match lines.split_last() {
        Some((last, body)) if !body.is_empty() => (&body[1..], last.strip_prefix("new: ")),
        _ => (&[][..], None),
    };
    let count: usize = (count.and_then(|count| count.trim().parse().ok()))
        .ok_or_else(|| Fault::new("the last line is no `new: <count>`".to_owned()))?;
    let due = judged(repairs);
    let fenced = balanced_fence_line_indices(body);
    let mut verdicts: Vec<Option<Verdict>> = vec![None; due.len()];
    let mut raised: Vec<Raised> = Vec::new();
    // The part that the lines below a heading go on.
    let mut part: Option<Part> = None;
    for (index, line) in body.iter().enumerate() {
        let heading = line
            .strip_prefix("## ")
            .filter(|_| !fenced.contains(&index));
        if let Some(heading) = heading {
            let new = heading
                .strip_prefix("new ")
                .and_then(|rest| rest.split_once(". "));
            if let Some((number, title)) = new {
                if number.parse() != Ok(raised.len() + 1) {
                    return Err(Fault::new(format!(
                        "the new claims are not numbered 1, 2, … in turn: {}",
                        quoted(line)
                    )));
                }
                raised.push(Raised {
                    title: title.trim().to_owned(),
                    at: String::new(),
                    text: String::new(),
                    older: None,
                });
                part = Some(Part::New);
                continue;
            }
            let Some((of, rest)) = place_of(&due, heading) else {
                return Err(Fault::new(format!(
                    "{} is no repair checked and no `## new <i>. <title>`",
                    quoted(line)
                )));
            };
            let cause = &due[of].cause;
            let (done, why) = [("done: ", true), ("not done: ", false)]
                .into_iter()
                .find_map(|(word, done)| Some((done, rest.strip_prefix(word)?)))
                .ok_or_else(|| {
                    Fault::new(format!("{cause} is neither `done: ` nor `not done: `"))
                })?;
            if verdicts[of].is_some() {
                return Err(Fault::new(format!("{cause} is judged twice")));
            }
            verdicts[of] = Some(Verdict {
                cause: cause.clone(),
                done,
                why: why.trim().to_owned(),
            });
            part = Some(Part::Verdict(of));
            continue;
        }
        match part {
            Some(Part::Verdict(of)) => {
                if let Some(verdict) = &mut verdicts[of] {
                    push(&mut verdict.why, line);
                }
            }
            Some(Part::New) => {
                if let Some(claim) = raised.last_mut() {
                    claim.line(line);
                }
            }
            None if line.trim().is_empty() || line.starts_with("read:") => {}
            None => {
                return Err(Fault::new(format!(
                    "text before the first heading: {}",
                    quoted(line)
                )));
            }
        }
    }
    if count != raised.len() {
        return Err(Fault::new(format!(
            "`new: {count}` differs from the {} new claims",
            raised.len()
        )));
    }
    let missing: Vec<String> = (due.iter().zip(&verdicts))
        .filter(|(_, verdict)| verdict.is_none())
        .map(|(due, _)| due.cause.to_string())
        .collect();
    if !missing.is_empty() {
        return Err(Fault::new(format!("not judged: {}", missing.join(", "))));
    }
    for text in raised.iter_mut().map(|claim| &mut claim.text) {
        text.truncate(text.trim_end().len());
    }
    let mut verdicts: Vec<Verdict> = verdicts.into_iter().flatten().collect();
    for why in verdicts.iter_mut().map(|verdict| &mut verdict.why) {
        why.truncate(why.trim_end().len());
    }
    let checked = Checked {
        call: call.clone(),
        repairs: named.clone(),
        revisions: revisions.to_vec(),
        verdicts,
        raised,
    };
    checked.check().map_err(Fault::new)?;
    Ok(checked)
}

#[derive(Clone, Copy)]
enum Part {
    Verdict(usize),
    New,
}

fn push(text: &mut String, line: &str) {
    if !text.is_empty() {
        text.push('\n');
    }
    text.push_str(line);
}

impl Raised {
    /// Take one line below the heading: its place first, then its age, then
    /// the text.
    fn line(&mut self, line: &str) {
        if self.text.is_empty() {
            if let Some(at) = line.strip_prefix("at:").filter(|_| self.at.is_empty()) {
                at.trim().clone_into(&mut self.at);
                return;
            }
            if let Some(older) = line.strip_prefix("older:") {
                self.older = Some(older.trim().to_owned());
                return;
            }
            if line.trim().is_empty() {
                return;
            }
        }
        push(&mut self.text, line);
    }
}
