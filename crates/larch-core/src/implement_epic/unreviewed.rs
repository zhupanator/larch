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
    table::{Review, StateTable, Step, WaitingKind, WaitingRow, one_line},
    timeline::is_full_sha,
    waiting::question_number,
};
use std::fmt::Write as _;

/// The verb that asks and settles.
pub const VERB: &str = "settle-merged";
const ENTRY: &str = "merged unreviewed ";
/// Who stands for it: the operator, or the final review.
const ACCEPTED: &str = "accepted";
const LATER: &str = "later";
/// How many digits name an unread commit: the question binds the full heads.
const SHORT: usize = 12;

/// One merged PR as its reviews left it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Merge {
    pub pr: String,
    /// The head that merged.
    pub head: String,
    /// The head a review or check read last, if any did.
    pub read: Option<String>,
    /// The commits none read, by [`SHORT`] digits.
    commits: Vec<String>,
}

impl Merge {
    #[must_use]
    pub fn new(pr: &str, head: &str, read: Option<&str>, unread: &[String]) -> Self {
        let short = |id: &String| id.chars().take(SHORT).collect();
        Self {
            pr: pr.to_owned(),
            head: head.to_owned(),
            read: read.map(str::to_owned),
            commits: unread.iter().map(short).collect(),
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
    /// The step's issue, which the acceptance may close.
    pub issue: String,
    pub merges: Vec<Merge>,
    /// Each blocking finding no check closed, as
    /// [`super::reviewed::LastReading`] names it.
    pub open: Vec<String>,
    /// Why the reviewed gate blocks a step with no commit unread and nothing
    /// open.
    pub gate: Option<String>,
}

impl Facts {
    /// Whether no commit is unread and no finding open.
    #[must_use]
    pub fn all_read(&self) -> bool {
        let read = |merge: &Merge| merge.read.is_some() && merge.commits.is_empty();
        self.open.is_empty() && self.merges.iter().all(read)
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
        // As the epic shows it, so that the next session asks the same.
        let gate = self.gate.as_deref().map_or_else(String::new, |why| {
            let why = one_line(why).replace('|', "/");
            let why = crate::redact_issue_description_outbound(&why)
                .unwrap_or_else(|_| "see `reviewed`".to_owned());
            format!(" The reviewed gate blocks it: {why}.")
        });
        format!(
            "{VERB} {step}: its issue is {}. {}. Blocking findings no check closed, as round.number: {open}.{gate} Accept this merge without a review of it? \"{ACCEPT_UNREAD}\" ends the step, recorded as not reviewed; \"hold\" or any other answer leaves it in review.",
            self.issue,
            merges.join("; ")
        )
    }

    /// What the answer to `question` accepted, or the final review reads `later`, one
    /// entry a PR.
    #[must_use]
    pub fn accepted(&self, question: &str, later: bool) -> Vec<Accepted> {
        let entry = |merge: &Merge| Accepted {
            later,
            merge: merge.clone(),
            issue: self.issue.clone(),
            open: self.open.clone(),
            question: question.to_owned(),
        };
        self.merges.iter().map(entry).collect()
    }
}

/// Whether the host showed the operator `question`, asked as `reference`, and
/// nothing else: a text around it could change what the answer means.
#[must_use]
pub fn shown_alone(shown: &str, reference: &str, question: &str) -> bool {
    shown
        .split_whitespace()
        .eq(format!("{reference}: {question}").split_whitespace())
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

/// The step whose merge the listed `row` asks about: only a question does.
#[must_use]
pub fn asked(row: &WaitingRow) -> Option<&str> {
    asked_by(row, asks_of)
}

/// The step that `asks_of` finds in the words of `row`, where that is a question.
pub(super) fn asked_by(row: &WaitingRow, asks_of: impl Fn(&str) -> Option<&str>) -> Option<&str> {
    (row.kind == WaitingKind::Question)
        .then(|| asks_of(&row.why))
        .flatten()
}

/// One PR's merge as the operator accepted it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Accepted {
    pub merge: Merge,
    /// The issue the question named.
    pub issue: String,
    open: Vec<String>,
    /// The ref of the question whose answer accepted it.
    pub question: String,
    /// Nobody accepted it: the epic's final review reads it (#10679).
    pub later: bool,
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
            "{ENTRY}{pr} {head} of {} read {} commits {} open {} {} {}",
            self.issue,
            self.merge.read.as_deref().unwrap_or("-"),
            list(commits),
            list(&self.open),
            if self.later { LATER } else { ACCEPTED },
            self.question
        )
    }

