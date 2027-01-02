//! What a round of an epic's final review came to (#9563): the evidence of a
//! hand-back, computed from the round's records and never told by an agent.

use super::{
    epic_snapshot::map::Map,
    grand_review::{Findings, New, Reference, new_defects},
};
use crate::review_engine::{
    claims::{Coverage, Examined, Inventory, Proposal},
    ledger::Status,
    localizing::{defects, of_an_epic},
    record::{Record, RecordRef, write},
    settled::Settlement,
    subject::{Assignment, Digest, FindingRef, Obligation, Party, Place, Severity, distinct},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

/// The result of one round.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GrandResult {
    pub place: Place,
    /// The id of the snapshot that was read.
    pub snapshot: Digest,
    /// Of its map, as it is written.
    pub map: Digest,
    pub claims: RecordRef,
    pub settlement: RecordRef,
    /// What of the map was examined, of all that was on a reviewer's list.
    pub examined: usize,
    /// What was on a list, and nobody could examine. None of it counts as met.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unseen: Vec<Obligation>,
    /// What was on no list. That is no gap: the children's reviews answer for it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unlisted: Vec<Obligation>,
    /// Those that the map calls a gap.
    pub gaps: usize,
    /// The defects confirmed, each once.
    pub confirmed: Count,
    /// Those among them that no earlier round confirmed.
    pub new: Count,
    pub findings: Vec<Reference>,
}

/// Defects by their severity.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Count {
    pub critical: u32,
    pub blocking: u32,
}

impl fmt::Display for Count {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "critical={} blocking={}", self.critical, self.blocking)
    }
}

impl From<New> for Count {
    fn from(new: New) -> Self {
        Self {
            critical: new.critical,
            blocking: new.blocking,
        }
    }
}

/// Everything that `map` names.
#[must_use]
pub fn named(map: &Map) -> Vec<Obligation> {
    let requirements = map.ledger.obligations.iter();
    let interfaces = map.interfaces.all().iter();
    (requirements.map(|it| Obligation::Requirement(it.id.clone())))
        .chain(interfaces.map(|it| Obligation::Interface(it.name.clone())))
        .chain(map.carried.iter().cloned().map(Obligation::Carried))
        .collect()
}

/// What was on a list of the search of `inventory`, and nobody could examine.
///
/// Each has what its reviewers missed. Where the generic reviewer or its stand-in had it, their
/// word counts: a specialist alone looks at its own side.
#[must_use]
pub fn unseen<'a>(inventory: &'a Inventory, generic: &[Party]) -> Vec<(&'a Obligation, String)> {
    let mut by_what: BTreeMap<&Obligation, Vec<&Coverage>> = BTreeMap::new();
    for one in &inventory.coverage {
        by_what.entry(&one.what).or_default().push(one);
    }
    let open = by_what.into_iter().filter_map(|(what, mut all)| {
        if all.iter().any(|it| generic.contains(&it.reviewer)) {
            all.retain(|it| generic.contains(&it.reviewer));
        }
        let mut missed = Vec::new();
        for one in all {
            match &one.result {
                Examined::Yes { .. } => return None,
                Examined::No { why } => missed.push(format!("{}: {why}", one.reviewer)),
            }
        }
        Some((what, missed.join("; ")))
    });
    open.collect()
}

