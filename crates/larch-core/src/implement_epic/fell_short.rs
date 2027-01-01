//! Why a repair wasn't enough, for the child that repairs what is left (#10649).
//!
//! A finding whose repair didn't hold goes on under its own condition, word for
//! word. So a repair of the old cases looks whole, unless its owner is told what
//! the check of the repairs ran and what failed there.

use super::{
    epic_snapshot::is_harm,
    going_on::Verified,
    grand_review::{Findings, named},
    sorting::record::is_private,
};
use crate::review_engine::{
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

/// What the check of a cycle's repairs said of a finding that it still found open.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FellShort {
    pub cycle: u8,
    /// The checkers' words, with the cases that they tried.
    pub why: String,
}

/// Tell each finding of `own`, the records of one round or check, what `checks` said of it.
///
/// The `checks` are those up to it. They speak of its own condition, or of what a child's
/// review had left and one of its claims, in `settlement` and `claims`, is about.
///
/// The words of a check were never judged as a finding's are. Where they may be about
/// security, tell of a repair that has a private finding, or name another project, the
/// defect is private in every project.
pub fn tell(
    own: &mut [Findings],
    (settlement, claims): (&Settlement, &Inventory),
    known: &[Findings],
    checks: &[&Verified],
) {
    let mut private: BTreeSet<ItemId> = BTreeSet::new();
    for check in checks {
        let Unit::Repairs { cycle, .. } = check.place.unit else {
            continue;
        };
        let projects = check.revisions.iter();
        let projects: Vec<String> = projects.filter_map(|it| project_in(&it.of)).collect();
        let secret: Vec<&str> = (check.conditions.iter())
            .filter(|it| named(known, &it.finding).is_none_or(|it| it.private))
            .map(|it| it.step.as_str())
            .collect();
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
                let left = left.map(|it| {
                    // Its name begins with its step's.
                    let of = |step: &&str| it.defect.as_str().starts_with(&format!("{step}."));
                    (&it.why, it.private || secret.iter().any(of))
                });
                let all: Vec<(&String, bool)> = failed.chain(left).collect();
                for (why, is_secret) in all {
                    if is_secret
                        || is_private(why, [])
                        || stays_in("", &record.project, (&[why], &[]), &projects).is_err()
                    {
                        private.insert(finding.known_as().clone());
                    }
                    let why = why.clone();
                    let one = FellShort { cycle, why };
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
