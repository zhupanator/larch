//! One negotiator's positions on a round's kept items in one exchange.

use super::{
    call::{CallId, Duty},
    record::{Record, RecordRef},
    subject::{
        ClaimId, ClaimRef, Evidence, EvidenceKind, ItemId, Party, Place, Severity, check_evidence,
        distinct, filled,
    },
};
use serde::{Deserialize, Serialize};
use std::fmt;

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
    /// The calls that gave them, one for each part. None of the lead's own,
    /// who is called by nobody.
    pub calls: Vec<CallId>,
    /// The negotiator whose duty `by` has taken over.
    pub stands_for: Option<StandsFor>,
    /// The [`super::claims::Inventory`] it answers.
    pub claims: RecordRef,
    /// The positions of exchange 1 that exchange 2 showed. None in exchange 1.
    pub shown: Vec<RecordRef>,
    pub items: Vec<Position>,
}

/// Whom a stand-in stands for, and why that one gave no answer: in larch's own
/// words, since the record is posted.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StandsFor {
    pub role: Party,
    pub why: String,
}

/// Whose positions of a round, and in which exchange.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PositionsId {
    pub place: Place,
    pub exchange: u8,
    pub by: Party,
}

impl AsRef<Place> for PositionsId {
    fn as_ref(&self) -> &Place {
        &self.place
    }
}

impl fmt::Display for PositionsId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the positions of {} in exchange {}, {}",
            self.by, self.exchange, self.place
        )
    }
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
    /// The repairs it calls adequate, where negotiators choose one (contract
    /// 18). None in a child's review, whose owner chooses.
    pub repairs: Vec<Adequate>,
    pub evidence: Vec<Evidence>,
    /// What refutes the claimed failure, or a higher severity (contract 10):
    /// several where one item holds several failures.
    pub refutations: Vec<Refutation>,
    /// In exchange 2, what the others' refutations leave open: one for each that
    /// it answers.
    pub against: Vec<Answer>,
    /// In exchange 2, the evidence that changed this negotiator's mind.
    pub changed: Option<Evidence>,
    /// Whether each claim that is to be filed, and was marked as perhaps the
    /// same, is this defect. It may say so of another item too that was marked
    /// so, by its first claim: that is kept and decides nothing.
    pub same: Vec<Same>,
    /// The defect of an earlier round of an epic's review that this one is.
    pub known: Option<ItemId>,
}

/// Evidence that refutes: its `shows` is the failure it refutes.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Refutation {
    pub evidence: Evidence,
    /// It refutes only how grave the defect is said to be.
    pub grade: bool,
    /// The negotiator's judgment: why that rules the failure out.
    pub judgment: String,
}

impl Refutation {
    /// How an answer names it: `test a.rs::cut`, and `grade test a.rs::cut` where
    /// it refutes only the grade. Its judgment may be worded in any way.
    #[must_use]
    pub fn named(&self) -> String {
        let grade = if self.grade { "grade " } else { "" };
        format!(
            "{grade}{} {}",
            self.evidence.kind.word(),
            self.evidence.reference
        )
    }
}

/// Evidence of the case that a refutation leaves open.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    /// The refutation it answers, as [`Refutation::named`] has it.
    pub to: String,
    pub evidence: Evidence,
}

/// Whether a claim marked as perhaps the same is one defect with the item.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Same {
    pub claim: ClaimRef,
    pub one_defect: bool,
}

/// What a repair must achieve. The owner chooses how.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    /// The concrete failure.
    pub failure: String,
    /// The result required in its place.
    pub required: Required,
    /// The cases it covers, counterexamples among them.
    pub cases: Vec<String>,
    /// What tells a real repair from a superficial one.
    pub proof: String,
    /// The documented contract that a repair has to change, and why.
    pub contract: Option<String>,
}

/// A required result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Required {
    Text(String),
    /// What a finder proposed, unchanged: a text of a claim of the round, by
    /// its place in the claim, from 0.
    Proposal {
        claim: ClaimId,
        text: usize,
    },
}

/// A condition of its own, or the unchanged one of a position.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Wording {
    Text(Box<Condition>),
    /// The condition that `item` has in that [`Positions`].
    Position {
        record: RecordRef,
        item: ItemId,
    },
}

impl Condition {
    pub(super) fn check(&self, what: &str) -> Result<(), String> {
        filled(what, "failure", &self.failure)?;
        filled(what, "proof of a repair", &self.proof)?;
        if let Required::Text(text) = &self.required {
            filled(what, "required result", text)?;
        }
        if let Some(contract) = &self.contract {
            filled(what, "changed contract", contract)?;
        }
        self.cases
            .iter()
            .try_for_each(|case| filled(what, "case", case))
    }
}