/// `inventory` with a claim for each obligation that `map` calls a gap: the driver
/// found it, and nobody has judged it. `before` are the claims of earlier rounds.
///
/// # Errors
/// As [`Inventory::with`].
pub fn with_gaps(
    map: &Map,
    inventory: Inventory,
    before: &[Inventory],
) -> Result<Inventory, String> {
    let gaps = map.ledger.obligations.iter();
    let gaps: Vec<_> = gaps.filter(|it| it.status == Status::Gap).collect();
    if gaps.is_empty() {
        return Ok(inventory);
    }
    let texts: Vec<(String, String)> = gaps
        .iter()
        .map(|one| {
            let looked = [&one.code_evidence, &one.test_evidence];
            let looked = looked.map(|it| it.all().join(", "));
            let text = format!(
                "Situation: the epic demands: {}\nExpected: it is there, with its evidence\nActual: {}\nAssumption: the map of the epic is right about it. Its evidence: code {}; tests {}\n",
                one.requirement, one.reason, looked[0], looked[1]
            );
            (format!("requirement {}", one.id), text)
        })
        .collect();
    let record = Digest::of(&write(map)?);
    let (finder, assignment) = (Party::new("driver")?, Assignment::new("map")?);
    let place = inventory.place.clone();
    let raised = (1..).zip(&texts).map(|(number, (at, text))| Proposal {
        from: FindingRef {
            place: place.clone(),
            finder: finder.clone(),
            assignment: assignment.clone(),
            number,
            record: record.clone(),
        },
        title: "An obligation of the epic is not met",
        at,
        text,
        older: None,
        beside: None,
        carried: BTreeSet::new(),
        kept: false,
    });
    inventory.with(raised.collect(), before)
}

impl GrandResult {
    /// What the round's records give. `findings` are those of every project.
    ///
    /// # Errors
    /// Records that don't belong together, and a defect that no project is told.
    pub fn of(
        map: &Map,
        (inventory, settlement): (&Inventory, &Settlement),
        findings: &[Findings],
        generic: &[Party],
    ) -> Result<Self, String> {
        let claims = RecordRef::of(inventory, &write(inventory)?);
        if settlement.claims != claims || findings.iter().any(|it| it.place != settlement.place) {
            return Err(format!(
                "not every record is of the round {}",
                settlement.place
            ));
        }
        let mut confirmed = Count::default();
        // An earlier defect that was found twice is one.
        let mut seen = Vec::new();
        for defect in defects(settlement) {
            let name = defect.item.known.as_ref().unwrap_or(&defect.item.id);
            let told = |it: &Findings| it.findings.iter().any(|it| it.defect == defect.item.id);
            if !findings.iter().any(told) {
                return Err(format!("{} is in no project's findings", defect.item.id));
            }
            seen.push((name, defect.severity));
        }
        // The greater severity of a defect comes first and stays.
        seen.sort_by(|one, other| (one.0, other.1).cmp(&(other.0, one.1)));
        seen.dedup_by_key(|it| it.0);
        for (_, severity) in seen {
            match severity {
                Severity::Critical => confirmed.critical += 1,
                Severity::Blocking => confirmed.blocking += 1,
            }
        }
        let unseen: Vec<Obligation> = unseen(inventory, generic)
            .into_iter()
            .map(|(what, _)| what.clone())
            .collect();
        let listed: BTreeSet<&Obligation> = inventory.coverage.iter().map(|it| &it.what).collect();
        let mut unlisted = named(map);
        unlisted.retain(|it| !listed.contains(it));
        let result = Self {
            place: settlement.place.clone(),
            snapshot: map.snapshot.clone(),
            map: Digest::of(&write(map)?),
            claims,
            settlement: RecordRef::of(settlement, &write(settlement)?),
            examined: listed.len() - unseen.len(),
            unseen,
            unlisted,
            gaps: map.ledger.summary().gaps,
            confirmed,
            new: new_defects(settlement).into(),
            findings: (findings.iter())
                .flat_map(|it| it.findings.iter().map(|one| it.reference(one.number)))
                .collect(),
        };
        result.check()?;
        Ok(result)
    }
}

impl Record for GrandResult {
    const KIND: &'static str = "review-epic-result";
    /// 2 since #10751: nobody owes all that the map names.
    const VERSION: u32 = 2;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        distinct("a finding", &self.findings)?;
        of_an_epic(&self.place)?;
        distinct(
            "an obligation that was not examined",
            self.unseen.iter().chain(&self.unlisted),
        )
    }
}
