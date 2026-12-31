//! What the repairs of a review cost, counted from its records (#9830).

use super::{
    checked::Checked,
    claims::{Inventory, Outcome, Sorting},
    conversation::role,
    left::Cause,
    repairs::{Answer, Because, Repairs},
    subject::{FindingRef, ItemId, Party, Place},
};
use crate::implement_epic::sorting::Route;
use std::collections::{BTreeMap, BTreeSet};

/// The figures of one review.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Figures {
    /// By the role that checked, whoever did its work.
    pub roles: BTreeMap<Party, Checks>,
    /// Conflicts, and failed jobs that the target branch has too. None of them
    /// is a finding.
    pub target: usize,
    /// Failed jobs of the infrastructure.
    pub infrastructure: usize,
}

/// The figures of one role's checks. An item counts once, over all rounds.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Checks {
    /// Settled items whose repair was found done at last.
    pub repaired: usize,
    /// Settled items whose repair was found not done at least once.
    pub reopened: usize,
    /// New claims that the judge kept, or could not judge, and that are not
    /// older than the change.
    pub regressions: usize,
    /// The rounds of checks after the first.
    pub additional_rounds: usize,
}

/// Count `repairs`, their `checks` and the judged claims, in the order of the
/// rounds.
#[must_use]
pub fn figures(repairs: &[Repairs], checks: &[Checked], judged: &[Inventory]) -> Figures {
    let mut figures = Figures::default();
    for (due, answer) in repairs
        .iter()
        .flat_map(|round| round.due.iter().zip(&round.answers))
    {
        match (&due.cause, answer) {
            (Cause::Conflict(_), _)
            | (
                _,
                Answer::Left {
                    because: Because::Target,
                    ..
                },
            ) => figures.target += 1,
            (
                _,
                Answer::Left {
                    because: Because::Infrastructure,
                    ..
                },
            ) => figures.infrastructure += 1,
            _ => {}
        }
    }
    let kept: BTreeSet<&FindingRef> = judged.iter().flat_map(kept).collect();
    let mut last: BTreeMap<(&Party, &ItemId), bool> = BTreeMap::new();
    let mut reopened: BTreeSet<(&Party, &ItemId)> = BTreeSet::new();
    let mut rounds: BTreeSet<(&Party, &Place)> = BTreeSet::new();
    for check in checks {
        let role = role(&check.call);
        rounds.insert((role, &check.call.place));
        for verdict in &check.verdicts {
            if let Cause::Item(item) = &verdict.cause {
                last.insert((role, item), verdict.done);
                if !verdict.done {
                    reopened.insert((role, item));
                }
            }
        }
        let of = figures.roles.entry(role.clone()).or_default();
        of.regressions += (kept.iter())
            .filter(|from| {
                (&from.place, &from.finder, &from.assignment)
                    == (
                        &check.call.place,
                        &check.call.reviewer,
                        &check.call.assignment,
                    )
            })
            .count();
    }
    for (role, of) in &mut figures.roles {
        let done = |((by, _), done): &(&(&Party, &ItemId), &bool)| *by == role && **done;
        of.repaired = last.iter().filter(done).count();
        of.reopened = reopened.iter().filter(|(by, _)| *by == role).count();
        let checked = rounds.iter().filter(|(by, _)| *by == role).count();
        of.additional_rounds = checked.saturating_sub(1);
    }
    figures
}

/// The first finding of each defect that was taken up and is not older than
/// the change.
fn kept(inventory: &Inventory) -> Vec<&FindingRef> {
    let Sorting::Ended { groups, .. } = &inventory.sorting else {
        return Vec::new();
    };
    let taken = groups.iter().filter(|group| match &group.outcome {
        Outcome::Decided { decision, .. } => decision.route() == Route::Keep,
        Outcome::Unfiltered => true,
    });
    let first = taken.filter_map(|group| {
        let claim =
            (inventory.claims.iter()).find(|claim| group.claims.first() == Some(&claim.id))?;
        claim.from.first().filter(|_| claim.older.is_none())
    });
    first.collect()
}
