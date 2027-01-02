//! The findings of an epic's final review, as each project is told them (#9565).
//!
//! A round's settlement speaks of the whole epic. Each project where the epic
//! landed gets a record of its own, with the defects that it has to change for
//! and nothing of another project. A defect keeps one id, that of its settled
//! item, in every such record: so two local findings are known as one defect,
//! which counts once. What is about security has no text in a posted record.
//!
//! A record never changes once it is posted. What becomes of a finding later is
//! told in records of its own, which name it by its [`Reference`].

use super::{
    fell_short::FellShort,
    phases::LIMIT,
    sorting::record::{is_private, told_in_private},
    table::project_of,
};
use crate::review_engine::{
    claims::Inventory,
    discussion::{Earlier, Sources},
    localizing::{Audience, Defect, Local, Locals, defects, of_an_epic, project_in, title},
    position::View,
    posted::public,
    record::Record,
    repairs::Due,
    settled::{Choice, Chosen, Item, Settled, Settlement},
    subject::{ClaimRef, ItemId, Place, Revision, Severity, Unit, distinct, filled},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::{self, Write as _},
    str::FromStr,
};

/// What one round found that one project has to change.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Findings {
    pub place: Place,
    /// Which final review of the epic a posted record is of, from the second on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<u32>,
    pub project: String,
    /// The project's branches as the round read them.
    pub revisions: Vec<Revision>,
    /// None is a round that found nothing here, and says so.
    pub findings: Vec<Finding>,
}

/// One defect as its project is told it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    /// From 1 in its record.
    pub number: u32,
    /// The settled item. Another project that has to change for the same defect
    /// has a finding with the same name.
    pub defect: ItemId,
    /// The defect of an earlier round that this one is, come back.
    pub first: Option<ItemId>,
    pub severity: Severity,
    /// It is about security, or may be. Then a posted record has no text of it.
    pub private: bool,
    pub told: Option<Box<Told>>,
}

/// What a repair needs to know of a finding.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Told {
    pub title: String,
    /// The condition that a repair has to meet, and the evidence.
    pub due: Due,
    pub repair: Repair,
    /// What each check said that still found it open. No part of its condition.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fell_short: Vec<FellShort>,
}

/// The repair that was settled on.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Repair {
    /// Two negotiators want it.
    Agreed { text: String },
    /// The driver chose or wrote it, since no two wanted the same one. The
    /// generic reviewer has to check its result.
    ByDriver { text: String },
    /// None is possible, and the defect stays open.
    Open { why: String },
}

impl Repair {
    const fn of(choice: &Choice, text: String) -> Self {
        match choice.chosen {
            Chosen::Supported { .. } => Self::Agreed { text },
            Chosen::ByDriver { .. } | Chosen::Written { .. } => Self::ByDriver { text },
            Chosen::Infeasible { .. } => Self::Open { why: text },
        }
    }

    #[must_use]
    pub fn text(&self) -> &str {
        match self {
            Self::Agreed { text } | Self::ByDriver { text } | Self::Open { why: text } => text,
        }
    }

    const fn text_mut(&mut self) -> &mut String {
        match self {
            Self::Agreed { text } | Self::ByDriver { text } | Self::Open { why: text } => text,
        }
    }

    /// Whether the generic reviewer has to check the result, whatever else is
    /// checked.
    #[must_use]
    pub const fn needs_check(&self) -> bool {
        matches!(self, Self::ByDriver { .. })
    }
}

/// The cycle that a name of the resolution has: after every real one.
const RESOLUTION: u8 = LIMIT + 1;

/// A finding's full name: `acme/app C1-R2-F3`, `acme/app C1-V-F3` for one that the
/// check of the cycle's repairs found, or `acme/app X2-F3` for what operation 2 of
/// the resolution has to change.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct Reference {
    pub project: String,
    pub cycle: u8,
    /// 0 for the check of the cycle's repairs. In the resolution the operation.
    pub round: u16,
    pub number: u32,
}

