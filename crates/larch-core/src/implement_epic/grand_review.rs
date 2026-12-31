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

use super::{sorting::record::is_private, table::project_of};
use crate::review_engine::{
    claims::Inventory,
    discussion::{Earlier, Sources},
    localizing::{Defect, Local, Locals, defects, of_an_epic, project_in, title},
    posted::public,
    record::Record,
    repairs::Due,
    settled::{Choice, Chosen, Settled, Settlement},
    subject::{ClaimRef, ItemId, Place, Revision, Severity, Unit, distinct, filled},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fmt, str::FromStr};

/// What one round found that one project has to change.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Findings {
    pub place: Place,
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

    /// Whether the generic reviewer has to check the result, whatever else is
    /// checked.
    #[must_use]
    pub const fn needs_check(&self) -> bool {
        matches!(self, Self::ByDriver { .. })
    }
}

/// A finding's full name: `acme/app C1-R2-F3`.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct Reference {
    pub project: String,
    pub cycle: u8,
    pub round: u8,
    pub number: u32,
}

impl fmt::Display for Reference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            project,
            cycle,
            round,
            number,
        } = self;
        write!(f, "{project} C{cycle}-R{round}-F{number}")
    }
}

impl FromStr for Reference {
    type Err = String;
    fn from_str(text: &str) -> Result<Self, String> {
        let read = || {
            let (project, name) = text.split_once(' ')?;
            let mut parts = name.split('-');
            let mut part = |mark: char| parts.next()?.strip_prefix(mark);
            Some(Self {
                project: project.to_owned(),
                cycle: part('C')?.parse().ok()?,
                round: part('R')?.parse().ok()?,
                number: part('F')?.parse().ok()?,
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

/// Which project's findings of which round.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FindingsId {
    pub place: Place,
    pub project: String,
}

impl AsRef<Place> for FindingsId {
    fn as_ref(&self) -> &Place {
        &self.place
    }
}

impl fmt::Display for FindingsId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the findings in {}, {}", self.project, self.place)
    }
}

impl Finding {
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
            project: self.project.clone(),
        }
    }

    fn check(&self) -> Result<(), String> {
        of_an_epic(&self.place)?;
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
        let cycle = match self.place.unit {
            Unit::Epic { cycle } => cycle,
            // `check` refuses any other.
            _ => 0,
        };
        Reference {
            project: self.project.clone(),
            cycle,
            round: self.place.round,
            number,
        }
    }

