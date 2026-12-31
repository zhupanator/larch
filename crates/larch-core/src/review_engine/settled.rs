//! What the negotiators settled, item by item.
//!
//! A repair, its check, a landing, the rounds after it and an epic's final
//! review all read an item from here.

use super::{
    position::{Answer, Refutation, Same, View, Wording},
    record::{Record, RecordRef},
    searching::is_architecture,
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
    /// The lead's [`Choices`], where no repair had two supporters.
    pub choices: Option<RecordRef>,
    pub items: Vec<Item>,
}

/// What the lead decided where no repair had two supporters (contract 18). It
/// is no exchange: everyone's last position is given.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Choices {
    pub place: Place,
    pub claims: RecordRef,
    /// All positions of the discussion.
    pub positions: Vec<RecordRef>,
    pub by: Party,
    pub items: Vec<Chose>,
}

/// The lead's choice for one item.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Chose {
    pub item: ItemId,
    pub chosen: Chosen,
}

impl Record for Choices {
    const KIND: &'static str = "review-choices";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        let own = |it: &RecordRef| it.is_of::<super::position::Positions>(&self.place);
        if !self.claims.is_of::<super::claims::Inventory>(&self.place)
            || !self.positions.iter().all(own)
        {
            return Err("the choices name a record of another round".to_owned());
        }
        distinct("a chosen item", self.items.iter().map(|it| &it.item))?;
        self.items.iter().try_for_each(|one| {
            let what = format!("item {}", one.item);
            match &one.chosen {
                Chosen::Supported { .. } => {
                    Err(format!("{what}: nobody chooses a repair that two support"))
                }
                Chosen::ByDriver { .. } => Ok(()),
                Chosen::Written { repair, .. } => filled(&what, "repair", repair),
                Chosen::Infeasible { why, .. } => filled(&what, "reason", why),
            }
        })
    }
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
    /// Whether the judge gave no decision on it: it came here undecided.
    pub unfiltered: bool,
    /// The claims to be filed that were marked as perhaps the same. One that is
    /// this defect is among `claims`; any other goes its own way.
    pub beside: Vec<Same>,
    /// Set when the negotiators ended apart.
    pub disagreement: Option<Disagreement>,
    /// The defect of an earlier round that two negotiators take it for. It is
    /// that one come back, and no new defect.
    pub known: Option<ItemId>,
}

/// What becomes of an item.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Settled {
    Repair {
        severity: Severity,
        condition: Wording,
        /// The repair chosen, where negotiators choose one (contract 18). None
        /// in a child's review, whose owner chooses.
        choice: Option<Choice>,
    },
    /// The evidence refutes it.
    Refuted,
    /// It is right, and this change need not repair it. Without a severity it
    /// isn't serious.
    NotNeeded { severity: Option<Severity> },
    /// Older and outside the required work: it goes to the filing route.
    /// Without a severity it isn't serious.
    File { severity: Option<Severity> },
}

/// The repairs that were proposed, and the one chosen.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub candidates: Vec<Candidate>,
    pub chosen: Chosen,
}

/// One proposed repair and who is for it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub repair: String,
    /// Those who want this one.
    pub supported_by: Vec<Party>,
    /// Those who call it adequate and want another.
    pub adequate_to: Vec<Party>,
}

/// How the repair was chosen. A candidate goes by its place in the list,
/// from 0.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Chosen {
    /// Two negotiators or more support it.
    Supported { candidate: usize },
    /// None had two supporters: the driver chose among the adequate ones.
    ByDriver { candidate: usize },
    /// None was adequate: the driver wrote this one. For each candidate `breaks` names
    /// the architecture entry that rules it out, as `<number> <file>:<line>: <why>`.
    Written {
        repair: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        breaks: Vec<String>,
    },
    /// None was adequate, as above, and none is possible: the defect stays open.
    Infeasible {
        why: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        breaks: Vec<String>,
    },
}

impl Choice {
    /// The candidate that two negotiators or more want.
    pub(super) fn wanted(candidates: &[Candidate]) -> Option<usize> {
        let most = (candidates.iter().map(|it| it.supported_by.len())).max()?;
        let first = || {
            candidates
                .iter()
                .position(|it| it.supported_by.len() == most)
        };
        (most >= 2).then(first).flatten()
    }

    /// Whether `chosen` is one that these candidates leave.
    pub(super) fn leaves(candidates: &[Candidate], chosen: &Chosen) -> bool {
        let wanted = Self::wanted(candidates);
        match chosen {
            Chosen::Supported { candidate } => wanted == Some(*candidate),
            Chosen::ByDriver { candidate } => wanted.is_none() && *candidate < candidates.len(),
            // Each candidate is one that somebody calls adequate, so each needs what
            // rules it out.
            Chosen::Written { breaks, .. } | Chosen::Infeasible { breaks, .. } => {
                wanted.is_none()
                    && breaks.len() == candidates.len()
                    && (1..).zip(breaks).all(|(number, it)| rules_out(number, it))
            }
        }
    }