    pub(super) fn parse(part: &str) -> Option<Self> {
        let words: Vec<&str> = part.strip_prefix(ENTRY)?.split(' ').collect();
        let [
            pr,
            head,
            "of",
            issue,
            "read",
            read,
            "commits",
            commits,
            "open",
            open,
            how @ (ACCEPTED | LATER),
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
            issue: issue.to_owned(),
            open: list(open),
            question: question.to_owned(),
            later: how == LATER,
        })
    }

    /// Who stands for the merge, in words.
    fn by(&self) -> String {
        let question = &self.question;
        if self.later {
            format!("the epic's final review reads it ({question})")
        } else {
            format!("accepted by the operator ({question})")
        }
    }

    /// What of the merge no reviewer saw repaired or read, in a few words.
    fn missing(&self) -> String {
        let mut text = if self.merge.commits.is_empty() {
            "not agreed by its review".to_owned()
        } else {
            format!("no review of {}", self.merge.commits.join(","))
        };
        if !self.open.is_empty() {
            let _ = write!(text, ", findings {} open", self.open.join(","));
        }
        text
    }
}

/// The merges of `step` that the operator accepted unreviewed: all that reads
/// them asks here. A row with a verdict has none, whatever its note says.
pub fn of(step: &Step) -> impl Iterator<Item = Accepted> {
    let note = if step.review == Review::None {
        step.note.as_str()
    } else {
        ""
    };
    note_parts(note).filter_map(Accepted::parse)
}

/// Whether the operator accepted `pr`'s merge at `head`; `None` when `step`
/// has no acceptance of that PR.
#[must_use]
pub fn accepted(step: &Step, pr: &str, head: &str) -> Option<bool> {
    of(step)
        .find(|entry| entry.merge.pr == pr)
        .map(|entry| entry.merge.head.eq_ignore_ascii_case(head))
}

/// `text`, the new note of the step that `saved` is the row of, with the
/// accepted merges of that row and no other: only the operator's answer adds
/// one.
#[must_use]
pub fn kept(saved: Option<&Step>, text: &str) -> String {
    let had: Vec<Accepted> = saved.into_iter().flat_map(of).collect();
    if note_parts(text)
        .filter_map(Accepted::parse)
        .eq(had.iter().cloned())
    {
        return text.to_owned();
    }
    let own = note_without(text, |part| Accepted::parse(part).is_some());
    had.iter()
        .fold(own, |text, entry| with_note(&text, &entry.entry()))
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
    let missing: Vec<String> = of(step)
        .map(|entry| format!("{}: {}, {}", entry.merge.pr, entry.missing(), entry.by()))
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
    of(step)
        .map(|entry| {
            let open = if entry.open.is_empty() {
                String::new()
            } else {
                format!(
                    "; blocking findings no check closed: {}",
                    entry.open.join(",")
                )
            };
            let by = if entry.later {
                format!("Nobody accepted that: {}.", entry.by())
            } else {
                format!(
                    "The operator accepted that ({}); it is no review.",
                    entry.question
                )
            };
            format!(
                "Not reviewed: step {}: {}{open}. {by}",
                step.name,
                entry.merge.shown()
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
        table::{StepKind, StepState},
    };

    const PR: &str = "acme/app#3";

    fn sha(digit: char) -> String {
        digit.to_string().repeat(40)
    }

    fn facts(head: char) -> Facts {
        let unread = [sha('c'), sha(head)];
        Facts {
            issue: "acme/app#1".to_owned(),
            merges: vec![Merge::new(PR, &sha(head), Some(&sha('a')), &unread)],
            open: vec!["3.1".to_owned()],
            gate: None,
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
        let op = Op::SettleMerged(facts('d').accepted("q3", false));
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
        let mut other = facts('d');
        other.issue = "acme/app#9".to_owned();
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
    fn what_the_gate_alone_blocks_is_said() {
        let merge = |read: Option<&str>, unread: &[String]| Facts {
            issue: "acme/app#1".to_owned(),
            merges: vec![Merge::new(PR, &sha('d'), read, unread)],
            open: Vec::new(),
            gate: Some("a | b".to_owned()),
        };
        let read = merge(Some(&sha('d')), &[]);
        assert!(read.all_read() && read.question("s1").contains("blocks it: a / b."));
        assert!(!merge(Some(&sha('a')), &[sha('d')]).all_read());
        assert!(!merge(None, &[]).all_read());
        assert!(!facts('d').all_read());
    }

    #[test]
    fn the_settled_step_is_done_unreviewed_and_frees_what_waits() {
        let table = settled("left behind");
        let step = table.get("s1").expect("s1");
        assert_eq!((step.state, step.review), (StepState::Done, Review::None));
        assert!(table.freed("s1"));
        assert_eq!(accepted(step, PR, &sha('d')), Some(true));
        assert_eq!(accepted(step, PR, &sha('a')), Some(false));
        assert_eq!(accepted(step, "acme/app#4", &sha('d')), None);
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

    /// So it is when only the split's own words name the parts.
    #[test]
    fn a_split_whose_parts_have_not_merged_is_not_done() {
        let table = settled("split: part 1 of the split posted on acme/app#1; parts s2");
        assert_eq!(table.steps[0].state, StepState::Merged);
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
        let op = Op::SettleMerged(facts('d').accepted("q3", false));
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
