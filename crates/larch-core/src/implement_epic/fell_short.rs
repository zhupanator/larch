//! Why a repair wasn't enough, for the child that repairs what is left (#10649).
//!
//! A finding whose repair didn't hold goes on under its own condition, word for
//! word. So a repair of the old cases looks whole, unless its owner is told what
//! the check of the repairs ran and what failed there.

use super::{
    epic_snapshot::{bare_name, is_harm},
    going_on::{Repaired, Verified},
    grand_review::{Findings, named},
    sorting::record::is_private,
    table::project_of,
};
use crate::review_engine::{
    asking::cited,
    claims::Inventory,
    localizing::{project_in, stays_in},
    settled::Settlement,
    subject::{ItemId, Unit},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// What an owner hands back as `done_by` when it holds that the check is wrong.
pub const CHECK_WRONG: &str = "check wrong";
/// The file with its evidence, in the step's directory. It may tell of a private
/// finding, so it stays there.
pub const EVIDENCE: &str = "check-wrong.md";

/// What a check said of a finding that it still found open: that of a cycle's repairs, or
/// of an operation of the resolution.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FellShort {
    pub cycle: u8,
    /// The number of the operation after that cycle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<u16>,
    /// The checkers' words, with the cases that they tried.
    pub why: String,
    /// Not everyone in the project can read all that the checkers were given, so no post
    /// has these words. Whoever judges on this machine reads them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub untold: bool,
}

impl FellShort {
    /// What the issue of a finding that isn't private says.
    #[must_use]
    pub fn told(&self) -> &str {
        if self.untold { UNTOLD } else { &self.why }
    }
}

/// The check of an operation of the resolution, or of the repairs of a cycle, in words.
fn check(of: Result<u16, u16>) -> String {
    match of {
        Ok(operation) => format!("check of operation {operation} of the resolution"),
        Err(cycle) => format!("check of the repairs of cycle {cycle}"),
    }
}

/// Whether `text` is what [`FellShort::check`] says of one.
pub(super) fn is_check(text: &str) -> bool {
    let mut numbers = text.split(' ').filter_map(|it| it.parse().ok());
    numbers.any(|it| text == check(Ok(it)) || text == check(Err(it)))
}

impl FellShort {
    /// The check that said it, in words.
    #[must_use]
    pub fn check(&self) -> String {
        let of = self.operation.ok_or_else(|| self.cycle.into());
        check(of)
    }

    /// Where it stands among the checks of a finding: the last one counts.
    #[must_use]
    pub const fn order(&self) -> (Option<u16>, u8) {
        (self.operation, self.cycle)
    }
}

/// Whether the words `why` of a check, for the people of `project`, have to stay on this
/// machine: they may be about security, or name another of `projects`.
pub(super) fn is_kept(why: &str, project: &str, projects: &[String]) -> bool {
    is_private(why, []) || stays_in("", project, (&[why], &[]), projects).is_err()
}

/// What each check of `all` said, quoted for whoever judges next.
#[must_use]
pub fn said(all: &[FellShort]) -> String {
    let each = all.iter().map(|one| {
        let (check, why) = (one.check(), cited(&one.why));
        format!("The {check} found it not met:\n\n{why}\n")
    });
    each.collect()
}

/// What whoever judges next is told of the owner of `step`, which changed nothing, with
/// its `evidence`. What the check had [`said`] belongs before it.
#[must_use]
pub fn disputed(step: &str, evidence: &str) -> String {
    format!(
        "The owner of {step} changed nothing, since it holds that the check before was wrong. Decide between the two by the code. Its evidence:\n\n{}",
        cited(evidence)
    )
}

/// What a project is told where a check's words may be of what not everyone there can read.
const UNTOLD: &str = "The check found the condition still unmet. What it said stays on the machine of the review: not everyone here can read all that it was given.";

