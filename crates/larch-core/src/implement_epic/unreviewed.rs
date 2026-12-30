//! A step in review whose PRs merged with commits no reviewer read, or with
//! blocking findings open, which the operator accepted (#10275).
//!
//! The question states the facts, so another step, PR, head, commit or finding
//! is another question. What was accepted is kept in the step's note. It is no
//! review: nothing here makes the step agreed, and the gate never reads it.

use super::{
    elsewhere::{self, Elsewhere, Standing},
    lift::{note_parts, note_without, with_note},
    operator_answers::ACCEPT_UNREAD,
    table::{StateTable, Step},
    timeline::is_full_sha,
    waiting::question_number,
};
use std::fmt::Write as _;

/// The verb that asks and settles.
pub const VERB: &str = "settle-merged";
const ENTRY: &str = "merged unreviewed ";
/// How many of a PR's unread commits are named, by [`SHORT`] digits each: the
/// two full heads name the rest.
const NAMED: usize = 20;
const SHORT: usize = 12;

/// One merged PR as its reviews left it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Merge {
    pub pr: String,
    /// The head that merged.
    pub head: String,
    /// The head a review or check read last, if any did.
    pub read: Option<String>,
    /// The commits none read: the first [`NAMED`], shortened, then `+<n>` for
    /// `n` more.
    commits: Vec<String>,
}

impl Merge {
    #[must_use]
    pub fn new(pr: &str, head: &str, read: Option<&str>, unread: &[String]) -> Self {
        let mut commits: Vec<String> = unread
            .iter()
            .take(NAMED)
            .map(|id| id.chars().take(SHORT).collect())
            .collect();
        if unread.len() > NAMED {
            commits.push(format!("+{}", unread.len() - NAMED));
        }
        Self {
            pr: pr.to_owned(),
            head: head.to_owned(),
            read: read.map(str::to_owned),
            commits,
        }
    }

    fn shown(&self) -> String {
        let Self { pr, head, .. } = self;
        let past = self.read.as_ref().map_or_else(
            || "no review or check of it is recorded".to_owned(),
            |read| format!("the last review or check read {read}"),
        );
        let commits = if self.commits.is_empty() {
            "no commit unread".to_owned()
        } else {
            format!("commits no reviewer read: {}", self.commits.join(","))
        };
        format!("{pr} merged at {head}, {commits} ({past})")
    }
}

/// What the operator is asked to accept.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Facts {
    pub merges: Vec<Merge>,
    /// Each blocking finding still open, `<round>.<number>`, and `round-<n>`
    /// for a round whose answers have no list.
    pub open: Vec<String>,
}

impl Facts {
    /// Whether a review covers all that merged, so there is nothing to accept.
    #[must_use]
    pub fn covered(&self) -> bool {
        self.open.is_empty()
            && self
                .merges
                .iter()
                .all(|merge| merge.read.is_some() && merge.commits.is_empty())
    }

    /// The question about `step`. Only these words, whole, ask it.
    #[must_use]
    pub fn question(&self, step: &str) -> String {
        let merges: Vec<String> = self.merges.iter().map(Merge::shown).collect();
        let open = if self.open.is_empty() {
            "none".to_owned()
        } else {
            self.open.join(",")
        };
        format!(
            "{VERB} {step}: {}. Blocking findings open, as round.number: {open}. Accept this merge without a review of it? \"{ACCEPT_UNREAD}\" ends the step, recorded as not reviewed; \"hold\" or any other answer leaves it in review.",
            merges.join("; ")
        )
    }

    /// What the answer to `question` accepted, one entry a PR.
    #[must_use]
    pub fn accepted(&self, question: &str) -> Vec<Accepted> {
        let entry = |merge: &Merge| Accepted {
            merge: merge.clone(),
            open: self.open.clone(),
            question: question.to_owned(),
        };
        self.merges.iter().map(entry).collect()
    }
}

/// The step a question of [`Facts::question`] is about.
#[must_use]
pub fn asks_of(question: &str) -> Option<&str> {
    let (step, _) = question
        .strip_prefix(VERB)?
        .strip_prefix(' ')?
        .split_once(": ")?;
    (!step.contains(' ')).then_some(step)
}

/// One PR's merge as the operator accepted it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Accepted {
    pub merge: Merge,
    open: Vec<String>,
    /// The ref of the question whose answer accepted it.
    pub question: String,
}

impl Accepted {
    fn entry(&self) -> String {
        let Merge {
            pr, head, commits, ..
        } = &self.merge;
        let list = |items: &[String]| {
            if items.is_empty() {
                "-".to_owned()
            } else {
                items.join(",")
            }
        };
        format!(
            "{ENTRY}{pr} {head} read {} commits {} open {} accepted {}",
            self.merge.read.as_deref().unwrap_or("-"),
            list(commits),
            list(&self.open),
            self.question
        )
    }

