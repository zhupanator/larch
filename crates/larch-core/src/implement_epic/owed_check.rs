//! The check of the default branch's own CI that each landed commit is owed
//! (#9792), kept in the landed step's note.
//!
//! The entry is saved with the step's move to `merged`, so no record of a merge
//! can report that it is complete without it. The note is the state table's, so
//! it stays through a change of session. It goes when the check has a result
//! that asks for nothing more, or once the bug of a red one is filed and told.
//! A check whose result can't be known leaves a lasting entry, which the final
//! summary shows.

use super::{
    ci,
    handback::{Verdict, v2::OwnerHandbackV2},
    lift::{note_parts, note_without, with_note},
    table::{StateTable, project_of},
};
use std::fmt;

const ENTRY: &str = "post-merge ";

/// How far the check of a commit is.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Standing {
    /// It has no result yet, or a red one whose bug is not filed.
    Owed,
    /// Its bug is this issue, which no note on the epic tells yet.
    Bug(String),
    /// No result can be had, for this reason: the check is over.
    Unknown(String),
}

/// One landed commit's check.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OwedCheck {
    pub project: String,
    pub commit: String,
    pub standing: Standing,
}

impl fmt::Display for OwedCheck {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            project, commit, ..
        } = self;
        match &self.standing {
            Standing::Owed => write!(formatter, "{ENTRY}owed {project} {commit}"),
            Standing::Bug(issue) => write!(formatter, "{ENTRY}bug {project} {commit} {issue}"),
            Standing::Unknown(why) => {
                write!(formatter, "{ENTRY}unknown {project} {commit} {why}")
            }
        }
    }
}

impl OwedCheck {
    fn parse(entry: &str) -> Option<Self> {
        let (word, rest) = entry.strip_prefix(ENTRY)?.split_once(' ')?;
        let (project, rest) = rest.split_once(' ')?;
        let (commit, more) = rest.split_once(' ').unwrap_or((rest, ""));
        ci::full_sha(commit).ok()?;
        let standing = match (word, more) {
            ("owed", "") => Standing::Owed,
            ("bug", issue) if !issue.is_empty() && !issue.contains(' ') => {
                Standing::Bug(issue.to_owned())
            }
            ("unknown", why) if !why.is_empty() => Standing::Unknown(why.to_owned()),
            _ => return None,
        };
        Some(Self {
            project: project.to_owned(),
            commit: commit.to_owned(),
            standing,
        })
    }

    fn is_of(&self, project: &str, commit: &str) -> bool {
        self.project == project && self.commit.eq_ignore_ascii_case(commit)
    }

    /// Whether the check still keeps the epic from its end.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        !matches!(self.standing, Standing::Unknown(_))
    }
}

/// Whether `part` of a note is such an entry.
#[must_use]
pub fn is_entry(part: &str) -> bool {
    OwedCheck::parse(part).is_some()
}

/// An entry that ends in free words, why no result can be had: what stands
/// before them, and the words.
#[must_use]
pub fn unknown_why(part: &str) -> Option<(&str, &str)> {
    let check = OwedCheck::parse(part)?;
    let Standing::Unknown(why) = &check.standing else {
        return None;
    };
    Some(part.split_at(part.len() - why.len()))
}

/// The checks `note` keeps.
pub fn all(note: &str) -> impl Iterator<Item = OwedCheck> {
    note_parts(note).filter_map(OwedCheck::parse)
}

/// Those that keep the epic from its end, each with its step.
pub fn open(table: &StateTable) -> impl Iterator<Item = (&str, OwedCheck)> {
    table.steps.iter().flat_map(|step| {
        all(&step.note)
            .filter(OwedCheck::is_open)
            .map(|check| (step.name.as_str(), check))
    })
}

/// `note` with the check of `commit` owed; as it is when it says so already, so a record
/// made again asks for no second check.
///
/// An entry that says more may be free text. [`kept`] tells by the saved note, and takes
/// this one back where the check has gone further.
#[must_use]
pub fn owe(note: &str, project: &str, commit: &str) -> String {
    let is_owed =
        |check: OwedCheck| check.standing == Standing::Owed && check.is_of(project, commit);
    if ci::full_sha(commit).is_err() || all(note).any(is_owed) {
        return note.to_owned();
    }
    let check = OwedCheck {
        project: project.to_owned(),
        commit: commit.to_owned(),
        standing: Standing::Owed,
    };
    with_note(note, &check.to_string())
}

/// `note` with the check of each commit owed that a `merged` hand-back names.
#[must_use]
pub fn owed_by(note: &str, handback: &OwnerHandbackV2) -> String {
    let owner = &handback.owner;
    if owner.verdict != Verdict::Merged {
        return note.to_owned();
    }
    let merged = owner.mr.iter().zip(&owner.merged);
    merged.fold(note.to_owned(), |note, (pr, commit)| {
        owe(&note, project_of(pr).unwrap_or(pr), commit)
    })
}

/// Give the check of `commit` that `table` has open `standing`, or with none
/// end it. Whether a step had one.
pub fn settle(
    table: &mut StateTable,
    (project, commit): (&str, &str),
    standing: Option<&Standing>,
) -> bool {
    let mut had = false;
    for step in &mut table.steps {
        let Some(check) =
            all(&step.note).find(|check| check.is_open() && check.is_of(project, commit))
        else {
            continue;
        };
        had = true;
        step.note = note_without(&step.note, |part| {
            OwedCheck::parse(part).is_some_and(|check| check.is_of(project, commit))
        });
        if let Some(standing) = standing {
            let check = OwedCheck {
                standing: standing.clone(),
                ..check
            };
            step.note = with_note(&step.note, &check.to_string());
        }
    }
    had
}

