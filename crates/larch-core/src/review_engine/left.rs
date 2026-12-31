//! What is left when a review's last round has ended.

use super::{
    record::Record,
    settled::Disagreement,
    subject::{
        Assignment, Commit, Digest, Evidence, ItemId, Obligation, Party, Place, Severity,
        check_evidence, distinct, filled,
    },
};
use serde::{Deserialize, Serialize};
use std::fmt;

/// What the review hands on. One with nothing in it says that nothing is left.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Left {
    /// The last round.
    pub place: Place,
    pub repairs: Vec<LastRepair>,
    pub disagreements: Vec<Carried>,
    /// Serious items whose condition is not met.
    pub open: Vec<Open>,
    pub gaps: Vec<Gap>,
}

/// A repair that nobody checked.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LastRepair {
    pub cause: Cause,
    pub change: Change,
    /// How its author tested it.
    pub evidence: Vec<Evidence>,
}

/// What a change after a review answers.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Cause {
    Item(ItemId),
    /// A failed job of CI, or a check of the validation before the push.
    Job(String),
    /// A conflict with the target's commit.
    Conflict(Commit),
}

/// The name an answer has it by: `7b-1`, `job CI/test`, `conflict <commit>`.
impl fmt::Display for Cause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Item(id) => write!(f, "{id}"),
            Self::Job(name) => write!(f, "job {name}"),
            Self::Conflict(commit) => write!(f, "conflict {commit}"),
        }
    }
}

/// What changed between two heads of a PR.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub pr: String,
    pub from: Commit,
    pub to: Commit,
    /// The digest of the change between them.
    pub digest: Digest,
}

impl Change {
    pub(super) fn check(&self) -> Result<(), String> {
        filled("a change", "PR", &self.pr)?;
        if self.from == self.to {
            return Err(format!("{}: a change from {} to itself", self.pr, self.to));
        }
        Ok(())
    }
}

/// A disagreement that goes on with its item.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Carried {
    pub item: ItemId,
    pub disagreement: Disagreement,
}

/// A serious defect that is still there.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Open {
    pub item: ItemId,
    pub severity: Severity,
    pub why: String,
}

/// Coverage that a reviewer owed and nobody gave.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Gap {
    pub reviewer: Party,
    pub assignment: Assignment,
    /// What stays unexamined; the whole assignment when nothing is named.
    pub what: Option<Obligation>,
    pub why: String,
}

impl Left {
    /// Whether nothing is left.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.repairs.is_empty()
            && self.disagreements.is_empty()
            && self.open.is_empty()
            && self.gaps.is_empty()
    }
}

impl Record for Left {
    const KIND: &'static str = "review-left";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        for repair in &self.repairs {
            repair.change.check()?;
            check_evidence("a last repair", &repair.evidence, true)?;
        }
        distinct(
            "a last repair",
            self.repairs.iter().map(|it| (&it.cause, &it.change)),
        )?;
        distinct(
            "a disagreement",
            self.disagreements.iter().map(|it| &it.item),
        )?;
        distinct("an open item", self.open.iter().map(|it| &it.item))?;
        for open in &self.open {
            filled(&format!("item {}", open.item), "reason", &open.why)?;
        }
        distinct(
            "a gap",
            self.gaps
                .iter()
                .map(|it| (&it.reviewer, &it.assignment, &it.what)),
        )?;
        self.gaps.iter().try_for_each(|gap| {
            if let Some(what) = &gap.what {
                what.check()?;
            }
            filled(&format!("{}'s gap", gap.reviewer), "reason", &gap.why)
        })
    }
}