impl Reference {
    /// Its name within its project: `C1-R2-F3`.
    #[must_use]
    pub fn name(&self) -> String {
        let Self {
            cycle,
            round,
            number,
            ..
        } = self;
        match (cycle, round) {
            (&RESOLUTION, _) => format!("X{round}-F{number}"),
            (_, 0) => format!("C{cycle}-V-F{number}"),
            _ => format!("C{cycle}-R{round}-F{number}"),
        }
    }
}

impl Reference {
    /// Its cycle and its round, the check of a cycle's repairs after its rounds.
    pub(crate) const fn order(&self) -> (u8, u16) {
        let round = match self.round {
            0 => u16::MAX,
            round => round,
        };
        (self.cycle, round)
    }

    /// Whether it is what an operation of the resolution has to change.
    #[must_use]
    pub const fn is_remedied(&self) -> bool {
        self.cycle == RESOLUTION
    }

    /// The cycle whose repairs are for it.
    pub(super) const fn repaired_in(&self) -> u8 {
        match self.round {
            0 if self.cycle < RESOLUTION => self.cycle + 1,
            _ => self.cycle,
        }
    }
}

impl fmt::Display for Reference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.project, self.name())
    }
}

impl FromStr for Reference {
    type Err = String;
    fn from_str(text: &str) -> Result<Self, String> {
        let read = || {
            let (project, name) = text.split_once(' ')?;
            let mut parts = name.split('-');
            let first = parts.next()?;
            let (cycle, round) = if let Some(operation) = first.strip_prefix('X') {
                (RESOLUTION, operation.parse().ok()?)
            } else {
                let round = match parts.next()? {
                    "V" => 0,
                    round => round.strip_prefix('R')?.parse().ok()?,
                };
                (first.strip_prefix('C')?.parse().ok()?, round)
            };
            Some(Self {
                project: project.to_owned(),
                cycle,
                round,
                number: parts.next()?.strip_prefix('F')?.parse().ok()?,
            })
        };
        // Written again it is the same, so a name has one form.
        (read().filter(|it| it.to_string() == text))
            .ok_or_else(|| format!("`{text}` is no `<project> C<cycle>-R<round>-F<number>`"))
    }
}

impl TryFrom<String> for Reference {
    type Error = String;
    fn try_from(text: String) -> Result<Self, String> {
        text.parse()
    }
}

impl From<Reference> for String {
    fn from(name: Reference) -> Self {
        name.to_string()
    }
}

/// The cycle that repairs what `place` found: what the check of a cycle's repairs
/// leaves is for the next one.
pub(super) const fn repaired_in(place: &Place) -> u8 {
    match place.unit {
        Unit::Epic { cycle } => cycle,
        Unit::Repairs { cycle, .. } => cycle + 1,
        Unit::Resolution { .. } => RESOLUTION,
        _ => 0,
    }
}

/// The place of the operation `number` of the resolution of `epic`.
#[must_use]
pub fn operation(epic: &str, number: u16) -> Place {
    Place {
        subject: epic.to_owned(),
        unit: Unit::Resolution {
            check: format!("x{number}"),
        },
        round: 1,
    }
}

/// Which project's findings of which round.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FindingsId {
    pub place: Place,
    pub review: Option<u32>,
    pub project: String,
}

impl AsRef<Place> for FindingsId {
    fn as_ref(&self) -> &Place {
        &self.place
    }
}

impl fmt::Display for FindingsId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the findings in {}, {}", self.project, self.place)?;
        self.review
            .map_or(Ok(()), |review| write!(f, ", of review {review}"))
    }
}

impl Finding {
    /// The first name of its defect.
    #[must_use]
    pub fn known_as(&self) -> &ItemId {
        self.first.as_ref().unwrap_or(&self.defect)
    }