    /// The record as it may be posted: without the text of what is private, and
    /// without secrets.
    ///
    /// # Errors
    /// A text whose secrets can't be taken out.
    pub fn public(&self) -> Result<Self, String> {
        let mut own = self.clone();
        for finding in own.findings.iter_mut().filter(|it| it.private) {
            finding.told = None;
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

/// What each project has to change for `defect`.
#[must_use]
pub fn locals_of<'a>(all: &'a [Findings], defect: &ItemId) -> Vec<(Reference, &'a Finding)> {
    let mut found = Vec::new();
    for record in all {
        let own = record.findings.iter().filter(|it| it.defect == *defect);
        found.extend(own.map(|it| (record.reference(it.number), it)));
    }
    found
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
/// `locals` are the driver's words, needed when there are several projects.
/// `known` are the defects that the discussion was shown as confirmed before.
///
/// # Errors
/// Records that don't belong together, words that are missing or don't fit, and a
/// defect that is back though it wasn't shown.
pub fn findings(
    settlement: &Settlement,
    sources: &Sources<'_>,
    locals: Option<&Locals>,
    known: &[Earlier],
) -> Result<Vec<Findings>, String> {
    let inventory = sources.inventory;
    let projects = projects(&inventory.revisions)?;
    let defects = defects(settlement)?;
    let several = projects.len() > 1;
    if let Some(locals) = locals.filter(|_| several) {
        locals.fit(settlement, &projects)?;
    } else if several && !defects.is_empty() {
        return Err("the driver has not worded the findings for each project".to_owned());
    }
    // Decided once for a defect, so that no project shows what another withholds.
    let mut settled = Vec::new();
    for defect in &defects {
        let whole = derived(defect, sources)?;
        let private = about_security(defect, &whole, inventory, locals, known)?;
        settled.push((defect, whole, private));
    }
    let mut all = Vec::new();
    for project in projects {
        let mut own = Vec::new();
        for (defect, whole, private) in &settled {
            let told = if several {
                worded(defect, &project, locals)
            } else {
                Some(whole.clone())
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
        Chosen::Infeasible { why } => why.clone(),
        _ => defect.choice.repair().unwrap_or_default().to_owned(),
    };
    Ok(Told {
        title: title(item, sources).ok_or_else(|| format!("{} has no claim", item.id))?,
        due,
        repair: Repair::of(defect.choice, text),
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
    })
}

/// Whether the defect is about security, by anything that was said of it: by its
/// finders, in its settlement, to any project, or when it was found before.
fn about_security(
    defect: &Defect<'_>,
    whole: &Told,
    inventory: &Inventory,
    locals: Option<&Locals>,
    known: &[Earlier],
) -> Result<bool, String> {
    let item = defect.item;
    if let Some(first) = &item.known {
        let first = (known.iter().find(|it| it.id == *first))
            .ok_or_else(|| format!("{} is {first} come back, which wasn't shown", item.id))?;
        if first.private {
            return Ok(true);
        }
    }
    let mut texts = vec![whole.title.as_str(), whole.repair.text()];
    texts.extend(whole.due.texts());
    texts.extend((defect.choice.candidates.iter()).map(|it| it.repair.as_str()));
    for claim in &item.claims {
        if let Some(claim) = inventory.claim(&claim.claim) {
            texts.extend([claim.title.as_str(), &claim.at]);
            texts.extend(claim.texts.iter().chain(&claim.older).map(String::as_str));
        }
    }
    let worded = locals.iter().flat_map(|it| &it.items);
    texts.extend((worded.filter(|it| it.item == item.id)).flat_map(Local::texts));
    Ok(is_private(&texts.join("\n"), &item.finders))
}

/// The new defects of a round, which decide on another one. A defect of several
/// projects is one, and one that is back is none.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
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

/// What `rounds` confirmed, for the next discussion: each defect once, under its
/// first name. `told` are the findings of these rounds: a defect is private when
/// any of them that is this defect is.
///
/// # Errors
/// A condition whose text isn't there, and a round whose findings aren't.
pub fn earlier(
    rounds: &[(&Settlement, Sources<'_>)],
    told: &[Findings],
) -> Result<Vec<Earlier>, String> {
    let findings: Vec<&Finding> = told.iter().flat_map(|it| &it.findings).collect();
    let mut all = Vec::new();
    for (settlement, sources) in rounds {
        for defect in defects(settlement)? {
            let id = &defect.item.id;
            if !findings.iter().any(|it| it.defect == *id) {
                return Err(format!("{id} is in no findings"));
            }
            if defect.item.known.is_none() {
                let told = derived(&defect, sources)?;
                let mut same = (findings.iter())
                    .filter(|it| it.defect == *id || it.first.as_ref() == Some(id));
                all.push(Earlier {
                    id: id.clone(),
                    private: same.any(|it| it.private),
                    title: told.title,
                    failure: told.due.failure,
                    required: told.due.required,
                });
            }
        }
    }
    Ok(all)
}

/// The defects of the rounds `before` that a later round found again, by their
/// first names.
///
/// Its `claims` repeat a claim of theirs, or its `settlement` takes an
/// item for one. Each may be open again. None is a new one.
#[must_use]
pub fn back(
    claims: &Inventory,
    settlement: Option<&Settlement>,
    before: &[&Settlement],
) -> BTreeSet<ItemId> {
    let repairs = |it: &Settled| matches!(it, Settled::Repair { .. });
    let told = settlement.iter().flat_map(|it| &it.items);
    let mut all: BTreeSet<ItemId> = told
        .filter(|it| repairs(&it.outcome))
        .filter_map(|it| it.known.clone())
        .collect();
    let again: Vec<&ClaimRef> = claims.known.iter().map(|it| &it.claim).collect();
    for item in before.iter().flat_map(|it| &it.items) {
        if repairs(&item.outcome) && item.claims.iter().any(|it| again.contains(&it)) {
            all.insert(item.known.clone().unwrap_or_else(|| item.id.clone()));
        }
    }
    all
}

#[cfg(test)]
mod tests;