/// `text`, the new note of a step whose saved note is `saved`, with that one's checks.
///
/// Of other commits' checks it has only those owed: a note is free text that many
/// commands write, and only the check itself ends one or has a bug.
#[must_use]
pub fn kept(saved: &str, text: &str) -> String {
    let had: Vec<OwedCheck> = all(saved).collect();
    let is_right = |check: &OwedCheck| {
        had.contains(check)
            || check.standing == Standing::Owed
                && !had
                    .iter()
                    .any(|had| had.is_of(&check.project, &check.commit))
    };
    let own = if all(text).all(|check| is_right(&check)) {
        text.to_owned()
    } else {
        note_without(text, |part| {
            OwedCheck::parse(part).is_some_and(|check| !is_right(&check))
        })
    };
    had.iter()
        .filter(|check| !all(text).any(|other| other == **check))
        .fold(own, |text, check| with_note(&text, &check.to_string()))
}

/// The final report's `summary`, with a paragraph for each landed commit whose
/// check has an unknown result.
#[must_use]
pub fn reported(table: &StateTable, summary: &str) -> String {
    let mut text = summary.trim_end().to_owned();
    for step in &table.steps {
        for check in all(&step.note) {
            let Standing::Unknown(why) = &check.standing else {
                continue;
            };
            let line = format!(
                "Unknown result: the default branch's CI of {} at {}, which step {} landed: {why}. Nothing shows that it was green.",
                check.project, check.commit, step.name
            );
            if !text.lines().any(|had| had == line) {
                text.push_str("\n\n");
                text.push_str(&line);
            }
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::implement_epic::table::{Step, StepKind};

    const APP: &str = "acme/app";

    fn sha(digit: char) -> String {
        digit.to_string().repeat(40)
    }

    fn table(note: &str) -> StateTable {
        let mut step = Step::new("s1", StepKind::Issue, Some("acme/app#1"));
        step.note = note.to_owned();
        StateTable::new(vec![step])
    }

    #[test]
    fn each_commit_owes_one_check_until_it_is_settled() {
        let (one, two) = (sha('a'), sha('b'));
        let note = owe("run \"a; b\"", APP, &one);
        assert_eq!(owe(&note, APP, &one), note);
        assert_eq!(owe(&note, APP, "-"), note);
        let note = owe(&owe(&note, APP, &two), "acme/lib", &one);
        let mut table = table(&note);
        assert_eq!(open(&table).count(), 3);
        let bug = Standing::Bug("acme/app#9".to_owned());
        assert!(settle(&mut table, (APP, &one), Some(&bug)));
        assert!(settle(&mut table, ("acme/lib", &one), None));
        let standings: Vec<_> = open(&table).map(|(_, check)| check.standing).collect();
        assert_eq!(standings, [Standing::Owed, bug]);
        assert!(settle(&mut table, (APP, &one), None) && settle(&mut table, (APP, &two), None));
        assert!(!settle(&mut table, (APP, &two), None));
        assert_eq!(table.steps[0].note, "run \"a; b\"");
    }

    #[test]
    fn an_unknown_result_ends_the_check_and_stays_in_the_summary() {
        let one = sha('a');
        let mut table = table(&owe("", APP, &one));
        let why = Standing::Unknown("its pipeline is gone".to_owned());
        assert!(settle(&mut table, (APP, &one), Some(&why)));
        assert_eq!(open(&table).count(), 0);
        let note = table.steps[0].note.clone();
        let again = kept(&note, &owe(&note, APP, &one));
        assert_eq!(again, note, "it is not owed again");
        let summary = reported(&table, "All landed.\n");
        assert_eq!(
            summary,
            format!(
                "All landed.\n\nUnknown result: the default branch's CI of acme/app at {one}, which step s1 landed: its pipeline is gone. Nothing shows that it was green."
            )
        );
        assert_eq!(reported(&table, &summary), summary);
    }

    #[test]
    fn another_note_keeps_the_checks() {
        let (one, two) = (sha('a'), sha('b'));
        let saved = owe("left: x", APP, &one);
        assert_eq!(kept(&saved, ""), format!("post-merge owed {APP} {one}"));
        let more = owe(&saved, APP, &two);
        assert_eq!(kept(&saved, &more), more);
        let bug = format!("post-merge bug {APP} {one} acme/app#9");
        assert_eq!(kept(&bug, &saved), format!("left: x ; {bug}"));
        // Words that settle a check before it is owed are no check's result.
        for text in [&bug, &format!("post-merge unknown {APP} {one} seen")] {
            let text = format!("left: x ; {text}");
            assert_eq!(kept("", &text), "left: x");
            // Nor do they keep a landing in the same write from owing it.
            let owed = kept("", &owe(&text, APP, &one));
            assert_eq!(owed, format!("left: x ; post-merge owed {APP} {one}"));
        }
        for text in [
            "post-merge the branch is red",
            "post-merge owed acme/app abc",
        ] {
            assert!(!is_entry(text), "{text}");
        }
    }
}