    /// Go on under the conditions and the repairs of `failed`: the same defect, each
    /// time that its repair failed. What was settled anew adds only cases and
    /// evidence.
    pub fn go_on_as(&mut self, failed: &[&Self]) {
        self.severity = failed
            .iter()
            .fold(self.severity, |it, one| it.max(one.severity));
        self.private |= failed.iter().any(|it| it.private);
        let mut all = failed.iter().filter_map(|it| it.told.as_deref());
        let (Some(new), Some(first)) = (&mut self.told, all.next()) else {
            return;
        };
        let mut told = first.clone();
        for one in all {
            for (own, other) in [
                (&mut told.due.failure, one.due.failure.as_str()),
                (&mut told.due.required, one.due.required.as_str()),
                (&mut told.due.proof, one.due.proof.as_str()),
                (told.repair.text_mut(), one.repair.text()),
            ] {
                if !own.contains(other) {
                    let _ = write!(own, "\n\n{other}");
                }
            }
            told.due.adds(&one.due);
            for why in &one.fell_short {
                if !told.fell_short.contains(why) {
                    told.fell_short.push(why.clone());
                }
            }
        }
        told.due.adds(&new.due);
        told.due.cause = new.due.cause.clone();
        told.due.severity = self.severity;
        **new = told;
    }

    /// Whether it is the defect of `was`, and still asks for all that `was` did.
    pub(super) fn goes_on_as(&self, was: &Self) -> bool {
        let asks = |it: &Self| {
            let due = it.told.as_ref().map(|it| &it.due);
            due.map(|it| [&it.failure, &it.required, &it.proof].map(Clone::clone))
        };
        self.known_as() == was.known_as()
            && match (asks(self), asks(was)) {
                (Some(own), Some(was)) => {
                    let mut all = own.iter().zip(&was);
                    all.all(|(own, was)| own.contains(was))
                }
                (own, was) => own == was,
            }
    }

    fn check(&self, number: u32) -> Result<(), String> {
        let what = &self.defect;
        if self.number != number {
            return Err(format!("{what} has number {}, not {number}", self.number));
        }
        if self.first.as_ref() == Some(what) {
            return Err(format!("{what} is come back as itself"));
        }
        let Some(told) = &self.told else {
            return if self.private {
                Ok(())
            } else {
                Err(format!("{what} has no text, and isn't said to be private"))
            };
        };
        if told.due.cause.item() != Some(what) || told.due.severity != self.severity {
            return Err(format!("{what} has another finding's text"));
        }
        filled(what.as_str(), "title", &told.title)?;
        filled(what.as_str(), "repair", told.repair.text())?;
        told.due.check()
    }
}

impl Record for Findings {
    const KIND: &'static str = "review-epic-findings";
    const VERSION: u32 = 1;
    type Id = FindingsId;

    fn id(&self) -> FindingsId {
        FindingsId {
            place: self.place.clone(),
            review: self.review,
            project: self.project.clone(),
        }
    }

    fn check(&self) -> Result<(), String> {
        if !matches!(self.place.unit, Unit::Resolution { .. }) {
            of_an_epic(&self.place)?;
        }
        let own = |it: &Revision| project_in(&it.of).as_ref() == Some(&self.project);
        if self.revisions.is_empty() || !self.revisions.iter().all(own) {
            return Err(format!("not every branch read is one of {}", self.project));
        }
        distinct("a defect", self.findings.iter().map(|it| &it.defect))?;
        (1..)
            .zip(&self.findings)
            .try_for_each(|(number, it)| it.check(number))
    }
}

impl Findings {
    /// The full name of its finding `number`.
    #[must_use]
    pub fn reference(&self, number: u32) -> Reference {
        let (cycle, round) = match &self.place.unit {
            Unit::Epic { cycle } => (*cycle, self.place.round.into()),
            Unit::Repairs { cycle, .. } => (*cycle, 0),
            Unit::Resolution { check } => {
                let number = check.strip_prefix('x').and_then(|it| it.parse().ok());
                (RESOLUTION, number.unwrap_or(0))
            }
            // `check` refuses any other.
            _ => (0, 0),
        };
        Reference {
            project: self.project.clone(),
            cycle,
            round,
            number,
        }
    }

