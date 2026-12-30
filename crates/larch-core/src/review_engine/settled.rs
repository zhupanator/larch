//! What the negotiators settled, item by item.
//!
//! A repair, its check, a landing, the rounds after it and an epic's final
//! review all read an item from here.

use super::{
    position::View,
    record::{Record, RecordRef},
    subject::{
        ClaimRef, Evidence, FindingRef, ItemId, Party, Place, Severity, check_evidence, distinct,
        filled,
    },
};
use serde::{Deserialize, Serialize};

/// A round's settled items.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Settlement {
    pub place: Place,
    /// The [`super::claims::Inventory`] settled.
    pub claims: RecordRef,
    /// The [`super::position::Positions`] it was made of.
    pub positions: Vec<RecordRef>,
    pub items: Vec<Item>,
}

/// One settled item.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub id: ItemId,
    pub claims: Vec<ClaimRef>,
    /// Everyone who raised one of the claims, by the finding.
    pub finders: Vec<FindingRef>,
    pub outcome: Settled,
    pub evidence: Vec<Evidence>,
    /// Set when the negotiators ended apart.
    pub disagreement: Option<Disagreement>,
}

/// What becomes of an item.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Settled {
    Repair {
        severity: Severity,
        condition: Box<Condition>,
    },
    /// The evidence refutes it.
    Refuted,
    /// It is right, and this change need not repair it.
    NotNeeded,
    /// Older and outside the required work: it goes to the filing route.
    File,
}

/// What a repair must achieve. The owner chooses how.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    /// The concrete failure.
    pub failure: String,
    /// The result required in its place.
    pub required: Wording,
    /// The cases it covers, counterexamples among them.
    pub cases: Vec<String>,
    /// What tells a real repair from a superficial one.
    pub proof: String,
}

/// A text of its own, or the unchanged text of a position.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Wording {
    Text(String),
    /// The condition that `item` has in that [`super::position::Positions`].
    Position {
        record: RecordRef,
        item: ItemId,
    },
}

/// Positions that stayed apart to the end.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Disagreement {
    /// Each negotiator's last view.
    pub views: Vec<(Party, View)>,
    /// What decided the outcome all the same.
    pub decided_by: String,
}

impl Item {
    fn check(&self) -> Result<(), String> {
        let what = format!("item {}", self.id);
        if self.claims.is_empty() || self.finders.is_empty() {
            return Err(format!("{what} has no claim or no finder"));
        }
        distinct(&format!("a claim of {what}"), &self.claims)?;
        distinct(&format!("a finder of {what}"), &self.finders)?;
        if let Settled::Repair { condition, .. } = &self.outcome {
            filled(&what, "failure", &condition.failure)?;
            filled(&what, "proof of a repair", &condition.proof)?;
            if let Wording::Text(text) = &condition.required {
                filled(&what, "required result", text)?;
            }
        }
        if let Some(apart) = &self.disagreement {
            distinct(
                &format!("a negotiator of {what}"),
                apart.views.iter().map(|(by, _)| by),
            )?;
            if apart.views.len() < 2 {
                return Err(format!("{what}: one position alone is no disagreement"));
            }
            filled(&what, "reason that decided", &apart.decided_by)?;
        }
        check_evidence(&what, &self.evidence, true)
    }
}

impl Record for Settlement {
    const KIND: &'static str = "review-settlement";
    const VERSION: u32 = 1;

    fn place(&self) -> &Place {
        &self.place
    }

    fn check(&self) -> Result<(), String> {
        if !self.claims.names::<super::claims::Inventory>() || self.claims.place != self.place {
            return Err("the settlement answers no inventory of its round".to_owned());
        }
        let own =
            |it: &RecordRef| it.names::<super::position::Positions>() && it.place == self.place;
        if !self.positions.iter().all(own) {
            return Err("the settlement names a position of another round".to_owned());
        }
        if self.positions.is_empty() && !self.items.is_empty() {
            return Err("items are settled without a position".to_owned());
        }
        distinct("an item", self.items.iter().map(|it| &it.id))?;
        self.items.iter().try_for_each(Item::check)
    }
}
