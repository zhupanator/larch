//! What the two voices settled, item by item.
//!
//! A repair, its check, a landing, the rounds after it and an epic's final
//! review all read an item from here.

use super::{
    call::CallId,
    claims::Inventory,
    record::{Record, RecordRef},
    subject::{
        ClaimRef, Evidence, FindingRef, ItemId, Party, Place, Severity, check_evidence, distinct,
        filled,
    },
    verdict::{CONTEST, Side, Verdict, Verdicts},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt::Write as _};

/// A round's settled items: those to repair, and those on which the voices ended apart.
/// What both leave or file is in the [`Inventory`] alone.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Settlement {
    pub place: Place,
    /// The [`Inventory`], with what became of each claim.
    pub claims: RecordRef,
    /// The [`Verdicts`] it was made of.
    pub verdicts: Vec<RecordRef>,
    /// The owner's [`Contest`] that reopened some of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contest: Option<RecordRef>,
    /// The voices' calls on what was contested, the failed ones too. Those before are in
    /// the [`Inventory`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<CallId>,
    pub counts: Counts,
    pub items: Vec<Item>,
}

/// How a round was settled. Claims of one defect count once, but in `claims`.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Counts {
    pub claims: usize,
    pub defects: usize,
    /// Settled by two separate verdicts that said the same.
    pub same: usize,
    pub discussed: usize,
    /// How often each reviewer changed its side.
    pub gave_way: BTreeMap<Party, usize>,
    /// Those on which the voices ended apart.
    pub apart: usize,
    /// Those that one voice alone answered to the end.
    pub alone: usize,
    /// Those that the child's owner contested.
    #[serde(default, skip_serializing_if = "is_none")]
    pub contested: usize,
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde wants it so")]
const fn is_none(count: &usize) -> bool {
    *count == 0
}

impl Counts {
    /// Count who changed its side between the words `before` and `now` of both voices.
    pub(super) fn give_way(&mut self, before: &[Option<Said>; 2], now: &[Option<Said>; 2]) {
        for pair in before.iter().zip(now) {
            if let (Some(before), Some(now)) = pair
                && before.verdict.side != now.verdict.side
            {
                *self.gave_way.entry(now.by.clone()).or_default() += 1;
            }
        }
    }

    /// Count that the item `before` was contested and is `now` another.
    pub(super) fn contest(&mut self, before: &Item, now: &Item) {
        self.contested += 1;
        let is_apart = |it: &Item| usize::from(it.apart.is_some() && it.split().is_some());
        let is_alone = |it: &Item| usize::from(it.apart.is_some() && it.split().is_none());
        self.apart = self.apart + is_apart(now) - is_apart(before).min(self.apart);
        self.alone = self.alone + is_alone(now) - is_alone(before).min(self.alone);
    }

    /// The counts in one line for a log.
    #[must_use]
    pub fn line(&self) -> String {
        let count = |number: usize, what: &str| {
            format!("{number} {what}{}", if number == 1 { "" } else { "s" })
        };
        let mut text = format!(
            "{} ({}): {}, {} discussed",
            count(self.claims, "claim"),
            count(self.defects, "defect"),
            count(self.same, "same verdict"),
            self.discussed
        );
        if !self.gave_way.is_empty() {
            let gave: Vec<String> = (self.gave_way.iter())
                .map(|(who, times)| format!("{who} {times}"))
                .collect();
            let _ = write!(text, ", gave way: {}", gave.join(", "));
        }
        let _ = write!(text, ", {} left open", self.apart);
        if self.contested > 0 {
            let _ = write!(text, ", {} contested", self.contested);
        }
        if self.alone > 0 {
            let _ = write!(text, ", {} answered by one voice alone", self.alone);
        }
        text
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
    /// Everything that the voices said of it, in order.
    pub said: Vec<Said>,
    /// Why it was settled so, where no two voices said the same.
    pub apart: Option<String>,
    /// The defect of an earlier round that the voices take it for. It is
    /// that one come back, and no new defect.
    pub known: Option<ItemId>,
}

/// One voice's word on an item.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Said {
    /// Who answered, which can be a stand-in.
    pub by: Party,
    /// 0 for the separate verdict, then the number of the exchange.
    pub exchange: u32,
    pub verdict: Verdict,
}

/// What becomes of an item.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Settled {
    Repair {
        severity: Severity,
        condition: Condition,
    },
    /// Nobody repairs it, and it gets no issue.
    Left,
    /// Older and outside the required work: it goes to the filing route.
    File,
}

impl Settled {
    #[must_use]
    pub const fn side(&self) -> Side {
        match self {
            Self::Repair { .. } => Side::Repair,
            Self::Left => Side::Leave,
            Self::File => Side::File,
        }
    }
}