    /// The record as it may be posted: without the text of what is private, without
    /// secrets, and without what a check said of a repair. The child's issue has that.
    ///
    /// # Errors
    /// A text whose secrets can't be taken out.
    pub fn public(&self) -> Result<Self, String> {
        let mut own = self.clone();
        for finding in &mut own.findings {
            if finding.private {
                finding.told = None;
            } else if let Some(told) = &mut finding.told {
                told.fell_short.clear();
            }
        }
        public(&own).map_err(|fault| fault.to_string())
    }
}

/// The finding that `reference` names among `all`, the records of any cycles,
/// rounds and projects of one epic.
#[must_use]
pub fn named<'a>(all: &'a [Findings], reference: &Reference) -> Option<&'a Finding> {
    let of = |it: &&Findings| it.reference(reference.number) == *reference;
    let record = all.iter().find(of)?;
    (record.findings.iter()).find(|it| it.number == reference.number)
}

/// The projects whose branches were read, in their order.
///
/// # Errors
/// Names a revision that is no project's branch.
pub fn projects(revisions: &[Revision]) -> Result<Vec<String>, String> {
    let mut all: Vec<String> = Vec::new();
    for one in revisions {
        let project = project_in(&one.of)
            .filter(|it| project_of(&format!("{it}#1")) == Some(it.as_str()))
            .ok_or_else(|| format!("`{}` is no branch of a project", one.of))?;
        if !all.contains(&project) {
            all.push(project);
        }
    }
    Ok(all)
}

/// The findings of `settlement`, a record for each project that the epic landed
/// in, also for one that has none. They are whole, and so for this machine
/// alone: [`Findings::public`] is what may be posted.
///
/// `locals` are the driver's words, needed when there are several projects, or when
/// not everyone in the one can read each of `closed`. `known` are the defects that the discussion was shown as confirmed before.
///
/// # Errors
/// Records that don't belong together, words that are missing or don't fit, and a
/// defect that is back though it wasn't shown.
pub fn findings(
    settlement: &Settlement,
    sources: &Sources<'_>,
    (locals, closed): (Option<&Locals>, &[String]),
    known: &[Earlier],
) -> Result<Vec<Findings>, String> {
    let inventory = sources.inventory;
    let projects = projects(&inventory.revisions)?;
    let defects = defects(settlement)?;
    let audience = Audience {
        projects: &projects,
        closed,
    };
    let is_worded = audience.has_others();
    if let Some(locals) = locals.filter(|_| is_worded) {
        locals.fit(settlement, audience)?;
    } else if is_worded && !defects.is_empty() {
        return Err("the driver has not worded the findings for each project".to_owned());
    }
    // Decided once for a defect, so that no project shows what another withholds.
    let mut settled = Vec::new();
    for defect in &defects {
        let private = about_security(defect, (settlement, sources), locals, known)?;
        settled.push((defect, private));
    }
    let mut all = Vec::new();
    for project in projects {
        let mut own = Vec::new();
        for (defect, private) in &settled {
            let told = if is_worded {
                worded(defect, &project, locals)
            } else {
                Some(derived(defect, sources)?)
            };
            let Some(told) = told else {
                continue;
            };
            let number = u32::try_from(own.len() + 1).map_err(|error| error.to_string())?;
            own.push(Finding {
                number,
                defect: defect.item.id.clone(),
                first: defect.item.known.clone(),
                severity: defect.severity,
                private: *private,
                told: Some(Box::new(told)),
            });
        }
        let revisions = inventory.revisions.iter();
        let own_branch = |it: &&Revision| project_in(&it.of).as_ref() == Some(&project);
        let record = Findings {
            place: settlement.place.clone(),
            review: None,
            revisions: revisions.filter(own_branch).cloned().collect(),
            project,
            findings: own,
        };
        record.check()?;
        all.push(record);
    }
    Ok(all)
}