impl Wording {
    pub(super) fn check(&self, what: &str) -> Result<(), String> {
        match self {
            Self::Text(condition) => condition.check(what),
            Self::Position { record, .. } if record.names::<Positions>() => Ok(()),
            Self::Position { .. } => Err(format!("{what}: its condition refers to no positions")),
        }
    }
}

/// A repair that would meet the condition, as the negotiator sees it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Adequate {
    pub repair: String,
    /// Whether it is the one the negotiator wants.
    pub supported: bool,
}

/// Whether there is a defect, and what should come of it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum View {
    /// Needed in this change: how bad it is, and what a repair must achieve.
    Repair {
        severity: Severity,
        condition: Wording,
    },
    /// A defect older than the change and outside the required work. Without a
    /// severity it isn't serious.
    Older { severity: Option<Severity> },
    /// A defect this change need not repair. Without a severity it isn't
    /// serious.
    NotNeeded {
        severity: Option<Severity>,
        why: String,
    },
    /// No defect. The evidence refutes the claimed failure.
    NoDefect,
}

impl Position {
    pub(super) fn check(&self) -> Result<(), String> {
        let what = format!("item {}", self.item);
        if self.claims.is_empty() {
            return Err(format!("{what} is about no claim"));
        }
        distinct(&format!("a claim of {what}"), &self.claims)?;
        match &self.view {
            View::Repair { condition, .. } => condition.check(&what)?,
            View::NotNeeded { why, .. } => filled(&what, "reason", why)?,
            View::Older { .. } | View::NoDefect => {}
        }
        if let Some(why) = &self.regrouped {
            filled(&what, "reason for its claims", why)?;
        }
        distinct(
            &format!("a repair of {what}"),
            self.repairs.iter().map(|it| &it.repair),
        )?;
        for one in &self.repairs {
            filled(&what, "repair", &one.repair)?;
        }
        if self.repairs.iter().filter(|it| it.supported).count() > 1 {
            return Err(format!("{what}: two repairs are supported"));
        }
        distinct(
            &format!("a claim beside {what}"),
            self.same.iter().map(|it| &it.claim),
        )?;
        for refutation in &self.refutations {
            let what = format!("{what}'s refutation");
            check_evidence(&what, std::slice::from_ref(&refutation.evidence), true)?;
            filled(&what, "judgment", &refutation.judgment)?;
            if refutation.evidence.kind == EvidenceKind::Run {
                return Err(format!(
                    "{what} is neither a test, nor a contract's text, nor code"
                ));
            }
        }
        if self
            .against
            .iter()
            .any(|it| it.evidence.kind == EvidenceKind::Run)
        {
            return Err(format!(
                "{what}: a run answers no refutation; `against` takes a test, a contract's text or code"
            ));
        }
        for one in &self.against {
            filled(&what, "answered refutation", &one.to)?;
        }
        let against = self.against.iter().map(|it| &it.evidence);
        for one in against.chain(&self.changed) {
            check_evidence(&what, std::slice::from_ref(one), true)?;
        }
        check_evidence(&what, &self.evidence, self.refutations.is_empty())
    }
}

impl Record for Positions {
    const KIND: &'static str = "review-positions";
    const VERSION: u32 = 2;
    type Id = PositionsId;

    fn id(&self) -> PositionsId {
        PositionsId {
            place: self.place.clone(),
            exchange: self.exchange,
            by: self.by.clone(),
        }
    }

    fn check(&self) -> Result<(), String> {
        if !(1..=EXCHANGES).contains(&self.exchange) {
            return Err(format!("there is no exchange {}", self.exchange));
        }
        if let Some(other) = &self.stands_for {
            if other.role == self.by {
                return Err(format!("{} stands for itself", self.by));
            }
            filled(&self.by.to_string(), "reason to stand in", &other.why)?;
        }
        let duty = if self.exchange == 1 {
            Duty::Position
        } else {
            Duty::Discuss
        };
        distinct("a call", &self.calls)?;
        for call in &self.calls {
            call.check()?;
            let role = self.stands_for.as_ref().map(|it| &it.role);
            if (&call.place, call.duty, &call.reviewer) != (&self.place, duty, &self.by)
                || call.stands_for.as_ref() != role
                || call.assignment != self.calls[0].assignment
            {
                return Err(format!("{call} gave none of these positions"));
            }
        }
        if !self.claims.is_of::<super::claims::Inventory>(&self.place) {
            return Err("the positions answer no inventory of their round".to_owned());
        }
        let own = |it: &RecordRef| it.is_of::<Self>(&self.place);
        if (self.exchange == 1) != self.shown.is_empty() || !self.shown.iter().all(own) {
            return Err(
                "positions name those of exchange 1 that they were shown, in exchange 2 alone"
                    .to_owned(),
            );
        }
        distinct("an item", self.items.iter().map(|it| &it.item))?;
        self.items.iter().try_for_each(Position::check)
    }
}