    fn parse(part: &str) -> Option<Self> {
        let words: Vec<&str> = part.strip_prefix(ENTRY)?.split(' ').collect();
        let [
            pr,
            head,
            "read",
            read,
            "commits",
            commits,
            "open",
            open,
            "accepted",
            question,
        ] = words[..]
        else {
            return None;
        };
        question_number(question)?;
        let list = super::table::list;
        is_full_sha(head).then(|| Self {
            merge: Merge {
                pr: pr.to_owned(),
                head: head.to_owned(),
                read: (read != "-").then(|| read.to_owned()),
                commits: list(commits),
            },
            open: list(open),
            question: question.to_owned(),
        })
    }

    /// What of the merge no reviewer saw repaired or read, in a few words.
    fn missing(&self) -> String {
        let mut text = if self.merge.commits.is_empty() {
            "every commit read".to_owned()
        } else {
            format!("no review of {}", self.merge.commits.join(","))
        };
        if !self.open.is_empty() {
            let _ = write!(text, ", findings {} open", self.open.join(","));
        }
        text
    }
}

/// The merges the operator accepted unreviewed that `note` keeps.
pub fn all(note: &str) -> impl Iterator<Item = Accepted> {
    note_parts(note).filter_map(Accepted::parse)
}

/// Whether the operator accepted `pr`'s merge at `head`, and at no other.
#[must_use]
pub fn accepted(note: &str, pr: &str, head: &str) -> bool {
    all(note).any(|entry| entry.merge.pr == pr && entry.merge.head.eq_ignore_ascii_case(head))
}

/// `text` in place of `note`, whose accepted merges stay as they were and are
/// the only ones it keeps: only the operator's answer adds one.
#[must_use]
pub fn rewritten(note: &str, text: &str) -> String {
    let own = note_without(text, |part| Accepted::parse(part).is_some());
    all(note).fold(own, |text, entry| with_note(&text, &entry.entry()))
}

/// `note` with `entries`. An entry of a merge at another head than the one
/// once agreed on (#9788) is settled with them: this answer was about that
/// very merge.
#[must_use]
pub fn noted(note: &str, entries: &[Accepted]) -> String {
    let settled = |entry: &Accepted| {
        elsewhere::all(note)
            .find(|other| (&other.pr, &other.head) == (&entry.merge.pr, &entry.merge.head))
            .map(|other| Elsewhere {
                standing: Standing::Settled(entry.question.clone()),
                ..other
            })
    };
    // An answer of another time gives way to this one.
    let kept = note_without(note, |part| Accepted::parse(part).is_some());
    entries.iter().fold(kept, |note, entry| {
        let note = settled(entry).map_or_else(|| note.clone(), |other| other.noted(&note));
        with_note(&note, &entry.entry())
    })
}

/// The plan's status of `step`: `status`, and what no reviewer read of it.
#[must_use]
pub fn plan_status(step: &Step, status: &str) -> String {
    let missing: Vec<String> = all(&step.note)
        .map(|entry| {
            format!(
                "{}: {}, accepted by the operator ({})",
                entry.merge.pr,
                entry.missing(),
                entry.question
            )
        })
        .collect();
    if missing.is_empty() {
        status.to_owned()
    } else {
        format!("{status} ({})", missing.join("; "))
    }
}

/// One line for each PR of `step` accepted unreviewed, for people: its log,
/// its issue and the final report.
#[must_use]
pub fn lines(step: &Step) -> Vec<String> {
    all(&step.note)
        .map(|entry| {
            let open = if entry.open.is_empty() {
                String::new()
            } else {
                format!("; blocking findings open: {}", entry.open.join(","))
            };
            format!(
                "Not reviewed: step {}: {}{open}. The operator accepted that ({}); it is no review.",
                step.name,
                entry.merge.shown(),
                entry.question
            )
        })
        .collect()
}

