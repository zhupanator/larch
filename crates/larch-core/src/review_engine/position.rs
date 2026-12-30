//! One negotiator's positions on a round's kept items in one exchange.

use super::{
    record::{Record, RecordRef},
    subject::{
        ClaimRef, Evidence, ItemId, Party, Place, Severity, check_evidence, distinct, filled,
    },
};
use serde::{Deserialize, Serialize};

/// The most exchanges an item gets (contract 9).
pub const EXCHANGES: u8 = 2;

/// What one negotiator answered.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Positions {
    pub place: Place,
    /// 1, unseen by the others, or 2, over what differs.
    pub exchange: u8,
    pub by: Party,
    /// The negotiator whose duty `by` has taken over.
    pub stands_for: Option<Party>,
    /// The [`super::claims::Inventory`] it answers.
    pub claims: RecordRef,
    pub items: Vec<Position>,
}

/// One item as the negotiator sees it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Position {
    pub item: ItemId,
    /// The claims it is about: several when the item joins them, and the claim
    /// of another item too when it is one part of it.
    pub claims: Vec<ClaimRef>,
    /// Why claims were joined or split otherwise than the judge grouped them.
    pub regrouped: Option<String>,
    pub view: View,
    pub evidence: Vec<Evidence>,
}

/// Whether there is a defect, and what should come of it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum View {
    /// Needed in this change: how bad it is, and what a repair must achieve.
    Repair {
        severity: Severity,
        condition: String,
    },
    /// A defect older than the change and outside the required work.
    Older { severity: Option<Severity> },
    /// A defect this change need not repair.
    NotNeeded { why: String },
    /// No defect. The evidence refutes the claimed failure.
    NoDefect,
}

impl Position {
    fn check(&self) -> Result<(), String> {
        let what = format!("item {}", self.item);
        if self.claims.is_empty() {
            return Err(format!("{what} is about no claim"));
        }
        distinct(&format!("a claim of {what}"), &self.claims)?;
        match &self.view {
            View::Repair { condition, .. } => filled(&what, "condition", condition)?,
            View::NotNeeded { why } => filled(&what, "reason", why)?,
            View::Older { .. } | View::NoDefect => {}
        }
        if let Some(why) = &self.regrouped {
            filled(&what, "reason for its claims", why)?;
        }
        check_evidence(&what, &self.evidence, true)
    }
}

impl Record for Positions {
    const KIND: &'static str = "review-positions";
    const VERSION: u32 = 1;

    fn place(&self) -> &Place {
        &self.place
    }

    fn check(&self) -> Result<(), String> {
        if !(1..=EXCHANGES).contains(&self.exchange) {
            return Err(format!("there is no exchange {}", self.exchange));
        }
        if self.stands_for.as_ref() == Some(&self.by) {
            return Err(format!("{} stands for itself", self.by));
        }
        if !self.claims.names::<super::claims::Inventory>() || self.claims.place != self.place {
            return Err("the positions answer no inventory of their round".to_owned());
        }
        distinct("an item", self.items.iter().map(|it| &it.item))?;
        self.items.iter().try_for_each(Position::check)
    }
}
