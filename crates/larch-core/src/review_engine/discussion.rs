//! The discussion of a round's claims (#9554): who takes a position on what,
//! what is still disputed, and what the positions settle.
//!
//! Everything here follows from records: the [`Discussion`] frozen at the start,
//! the claims, and the positions that came in. So the same records always give
//! the same requests and the same settlement, and nobody writes either by hand.
//! [`super::asking`] has the texts that the negotiators read and write.
//!
//! The first negotiator leads: it wrote the change, or leads an epic's review.
//! It alone may split or join items. Nobody votes, and nothing counts heads.

use super::{
    asking::SAME_AS,
    claims::{Claim, Group, Inventory, Outcome, Sorting},
    decision::Route,
    panel::{Level, ROLES, Right},
    position::{Condition, Position, Positions, Refutation, Required, Same, View, Wording},
    record::{Fault, Record, RecordRef},
    settled::{Candidate, Choice, Choices, Chosen, Disagreement, Item, Settled, Settlement, Stand},
    subject::{
        ClaimId, ClaimRef, Evidence, EvidenceKind, ItemId, Party, Place, Severity, Unit, filled,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

/// Most characters of the items in one call, so that a reviewer has room for
/// its answer.
pub const PART_CHARS: usize = 120_000;

/// Who discusses which claims, frozen before anyone is asked.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Discussion {
    pub place: Place,
    /// The sorted [`Inventory`].
    pub claims: RecordRef,
    /// `owner`, or `driver` for an epic.
    pub lead: Party,
    /// The independent negotiators.
    pub others: Vec<Seat>,
    /// Most characters of the items in one call.
    pub part_chars: usize,
    /// What earlier rounds and cycles of an epic's review confirmed.
    pub earlier: Vec<Earlier>,
    /// What an epic's reviewers read and not everyone in the projects that are told
    /// can, by its references.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub closed: Vec<String>,
}

/// A defect that an earlier round confirmed, as the negotiators are told it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Earlier {
    pub id: ItemId,
    pub title: String,
    pub failure: String,
    pub required: String,
    /// The claims that raised it, in any round.
    pub claims: Vec<ClaimRef>,
    /// It is about security, or may be, and so is each time it comes back.
    pub private: bool,
}

/// One independent negotiator's place in the discussion.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Seat {
    pub role: Party,
    /// Who takes its place when it can't answer.
    pub stand_in: Option<Party>,
}

impl Seat {
    /// Refuse anyone whom the panel's contract gives no right to negotiate
    /// here, or no right to stand in for this role.
    fn check(&self, level: Level) -> Result<(), String> {
        let may = |party: &Party, covers: Option<&str>| {
            let role = ROLES.iter().find(|role| role.id == party.as_str());
            if role.is_some_and(|role| {
                role.level == level && role.may(Right::Negotiate) && role.covers == covers
            }) {
                Ok(())
            } else {
                Err(format!("{party} takes no position here"))
            }
        };
        may(&self.role, None)?;
        (self.stand_in.as_ref()).map_or(Ok(()), |it| may(it, Some(self.role.as_str())))
    }
}

impl Discussion {
    /// The discussion of the claims that `claims` names.
    ///
    /// # Errors
    /// Names a party that may not take a position.
    pub fn new(claims: RecordRef, lead: Party, others: Vec<Seat>) -> Result<Self, String> {
        let new = Self {
            place: claims.place.clone(),
            claims,
            lead,
            others,
            part_chars: PART_CHARS,
            earlier: Vec::new(),
            closed: Vec::new(),
        };
        new.check()?;
        Ok(new)
    }

    /// The same where the review knows the defects `earlier` already.
    ///
    /// # Errors
    /// One is named twice, or has no text, or the review is a child's.
    pub fn knowing(mut self, earlier: Vec<Earlier>) -> Result<Self, String> {
        self.earlier = earlier;
        self.check()?;
        Ok(self)
    }

    /// The same where not everyone who is told can read `closed`.
    #[must_use]
    pub fn beside(mut self, closed: &[String]) -> Self {
        self.closed = closed.to_vec();
        self
    }

    /// Whether the negotiators choose the repairs too (contract 18). A child's
    /// owner chooses alone.
    pub(super) fn chooses(&self) -> bool {
        self.lead.as_str() == "driver"
    }

    /// Every role that takes positions, the lead first.
    pub fn roles(&self) -> impl Iterator<Item = &Party> {
        std::iter::once(&self.lead).chain(self.others.iter().map(|seat| &seat.role))
    }
}

impl Record for Discussion {
    const KIND: &'static str = "review-discussion";
    const VERSION: u32 = 2;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        if !matches!(self.lead.as_str(), "owner" | "driver") {
            return Err(format!("{} leads no discussion", self.lead));
        }
        if !self.claims.is_of::<Inventory>(&self.place) {
            return Err("the discussion is of no inventory of its round".to_owned());
        }
        if self.others.is_empty() {
            return Err("no independent negotiator takes part".to_owned());
        }
        let level = match self.place.unit {
            Unit::Child { .. } => Level::Child,
            _ => Level::Epic,
        };
        for seat in &self.others {
            seat.check(level)?;
        }
        if !(self.earlier.is_empty() || self.chooses()) {
            return Err("only the review of an epic knows earlier defects".to_owned());
        }
        super::subject::distinct("an earlier defect", self.earlier.iter().map(|it| &it.id))?;
        for one in &self.earlier {
            let what = one.id.as_str();
            filled(what, "title", &one.title)?;
            filled(what, "failure", &one.failure)?;
            filled(what, "required result", &one.required)?;
        }
        let stand_ins = self.others.iter().filter_map(|seat| seat.stand_in.as_ref());
        super::subject::distinct("a negotiator", self.roles().chain(stand_ins))
    }
}

/// One negotiator's positions and the record they are kept in.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Given {
    pub record: RecordRef,
    pub positions: Positions,
}

/// Where a condition's references are looked up.
pub struct Sources<'a> {
    pub inventory: &'a Inventory,
    pub positions: &'a dyn Fn(&RecordRef) -> Result<Positions, Fault>,
}

impl Sources<'_> {
    /// The condition that `wording` holds or refers to, its texts in full.
    ///
    /// # Errors
    /// Names a reference that leads to nothing.
    pub fn condition(&self, wording: &Wording) -> Result<Condition, String> {
        let mut condition = match wording {
            Wording::Text(condition) => (**condition).clone(),
            Wording::Position { record, item } => {
                let positions = (self.positions)(record).map_err(|fault| fault.to_string())?;
                let named = positions.items.iter().find(|it| it.item == *item);
                match named.map(|it| &it.view) {
                    Some(View::Repair {
                        condition: Wording::Text(condition),
                        ..
                    }) => (**condition).clone(),
                    _ => return Err(format!("{} words no condition for {item}", positions.id())),
                }
            }
        };
        if let Required::Proposal { claim, text } = &condition.required {
            let proposal = (self.inventory.claims.iter())
                .find(|it| it.id == *claim)
                .and_then(|it| it.texts.get(*text))
                .ok_or_else(|| format!("claim {claim} has no text {}", text + 1))?;
            condition.required = Required::Text(proposal.clone());
        }
        Ok(condition)
    }
}

