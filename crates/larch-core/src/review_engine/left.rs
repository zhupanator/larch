//! What is left when a review's last round has ended.

use super::{
    position::{Condition, Required, View, Wording},
    record::Record,
    repairs::{Due, Fix, Shown},
    settled::{Disagreement, Settled},
    subject::{
        Assignment, Commit, Digest, Evidence, EvidenceKind, ItemId, Obligation, Party, Place,
        Revision, Severity, distinct, filled,
    },
};
use crate::private_key_line;
use serde::{Deserialize, Serialize};
use std::fmt;

/// What the review hands on. One with nothing in it says that nothing is left.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Left {
    /// The last round.
    pub place: Place,
    /// Where each PR stood when the review ended.
    pub revisions: Vec<Revision>,
    pub repairs: Vec<LastRepair>,
    pub disagreements: Vec<Carried>,
    /// Serious items whose condition is not met. A child's review leaves none, since
    /// such an item blocks its landing. The field stays for the records that are
    /// posted, and [`super::remainder`] tells of what one holds.
    pub open: Vec<Open>,
    pub gaps: Vec<Gap>,
}

/// A repair that nobody checked.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LastRepair {
    /// The defect and the condition it was to meet.
    pub due: Due,
    /// What its author did, and how it was tested.
    pub fix: Fix,
    /// The revisions that a reviewer read last.
    pub reviewed: Vec<Revision>,
    /// What its push changed since the push or the review before it.
    pub changes: Vec<Touched>,
}

/// What a push changed in one PR.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Touched {
    pub change: Change,
    /// What the PR itself changed: nothing that came from the target alone.
    pub paths: Vec<String>,
    /// Whether the PR's own change is proven to be the same as before, on a
    /// newer commit of the target.
    pub equivalent: bool,
}

/// The assignments of a round that nobody took.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Gaps {
    pub place: Place,
    pub gaps: Vec<Gap>,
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

impl Cause {
    /// The settled item, where it is one.
    #[must_use]
    pub const fn item(&self) -> Option<&ItemId> {
        match self {
            Self::Item(id) => Some(id),
            Self::Job(_) | Self::Conflict(_) => None,
        }
    }

    /// The job that a forge or a validation calls `name`. An answer, and every
    /// text for people, has to name it, so one with a private key's BEGIN mark
    /// goes by its digest.
    #[must_use]
    pub fn job(name: &str) -> Self {
        Self::Job(if private_key_line(name).is_some() {
            format!("with a key's mark in its name, {}", Digest::of(name))
        } else {
            name.to_owned()
        })
    }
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

/// A disagreement that goes on with its item, every text in full.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Carried {
    pub item: ItemId,
    /// The place and title of each claim in it.
    pub about: Vec<String>,
    pub outcome: Settled,
    pub disagreement: Disagreement,
}

impl Carried {
    /// The grade of its outcome, else the highest that a side gives it.
    #[must_use]
    pub fn severity(&self) -> Option<Severity> {
        let outcome = match &self.outcome {
            Settled::Repair { severity, .. } => Some(*severity),
            Settled::NotNeeded { severity } | Settled::File { severity } => *severity,
            Settled::Refuted => None,
        };
        let sides = self
            .disagreement
            .views
            .iter()
            .filter_map(|it| match &it.view {
                View::Repair { severity, .. } => Some(*severity),
                View::Older { severity } | View::NotNeeded { severity, .. } => *severity,
                View::NoDefect => None,
            });
        outcome.or_else(|| sides.max())
    }
}

/// A serious defect that is still there.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Open {
    pub item: ItemId,
    pub severity: Severity,
    pub why: String,
    /// The files that its repair changed, where it is kept private.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<String>,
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

/// What stands for the words of a review that told of something about security.
const KEPT: &str = "kept private, since the review tells of something about security";