/// The finding in the settlement's own words, as an epic of one project is told
/// it.
fn derived(defect: &Defect<'_>, sources: &Sources<'_>) -> Result<Told, String> {
    let item = defect.item;
    let due = Due::of(item, sources)?.ok_or_else(|| format!("{} is no defect", item.id))?;
    let text = match &defect.choice.chosen {
        Chosen::Infeasible { why, .. } => why.clone(),
        _ => defect.choice.repair().unwrap_or_default().to_owned(),
    };
    Ok(Told {
        title: title(item, sources).ok_or_else(|| format!("{} has no claim", item.id))?,
        due,
        repair: Repair::of(defect.choice, text),
        fell_short: Vec::new(),
    })
}

/// The finding in the driver's words for `project`, `None` when that one has
/// nothing to change for it.
fn worded(defect: &Defect<'_>, project: &str, locals: Option<&Locals>) -> Option<Told> {
    let mut all = locals?.items.iter();
    let own = all.find(|it| it.item == defect.item.id && it.project == project)?;
    Some(Told {
        title: own.title.clone(),
        due: Due {
            cause: crate::review_engine::left::Cause::Item(own.item.clone()),
            severity: defect.severity,
            failure: own.failure.clone(),
            required: own.required.clone(),
            cases: own.cases.clone(),
            proof: own.proof.clone(),
            evidence: own.evidence.clone(),
        },
        repair: Repair::of(defect.choice, own.repair.clone()),
        fell_short: Vec::new(),
    })
}