/// An item as the judge left it: one group that is to be discussed.
pub(super) struct Kept<'a> {
    pub(super) id: ItemId,
    pub(super) claims: Vec<&'a Claim>,
    pub(super) unfiltered: bool,
    /// Groups to be filed that may be this defect.
    pub(super) beside: Vec<Vec<&'a Claim>>,
    /// Other items that may be this defect.
    pub(super) kin: Vec<ItemId>,
}

/// An item as it is settled: as the judge left it, or as the lead split or
/// joined it.
pub(super) struct Joint<'t> {
    pub(super) id: ItemId,
    /// Its places in [`Table::kept`].
    pub(super) of: Vec<usize>,
    pub(super) claims: &'t [ClaimRef],
    pub(super) regrouped: Option<&'t str>,
}

/// What is to become of a claimed defect, the graver the greater.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Scope {
    Nothing,
    File,
    Repair,
}

/// What a view asks for. Its scope and its grade are settled apart: who calls a
/// defect older may still hold the higher grade.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Asks {
    scope: Scope,
    /// None where nothing is asked for.
    grade: Option<Severity>,
}

impl Asks {
    const NOTHING: Self = Self {
        scope: Scope::Nothing,
        grade: None,
    };

    const fn of(view: &View) -> Self {
        let (scope, severity) = match view {
            View::Repair { severity, .. } => (Scope::Repair, *severity),
            View::Older {
                severity: Some(severity),
            } => (Scope::File, *severity),
            View::Older { severity: None } | View::NotNeeded { .. } | View::NoDefect => {
                return Self::NOTHING;
            }
        };
        Self {
            scope,
            grade: Some(severity),
        }
    }
}

/// Which of some views stood, why, and the refutations that decided it.
struct Decided<'a> {
    asks: Asks,
    reasons: Vec<String>,
    refuted_by: Vec<&'a Refutation>,
}

/// Whether all `claims` of an item lie beside the repairs that were checked.
pub(super) fn is_beside<'c>(claims: impl IntoIterator<Item = &'c Claim>) -> bool {
    let mut claims = claims.into_iter().peekable();
    claims.peek().is_some() && claims.all(|it| it.beside.is_some())
}

/// The records of one discussion, checked against each other.
pub struct Table<'a> {
    pub(super) discussion: &'a Discussion,
    pub(super) inventory: &'a Inventory,
    pub(super) kept: Vec<Kept<'a>>,
    given: &'a [Given],
    choices: Option<(RecordRef, &'a Choices)>,
}

/// The name of the item that `claim` leads, unique over the rounds, cycles and
/// checks of a subject.
pub(super) fn item_id(place: &Place, claim: &ClaimId) -> Result<ItemId, String> {
    let before = match &place.unit {
        Unit::Child { .. } => String::new(),
        Unit::Epic { cycle } => format!("C{cycle}-"),
        Unit::Repairs { cycle, check } => format!("C{cycle}-repairs-{check}-"),
        Unit::Resolution { check } => format!("resolution-{check}-"),
        Unit::Closing { check } => format!("closing-{check}-"),
    };
    ItemId::new(&format!("{before}R{}-{claim}", place.round))
}

/// The claim that the item `id` is named after, and what stands before it, as
/// [`item_id`] puts them together: `C1-R1-` and `B026`.
pub(super) fn led_by(id: &str) -> Option<(&str, ClaimId)> {
    let (before, claim) = id.split_at(id.rfind('-')? + 1);
    Some((before, ClaimId::new(claim).ok()?))
}

impl<'a> Table<'a> {
    /// Lay out `inventory` and the positions `given` so far, those of exchange 1
    /// first.
    ///
    /// # Errors
    /// Claims that no judge's work has ended on, and positions that aren't
    /// those of a negotiator on the items and alternatives it was shown.
    pub fn new(
        discussion: &'a Discussion,
        inventory: &'a Inventory,
        given: &'a [Given],
    ) -> Result<Self, String> {
        if inventory.place != discussion.place {
            return Err("the claims are another round's".to_owned());
        }
        let mut table = Self {
            discussion,
            inventory,
            kept: kept(inventory)?,
            given: &[],
            choices: None,
        };
        for (at, one) in given.iter().enumerate() {
            table.given = &given[..at];
            table.admit(&one.positions)?;
        }
        table.given = given;
        Ok(table)
    }

    /// The same with the lead's `choices` of repairs, kept as `record`.
    ///
    /// # Errors
    /// They are of other positions, or leave out or decide more than what was
    /// left to the lead.
    pub fn with_choices(mut self, record: RecordRef, choices: &'a Choices) -> Result<Self, String> {
        self.choices = None;
        if choices.by != self.discussion.lead
            || choices.claims != self.discussion.claims
            || choices.positions != self.records()
        {
            return Err("the repairs were chosen on other positions".to_owned());
        }
        let due = self.unchosen()?;
        if !due
            .iter()
            .map(|it| &it.id)
            .eq(choices.items.iter().map(|it| &it.item))
        {
            return Err("the repairs were chosen for other items".to_owned());
        }
        for (one, item) in choices.items.iter().zip(&due) {
            if !Choice::leaves(&self.named_for(&item.id)?, &one.chosen) {
                return Err(format!(
                    "{}: a repair that somebody calls adequate is chosen where there is one, unless a line `breaks: <number> <architecture file>:<line>: <why>` rules out each, in their order",
                    one.item
                ));
            }
        }
        self.choices = Some((record, choices));
        Ok(self)
    }