impl Left {
    /// The same without the review's words: everything is named, graded and tied to its
    /// commits, and says nothing else.
    #[must_use]
    pub fn without_words(&self) -> Self {
        let kept = || KEPT.to_owned();
        let repairs = self.repairs.iter().map(|it| {
            let due = Due {
                failure: kept(),
                required: kept(),
                cases: Vec::new(),
                proof: format!(
                    "{KEPT}. Look at the whole change yourself: when you can't tell, it is `not done`"
                ),
                evidence: Vec::new(),
                ..it.due.clone()
            };
            let none = || Shown::Not { why: kept() };
            let fix = Fix {
                commit: it.fix.commit.clone(),
                change: kept(),
                failed: none(),
                // The failure is its only case now.
                cases: vec![vec![Evidence {
                    kind: EvidenceKind::Code,
                    reference: it.fix.commit.to_string(),
                    shows: kept(),
                }]],
                nearby: none(),
                recovery: none(),
                elsewhere: kept(),
                no_test: Some(kept()),
                left: it.fix.left.as_ref().map(|_| kept()),
            };
            let changes = it.changes.iter().map(|it| Touched {
                paths: Vec::new(),
                ..it.clone()
            });
            LastRepair {
                due,
                fix,
                changes: changes.collect(),
                ..it.clone()
            }
        });
        let disagreements = self.disagreements.iter().map(|it| {
            let severity = it.severity();
            let outcome = match &it.outcome {
                Settled::Repair { severity, .. } => Settled::Repair {
                    severity: *severity,
                    condition: Wording::Text(Box::new(Condition {
                        failure: kept(),
                        required: Required::Text(kept()),
                        cases: Vec::new(),
                        proof: kept(),
                        contract: None,
                    })),
                    choice: None,
                },
                Settled::Refuted => Settled::Refuted,
                Settled::NotNeeded { .. } => Settled::NotNeeded { severity },
                Settled::File { .. } => Settled::File { severity },
            };
            Carried {
                item: it.item.clone(),
                about: Vec::new(),
                outcome,
                disagreement: Disagreement {
                    views: Vec::new(),
                    decided_by: kept(),
                    refuted_by: Vec::new(),
                },
            }
        });
        Self {
            repairs: repairs.collect(),
            disagreements: disagreements.collect(),
            open: (self.open.iter())
                .map(|it| Open {
                    why: kept(),
                    changed: Vec::new(),
                    ..it.clone()
                })
                .collect(),
            ..self.clone()
        }
    }

    /// Whether this may be what [`Self::without_words`] gave, so that another record may
    /// say more.
    #[must_use]
    pub fn lacks_words(&self) -> bool {
        let said = [
            self.repairs.is_empty(),
            self.disagreements.is_empty(),
            self.open.is_empty(),
        ];
        said.contains(&false) && *self == self.without_words()
    }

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
    const VERSION: u32 = 2;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        distinct("a PR", self.revisions.iter().map(|it| &it.of))?;
        for repair in &self.repairs {
            repair.due.check()?;
            repair.fix.check(&repair.due)?;
            if repair.changes.is_empty() {
                return Err(format!(
                    "{}: its last repair changed nothing",
                    repair.due.cause
                ));
            }
            for touched in &repair.changes {
                touched.change.check()?;
                let pr = &touched.change.pr;
                if !repair.reviewed.iter().any(|it| it.of == *pr) {
                    return Err(format!("{pr} was repaired and never reviewed"));
                }
                if !self.revisions.iter().any(|it| it.of == *pr) {
                    return Err(format!("{pr} was repaired and is no PR of the review"));
                }
            }
        }
        if self.revisions.is_empty() {
            return Err("it names no PR".to_owned());
        }
        distinct(
            "a last repair",
            (self.repairs.iter()).map(|it| (&it.due.cause, &it.fix.commit)),
        )?;
        distinct(
            "a disagreement",
            self.disagreements.iter().map(|it| &it.item),
        )?;
        distinct("an open item", self.open.iter().map(|it| &it.item))?;
        for open in &self.open {
            filled(&format!("item {}", open.item), "reason", &open.why)?;
        }
        check_gaps(&self.gaps)
    }
}

fn check_gaps(gaps: &[Gap]) -> Result<(), String> {
    distinct(
        "a gap",
        (gaps.iter()).map(|it| (&it.reviewer, &it.assignment, &it.what)),
    )?;
    gaps.iter().try_for_each(|gap| {
        if let Some(what) = &gap.what {
            what.check()?;
        }
        filled(&format!("{}'s gap", gap.reviewer), "reason", &gap.why)
    })
}

impl Record for Gaps {
    const KIND: &'static str = "review-gaps";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        check_gaps(&self.gaps)
    }
}
