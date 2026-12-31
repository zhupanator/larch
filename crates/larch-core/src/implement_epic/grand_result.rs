//! What a round of an epic's final review came to (#9563): the evidence of a
//! hand-back, computed from the round's records and never told by an agent.

use super::{
    epic_snapshot::map::Map,
    grand_review::{Findings, New, Reference, new_defects},
};
use crate::review_engine::{
    claims::{Examined, Inventory},
    localizing::{defects, of_an_epic},
    record::{Record, RecordRef, write},
    settled::Settlement,
    subject::{Digest, Obligation, Party, Place, Severity, distinct},
};
use serde::{Deserialize, Serialize};
use std::fmt;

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
    /// The obligations of the map, and those that were examined.
    pub owed: usize,
    pub examined: usize,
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

/// Everything that a round has to examine by `map`.
#[must_use]
pub fn owed(map: &Map) -> Vec<Obligation> {
    let requirements = map.ledger.obligations.iter();
    let interfaces = map.interfaces.all().iter();
    (requirements.map(|it| Obligation::Requirement(it.id.clone())))
        .chain(interfaces.map(|it| Obligation::Interface(it.name.clone())))
        .chain(map.carried.iter().cloned().map(Obligation::Carried))
        .collect()
}

/// What of `map` none of `generic` examined, by the coverage of `inventory`.
/// They are the generic reviewer and its stand-in: a specialist alone looks at
/// its own side of an obligation.
#[must_use]
pub fn unexamined(map: &Map, inventory: &Inventory, generic: &[Party]) -> Vec<Obligation> {
    let mut owed = owed(map);
    owed.retain(|what| {
        !inventory.coverage.iter().any(|one| {
            one.what == *what
                && generic.contains(&one.reviewer)
                && matches!(one.result, Examined::Yes { .. })
        })
    });
    owed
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
        for defect in defects(settlement)? {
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
        let owed = owed(map).len();
        let result = Self {
            place: settlement.place.clone(),
            snapshot: map.snapshot.clone(),
            map: Digest::of(&write(map)?),
            claims,
            settlement: RecordRef::of(settlement, &write(settlement)?),
            owed,
            examined: owed - unexamined(map, inventory, generic).len(),
            gaps: map.ledger.summary().gaps,
            confirmed,
            new: new_defects(settlement)?.into(),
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
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        distinct("a finding", &self.findings)?;
        of_an_epic(&self.place)?;
        if self.examined == self.owed {
            return Ok(());
        }
        Err(format!(
            "only {} of {} obligations were examined",
            self.examined, self.owed
        ))
    }
}