    /// The role that `positions` were taken for.
    fn role(&self, positions: &Positions) -> Result<&'a Party, String> {
        let by = &positions.by;
        let role = positions.stands_for.as_ref().map_or_else(
            || self.discussion.roles().find(|role| *role == by),
            |other| {
                (self.discussion.others.iter())
                    .find(|seat| seat.role == other.role && seat.stand_in.as_ref() == Some(by))
                    .map(|seat| &seat.role)
            },
        );
        role.ok_or_else(|| format!("{by} takes no position here"))
    }

    /// The position of `role` on `item` in `exchange`, and its record.
    pub(super) fn position(
        &self,
        role: &Party,
        exchange: u8,
        item: &ItemId,
    ) -> Option<(&'a Given, &'a Position)> {
        self.given
            .iter()
            .filter(|it| it.positions.exchange == exchange && self.role(&it.positions) == Ok(role))
            .find_map(|it| {
                let position = it.positions.items.iter().find(|its| its.item == *item)?;
                Some((it, position))
            })
    }

    /// The records that a request of `exchange` shows.
    pub(super) fn shown(&self, exchange: u8) -> Vec<RecordRef> {
        let shown = self.given.iter().filter(|_| exchange > 1);
        shown
            .filter(|it| it.positions.exchange == 1)
            .map(|it| it.record.clone())
            .collect()
    }

    /// Take `positions` beside those already given.
    ///
    /// # Errors
    /// Names the first thing that doesn't fit.
    pub fn admit(&self, positions: &Positions) -> Result<(), String> {
        let role = self.role(positions)?;
        if positions.claims != self.discussion.claims {
            return Err(format!("{role} answers other claims"));
        }
        if positions.shown != self.shown(positions.exchange) {
            return Err(format!(
                "{role} answered other positions of exchange 1 than those on record"
            ));
        }
        for one in &positions.items {
            if (self.position(role, positions.exchange, &one.item)).is_some() {
                return Err(format!(
                    "{role} has already taken a position on {}",
                    one.item
                ));
            }
        }
        self.admit_same(&positions.items)?;
        if positions.exchange == 1 {
            self.admit_first(role, positions)
        } else {
            self.admit_second(role, positions)
        }
    }

    /// Refuse `items` unless each says of every claim beside it whether it is one
    /// defect with it, and beyond that speaks only of items that may be the same.
    /// All such lines are named at once: who is refused twice is replaced.
    pub(super) fn admit_same(&self, items: &[Position]) -> Result<(), String> {
        let (mut missing, mut unknown) = (Vec::new(), Vec::new());
        for one in items {
            let of = self.of(one)?;
            let said: BTreeSet<ClaimRef> = one.same.iter().map(|it| it.claim.clone()).collect();
            let beside: BTreeSet<ClaimRef> = self.beside(&of).into_iter().collect();
            let named = |it: &ClaimRef| format!("{} {}", one.item, it.claim);
            missing.extend((&beside - &said).iter().map(named));
            unknown.extend((&(&said - &beside) - &self.hinted(&of)).iter().map(named));
        }
        if missing.is_empty() && unknown.is_empty() {
            return Ok(());
        }
        let list = |names: Vec<String>| {
            if names.is_empty() {
                "none".to_owned()
            } else {
                names.join(", ")
            }
        };
        Err(format!(
            "wrong `{SAME_AS}<claim>` lines, each given as item and claim. Missing: {}. Too many, since the request names no such claim or item there: {}",
            list(missing),
            list(unknown)
        ))
    }

    fn admit_first(&self, role: &Party, positions: &Positions) -> Result<(), String> {
        let leads = *role == self.discussion.lead;
        if leads {
            self.regrouped(&positions.items)?;
        }
        for one in &positions.items {
            let of = self.of(one)?;
            if !leads {
                let whole = self.refs(of.iter().flat_map(|at| &self.kept[*at].claims));
                if one.regrouped.is_some() || one.claims != whole {
                    return Err(format!("{role} may not split or join {}", one.item));
                }
            }
            if one.changed.is_some() || !one.against.is_empty() {
                return Err(format!("{}: nothing was discussed yet", one.item));
            }
            self.admit_view(one, &of, None)?;
        }
        Ok(())
    }

    fn admit_second(&self, role: &Party, positions: &Positions) -> Result<(), String> {
        let disputed = self.disputed()?;
        for one in &positions.items {
            let Some(joint) = disputed.iter().find(|it| it.id == one.item) else {
                return Err(format!("{} is not disputed", one.item));
            };
            if one.regrouped.is_some() || one.claims != joint.claims {
                return Err(format!("{} can't be split or joined any more", one.item));
            }
            self.admit_view(one, &joint.of, Some(joint))?;
            let before = self.firsts(role, joint);
            let asks = |it: &Position| (Asks::of(&it.view), changes_contract(self, it));
            let beside = self.beside(&joint.of);
            // Of a joined item it may have said different things before.
            let kept = before
                .iter()
                .all(|(_, it)| asks(it) == asks(one) && it.known == one.known)
                && (one.same.iter().filter(|it| beside.contains(&it.claim))).all(|own| {
                    let earlier = before.iter().flat_map(|(_, it)| &it.same);
                    let mut earlier = earlier.filter(|it| it.claim == own.claim).peekable();
                    earlier.peek().is_some() && earlier.all(|it| it == own)
                });
            let firsts = self.sides(joint, false);
            let brought: Vec<String> = (firsts.iter())
                .flat_map(|it| &it.position.refutations)
                .map(Refutation::named)
                .collect();
            // The retry is told this, so it has none of the answer's own text.
            if one.against.iter().any(|it| !brought.contains(&it.to)) {
                return Err(format!(
                    "{}: an `answers:` line names no evidence that somebody brought, as `test <where>`, or `grade test <where>` for `refuted grade`",
                    one.item
                ));
            }
            if one.changed.is_none() && !kept {
                return Err(format!(
                    "{}: {role} changed its mind and names no evidence that changed it",
                    one.item
                ));
            }
        }
        Ok(())
    }

    /// What holds for a view in either exchange. `second` is the disputed item
    /// whose first positions may be referred to.
    fn admit_view(
        &self,
        one: &Position,
        of: &[usize],
        second: Option<&Joint<'_>>,
    ) -> Result<(), String> {
        let id = &one.item;
        if !(one.repairs.is_empty() || self.discussion.chooses()) {
            return Err(format!("{id}: the negotiators choose no repair here"));
        }
        if let Some(known) = &one.known
            && !self.discussion.earlier.iter().any(|it| it.id == *known)
        {
            return Err(format!("{id}: no earlier defect {known} was shown"));
        }
        if let View::Repair {
            severity: Severity::Blocking,
            ..
        } = &one.view
            && is_beside(of.iter().flat_map(|at| &self.kept[*at].claims).copied())
        {
            return Err(format!(
                "{id}: it lies beside the repairs that were checked, so it is `repair critical`, or `not needed: smaller`"
            ));
        }
        match &one.view {
            View::NotNeeded {
                severity: Some(_), ..
            } => Err(format!(
                "{id}: a serious defect of the change is always needed, and an older one is `older`"
            )),
            View::Repair {
                condition: Wording::Position { record, item },
                ..
            } => {
                let shown = second.is_some_and(|joint| {
                    self.alternatives(joint)
                        .iter()
                        .any(|(_, wording)| matches!(wording, Wording::Position { record: r, item: i } if r == record && i == item))
                });
                if shown {
                    Ok(())
                } else {
                    Err(format!("{id} names a condition that was not shown to it"))
                }
            }
            View::Repair {
                condition: Wording::Text(condition),
                ..
            } => match &condition.required {
                Required::Proposal { claim, text } => {
                    let own = |it: &&&Claim| it.id == *claim && *text < it.texts.len();
                    let mut claims = of.iter().flat_map(|at| &self.kept[*at].claims);
                    if claims.any(|it| own(&it)) {
                        Ok(())
                    } else {
                        Err(format!("{id} names a proposal that was not shown to it"))
                    }
                }
                Required::Text(_) => Ok(()),
            },
            View::Older { .. } | View::NotNeeded { severity: None, .. } | View::NoDefect => Ok(()),
        }
    }

    fn refs<'c>(&self, claims: impl IntoIterator<Item = &'c &'a Claim>) -> Vec<ClaimRef>
    where
        'a: 'c,
    {
        claims.into_iter().map(|claim| self.claim(claim)).collect()
    }

    fn claim(&self, claim: &Claim) -> ClaimRef {
        ClaimRef {
            place: self.inventory.place.clone(),
            claim: claim.id.clone(),
        }
    }

    /// The first claim of each group to be filed that lies beside the items
    /// `of`.
    pub(super) fn beside(&self, of: &[usize]) -> Vec<ClaimRef> {
        let mut all = Vec::new();
        for group in of.iter().flat_map(|at| &self.kept[*at].beside) {
            let head = self.claim(group[0]);
            if !all.contains(&head) {
                all.push(head);
            }
        }
        all
    }

    /// The first claim of each other item that may be one defect with the items
    /// `of`. What a position says of it is kept and decides nothing: only the
    /// lead joins items.
    fn hinted(&self, of: &[usize]) -> BTreeSet<ClaimRef> {
        let kin = |id: &ItemId| self.kept.iter().find(|it| it.id == *id);
        (of.iter().flat_map(|at| &self.kept[*at].kin))
            .filter_map(kin)
            .map(|it| self.claim(it.claims[0]))
            .collect()
    }

    /// The kept items that `one` is about: the one it names or is a part of, or
    /// all that it joins.
    fn of(&self, one: &Position) -> Result<Vec<usize>, String> {
        let unknown = || format!("{} is no item of this discussion", one.item);
        let at = |id: &str| self.kept.iter().position(|it| it.id.as_str() == id);
        if let Some(whole) = part_of(&one.item) {
            return at(whole).map(|at| vec![at]).ok_or_else(unknown);
        }
        let first = at(one.item.as_str()).ok_or_else(unknown)?;
        let claimed: BTreeSet<&ClaimId> = one.claims.iter().map(|it| &it.claim).collect();
        let mut of = vec![first];
        of.extend(
            (0..self.kept.len())
                .filter(|at| *at != first && claimed.contains(&self.kept[*at].claims[0].id)),
        );
        Ok(of)
    }

    /// Check that the lead's `items` hold every kept item once, whole, joined or
    /// in parts, with all its claims and no other.
    fn regrouped(&self, items: &[Position]) -> Result<(), String> {
        let mut whole: BTreeMap<usize, &ItemId> = BTreeMap::new();
        let mut parts: BTreeMap<usize, Vec<&Position>> = BTreeMap::new();
        for one in items {
            let id = &one.item;
            let of = self.of(one)?;
            let own = self.refs(of.iter().flat_map(|at| &self.kept[*at].claims));
            if let Some(other) = one.claims.iter().find(|claim| !own.contains(claim)) {
                return Err(format!(
                    "{id} names claim {}, which is not up for discussion there",
                    other.claim
                ));
            }
            let is_part = part_of(id).is_some();
            if (is_part || of.len() > 1) != one.regrouped.is_some() {
                return Err(format!(
                    "{id}: a split or joined item, and no other, gives the reason"
                ));
            }
            if is_part {
                parts.entry(of[0]).or_default().push(one);
                continue;
            }
            if one.claims != own {
                return Err(format!("{id} leaves out one of its claims"));
            }
            for at in of {
                if whole.insert(at, id).is_some() {
                    return Err(format!("{} is in two items", self.kept[at].id));
                }
            }
        }
        for (at, kept) in self.kept.iter().enumerate() {
            match (whole.contains_key(&at), parts.get(&at)) {
                (true, None) => {}
                (false, Some(parts)) if parts.len() > 1 => {
                    let held: BTreeSet<&ClaimId> = (parts.iter().flat_map(|it| &it.claims))
                        .map(|it| &it.claim)
                        .collect();
                    if let Some(lost) = kept.claims.iter().find(|it| !held.contains(&it.id)) {
                        return Err(format!("no part of {} holds claim {}", kept.id, lost.id));
                    }
                }
                (false, None) => return Err(format!("{} has no position", kept.id)),
                (false, Some(_)) => {
                    return Err(format!("{} is split into one part", kept.id));
                }
                (true, Some(_)) => return Err(format!("{} is in two items", kept.id)),
            }
        }
        Ok(())
    }

    /// The items that `role` still owes a position on in `exchange`.
    ///
    /// # Errors
    /// An exchange 2 before exchange 1 is complete.
    pub fn owed(&self, role: &Party, exchange: u8) -> Result<Vec<ItemId>, String> {
        let all: Vec<ItemId> = if exchange == 1 {
            // The lead gives all its positions at once, under names of its own.
            let answered = |it: &&Given| {
                it.positions.exchange == 1 && self.role(&it.positions) == Ok(&self.discussion.lead)
            };
            if *role == self.discussion.lead && self.given.iter().any(|it| answered(&it)) {
                return Ok(Vec::new());
            }
            self.kept.iter().map(|it| it.id.clone()).collect()
        } else {
            self.disputed()?.into_iter().map(|it| it.id).collect()
        };
        Ok(all
            .into_iter()
            .filter(|item| self.position(role, exchange, item).is_none())
            .collect())
    }

    /// Refuse to show anything while a position of `exchange` is missing.
    fn complete(&self, exchange: u8) -> Result<(), String> {
        for role in self.discussion.roles() {
            if let Some(item) = self.owed(role, exchange)?.first() {
                return Err(format!(
                    "nothing is revealed: {role} has taken no position on {item} in exchange {exchange}, and nobody stood in for it"
                ));
            }
        }
        Ok(())
    }

    /// The items as the lead left them.
    pub(super) fn joints(&self) -> Result<Vec<Joint<'a>>, String> {
        self.complete(1)?;
        let mut joints = Vec::new();
        let led = (self.given.iter())
            .filter(|it| it.positions.exchange == 1)
            .filter(|it| self.role(&it.positions) == Ok(&self.discussion.lead));
        for one in led.flat_map(|it| &it.positions.items) {
            joints.push(Joint {
                id: one.item.clone(),
                of: self.of(one)?,
                claims: &one.claims,
                regrouped: one.regrouped.as_deref(),
            });
        }
        joints.sort_by(|one, other| (one.of[0], &one.id).cmp(&(other.of[0], &other.id)));
        Ok(joints)
    }

    /// What `role` said in exchange 1 on what `joint` holds: once, or once for
    /// each item that was joined.
    pub(super) fn firsts(&self, role: &Party, joint: &Joint<'_>) -> Vec<(&'a Given, &'a Position)> {
        if *role == self.discussion.lead {
            return self.position(role, 1, &joint.id).into_iter().collect();
        }
        let of = joint.of.iter().map(|at| &self.kept[*at].id);
        of.filter_map(|id| self.position(role, 1, id)).collect()
    }

    /// The conditions proposed for `joint` in exchange 1, each once, by the
    /// role that worded it.
    pub(super) fn alternatives(&self, joint: &Joint<'_>) -> Vec<(&'a Party, Wording)> {
        let mut all = Vec::new();
        for role in self.discussion.roles() {
            for (given, position) in self.firsts(role, joint) {
                all.extend(wording(given, position).map(|wording| (role, wording)));
            }
        }
        all
    }

    /// The items that differ after exchange 1.
    ///
    /// Two that no longer ask for the same differ, in severity too, and so do
    /// two that don't both change a documented contract. Where the negotiators
    /// choose the repair, one that no two of them want differs, and so does what
    /// it has to achieve: that is settled before the way. The others
    /// haven't seen a split or a join, so what that asks for is shown to them.
    ///
    /// # Errors
    /// A position of exchange 1 that is missing.
    pub(super) fn disputed(&self) -> Result<Vec<Joint<'a>>, String> {
        let mut joints = self.joints()?;
        joints.retain(|joint| {
            let beside = self.beside(&joint.of);
            let all: Vec<Vec<&Position>> = (self.discussion.roles())
                .map(|role| {
                    let firsts = self.firsts(role, joint);
                    firsts.into_iter().map(|(_, position)| position).collect()
                })
                .collect();
            let asked: BTreeSet<Asks> = all.iter().flatten().map(|it| Asks::of(&it.view)).collect();
            let unchosen = || {
                let sides = self.sides(joint, false);
                asked.iter().any(|it| it.scope == Scope::Repair)
                    && (Choice::wanted(&candidates(&sides)).is_none()
                        || !alike(sides.iter().filter_map(|it| self.demanded(it))))
            };
            let nothing = asked.iter().all(|asks| *asks == Asks::NOTHING);
            asked.len() > 1
                || (self.discussion.chooses() && unchosen())
                || (joint.regrouped.is_some() && !nothing)
                || !alike(all.iter().flatten().map(|it| changes_contract(self, it)))
                || !alike(all.iter().map(|own| {
                    let same = own.iter().flat_map(|it| &it.same);
                    same.filter(|it| it.one_defect && beside.contains(&it.claim))
                        .map(|it| &it.claim)
                        .collect::<BTreeSet<_>>()
                }))
        });
        Ok(joints)
    }

    /// What the positions settle.
    ///
    /// # Errors
    /// A position that is missing in either exchange, or a reference that leads
    /// to nothing.
    pub fn settle(&self) -> Result<Settlement, String> {
        let items = self.items()?;
        if let Some(one) = items.iter().find(|it| self.lacks_choice(it)) {
            return Err(format!(
                "{} has not chosen the repair of {}, which no two negotiators agree on",
                self.discussion.lead, one.id
            ));
        }
        Ok(Settlement {
            place: self.discussion.place.clone(),
            claims: self.discussion.claims.clone(),
            positions: self.records(),
            choices: self.choices.as_ref().map(|(record, _)| record.clone()),
            items,
        })
    }

    /// The records of all positions given.
    pub(super) fn records(&self) -> Vec<RecordRef> {
        self.given.iter().map(|it| it.record.clone()).collect()
    }

    fn lacks_choice(&self, item: &Item) -> bool {
        self.discussion.chooses() && matches!(&item.outcome, Settled::Repair { choice: None, .. })
    }

    /// The items whose repair the lead has to choose, since no two negotiators
    /// want the same one.
    ///
    /// # Errors
    /// As [`Self::settle`].
    pub fn unchosen(&self) -> Result<Vec<Item>, String> {
        let mut items = self.items()?;
        items.retain(|it| self.lacks_choice(it));
        Ok(items)
    }

    /// The items as the positions settle them.
    fn items(&self) -> Result<Vec<Item>, String> {
        let disputed: BTreeSet<ItemId> = self.disputed()?.into_iter().map(|it| it.id).collect();
        self.complete(2)?;
        (self.joints()?.iter())
            .map(|joint| self.settled(joint, disputed.contains(&joint.id)))
            .collect()
    }

    /// The repairs named last for `item`, with who is for each.
    pub(super) fn named_for(&self, item: &ItemId) -> Result<Vec<Candidate>, String> {
        let discussed = self.disputed()?.iter().any(|it| it.id == *item);
        let joints = self.joints()?;
        let joint = joints.iter().find(|it| it.id == *item);
        let joint = joint.ok_or_else(|| format!("{item} is no item of this discussion"))?;
        Ok(self.judged(joint, &self.sides(joint, discussed)))
    }

    /// What `side` demands of a repair, its texts in full: the result, each case
    /// and a changed contract. `None` when it wants no repair.
    fn demanded(&self, side: &Side<'_>) -> Option<BTreeSet<(&'static str, String)>> {
        let condition = self.resolved(&wording(side.given, side.position)?).ok()?;
        let mut all: BTreeSet<_> = (cases_of(&condition).iter())
            .map(|case| ("case", case.clone()))
            .collect();
        if let Required::Text(text) = condition.required {
            all.insert(("required", text));
        }
        all.extend(condition.contract.map(|text| ("contract", text)));
        Some(all)
    }

    /// The repairs that `sides` name for the whole of what is settled.
    ///
    /// Who first demands something in exchange 2 was heard by nobody, so what the
    /// others call adequate was not judged against that and doesn't count.
    fn judged(&self, joint: &Joint<'_>, sides: &[Side<'a>]) -> Vec<Candidate> {
        let firsts = self.sides(joint, false);
        let all = |of: &[Side<'_>]| -> BTreeSet<_> {
            (of.iter().filter_map(|it| self.demanded(it)))
                .flatten()
                .collect()
        };
        let new = &all(sides) - &all(&firsts);
        let knew = |it: &&Side<'a>| self.demanded(it).unwrap_or_default().is_superset(&new);
        candidates(sides.iter().filter(knew))
    }

    /// Each role's word on `joint`: the last, or that of exchange 1.
    pub(super) fn sides(&self, joint: &Joint<'_>, last: bool) -> Vec<Side<'a>> {
        (self.discussion.roles())
            .flat_map(|role| {
                let own = if last {
                    self.position(role, 2, &joint.id).into_iter().collect()
                } else {
                    self.firsts(role, joint)
                };
                own.into_iter().map(move |(given, position)| Side {
                    role,
                    given,
                    position,
                    asks: Asks::of(&position.view),
                })
            })
            .collect()
    }

    /// Refuse a `settlement` that is not the one these positions make.
    ///
    /// # Errors
    /// Names the first item that differs.
    pub fn verify(&self, settlement: &Settlement) -> Result<(), String> {
        let own = self.settle()?;
        if own == *settlement {
            return Ok(());
        }
        let differs = (own.items.iter().zip(&settlement.items))
            .find(|(own, other)| own != other)
            .map_or_else(
                || "it holds other items or records".to_owned(),
                |(own, _)| format!("item {} differs", own.id),
            );
        Err(format!(
            "the settlement is not what the positions make: {differs}"
        ))
    }

    fn settled(&self, joint: &Joint<'_>, discussed: bool) -> Result<Item, String> {
        let sides = self.sides(joint, discussed);
        let Decided {
            asks,
            mut reasons,
            refuted_by,
        } = self.decide(joint, &sides);
        let backing: Vec<&Side<'a>> = (sides.iter())
            .filter(|it| {
                it.asks.scope == asks.scope
                    || it.asks.grade.is_some_and(|own| Some(own) == asks.grade)
            })
            .collect();

        let mut beside = Vec::new();
        for claim in self.beside(&joint.of) {
            let one = |it: &Same| it.claim == claim && it.one_defect;
            let says = |side: &Side<'_>| side.position.same.iter().any(one);
            // A joined item was answered for each part of it, so a role's word
            // is what any of its positions says.
            let yes = |role: &Party| sides.iter().any(|it| it.role == role && says(it));
            let all = self.discussion.roles().all(yes);
            if !all && self.discussion.roles().any(yes) {
                reasons.push(format!(
                    "it stayed open whether claim {} is this defect, so each goes its own way",
                    claim.claim
                ));
            }
            beside.push(Same {
                claim,
                one_defect: all,
            });
        }
        let outcome = match (asks.scope, asks.grade) {
            (Scope::Repair, Some(severity)) => {
                let (condition, reason) = self.condition(&sides)?;
                reasons.extend(reason);
                Settled::Repair {
                    severity,
                    condition,
                    choice: self.choice(joint, &sides).map(Box::new),
                }
            }
            (Scope::File, severity @ Some(_)) => Settled::File { severity },
            _ if backing.iter().all(|it| it.position.view == View::NoDefect) => Settled::Refuted,
            _ => Settled::NotNeeded { severity: None },
        };
        let mut claims = joint.claims.to_vec();
        for group in joint.of.iter().flat_map(|at| &self.kept[*at].beside) {
            let head = self.claim(group[0]);
            if beside.iter().any(|it| it.one_defect && it.claim == head) {
                claims.extend(self.refs(group));
            }
        }
        let mut seen = BTreeSet::new();
        claims.retain(|claim| seen.insert(claim.clone()));
        let finders = (self.inventory.claims.iter())
            .filter(|claim| claims.iter().any(|it| it.claim == claim.id))
            .flat_map(|claim| claim.from.clone())
            .collect();
        let views = sides.iter().map(|side| self.stand(joint, side));
        Ok(Item {
            id: joint.id.clone(),
            claims,
            finders,
            outcome,
            evidence: evidence_of(&backing, &refuted_by),
            unfiltered: joint.of.iter().any(|at| self.kept[*at].unfiltered),
            beside,
            disagreement: (!reasons.is_empty()).then(|| Disagreement {
                views: views.collect(),
                decided_by: reasons.join("; "),
                refuted_by: refuted_by.into_iter().cloned().collect(),
            }),
            known: self.known(&sides),
        })
    }

    /// The earlier defect that two roles take the item for.
    fn known(&self, sides: &[Side<'_>]) -> Option<ItemId> {
        let names = |role: &Party, id: &ItemId| {
            (sides.iter()).any(|it| it.role == role && it.position.known.as_ref() == Some(id))
        };
        let two = |id: &&ItemId| self.discussion.roles().filter(|it| names(it, id)).count() > 1;
        (self.discussion.earlier.iter().map(|it| &it.id))
            .find(two)
            .cloned()
    }

    /// The repair of `item` where negotiators choose one, `None` until the lead
    /// has chosen what was left to it.
    fn choice(&self, joint: &Joint<'_>, sides: &[Side<'a>]) -> Option<Choice> {
        let candidates = (self.discussion.chooses()).then(|| self.judged(joint, sides))?;
        let chosen = if let Some(candidate) = Choice::wanted(&candidates) {
            Chosen::Supported { candidate }
        } else {
            let (_, choices) = self.choices.as_ref()?;
            let own = choices.items.iter().find(|it| it.item == joint.id)?;
            own.chosen.clone()
        };
        Some(Choice { candidates, chosen })
    }

    /// All that `side` brought in a disagreement, in either exchange.
    fn stand(&self, joint: &Joint<'_>, side: &Side<'_>) -> Stand {
        let firsts = self.firsts(side.role, joint);
        let all = firsts.iter().map(|(_, it)| *it).chain([side.position]);
        let mut refutations: Vec<Refutation> = Vec::new();
        for one in all.flat_map(|it| &it.refutations) {
            if !refutations.contains(one) {
                refutations.push(one.clone());
            }
        }
        Stand {
            by: side.role.clone(),
            view: side.view(),
            evidence: side.position.evidence.clone(),
            refutations,
            against: side.position.against.clone(),
            changed: side.position.changed.clone(),
            same: side.position.same.clone(),
        }
    }

    /// What `sides` settle on, and why where they stayed apart: first what is to
    /// become of the defect, then how grave it is.
    fn decide(&self, joint: &Joint<'_>, sides: &[Side<'a>]) -> Decided<'a> {
        let mut decided = Decided {
            asks: Asks::NOTHING,
            reasons: Vec::new(),
            refuted_by: Vec::new(),
        };
        if sides.iter().all(|side| side.asks == Asks::NOTHING) {
            return decided;
        }
        // Who calls it older and minor says like the others who call it older that
        // it is there: only how grave it is keeps them apart.
        let minor = |side: &Side<'_>| side.position.view == View::Older { severity: None };
        let scope = |side: &Side<'_>| {
            if minor(side) {
                Scope::File
            } else {
                side.asks.scope
            }
        };
        let scopes: Vec<_> = sides.iter().map(|side| (scope(side), side)).collect();
        if let Some(scope) = self.stands(joint, &scopes, |_, one| !one.grade, &mut decided) {
            decided.asks.scope = scope;
        }
        if decided.asks.scope != Scope::Nothing {
            let filed = decided.asks.scope == Scope::File;
            let grades: Vec<_> = (sides.iter())
                .filter(|side| side.asks.grade.is_some() || (filed && minor(side)))
                .map(|side| (side.asks.grade, side))
                .collect();
            // Who calls the defect older shows its age, which says nothing of how
            // grave it is unless it says so.
            let counts =
                |side: &Side<'_>, one: &Refutation| one.grade || side.asks.scope == Scope::Repair;
            decided.asks.grade = self.stands(joint, &grades, counts, &mut decided).flatten();
            if decided.asks.grade.is_none() {
                decided.asks = Asks::NOTHING;
            }
        }
        decided
    }

    /// The level that stands of those that `sides` hold.
    ///
    /// The gravest stands unless evidence refutes it (contracts 8 to 10). Its
    /// holders saw what was brought in exchange 1, so it falls to that only when
    /// none of them answered it with evidence of its own. What came last they
    /// couldn't answer: of that a test or a contract's text decides, and a
    /// reading of the code does not. Only refutations that are `about` this level
    /// count.
    fn stands<T: Copy + Ord>(
        &self,
        joint: &Joint<'_>,
        sides: &[(T, &Side<'a>)],
        about: impl Fn(&Side<'_>, &Refutation) -> bool,
        decided: &mut Decided<'a>,
    ) -> Option<T> {
        let mut levels: Vec<T> = sides.iter().map(|(level, _)| *level).collect();
        levels.sort_unstable();
        levels.dedup();
        while let Some(level) = levels.pop() {
            if levels.is_empty() {
                return Some(level);
            }
            let holders = sides.iter().filter(|(own, _)| *own >= level);
            let answered: BTreeSet<&str> = holders
                .flat_map(|(_, side)| &side.position.against)
                .map(|it| it.to.as_str())
                .collect();
            let mut lower = sides.iter().filter(|(own, _)| *own < level);
            let refuting = lower.find_map(|(_, side)| {
                let given = self.given_by(joint, side, &about);
                Some((
                    side.role,
                    self.refuting(joint, side.role, given, &answered)?,
                ))
            });
            let Some((role, refutations)) = refuting else {
                let stands = "the graver view stands, since no evidence refutes it".to_owned();
                if !decided.reasons.contains(&stands) {
                    decided.reasons.push(stands);
                }
                return Some(level);
            };
            let named: Vec<String> = (refutations.iter())
                .map(|it| format!("{} {}", it.evidence.kind.word(), it.evidence.reference))
                .collect();
            let reason = format!(
                "{role}'s evidence refutes the graver view: {}",
                named.join(", ")
            );
            for one in refutations {
                if !decided.refuted_by.contains(&one) {
                    decided.refuted_by.push(one);
                }
            }
            if !decided.reasons.contains(&reason) {
                decided.reasons.push(reason);
            }
        }
        None
    }

    /// Those of the refutations `given` by `role` that decide against a graver
    /// view. Holders of that view gave an answer to each that `answered` names.
    ///
    /// Any one decides, but on a joined item, which holds several failures, all
    /// that were given together have to. What `role` said of an item before the
    /// lead split or joined that one was said of another item, so it counts only
    /// as far as it is said again.
    fn refuting(
        &self,
        joint: &Joint<'_>,
        role: &Party,
        given: Vec<Vec<&'a Refutation>>,
        answered: &BTreeSet<&str>,
    ) -> Option<Vec<&'a Refutation>> {
        let firsts: Vec<&Position> = (self.firsts(role, joint).iter())
            .map(|(_, it)| *it)
            .collect();
        let had = |it: &Position, one: &Refutation| it.refutations.iter().any(|own| same(own, one));
        let shown = |one: &Refutation| self.was_shown(joint, one);
        let joined = joint.of.len() > 1;
        let decides = |given: Vec<&'a Refutation>| {
            let decisive = |one: &Refutation| {
                matches!(
                    one.evidence.kind,
                    EvidenceKind::Test | EvidenceKind::Contract
                )
            };
            // Whether they speak for each item that this one was made of, by
            // what was said of it or by something new that decides.
            let new = given.iter().filter(|one| !shown(one) && decisive(one));
            let left = (firsts.iter()).filter(|it| !given.iter().any(|one| had(it, one)));
            let of_all = left.count() <= new.count();
            let counts = |one: &&Refutation| {
                if shown(one) {
                    !answered.contains(one.named().as_str()) && (of_all || decisive(one))
                } else {
                    decisive(one)
                }
            };
            let counting: Vec<&Refutation> = given.iter().copied().filter(counts).collect();
            let enough = !joined || counting.len() == given.len();
            (enough && !counting.is_empty()).then_some(counting)
        };
        given.into_iter().find_map(decides)
    }

    /// The refutations of `side` that speak for its last view and that `about`
    /// lets count, those of one position together.
    fn given_by(
        &self,
        joint: &Joint<'_>,
        side: &Side<'a>,
        about: &impl Fn(&Side<'_>, &Refutation) -> bool,
    ) -> Vec<Vec<&'a Refutation>> {
        let own = joint.regrouped.is_none() || *side.role == self.discussion.lead;
        let before = (self.firsts(side.role, joint).into_iter().filter(|_| own))
            .filter(|(_, it)| Asks::of(&it.view) == side.asks)
            .map(|(_, it)| &it.refutations);
        std::iter::once(&side.position.refutations)
            .chain(before)
            .map(|all| all.iter().filter(|one| about(side, one)).collect())
            .collect()
    }

    /// Whether anybody brought the evidence of `one` in exchange 1, so that all
    /// could answer it.
    fn was_shown(&self, joint: &Joint<'_>, one: &Refutation) -> bool {
        let firsts = self.sides(joint, false);
        let mut all = firsts.iter().flat_map(|it| &it.position.refutations);
        all.any(|it| same(it, one))
    }

    /// The condition that a repair has to meet: the one they agree on, or a text
    /// that joins what each asks for. The second is why it is a disagreement.
    fn condition(&self, sides: &[Side<'_>]) -> Result<(Wording, Option<String>), String> {
        let mut all: Vec<(&Party, Wording, Condition)> = Vec::new();
        for side in sides {
            let Some(wording) = wording(side.given, side.position) else {
                continue;
            };
            let text = self.resolved(&wording)?;
            if !all.iter().any(|(_, _, other)| *other == text) {
                all.push((side.role, wording, text));
            }
        }
        // Who wants no repair wants no contract changed either.
        let apart = !alike(sides.iter().map(|it| changes_contract(self, it.position)));
        if let ([(_, only, _)], false) = (all.as_slice(), apart) {
            return Ok((only.clone(), None));
        }
        let joined = |texts: Vec<&str>| {
            let mut each: Vec<&str> = Vec::new();
            for text in texts {
                if !each.contains(&text) {
                    each.push(text);
                }
            }
            each.join("\n")
        };
        let mut required = "All of this holds. Where it can't, the failure is removed in the smallest adequate way that keeps the documented contract, and the answer says so.".to_owned();
        let mut cases: Vec<String> = Vec::new();
        for (role, _, one) in &all {
            if let Required::Text(text) = &one.required {
                let _ = write!(required, "\n- {text}");
            }
            if let Some(contract) = one.contract.as_ref().filter(|_| apart) {
                let _ = write!(
                    required,
                    "\n- {role} holds that a documented contract has to change: {contract}. It changes only where no compatible repair removes the failure."
                );
            }
            for case in cases_of(one) {
                if !cases.contains(case) {
                    cases.push(case.clone());
                }
            }
        }
        let contracts: Vec<&str> = (all.iter())
            .filter_map(|(_, _, it)| it.contract.as_deref())
            .collect();
        let condition = Condition {
            failure: joined(all.iter().map(|(_, _, it)| it.failure.as_str()).collect()),
            required: Required::Text(required),
            cases,
            proof: joined(all.iter().map(|(_, _, it)| it.proof.as_str()).collect()),
            contract: (!apart && !contracts.is_empty()).then(|| joined(contracts)),
        };
        let reason = apart.then(|| {
            "they stayed apart on changing a documented contract: the failure is removed, and the contract kept where that is possible".to_owned()
        });
        Ok((Wording::Text(Box::new(condition)), reason))
    }

    /// The text of `wording` among the positions given.
    pub(super) fn resolved(&self, wording: &Wording) -> Result<Condition, String> {
        let positions = |record: &RecordRef| {
            (self.given.iter().find(|it| it.record == *record))
                .map(|it| it.positions.clone())
                .ok_or_else(|| Fault::Unreadable {
                    name: "the positions a condition refers to".to_owned(),
                    why: "they are not in this discussion".to_owned(),
                })
        };
        let sources = Sources {
            inventory: self.inventory,
            positions: &positions,
        };
        sources.condition(wording)
    }
}

/// Whether both bring one piece of evidence, however its judgment is worded.
fn same(one: &Refutation, other: &Refutation) -> bool {
    one.named() == other.named()
}

/// The repairs that `sides` name, each once, in the order of the roles.
pub(super) fn candidates<'s, 'a: 's>(
    sides: impl IntoIterator<Item = &'s Side<'a>>,
) -> Vec<Candidate> {
    let mut all: Vec<Candidate> = Vec::new();
    for (role, one) in
        (sides.into_iter()).flat_map(|it| it.position.repairs.iter().map(|one| (it.role, one)))
    {
        let at = all
            .iter()
            .position(|it| it.repair == one.repair)
            .unwrap_or_else(|| {
                all.push(Candidate {
                    repair: one.repair.clone(),
                    supported_by: Vec::new(),
                    adequate_to: Vec::new(),
                });
                all.len() - 1
            });
        let candidate = &mut all[at];
        let own = if one.supported {
            &mut candidate.supported_by
        } else {
            &mut candidate.adequate_to
        };
        if !own.contains(role) {
            own.push(role.clone());
        }
    }
    all
}

