//! What a round of an epic's final review came to (#9563): the evidence of a
//! hand-back, computed from the round's records and never told by an agent.

use super::{
    epic_snapshot::{Snapshot, is_kept_private, map::Map},
    grand_panel::facts_of,
    grand_review::{Findings, New, Reference, new_defects},
};
use crate::review_engine::{
    claims::{Claim, Examined, Inventory, Proposal},
    ledger::Status,
    localizing::{defects, of_an_epic},
    record::{Record, RecordRef, write},
    settled::{Settled, Settlement},
    subject::{
        Assignment, ClaimRef, Digest, FindingRef, Obligation, Party, Place, Severity, distinct,
    },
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
    /// The others: nobody could examine them, and each is a claim of the round. None
    /// of them counts as met.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unseen: Vec<Obligation>,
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
    let texts: Vec<Raised> = gaps
        .iter()
        .map(|one| {
            let looked = [&one.code_evidence, &one.test_evidence];
            let looked = looked.map(|it| it.all().join(", "));
            let text = format!(
                "Situation: the epic demands: {}\nExpected: it is there, with its evidence\nActual: {}\nAssumption: the map of the epic is right about it. Its evidence: code {}; tests {}\n",
                one.requirement, one.reason, looked[0], looked[1]
            );
            (format!("requirement {}", one.id), text, None)
        })
        .collect();
    raised(
        (map, "map", "An obligation of the epic is not met"),
        inventory,
        &texts,
        before,
    )
}

/// A claim of the command's own: its place, its text, and what nobody could examine.
type Raised = (String, String, Option<Obligation>);

/// Whether a claim on `what` stays on this machine: it is as private as the item.
fn is_private(what: &Obligation) -> bool {
    matches!(what, Obligation::Carried(id) if is_kept_private(id))
}

/// `inventory` with the claims `all` too, which the command reads off `map`.
fn raised(
    (map, assignment, title): (&Map, &str, &str),
    inventory: Inventory,
    all: &[Raised],
    before: &[Inventory],
) -> Result<Inventory, String> {
    let (finder, assignment) = (Party::new("driver")?, Assignment::new(assignment)?);
    let record = Digest::of(&write(map)?);
    let place = inventory.place.clone();
    let raised = (1..).zip(all).map(|(number, (at, text, unseen))| Proposal {
        from: FindingRef {
            place: place.clone(),
            finder: finder.clone(),
            assignment: assignment.clone(),
            number,
            record: record.clone(),
        },
        title,
        at,
        text,
        older: None,
        beside: None,
        carried: std::collections::BTreeSet::new(),
        unseen: unseen.clone(),
        kept: unseen.as_ref().is_some_and(is_private),
    });
    inventory.with(raised.collect(), before)
}