/// The repair of `check` whose child's review had left `harm`: the harm's name begins
/// with the step's.
fn left_by<'a>(check: &'a Verified, harm: &ItemId) -> Option<&'a Repaired> {
    let own = |it: &&Repaired| {
        let rest = bare_name(harm).strip_prefix(&it.step);
        rest.is_some_and(|rest| rest.starts_with('.'))
    };
    check
        .repairs
        .iter()
        .filter(own)
        .max_by_key(|it| it.step.len())
}

/// Tell each finding of `own`, the records of one round or check, what `checks` said of it.
///
/// The `checks` are those up to it. They speak of its own condition, or of what a child's
/// review had left and one of its claims, in `settlement` and `claims`, is about.
///
/// Each project gets only the words on its own repairs. They were never judged as a
/// finding's are. Where they may be about security, tell of a repair that has a private
/// finding, name another project, or are of a repair whose project nobody knows, the
/// defect is private in every project. With each check
/// stands whether its words are [`FellShort::untold`].
pub fn tell(
    own: &mut [Findings],
    (settlement, claims): (&Settlement, &Inventory),
    known: &[Findings],
    checks: &[(&Verified, bool)],
) {
    let mut private: BTreeSet<ItemId> = BTreeSet::new();
    for &(check, untold) in checks {
        let Unit::Repairs { cycle, .. } = check.place.unit else {
            continue;
        };
        let projects = check.revisions.iter();
        let projects: Vec<String> = projects.filter_map(|it| project_in(&it.of)).collect();
        let secret = check.conditions.iter();
        let secret = secret
            .filter(|it| named(known, &it.finding).is_none_or(|it| it.private))
            .map(|it| it.step.as_str());
        let kept = check.repairs.iter().filter(|it| it.private);
        let secret: Vec<&str> = secret.chain(kept.map(|it| it.step.as_str())).collect();
        for record in own.iter_mut() {
            let here = record.place == check.place;
            for finding in &mut record.findings {
                // One defect can be settled in several items.
                let of = settlement.items.iter().filter(|it| {
                    it.id == finding.defect || it.known.as_ref() == Some(finding.known_as())
                });
                let of = of.flat_map(|it| &it.claims);
                let carried: BTreeSet<&ItemId> = of
                    .filter_map(|it| claims.claim(&it.claim))
                    .flat_map(|it| &it.carried)
                    .collect();
                let is_about = |harm: &ItemId| carried.iter().any(|it| is_harm(it, harm, cycle));
                let failed = check.conditions.iter().filter(|it| {
                    !it.done
                        && it.finding.project == record.project
                        && named(known, &it.finding).is_some_and(|was| {
                            here && was.known_as() == finding.known_as() || is_about(was.known_as())
                        })
                });
                let failed = failed.map(|it| (&it.why, secret.contains(&it.step.as_str())));
                let left = check.left.iter().filter(|it| is_about(&it.defect));
                let left = left.filter_map(|it| {
                    let by = left_by(check, &it.defect);
                    let mut of = by.iter().flat_map(|it| &it.prs).peekable();
                    let is_known = of.peek().is_some();
                    if is_known && !of.any(|pr| project_of(pr) == Some(&record.project)) {
                        return None;
                    }
                    let is_secret = by.is_none_or(|it| secret.contains(&it.step.as_str()));
                    Some((&it.why, it.private || !is_known || is_secret))
                });
                let all: Vec<(&String, bool)> = failed.chain(left).collect();
                for (why, is_secret) in all {
                    if is_secret || is_kept(why, &record.project, &projects) {
                        private.insert(finding.known_as().clone());
                    }
                    let one = FellShort {
                        cycle,
                        operation: None,
                        why: why.clone(),
                        untold,
                    };
                    if let Some(told) = &mut finding.told
                        && !told.fell_short.contains(&one)
                    {
                        told.fell_short.push(one);
                    }
                }
            }
        }
    }
    for finding in own.iter_mut().flat_map(|it| &mut it.findings) {
        finding.private |= private.contains(finding.known_as());
    }
}
