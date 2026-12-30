//! The evidence for a landing: which head was reviewed, what became of the
//! claims, and why each change since may land.
//!
//! It is what a gate judges, never the judgment: whether each part holds is
//! for the gate to verify. CI, approvals and the forge's own state are not in
//! it, since they can change until the merge: the gate reads them then, on the
//! head that lands.

use super::{
    claims::Inventory,
    left::{Change, Left},
    record::{Record, RecordRef},
    settled::Settlement,
    subject::{Commit, Place, distinct, filled},
};
use serde::{Deserialize, Serialize};

/// The evidence for landing one step.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Landing {
    /// The last round.
    pub place: Place,
    /// Each round's [`Inventory`], one without a claim too.
    pub claims: Vec<RecordRef>,
    /// The [`Settlement`] of each round that had something to settle.
    pub settlements: Vec<RecordRef>,
    /// The [`Left`] of the last round, one with nothing in it too.
    pub left: RecordRef,
    pub prs: Vec<LandingPr>,
}

/// One PR of the landing.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LandingPr {
    pub pr: String,
    /// The head an independent reviewer read last.
    pub reviewed: Commit,
    /// The head that lands.
    pub lands: Commit,
    /// Every change from the one to the other, in order.
    pub since: Vec<Since>,
}

/// One change since the review, and why it may land.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Since {
    pub change: Change,
    pub by: Accounted,
}

/// Why a change after the review needs no further one.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Accounted {
    /// Proven to make the same change on the target's commit `onto`.
    Equivalent { onto: Commit },
    /// Checked in that round.
    Checked { round: u8 },
    /// One of the last repairs in [`Landing::left`].
    LastRepair,
}

impl LandingPr {
    fn check(&self, last: u8) -> Result<(), String> {
        filled("a landing", "PR", &self.pr)?;
        let mut at = &self.reviewed;
        for since in &self.since {
            since.change.check()?;
            if since.change.pr != self.pr || since.change.from != *at {
                return Err(format!(
                    "{}: the change to {} does not follow {at}",
                    self.pr, since.change.to
                ));
            }
            if let Accounted::Checked { round } = since.by
                && !(1..=last).contains(&round)
            {
                return Err(format!("{}: there was no round {round}", self.pr));
            }
            at = &since.change.to;
        }
        if at == &self.lands {
            Ok(())
        } else {
            Err(format!(
                "{}: nothing accounts for what changed from {at} to {}",
                self.pr, self.lands
            ))
        }
    }
}

/// Refuse references that are not to one `T` each of different rounds of
/// `place`'s unit, up to its own.
fn check_rounds<T: Record>(place: &Place, of: &[RecordRef]) -> Result<(), String> {
    distinct(
        &format!("a `{}`'s round", T::KIND),
        of.iter().map(|it| it.place.round),
    )?;
    let own = |it: &RecordRef| {
        it.names::<T>() && it.place.same_unit(place) && it.place.round <= place.round
    };
    if of.iter().all(own) {
        Ok(())
    } else {
        Err(format!("a `{}` of another review is named", T::KIND))
    }
}

impl Record for Landing {
    const KIND: &'static str = "review-landing";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn place(&self) -> &Place {
        &self.place
    }

    fn check(&self) -> Result<(), String> {
        check_rounds::<Inventory>(&self.place, &self.claims)?;
        if self.claims.len() != usize::from(self.place.round) {
            return Err("a round's claims are not named".to_owned());
        }
        check_rounds::<Settlement>(&self.place, &self.settlements)?;
        if !self.left.names::<Left>() || self.left.place != self.place {
            return Err("it does not name what the last round left".to_owned());
        }
        if self.prs.is_empty() {
            return Err("it lands no PR".to_owned());
        }
        distinct("a PR", self.prs.iter().map(|pr| &pr.pr))?;
        self.prs
            .iter()
            .try_for_each(|pr| pr.check(self.place.round))
    }
}
