//! What the repairs of a review cost, counted from its records (#9830).

use super::{
    call::Duty,
    checked::Checked,
    claims::{Inventory, Sorting},
    conversation::role,
    evidence::Texts,
    left::Cause,
    repairs::{Answer, Because, Repairs},
    subject::{FindingRef, ItemId, Party, Place, WHOLE},
    verdict::Side,
};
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

impl Figures {
    /// The figures in one line, `None` when nothing was to be repaired or checked.
    #[must_use]
    pub fn line(&self) -> Option<String> {
        let mut parts: Vec<String> = (self.roles.iter())
            .map(|(role, of)| {
                format!(
                    "{role} repaired {} reopened {} regressions {} additional rounds {}",
                    of.repaired, of.reopened, of.regressions, of.additional_rounds
                )
            })
            .collect();
        for (what, count) in [
            ("target", self.target),
            ("infrastructure", self.infrastructure),
        ] {
            if count > 0 {
                parts.push(format!("{what} {count}"));
            }
        }
        (!parts.is_empty()).then(|| format!("repairs {}", parts.join("; ")))
    }
}

/// Count `repairs`, the checks as they were answered and as they `stand` after a
/// dispute, and the judged claims, in the order of the rounds.
///
/// # Errors
/// A check that [`Record::check`](super::record::Record::check) refuses, and a
/// claim of a check that is not among `checks`. A claim of the search beside a check
/// counts for the role that made it.
pub fn figures(
    repairs: &[Repairs],
    (checks, stand): (&[Checked], &[Checked]),
    judged: &[Inventory],
) -> Result<Figures, String> {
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
    let kept: BTreeSet<&FindingRef> = (judged.iter())
        .filter(|inventory| (inventory.answered.iter()).any(|call| call.duty == Duty::Check))
        .flat_map(kept)
        .collect();
    let texts = Texts::of([], checks)?;
    let (of_checks, late): (Vec<_>, Vec<_>) =
        (kept.iter()).partition(|name| name.assignment.as_str() == WHOLE);
    for name in of_checks {
        texts.resolve(name)?;
    }
    for name in late {
        (figures.roles.entry(name.finder.clone()).or_default()).regressions += 1;
    }
    let mut last: BTreeMap<(&Party, &ItemId), bool> = BTreeMap::new();
    let mut reopened: BTreeSet<(&Party, &ItemId)> = BTreeSet::new();
    let mut rounds: BTreeSet<(&Party, &Place)> = BTreeSet::new();
    for check in stand {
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
    }
    for check in checks {
        let of = figures.roles.entry(role(&check.call).clone()).or_default();
        for (number, _) in (1..).zip(&check.raised) {
            of.regressions += usize::from(kept.contains(&check.reference(number)?));
        }
    }
    for (role, of) in &mut figures.roles {
        let done = |((by, _), done): &(&(&Party, &ItemId), &bool)| *by == role && **done;
        of.repaired = last.iter().filter(done).count();
        of.reopened = reopened.iter().filter(|(by, _)| *by == role).count();
        let checked = rounds.iter().filter(|(by, _)| *by == role).count();
        of.additional_rounds = checked.saturating_sub(1);
    }
    Ok(figures)
}

/// The first finding of each defect that was taken up and is not older than
/// the change.
fn kept(inventory: &Inventory) -> Vec<&FindingRef> {
    let Sorting::Ended { groups, .. } = &inventory.sorting else {
        return Vec::new();
    };
    let taken = (groups.iter()).filter(|group| group.outcome.side == Side::Repair);
    let first = taken.filter_map(|group| {
        let claim =
            (inventory.claims.iter()).find(|claim| group.claims.first() == Some(&claim.id))?;
        claim.from.first().filter(|_| claim.older.is_none())
    });
    first.collect()
}
