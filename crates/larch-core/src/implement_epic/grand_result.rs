//! What a round of an epic's final review came to (#9563): the evidence of a
//! hand-back, computed from the round's records and never told by an agent.

use super::{
    epic_snapshot::{Carried, Handed, map::Map},
    grand_review::{Findings, New, Reference, new_defects},
};
use crate::review_engine::{
    claims::{Coverage, Examined, Inventory, Proposal},
    ledger::Status,
    left::Gap,
    localizing::{defects, of_an_epic},
    record::{Record, RecordRef, write},
    settled::Settlement,
    subject::{
        Assignment, Digest, FindingRef, ItemId, Obligation, Party, Place, Severity, distinct,
    },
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

/// The handed-on items that the search of `inventory` has an answer on.
///
/// One that it examined and found in order, and one that a claim is about that is repaired,
/// as `settlement` says. A claim that was turned down closes nothing.
#[must_use]
pub fn answered(
    inventory: &Inventory,
    settlement: &Settlement,
    generic: &[Party],
) -> BTreeSet<ItemId> {
    let open = unseen(inventory, generic);
    let claimed: BTreeSet<&ItemId> = inventory.claims.iter().flat_map(|it| &it.carried).collect();
    let seen = inventory.coverage.iter().filter_map(|it| match &it.what {
        Obligation::Carried(item) if open.iter().all(|(what, _)| **what != it.what) => Some(item),
        _ => None,
    });
    let in_order = seen.filter(|it| !claimed.contains(it));
    let repaired = defects(settlement).flat_map(|it| &it.item.claims);
    let repaired = repaired.filter(|it| it.place == inventory.place);
    let repaired = repaired.filter_map(|it| inventory.claim(&it.claim));
    let repaired = repaired.flat_map(|it| &it.carried);
    in_order.chain(repaired).cloned().collect()
}

/// What nobody has examined by the end of the last search, whose claims are `inventory`:
/// what it left [`unseen`], and what an earlier search left so and this one had on no list.
///
/// `carried` is what this search was handed, and `before` what the one before it was. An
/// item is in both only when nobody could examine it then. `is_same` says whether what a
/// gap names still has that name.
#[must_use]
pub fn still_unseen(
    inventory: &Inventory,
    generic: &[Party],
    (carried, before): (&[Carried], &[Carried]),
    is_same: &dyn Fn(&Carried) -> bool,
) -> Vec<(Obligation, String)> {
    let all = unseen(inventory, generic).into_iter();
    let mut all: Vec<_> = all.map(|(what, why)| (what.clone(), why)).collect();
    for item in carried {
        let what = Obligation::Carried(item.id.clone());
        let of_a_search = match &item.what {
            Handed::Gap(Gap {
                what: Some(own), ..
            }) if item.step.is_none() => {
                // On a list by its own name too, it is examined there or counts there.
                if inventory.coverage.iter().any(|it| it.what == *own) && is_same(item) {
                    all.retain(|it| it.0 != what);
                    continue;
                }
                true
            }
            _ => false,
        };
        if (of_a_search || before.iter().any(|it| it.id == item.id))
            && !inventory.coverage.iter().any(|it| it.what == what)
        {
            let why = "nobody could examine it before, and it was on no list of the last search";
            all.push((what, why.to_owned()));
        }
    }
    all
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review_engine::{claims::Sorting, subject::Unit};

    /// #10751: what one search couldn't examine stays open by name in the next one, unless
    /// somebody examines it there. What an earlier review alone handed on, and what is on no
    /// list, is no gap.
    #[test]
    fn what_was_unseen_stays_open_until_it_is_examined() {
        let gap = |what| {
            Handed::Gap(Gap {
                reviewer: Party::new("epic-generic").expect("party"),
                assignment: Assignment::new("whole").expect("name"),
                what,
                why: "no file shows it".to_owned(),
            })
        };
        let item = |id: &str, step: Option<&str>, what| Carried {
            id: ItemId::new(id).expect("id"),
            step: step.map(str::to_owned),
            prs: Vec::new(),
            what,
            demands: None,
        };
        let named = || Handed::Named("unread:q1".to_owned());
        let requirement = |id: &str| Obligation::Requirement(id.to_owned());
        let before = [
            item("s1.q1", Some("s1"), named()),
            item("s1.q2", Some("s1"), named()),
        ];
        let carried = [
            item("s1.q1", Some("s1"), named()),
            item("s1.q2", Some("s1"), named()),
            item("cycle-1.gap", None, gap(Some(requirement("r1")))),
            item("cycle-1.gap.2", None, gap(Some(requirement("r2")))),
            item("s2.q1", Some("s2"), named()),
            item("s2.gap", Some("s2"), gap(None)),
        ];
        let seen = |what| Coverage {
            what,
            reviewer: Party::new("epic-generic").expect("party"),
            assignment: Assignment::new("area-1").expect("name"),
            result: Examined::Yes {
                evidence: Vec::new(),
            },
        };
        let inventory = Inventory {
            place: Place {
                subject: "a/app#1".to_owned(),
                unit: Unit::Epic { cycle: 2 },
                round: 1,
            },
            revisions: Vec::new(),
            answered: Vec::new(),
            coverage: vec![
                seen(Obligation::Carried(carried[1].id.clone())),
                seen(requirement("r2")),
            ],
            claims: Vec::new(),
            known: Vec::new(),
            sorting: Sorting::Pending,
        };
        let open = |inventory: &Inventory, is_same: bool| -> Vec<_> {
            let open = still_unseen(inventory, &[], (&carried, &before), &|_| is_same);
            open.into_iter().map(|it| it.0).collect()
        };
        let item = |at: usize| Obligation::Carried(carried[at].id.clone());
        assert_eq!(open(&inventory, true), [item(0), item(2)]);
        // A gap that is on a list beside what it is about counts once, and not at all when
        // that was examined.
        let missed = |what| Coverage {
            result: Examined::No {
                why: "no file shows it".to_owned(),
            },
            ..seen(what)
        };
        let mut both = inventory;
        let more = [item(2), item(3), requirement("r1")];
        both.coverage.extend(more.map(missed));
        assert_eq!(open(&both, true), [requirement("r1"), item(0)]);
        // What has that name by now can be something else.
        let apart = [requirement("r1"), item(2), item(3), item(0)];
        assert_eq!(open(&both, false), apart);
    }
}
