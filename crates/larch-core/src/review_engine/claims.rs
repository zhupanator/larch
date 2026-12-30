//! The inventory of a round's claims, with their groups and decisions.
//!
//! The command joins findings of the same place and the same failure text to
//! one claim. The judge names the other duplicates and gives each group one
//! decision. An inventory without a claim is a round that found nothing, and
//! needs no judge.

use super::{
    call::{CallId, Duty},
    record::Record,
    subject::{
        Assignment, ClaimId, Evidence, FindingRef, Obligation, Party, Place, Revision,
        check_evidence, distinct, filled,
    },
};
use crate::implement_epic::sorting::Decision;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// A round's claims.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Inventory {
    pub place: Place,
    /// What was read, one for each PR or project.
    pub revisions: Vec<Revision>,
    /// The searches and checks that answered. Without one, no claim is no
    /// clean round.
    pub answered: Vec<CallId>,
    /// Who examined what in an epic's review. None in a child's, where each
    /// reviewer reads the whole change.
    pub coverage: Vec<Coverage>,
    pub claims: Vec<Claim>,
    pub sorting: Sorting,
}

/// One obligation of one reviewer, and what came of it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Coverage {
    pub what: Obligation,
    pub reviewer: Party,
    pub assignment: Assignment,
    pub result: Examined,
}

/// Whether an obligation was examined.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Examined {
    /// In an answered call, on this evidence.
    Yes { evidence: Vec<Evidence> },
    /// Where the reviewer looked and what is missing, or why no answer came.
    No { why: String },
}

/// Findings of one place and one failure text.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    pub id: ClaimId,
    pub title: String,
    /// `file:line`, or the unmet requirement.
    pub at: String,
    /// The finders' different texts, each once.
    pub texts: Vec<String>,
    pub from: Vec<FindingRef>,
    /// The evidence of a finder that marks the defect as older than the
    /// change.
    pub older: Option<String>,
}

/// How far the judge's work on an inventory is.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Sorting {
    /// The claims are frozen, and nothing is decided on record.
    Pending,
    Ended {
        /// The judge's calls, the failed ones too.
        calls: Vec<CallId>,
        /// Every claim is in exactly one.
        groups: Vec<Group>,
        /// Pairs of groups, each by its first claim, that may be one defect
        /// and that no judge could tell apart.
        maybe_same: Vec<(ClaimId, ClaimId)>,
    },
}

/// Claims of one defect.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    /// The claim that holds the decision, then the others.
    pub claims: Vec<ClaimId>,
    pub outcome: Outcome,
}

/// What the judge made of a group.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Outcome {
    Decided {
        #[serde(with = "words")]
        decision: Decision,
        /// The deciding fact, as the judge's line gives it.
        fact: String,
    },
    /// Every attempt of its part failed: it goes to the discussion undecided.
    Unfiltered,
}

/// A decision as the judge writes it: `KEEP harm`.
mod words {
    use super::Decision;
    use serde::{Deserialize as _, Deserializer, Serializer, de::Error as _};

    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde calls it with a reference"
    )]
    pub fn serialize<S: Serializer>(decision: &Decision, to: S) -> Result<S::Ok, S::Error> {
        let (decision, reason) = decision.words();
        to.collect_str(&format_args!("{decision} {reason}"))
    }

    pub fn deserialize<'a, D: Deserializer<'a>>(from: D) -> Result<Decision, D::Error> {
        let text = String::deserialize(from)?;
        Decision::ALL
            .into_iter()
            .find(|known| text.split_once(' ') == Some(known.words()))
            .ok_or_else(|| D::Error::custom(format!("`{text}` is no decision of a judge")))
    }
}

/// Refuse calls of another round or duty, one named twice, and none when some
/// are `needed`.
fn check_calls(
    place: &Place,
    calls: &[CallId],
    duties: &[Duty],
    needed: bool,
) -> Result<(), String> {
    if needed && calls.is_empty() {
        return Err(format!("no call is named for {duties:?}"));
    }
    distinct("a call", calls)?;
    calls.iter().try_for_each(|call| {
        call.check()?;
        if call.place == *place && duties.contains(&call.duty) {
            Ok(())
        } else {
            Err(format!(
                "a call of {} is none of {duties:?} here",
                call.reviewer
            ))
        }
    })
}

impl Inventory {
    fn check_coverage(&self) -> Result<(), String> {
        distinct(
            "an obligation of one reviewer",
            self.coverage
                .iter()
                .map(|it| (&it.what, &it.reviewer, &it.assignment)),
        )?;
        self.coverage.iter().try_for_each(|one| {
            one.what.check()?;
            let what = format!("{}'s coverage", one.reviewer);
            match &one.result {
                Examined::No { why } => filled(&what, "reason", why),
                Examined::Yes { evidence } => {
                    check_evidence(&what, evidence, true)?;
                    let own = |call: &CallId| {
                        call.reviewer == one.reviewer && call.assignment == one.assignment
                    };
                    if self.answered.iter().any(own) {
                        Ok(())
                    } else {
                        Err(format!("{what} has no answered call"))
                    }
                }
            }
        })
    }
}

impl Record for Inventory {
    const KIND: &'static str = "review-claims";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn place(&self) -> &Place {
        &self.place
    }

    fn check(&self) -> Result<(), String> {
        if self.revisions.is_empty() {
            return Err("the claims are bound to no revision".to_owned());
        }
        distinct("a revision", self.revisions.iter().map(|it| &it.of))?;
        check_calls(
            &self.place,
            &self.answered,
            &[Duty::Search, Duty::Check],
            true,
        )?;
        self.check_coverage()?;
        distinct("a claim", self.claims.iter().map(|claim| &claim.id))?;
        for claim in &self.claims {
            let what = format!("claim {}", claim.id);
            filled(&what, "title", &claim.title)?;
            filled(&what, "place", &claim.at)?;
            if claim.texts.is_empty() || claim.from.is_empty() {
                return Err(format!("{what} has no text or no finder"));
            }
            if claim.from.iter().any(|from| from.place != self.place) {
                return Err(format!("{what} was raised in another round"));
            }
        }
        let raised = self.claims.iter().flat_map(|claim| &claim.from);
        distinct("a finding", raised)?;
        let Sorting::Ended {
            calls,
            groups,
            maybe_same,
        } = &self.sorting
        else {
            return Ok(());
        };
        let sorts = [Duty::Sort, Duty::Join];
        check_calls(&self.place, calls, &sorts, !self.claims.is_empty())?;
        let grouped = || groups.iter().flat_map(|group| &group.claims);
        distinct("a claim of a group", grouped())?;
        let known: BTreeSet<&ClaimId> = self.claims.iter().map(|claim| &claim.id).collect();
        if grouped().collect::<BTreeSet<_>>() != known {
            return Err("the groups don't hold exactly the claims".to_owned());
        }
        for group in groups {
            let Some(first) = group.claims.first() else {
                return Err("a group holds no claim".to_owned());
            };
            if let Outcome::Decided { fact, .. } = &group.outcome {
                filled(&format!("claim {first}"), "deciding fact", fact)?;
            }
        }
        let heads: BTreeSet<&ClaimId> = groups.iter().filter_map(|it| it.claims.first()).collect();
        for (one, other) in maybe_same {
            if one == other || !heads.contains(one) || !heads.contains(other) {
                return Err(format!("{one} and {other} are no two groups"));
            }
        }
        Ok(())
    }
}