/// `inventory` with a claim for each obligation that all of `generic` who answered
/// for it couldn't examine, or else those that none of them answered for.
///
/// Nobody can judge such a claim. Each negotiator may still see what it asks for, and
/// otherwise it stays open, by [`still_unseen`].
///
/// # Errors
/// As [`Inventory::with`].
pub fn with_unseen(
    (map, snapshot): (&Map, &Snapshot),
    inventory: Inventory,
    generic: &[Party],
    before: &[Inventory],
) -> Result<Result<Inventory, Vec<Obligation>>, String> {
    let unseen = unexamined(map, &inventory, generic);
    let answered = |what: &Obligation| {
        let mut all = inventory.coverage.iter();
        all.any(|it| it.what == *what && generic.contains(&it.reviewer))
    };
    let missing: Vec<_> = (unseen.iter())
        .filter(|it| !answered(it))
        .cloned()
        .collect();
    if !missing.is_empty() {
        return Ok(Err(missing));
    }
    if unseen.is_empty() {
        return Ok(Ok(inventory));
    }
    let even = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let texts: Vec<Raised> = (unseen.into_iter())
        .map(|what| {
            let (at, demands) = match &what {
                Obligation::Requirement(id) => {
                    let mut all = map.ledger.obligations.iter();
                    let text = all.find(|it| it.id == *id).map(|it| it.requirement.as_str());
                    let text = text.unwrap_or_default();
                    (format!("requirement {id}"), format!("the epic demands: {text}"))
                }
                Obligation::Interface(name) => (
                    format!("interface {name}"),
                    format!("the producers and consumers of `{name}` have to agree"),
                ),
                Obligation::Carried(id) => {
                    let facts = facts_of(snapshot, id).join("; ");
                    (format!("item {id}"), format!("an earlier review handed on: {facts}"))
                }
            };
            let said = inventory.coverage.iter().filter(|it| it.what == what);
            let said: Vec<String> = said
                .map(|it| match &it.result {
                    Examined::No { why } => format!("{} could not: {why}", it.reviewer),
                    Examined::Yes { evidence } => {
                        let own: Vec<&str> =
                            evidence.iter().map(|it| it.reference.as_str()).collect();
                        format!("{} looked at its own side: {}", it.reviewer, own.join(", "))
                    }
                })
                .collect();
            let text = format!(
                "Situation: {}\nExpected: somebody sees that it holds\nActual: no reviewer of the whole epic could examine it\nAssumption: {}\n",
                even(&demands),
                even(&said.join("; "))
            );
            (at, text, Some(what))
        })
        .collect();
    let of = (
        map,
        "unseen",
        "Nobody could examine an obligation of the epic",
    );
    raised(of, inventory, &texts, before).map(Ok)
}

/// The claims of what nobody has seen after the last of `rounds`, each with what it is
/// about.
///
/// The rounds are all of a review so far. One that a discussion refuted was seen,
/// and one that it has repaired is a defect.
#[must_use]
pub fn still_unseen<'a>(
    rounds: &[(&'a Inventory, &Settlement)],
) -> Vec<(&'a Obligation, &'a Claim)> {
    let Some((last, _)) = rounds.last() else {
        return Vec::new();
    };
    let own = last.claims.iter().map(|it| (&last.place, &it.id));
    let known = last
        .known
        .iter()
        .map(|it| (&it.claim.place, &it.claim.claim));
    let mut all = Vec::new();
    for (place, id) in own.chain(known) {
        let of = rounds.iter().find(|(it, _)| it.place == *place);
        let Some((claim, settled)) = of.and_then(|(it, settled)| Some((it.claim(id)?, settled)))
        else {
            continue;
        };
        let is_it = |it: &ClaimRef| it.claim == *id && it.place == *place;
        let item = settled.items.iter().find(|it| it.claims.iter().any(is_it));
        let is_open = item.is_some_and(|it| {
            matches!(it.outcome, Settled::NotNeeded { .. } | Settled::File { .. })
        });
        if let Some(what) = claim.unseen.as_ref().filter(|_| is_open)
            && !all.iter().any(|(it, _)| *it == what)
        {
            all.push((what, claim));
        }
    }
    all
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
        let unseen = unexamined(map, inventory, generic);
        let result = Self {
            place: settlement.place.clone(),
            snapshot: map.snapshot.clone(),
            map: Digest::of(&write(map)?),
            claims,
            settlement: RecordRef::of(settlement, &write(settlement)?),
            owed,
            examined: owed - unseen.len(),
            unseen,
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
        distinct("an unseen obligation", &self.unseen)?;
        if self.examined + self.unseen.len() == self.owed {
            return Ok(());
        }
        Err(format!(
            "only {} of {} obligations were examined",
            self.examined, self.owed
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{implement_epic::epic_snapshot::kept_private, review_engine::subject::ItemId};

    /// Nobody could examine an item that is kept private: the claim stays here too.
    #[test]
    fn an_unseen_claim_is_as_private_as_its_item() {
        let item = ItemId::new("s1.q1").expect("an item");
        let private = kept_private(&item).expect("an item");
        assert!(is_private(&Obligation::Carried(private)));
        assert!(!is_private(&Obligation::Carried(item)));
        assert!(!is_private(&Obligation::Requirement("r1".to_owned())));
    }
}
