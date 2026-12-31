//! What a child's round is about, fixed before its first call (#9552).
//!
//! Every reviewer of the round reads this and nothing newer, also one that
//! waited for a place. The first review may start before its PR exists, on a
//! commit that nobody pushed. Its change goes by its branch until then, and
//! counts for no PR: [`Fixed::joined`] gives it the PR's name once the PR holds
//! what was reviewed.

use super::{
    record::Record,
    subject::{Digest, Place, Revision, Unit, distinct, filled},
};
use serde::{Deserialize, Serialize};

/// The inputs of one round.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Fixed {
    pub place: Place,
    /// The step's changes in order, the lowest of a stack first.
    pub changes: Vec<FixedChange>,
    /// The issue, the decisions, and each change with its description.
    pub texts: Vec<FixedText>,
    /// The rule files of the destinations as accepted there, at the commit that
    /// each change starts at.
    pub rules: Vec<FixedText>,
}

/// One change of the step.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FixedChange {
    pub project: String,
    pub branch: String,
    /// The branch it goes to.
    pub target: String,
    /// The PR's reference, `None` before there is one.
    pub pr: Option<String>,
    pub revision: Revision,
    /// Of the PR's title and description, or of what they are to be.
    pub description: Digest,
}

/// A text of the round, by its path and its digest.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FixedText {
    pub name: String,
    pub digest: Digest,
}

impl FixedText {
    #[must_use]
    pub fn of(name: &str, text: &str) -> Self {
        Self {
            name: name.to_owned(),
            digest: Digest::of(text),
        }
    }
}

/// A PR as the forge has it now.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Opened {
    pub pr: String,
    pub project: String,
    pub branch: String,
    pub target: String,
    pub description: Digest,
}

impl FixedChange {
    /// The name of a change without a PR, which no PR has.
    #[must_use]
    pub fn unopened(project: &str, branch: &str) -> String {
        format!("{project}@{branch}")
    }

    /// The digest of a PR's title and description, whatever ends them.
    #[must_use]
    pub fn described(title: &str, description: &str) -> Digest {
        Digest::of(&format!("{}\n\n{}", title.trim(), description.trim()))
    }

    /// What the PR has otherwise than it was reviewed, in words.
    #[must_use]
    pub fn differs(&self, now: &Opened) -> Vec<String> {
        let mut found = Vec::new();
        if now.target != self.target {
            found.push(format!(
                "it goes to `{}`, and was reviewed for `{}`",
                now.target, self.target
            ));
        }
        if now.description != self.description {
            found.push("its title or description isn't the one that was reviewed".to_owned());
        }
        found
    }
}

impl Fixed {
    #[must_use]
    pub fn revisions(&self) -> Vec<Revision> {
        self.changes.iter().map(|it| it.revision.clone()).collect()
    }

    /// The same inputs with the PRs `now` for the changes that had none, and
    /// what keeps one of them from its PR. `None` when nothing is new.
    ///
    /// A head that moved keeps nobody: the review stands for the commit that it
    /// read, and the landing has to account for each change since.
    #[must_use]
    pub fn joined(&self, now: &[Opened]) -> Option<(Self, Vec<String>)> {
        let (mut joined, mut kept) = (self.clone(), Vec::new());
        for change in &mut joined.changes {
            let own = |it: &&Opened| it.project == change.project && it.branch == change.branch;
            let Some(opened) = now.iter().find(own).filter(|_| change.pr.is_none()) else {
                continue;
            };
            let differs = change.differs(opened);
            if differs.is_empty() {
                change.pr = Some(opened.pr.clone());
                change.revision.of.clone_from(&opened.pr);
            } else {
                kept.push(format!("{}: {}", opened.pr, differs.join("; ")));
            }
        }
        (joined != *self || !kept.is_empty()).then_some((joined, kept))
    }
}

impl Record for Fixed {
    const KIND: &'static str = "review-inputs";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        if !matches!(self.place.unit, Unit::Child { .. }) {
            return Err("only a child's round has them".to_owned());
        }
        if self.changes.is_empty() {
            return Err("nothing is to be reviewed".to_owned());
        }
        for change in &self.changes {
            for (part, text) in [
                ("project", &change.project),
                ("branch", &change.branch),
                ("target", &change.target),
            ] {
                filled("a change", part, text)?;
            }
            let unopened = Self::name(change);
            if change.revision.of != unopened {
                return Err(format!(
                    "the change of {} is read as {}",
                    unopened, change.revision.of
                ));
            }
        }
        distinct("a change", self.changes.iter().map(|it| &it.revision.of))?;
        for texts in [&self.texts, &self.rules] {
            distinct("a text", texts.iter().map(|it| &it.name))?;
        }
        Ok(())
    }
}

impl Fixed {
    fn name(change: &FixedChange) -> String {
        (change.pr.clone())
            .unwrap_or_else(|| FixedChange::unopened(&change.project, &change.branch))
    }
}

#[cfg(test)]
mod fixed_tests {
    use super::{super::subject::Commit, *};

    fn change(pr: Option<&str>, branch: &str) -> FixedChange {
        let commit = |digit: &str| Commit::new(&digit.repeat(40)).expect("commit");
        FixedChange {
            project: "a/app".to_owned(),
            branch: branch.to_owned(),
            target: "main".to_owned(),
            pr: pr.map(str::to_owned),
            revision: Revision {
                of: pr.map_or_else(|| FixedChange::unopened("a/app", branch), str::to_owned),
                base: commit("a"),
                head: commit("b"),
            },
            description: FixedChange::described("Keep it", "It was lost.\n"),
        }
    }

    fn fixed(changes: Vec<FixedChange>) -> Fixed {
        Fixed {
            place: Place {
                subject: "a/app#1".to_owned(),
                unit: Unit::Child {
                    step: "s1".to_owned(),
                },
                round: 1,
            },
            changes,
            texts: vec![FixedText::of("issue.md", "Keep it.")],
            rules: Vec::new(),
        }
    }

    fn opened(target: &str, title: &str) -> Opened {
        Opened {
            pr: "a/app#2".to_owned(),
            project: "a/app".to_owned(),
            branch: "keep".to_owned(),
            target: target.to_owned(),
            description: FixedChange::described(title, "It was lost."),
        }
    }

    /// A review from before its PR counts for the PR only as it was reviewed.
    #[test]
    fn a_change_joins_the_pr_that_holds_what_was_reviewed() {
        let before = fixed(vec![change(None, "keep"), change(Some("a/app#9"), "old")]);
        before.check().expect("a record");
        assert_eq!(before.joined(&[]), None);
        let (joined, kept) = (before.joined(&[opened("main", "Keep it")])).expect("new");
        assert_eq!(
            (joined.changes[0].revision.of.as_str(), kept.len()),
            ("a/app#2", 0)
        );
        joined.check().expect("a record");
        assert_eq!(joined.joined(&[opened("other", "Other")]), None);

        for (target, title) in [("other", "Keep it"), ("main", "Drop it")] {
            let (same, kept) = before.joined(&[opened(target, title)]).expect("told");
            assert_eq!((same == before, kept.len()), (true, 1), "{kept:?}");
        }
    }

    /// A change is never read under a name that isn't its own.
    #[test]
    fn a_change_goes_by_its_own_name() {
        let mut wrong = fixed(vec![change(None, "keep")]);
        wrong.changes[0].revision.of = "a/app#2".to_owned();
        assert!(wrong.check().is_err());
        assert!(fixed(Vec::new()).check().is_err());
        assert!(
            fixed(vec![change(None, "keep"), change(None, "keep")])
                .check()
                .is_err()
        );
    }
}