/// The final report's `summary`, with [`lines`] of every step it lacks.
#[must_use]
pub fn reported(table: &StateTable, summary: &str) -> String {
    let mut text = summary.trim_end().to_owned();
    for line in table.steps.iter().flat_map(lines) {
        if !text.lines().any(|had| had == line) {
            text.push_str("\n\n");
            text.push_str(&line);
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::implement_epic::{
        operator_answers::says_accept_unread,
        ops::{Op, RunLists, apply, set_field},
        table::{Review, StepKind, StepState},
    };

    const PR: &str = "acme/app#3";

    fn sha(digit: char) -> String {
        digit.to_string().repeat(40)
    }

    fn facts(head: char) -> Facts {
        let unread = [sha('c'), sha(head)];
        Facts {
            merges: vec![Merge::new(PR, &sha(head), Some(&sha('a')), &unread)],
            open: vec!["3.1".to_owned()],
        }
    }

    fn table(note: &str) -> StateTable {
        let mut step = Step::new("s1", StepKind::Issue, Some("acme/app#1"));
        step.state = StepState::Review;
        step.mr = vec![PR.to_owned()];
        step.head = vec![sha('a')];
        step.note = note.to_owned();
        let mut later = Step::new("s2", StepKind::Issue, Some("acme/app#2"));
        later.blocked_by = vec!["s1".to_owned()];
        let mut table = StateTable::new(vec![step, later]);
        table.protocol = 2;
        table
    }

    fn settled(note: &str) -> StateTable {
        let mut table = table(note);
        table.steps[0].review = Review::Agreed;
        let op = Op::SettleMerged(facts('d').accepted("q3"));
        apply(&mut table, &mut RunLists::default(), "s1", &op).expect("settled");
        table
    }

    #[test]
    fn a_question_is_of_one_step_and_one_set_of_facts() {
        let asked = facts('d').question("s1");
        assert_eq!(asks_of(&asked), Some("s1"));
        assert_ne!(asked, facts('e').question("s1"));
        assert_ne!(asked, facts('d').question("s2"));
        let mut other = facts('d');
        other.open.clear();
        assert_ne!(asked, other.question("s1"));
        assert!(asked.contains("cccccccccccc,dddddddddddd") && asked.contains("3.1"));
        assert_eq!(asks_of("Whether settle-merged s1: x"), None);
        // The next session reads it back from the epic as it was asked.
        let public = crate::redact_issue_description_outbound(&asked);
        assert_eq!(public.as_deref(), Ok(asked.as_str()));
        for (answer, accepts) in [
            ("accept unread", true),
            ("Accept unread.", true),
            ("accept", false),
            ("accept unread once CI is green", false),
            ("yes", false),
        ] {
            assert_eq!(says_accept_unread(answer), accepts, "{answer}");
        }
    }

    #[test]
    fn what_a_review_covers_needs_no_acceptance() {
        let merge = |read: Option<&str>, unread: &[String]| Facts {
            merges: vec![Merge::new(PR, &sha('d'), read, unread)],
            open: Vec::new(),
        };
        assert!(merge(Some(&sha('d')), &[]).covered());
        assert!(!merge(Some(&sha('a')), &[sha('d')]).covered());
        assert!(!merge(None, &[]).covered());
        assert!(!facts('d').covered());
    }

    #[test]
    fn the_settled_step_is_done_unreviewed_and_frees_what_waits() {
        let table = settled("left behind");
        let step = table.get("s1").expect("s1");
        assert_eq!((step.state, step.review), (StepState::Done, Review::None));
        assert!(table.freed("s1"));
        assert!(accepted(&step.note, PR, &sha('d')));
        assert!(
            !accepted(&step.note, PR, &sha('a')) && !accepted(&step.note, "acme/app#4", &sha('d'))
        );
        assert!(step.note.starts_with("left behind ; merged unreviewed "));
        let status = plan_status(step, "Done");
        assert!(status.contains("no review of cccccccccccc,dddddddddddd, findings 3.1 open"));
        let report = reported(&table, "All is done.");
        assert!(report.contains("Not reviewed: step s1: acme/app#3 merged at"));
        assert_eq!(reported(&table, &report), report);
    }

    /// The remaining parts of a split may wait for this step, whose issue
    /// stays open for them: it lands, and is closed as any merged one.
    #[test]
    fn a_step_with_work_left_is_merged_not_done() {
        let table = settled("left: parts s1b");
        assert_eq!(table.steps[0].state, StepState::Merged);
        assert_eq!(table.steps[0].review, Review::None);
        assert!(table.freed("s1"));
    }

    #[test]
    fn a_settled_merge_at_another_head_no_longer_holds_what_waits() {
        let other = format!(
            "merged elsewhere {PR} {} - not {} differs",
            sha('d'),
            sha('a')
        );
        assert!(!table(&other).freed("s1"));
        assert!(settled(&other).freed("s1"));
        // Of another merge the operator was asked nothing here.
        let other = other.replace(&sha('d'), &sha('e'));
        assert!(!settled(&other).freed("s1"));
    }

    #[test]
    fn only_the_answer_writes_an_entry_or_a_verdict() {
        let mut table = settled("");
        let entry = table.steps[0].note.clone();
        set_field(&mut table, "s1", "note", "-", false).expect("note");
        assert_eq!(table.steps[0].note, entry);
        let forged = entry.replace("q3", "q9");
        set_field(&mut table, "s2", "note", &forged, false).expect("note");
        assert_eq!(table.steps[1].note, "");
        let refused = set_field(&mut table, "s1", "review", "agreed", false);
        assert!(refused.expect_err("a verdict").contains("not reviewed"));
        assert_eq!(table.steps[0].review, Review::None);
    }

    #[test]
    fn only_an_issue_step_in_review_with_a_pr_is_settled() {
        let op = Op::SettleMerged(facts('d').accepted("q3"));
        let refused = |change: &dyn Fn(&mut Step)| {
            let mut table = table("");
            change(&mut table.steps[0]);
            let before = table.clone();
            let mut lists = RunLists::default();
            assert!(apply(&mut table, &mut lists, "s1", &op).is_err());
            assert_eq!((table, lists), (before, RunLists::default()));
        };
        refused(&|step| step.state = StepState::Doing);
        refused(&|step| step.state = StepState::Agreed);
        refused(&|step| step.kind = StepKind::Reformat);
        refused(&|step| {
            step.mr.clear();
            step.head.clear();
        });
        assert!(Op::parse_for("settle-merged", Some("q3"), 2).is_err());
    }
}