/// Whether the defect is about security, by anything that was said of it: by its
/// finders, by the negotiators, to any project, or when it was found before.
fn about_security(
    defect: &Defect<'_>,
    (settlement, sources): (&Settlement, &Sources<'_>),
    locals: Option<&Locals>,
    known: &[Earlier],
) -> Result<bool, String> {
    let item = defect.item;
    let private = private_item(item, (settlement, sources), known)?;
    let worded = locals.iter().flat_map(|it| &it.items);
    let own = worded.filter(|it| one_defect(settlement, item).any(|one| one.id == it.item));
    let texts: Vec<&str> = own.flat_map(Local::texts).collect();
    Ok(private || is_private(&texts.join("\n"), &item.finders))
}

/// The items of a round that are the defect `item`: it can find an earlier one
/// twice.
fn one_defect<'a>(settlement: &'a Settlement, item: &'a Item) -> impl Iterator<Item = &'a Item> {
    let same = |it: &&Item| it.id == item.id || (it.known.is_some() && it.known == item.known);
    settlement.items.iter().filter(same)
}

/// Whether `item` is about security, by what was said of it or of the defect of
/// an earlier round that it is. `known` are those the discussion was shown.
///
/// # Errors
/// An earlier defect that wasn't shown, and positions that aren't there.
pub fn private_item(
    item: &Item,
    (settlement, sources): (&Settlement, &Sources<'_>),
    known: &[Earlier],
) -> Result<bool, String> {
    let mut private = false;
    for one in one_defect(settlement, item) {
        private |= settled_private(one, settlement, sources)?;
    }
    if let Some(first) = &item.known {
        let first = (known.iter().find(|it| it.id == *first))
            .ok_or_else(|| format!("{} is {first} come back, which wasn't shown", item.id))?;
        private |= first.private || repeated_in_private(sources.inventory, &first.claims);
    }
    Ok(private)
}

/// Whether `item` of a round is private.
///
/// It is when something that the finders and the negotiators said of it is about
/// security, also what the settlement left out or overruled, or when an earlier
/// review handed it on as private.
///
/// # Errors
/// Positions that aren't there.
fn settled_private(
    item: &Item,
    settlement: &Settlement,
    sources: &Sources<'_>,
) -> Result<bool, String> {
    let mut texts = Vec::new();
    strings(&json(item)?, &mut texts);
    if let Settled::Repair { condition, .. } = &item.outcome {
        strings(&json(&sources.condition(condition)?)?, &mut texts);
    }
    if told_in_private(sources.inventory, item.claims.iter().map(|it| &it.claim)) {
        return Ok(true);
    }
    for record in &settlement.positions {
        let given = (sources.positions)(record).map_err(|fault| fault.to_string())?;
        for one in &given.items {
            if one.item == item.id || one.claims.iter().any(|it| item.claims.contains(it)) {
                strings(&json(one)?, &mut texts);
                // It may demand what a claim proposed that is none of the item's.
                if let View::Repair { condition, .. } = &one.view {
                    strings(&json(&sources.condition(condition)?)?, &mut texts);
                }
                // On an item that was split later, it can tell of the other parts, and
                // each part can have its words.
                if told_in_private(sources.inventory, one.claims.iter().map(|it| &it.claim)) {
                    return Ok(true);
                }
            }
        }
    }
    Ok(is_private(&texts.join("\n"), &item.finders))
}

fn json(record: &impl Serialize) -> Result<Value, String> {
    serde_json::to_value(record).map_err(|error| error.to_string())
}

/// Every text in `value`, but for the names of reviews, which hold a project's.
fn strings(value: &Value, texts: &mut Vec<String>) {
    match value {
        Value::String(text) => texts.push(text.clone()),
        Value::Array(all) => all.iter().for_each(|it| strings(it, texts)),
        Value::Object(all) => {
            let said = all.iter().filter(|(name, _)| *name != "place");
            said.for_each(|(_, it)| strings(it, texts));
        }
        _ => {}
    }
}

/// Whether the security specialist, or what is kept on this machine, raised one of
/// `claims` once more in the same words: then only `inventory.known` tells it.
fn repeated_in_private(inventory: &Inventory, claims: &[ClaimRef]) -> bool {
    let mut again = inventory.known.iter();
    again.any(|it| claims.contains(&it.claim) && (it.kept || is_private("", [&it.from])))
}

/// The new defects of a round, which decide on another one. A defect of several
/// projects is one, and one that is back is none.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct New {
    pub critical: u32,
    pub blocking: u32,
}

/// Count the new defects of `settlement`.
///
/// # Errors
/// As [`defects`].
pub fn new_defects(settlement: &Settlement) -> Result<New, String> {
    let mut new = New::default();
    for defect in defects(settlement)? {
        if defect.item.known.is_none() {
            match defect.severity {
                Severity::Critical => new.critical += 1,
                Severity::Blocking => new.blocking += 1,
            }
        }
    }
    Ok(new)
}

/// What the `rounds` of one review confirmed, for the next discussion: each
/// defect once, under its first name.
///
/// `told` are their findings. A defect is private when any occurrence of it in
/// these rounds or findings is.
///
/// # Errors
/// A condition whose text isn't there, rounds of several reviews, and a round
/// whose findings aren't there.
pub fn earlier(
    rounds: &[(&Settlement, Sources<'_>)],
    told: &[Findings],
) -> Result<Vec<Earlier>, String> {
    let mut all = Vec::new();
    for (settlement, sources) in rounds {
        let place = &settlement.place;
        if !rounds.iter().all(|(it, _)| it.place.of_one_review(place)) {
            return Err(format!("not every round is of {place}'s review"));
        }
        for defect in defects(settlement)? {
            let id = &defect.item.id;
            let mut own = told.iter().filter(|it| it.place == *place);
            if !own.any(|it| it.findings.iter().any(|it| it.defect == *id)) {
                return Err(format!("{id} is in no findings of {place}"));
            }
            if defect.item.known.is_none() {
                let (claims, private) = occurrences(id, rounds, told)?;
                let told = derived(&defect, sources)?;
                all.push(Earlier {
                    id: id.clone(),
                    title: told.title,
                    failure: told.due.failure,
                    required: told.due.required,
                    claims,
                    private,
                });
            }
        }
    }
    Ok(all)
}

/// The claims of every item of `rounds` that is the defect `id`, however it was
/// settled, and whether one of these is private.
fn occurrences(
    id: &ItemId,
    rounds: &[(&Settlement, Sources<'_>)],
    told: &[Findings],
) -> Result<(Vec<ClaimRef>, bool), String> {
    let mut claims = Vec::new();
    let mut private = false;
    for (settlement, sources) in rounds {
        let own = |it: &&Item| it.id == *id || it.known.as_ref() == Some(id);
        for item in settlement.items.iter().filter(own) {
            claims.extend(item.claims.iter().cloned());
            private |= settled_private(item, settlement, sources)?;
        }
        let findings = (told.iter()).filter(|it| it.place.of_one_review(&settlement.place));
        private |= (findings.flat_map(|it| &it.findings))
            .any(|it| it.private && (it.defect == *id || it.first.as_ref() == Some(id)));
    }
    private |= (rounds.iter()).any(|(_, it)| repeated_in_private(it.inventory, &claims));
    Ok((claims, private))
}

/// The defects of the rounds `before` that a later round found again, by their
/// first names.
///
/// Its `claims` repeat a claim of theirs, or its `settlement` takes an
/// item for one. Each may be open again. None is a new one. With each goes whether
/// this round shows that it is private.
#[must_use]
pub fn back(
    claims: &Inventory,
    settlement: Option<&Settlement>,
    before: &[&Settlement],
) -> BTreeMap<ItemId, bool> {
    let repairs = |it: &Settled| matches!(it, Settled::Repair { .. });
    let told = settlement.iter().flat_map(|it| &it.items);
    let mut all: BTreeMap<ItemId, bool> = told
        .filter(|it| repairs(&it.outcome))
        .filter_map(|it| Some((it.known.clone()?, false)))
        .collect();
    let again: Vec<&ClaimRef> = claims.known.iter().map(|it| &it.claim).collect();
    for item in before.iter().flat_map(|it| &it.items) {
        if repairs(&item.outcome) && item.claims.iter().any(|it| again.contains(&it)) {
            let id = item.known.clone().unwrap_or_else(|| item.id.clone());
            *all.entry(id).or_default() |= repeated_in_private(claims, &item.claims);
        }
    }
    all
}

/// Add to `own`, the records of one round or check, each defect that is `open`
/// there in a project, by its first name. `open` says whether it is private by now.
///
/// It is unchanged, as the last of the records `before` has it. So it is repaired
/// again, against the condition that it had. It is private when it is or was so in any
/// project. One that an earlier round found in the same frozen code is left out. What
/// the check before this cycle left is not: its repair can be in this code.
pub fn keep_open(
    own: &mut [Findings],
    before: &[Findings],
    open: impl Fn(&ItemId, &str) -> Option<bool>,
) {
    let known = before.iter().flat_map(|it| &it.findings);
    let private: BTreeSet<&ItemId> = known
        .filter(|it| it.private)
        .map(Finding::known_as)
        .collect();
    for record in own.iter_mut() {
        let mut last: BTreeMap<&ItemId, (Reference, &Finding)> = BTreeMap::new();
        for known in before.iter().filter(|it| it.project == record.project) {
            for finding in &known.findings {
                let at = known.reference(finding.number);
                let held = last.get(finding.known_as());
                if held.is_none_or(|(it, _)| it.order() < at.order()) {
                    last.insert(finding.known_as(), (at, finding));
                }
            }
        }
        for (defect, (at, finding)) in last {
            let there = |it: &Finding| it.known_as() == defect;
            if let Some(is_private) = open(defect, &record.project)
                && !(at.round != 0 && record.place.unit == Unit::Epic { cycle: at.cycle })
                && !record.findings.iter().any(there)
            {
                let number = record.findings.last().map_or(0, |it| it.number) + 1;
                record.findings.push(Finding {
                    number,
                    private: is_private,
                    ..finding.clone()
                });
            }
        }
    }
    // One project can have learned it from what came to light in another.
    let here = own.iter().flat_map(|it| &it.findings);
    let here = here.filter(|it| it.private).map(Finding::known_as);
    let private: BTreeSet<ItemId> = private.into_iter().chain(here).cloned().collect();
    for finding in own.iter_mut().flat_map(|it| &mut it.findings) {
        finding.private |= private.contains(finding.known_as());
    }
}

#[cfg(test)]
mod tests;