/// The cases that a repair has to cover by `condition`: its failure where it names
/// none.
fn cases_of(condition: &Condition) -> &[String] {
    if condition.cases.is_empty() {
        std::slice::from_ref(&condition.failure)
    } else {
        &condition.cases
    }
}

/// One role's last word on an item.
pub(super) struct Side<'a> {
    role: &'a Party,
    given: &'a Given,
    position: &'a Position,
    asks: Asks,
}

impl Side<'_> {
    /// Its view, with a condition of its own by reference.
    fn view(&self) -> View {
        let mut view = self.position.view.clone();
        if let View::Repair { condition, .. } = &mut view
            && let Some(wording) = wording(self.given, self.position)
        {
            *condition = wording;
        }
        view
    }
}

/// The evidence of those whose view stands, and what decided it, each once.
fn evidence_of(backing: &[&Side<'_>], refuted_by: &[&Refutation]) -> Vec<Evidence> {
    let backed = backing.iter().flat_map(|side| {
        let refuting = side.position.refutations.iter().map(|it| &it.evidence);
        side.position.evidence.iter().chain(refuting)
    });
    let mut all: Vec<Evidence> = Vec::new();
    for one in backed.chain(refuted_by.iter().map(|it| &it.evidence)) {
        if !all.contains(one) {
            all.push(one.clone());
        }
    }
    all
}

/// The unchanged condition that `position` words or refers to.
fn wording(given: &Given, position: &Position) -> Option<Wording> {
    let View::Repair { condition, .. } = &position.view else {
        return None;
    };
    Some(match condition {
        Wording::Text(_) => Wording::Position {
            record: given.record.clone(),
            item: position.item.clone(),
        },
        other @ Wording::Position { .. } => other.clone(),
    })
}

/// Whether the repair that `position` asks for changes a documented contract. A
/// reference that leads nowhere is refused where the condition is settled.
fn changes_contract(table: &Table<'_>, position: &Position) -> bool {
    match &position.view {
        View::Repair { condition, .. } => {
            (table.resolved(condition)).is_ok_and(|it| it.contract.is_some())
        }
        View::Older { .. } | View::NotNeeded { .. } | View::NoDefect => false,
    }
}

fn alike<T: PartialEq>(all: impl IntoIterator<Item = T>) -> bool {
    let mut all = all.into_iter();
    all.next().is_none_or(|first| all.all(|it| it == first))
}

/// The item that `id` is a part of: `R1-B001` for `R1-B001a`.
pub(super) fn part_of(id: &ItemId) -> Option<&str> {
    let id = id.as_str();
    let whole = id.strip_suffix(|last: char| last.is_ascii_lowercase())?;
    whole
        .ends_with(|last: char| last.is_ascii_digit())
        .then_some(whole)
}

/// The groups of a sorted inventory that are up for discussion.
fn kept(inventory: &Inventory) -> Result<Vec<Kept<'_>>, String> {
    let Sorting::Ended {
        groups, maybe_same, ..
    } = &inventory.sorting
    else {
        return Err("no position is asked for before the judge's work has ended".to_owned());
    };
    let route = |group: &Group| group.outcome.route();
    let claims = |group: &Group| -> Vec<&Claim> {
        let named = |id: &ClaimId| inventory.claims.iter().find(|it| it.id == *id);
        group.claims.iter().filter_map(named).collect()
    };
    let mut all = Vec::new();
    for group in groups.iter().filter(|group| route(group) == Route::Keep) {
        let own = claims(group);
        let head = own.first().ok_or("a group holds no claim")?.id.clone();
        let mut one = Kept {
            id: item_id(&inventory.place, &head)?,
            claims: own,
            unfiltered: group.outcome == Outcome::Unfiltered,
            beside: Vec::new(),
            kin: Vec::new(),
        };
        for (first, second) in maybe_same {
            let other = match (*first == head, *second == head) {
                (true, _) => second,
                (_, true) => first,
                _ => continue,
            };
            let Some(other) = groups.iter().find(|it| it.claims.first() == Some(other)) else {
                continue;
            };
            match route(other) {
                Route::Keep => one.kin.push(item_id(&inventory.place, &other.claims[0])?),
                Route::File => one.beside.push(claims(other)),
                Route::Discard => {}
            }
        }
        all.push(one);
    }
    Ok(all)
}

impl Settlement {
    /// The claims to be filed that were held back beside an item and proved to
    /// be other defects: each now goes its own way.
    #[must_use]
    pub fn released(&self) -> Vec<&ClaimRef> {
        let all = || self.items.iter().flat_map(|item| &item.beside);
        let mut released: Vec<&ClaimRef> = Vec::new();
        for one in all() {
            let taken = all().any(|it| it.claim == one.claim && it.one_defect);
            if !taken && !released.contains(&&one.claim) {
                released.push(&one.claim);
            }
        }
        released
    }
}