/// What a repair must achieve. Its author chooses how.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    /// The concrete failure.
    pub failure: String,
    /// The result required in its place.
    pub required: String,
    /// The cases it covers.
    pub cases: Vec<String>,
    /// What tells a real repair from a superficial one.
    pub proof: String,
    /// The ways to do it that the finders named. They bind nobody.
    pub ways: Vec<String>,
}

/// The items that a child's owner contests, each once and with a fact that the discussion
/// didn't have.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Contest {
    pub place: Place,
    /// The [`Settlement`] of the discussion, before anything was contested.
    pub settlement: RecordRef,
    /// What each exchange after it reopens, in order.
    pub exchanges: Vec<Vec<Contested>>,
}

impl Contest {
    /// As it was with its first `count` exchanges.
    #[must_use]
    pub fn until(&self, count: usize) -> Self {
        Self {
            exchanges: self.exchanges.iter().take(count).cloned().collect(),
            ..self.clone()
        }
    }

    /// Everything that was contested.
    pub fn items(&self) -> impl Iterator<Item = &Contested> + Clone {
        self.exchanges.iter().flatten()
    }

    /// The number of its last exchange, and what that reopens.
    #[must_use]
    pub fn last(&self) -> (u32, &[Contested]) {
        let before = self.exchanges.len().saturating_sub(1);
        let items = self.exchanges.last().map_or(&[][..], Vec::as_slice);
        (
            CONTEST + u32::try_from(before).unwrap_or(u32::MAX - CONTEST),
            items,
        )
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Contested {
    pub item: ItemId,
    pub fact: String,
}

impl Record for Contest {
    const KIND: &'static str = "review-contest";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        if !self.settlement.is_of::<Settlement>(&self.place) {
            return Err("the contest is against another round's settlement".to_owned());
        }
        if self.exchanges.is_empty() || self.exchanges.iter().any(Vec::is_empty) {
            return Err("nothing is contested".to_owned());
        }
        check_contested(self.items())
    }
}

/// Hold that each of `items` is contested once and by a fact.
pub(super) fn check_contested<'a>(
    mut items: impl Iterator<Item = &'a Contested> + Clone,
) -> Result<(), String> {
    distinct("a contested item", items.clone().map(|it| &it.item))?;
    items.try_for_each(|it| filled(&format!("item {}", it.item), "fact against it", &it.fact))
}

impl Condition {
    fn check(&self, what: &str) -> Result<(), String> {
        filled(what, "failure", &self.failure)?;
        filled(what, "required result", &self.required)?;
        filled(what, "proof of a repair", &self.proof)?;
        (self.cases.iter()).try_for_each(|case| filled(what, "case", case))?;
        (self.ways.iter()).try_for_each(|way| filled(what, "way to repair it", way))
    }
}

impl Item {
    /// Both voices' last words, where they ended apart.
    #[must_use]
    pub fn split(&self) -> Option<[&Said; 2]> {
        let [.., one, other] = self.said.as_slice() else {
            return None;
        };
        (one.exchange == other.exchange && one.verdict.side != other.verdict.side)
            .then_some([one, other])
    }

    fn check(&self) -> Result<(), String> {
        let what = format!("item {}", self.id);
        if self.claims.is_empty() || self.finders.is_empty() || self.said.is_empty() {
            return Err(format!("{what} has no claim, no finder or no verdict"));
        }
        distinct(&format!("a claim of {what}"), &self.claims)?;
        distinct(&format!("a finder of {what}"), &self.finders)?;
        if let Settled::Repair { condition, .. } = &self.outcome {
            condition.check(&what)?;
        }
        if let Some(apart) = &self.apart {
            filled(&what, "reason that decided", apart)?;
        }
        check_evidence(&what, &self.evidence, false)
    }
}

impl Record for Settlement {
    const KIND: &'static str = "review-settlement";
    const VERSION: u32 = 3;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        if !self.claims.is_of::<Inventory>(&self.place) {
            return Err("the settlement answers no inventory of its round".to_owned());
        }
        if self.verdicts.is_empty() != (self.counts.claims == 0)
            || !self.verdicts.iter().all(RecordRef::names::<Verdicts>)
        {
            return Err("the settlement doesn't name its verdicts".to_owned());
        }
        if (self.contest.as_ref()).is_some_and(|it| !it.is_of::<Contest>(&self.place)) {
            return Err("the settlement names another round's contest".to_owned());
        }
        distinct("an item", self.items.iter().map(|it| &it.id))?;
        self.items.iter().try_for_each(Item::check)
    }
}