    /// The text of the chosen repair, `None` where none is possible.
    #[must_use]
    pub fn repair(&self) -> Option<&str> {
        match &self.chosen {
            Chosen::Supported { candidate } | Chosen::ByDriver { candidate } => {
                self.candidates.get(*candidate).map(|it| it.repair.as_str())
            }
            Chosen::Written { repair, .. } => Some(repair),
            Chosen::Infeasible { .. } => None,
        }
    }

    fn check(&self, what: &str) -> Result<(), String> {
        let all = &self.candidates;
        distinct(
            &format!("a repair of {what}"),
            all.iter().map(|it| &it.repair),
        )?;
        for one in all {
            filled(what, "repair", &one.repair)?;
            distinct(
                &format!("a negotiator for a repair of {what}"),
                one.supported_by.iter().chain(&one.adequate_to),
            )?;
            if one.supported_by.is_empty() && one.adequate_to.is_empty() {
                return Err(format!("{what}: a repair is adequate to nobody"));
            }
        }
        distinct(
            &format!("a supporter among the repairs of {what}"),
            all.iter().flat_map(|it| &it.supported_by),
        )?;
        match &self.chosen {
            Chosen::Written { repair, .. } => filled(what, "driver's repair", repair)?,
            Chosen::Infeasible { why, .. } => filled(what, "reason without a repair", why)?,
            Chosen::Supported { .. } | Chosen::ByDriver { .. } => {}
        }
        if Self::leaves(all, &self.chosen) {
            Ok(())
        } else {
            Err(format!("{what}: its repair wasn't chosen as it says"))
        }
    }
}

/// Whether `line` says which architecture entry the candidate `number` breaks.
fn rules_out(number: usize, line: &str) -> bool {
    let entry = line.strip_prefix(&format!("{number} "));
    let mut parts = entry.unwrap_or_default().splitn(3, ':').map(str::trim);
    let (file, at, why) = (parts.next(), parts.next(), parts.next());
    file.is_some_and(is_architecture)
        && at.is_some_and(|it| it.parse::<usize>().is_ok_and(|it| it > 0))
        && why.is_some_and(|it| !it.is_empty())
}

/// Positions that stayed apart to the end.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Disagreement {
    /// Each negotiator's last view and its evidence.
    pub views: Vec<Stand>,
    /// What decided the outcome all the same.
    pub decided_by: String,
    /// The refutations that decided it, from either exchange.
    pub refuted_by: Vec<Refutation>,
}

/// One negotiator's side of a disagreement, by its role.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Stand {
    pub by: Party,
    pub view: View,
    pub evidence: Vec<Evidence>,
    /// What it refuted in either exchange, with its judgment.
    pub refutations: Vec<Refutation>,
    /// What it holds against the others' refutations.
    pub against: Vec<Answer>,
    /// What changed its mind.
    pub changed: Option<Evidence>,
    /// Whether it takes each claim beside the item for the same defect.
    pub same: Vec<Same>,
}

impl Item {
    fn check(&self) -> Result<(), String> {
        let what = format!("item {}", self.id);
        if self.claims.is_empty() || self.finders.is_empty() {
            return Err(format!("{what} has no claim or no finder"));
        }
        distinct(&format!("a claim of {what}"), &self.claims)?;
        distinct(&format!("a finder of {what}"), &self.finders)?;
        if let Settled::Repair {
            condition, choice, ..
        } = &self.outcome
        {
            if let Some(choice) = choice {
                choice.check(&what)?;
            }
            condition.check(&what)?;
        }
        if let Some(apart) = &self.disagreement {
            distinct(
                &format!("a negotiator of {what}"),
                apart.views.iter().map(|it| &it.by),
            )?;
            if apart.views.len() < 2 {
                return Err(format!("{what}: one position alone is no disagreement"));
            }
            filled(&what, "reason that decided", &apart.decided_by)?;
        }
        for one in &self.beside {
            if one.one_defect != self.claims.contains(&one.claim) {
                return Err(format!(
                    "{what}: claim {} is on record as both one defect with it and another",
                    one.claim.claim
                ));
            }
        }
        check_evidence(&what, &self.evidence, true)
    }
}

impl Record for Settlement {
    const KIND: &'static str = "review-settlement";
    const VERSION: u32 = 2;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        if !self.claims.is_of::<super::claims::Inventory>(&self.place) {
            return Err("the settlement answers no inventory of its round".to_owned());
        }
        let own = |it: &RecordRef| it.is_of::<super::position::Positions>(&self.place);
        if !self.positions.iter().all(own) {
            return Err("the settlement names a position of another round".to_owned());
        }
        if (self.choices.as_ref()).is_some_and(|it| !it.is_of::<Choices>(&self.place)) {
            return Err("the settlement names another round's choices".to_owned());
        }
        if self.positions.is_empty() && !self.items.is_empty() {
            return Err("items are settled without a position".to_owned());
        }
        distinct("an item", self.items.iter().map(|it| &it.id))?;
        self.items.iter().try_for_each(Item::check)
    }
}
