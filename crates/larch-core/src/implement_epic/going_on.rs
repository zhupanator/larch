//! Whether an epic's final review goes on: another cycle, or enough (contract 19 of
//! #10465, #9567, #10655).
//!
//! The first [`SEARCHES`] cycles search the epic as a whole, each in one round. The
//! last one searches nothing: it repairs what the check before it left, and checks
//! that.
//!
//! All of it follows from the records of the review and the epic's table. Nothing
//! counts beside them and nobody gives a score, so every session that reads them
//! goes on at the same place. What may be done at the same time is due at the
//! same time: what the check of a cycle left is repaired while the next one searches.

use super::{
    epic_snapshot::{TreePath, is_harm, map::Interface},
    grand_review::{Finding, Findings, New, Reference, named, repaired_in},
    phases::{LIMIT, Phase, Position, SEARCHES},
    repair_children::{Left, Searched, left, moved_defects, repaired_by},
    sorting::record::is_private,
    table::{StateTable, Step},
};
use crate::review_engine::{
    record::Record,
    repairs::Due,
    subject::{ItemId, Place, Revision, Severity, Unit, distinct, filled},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

/// So many completed repairs start another cycle.
const REPAIRS: usize = 3;
/// The name of the one check that a cycle's repairs get.
pub const CHECK: &str = "repairs";

/// What the check of a cycle's repairs found, on the merged result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Verified {
    /// Of the unit [`Unit::Repairs`].
    pub place: Place,
    /// Each target branch, at the commit that was checked.
    pub revisions: Vec<Revision>,
    /// Every repair of the cycle.
    pub repairs: Vec<Repaired>,
    /// One for each finding of a repair. One that doesn't hold is a finding of this
    /// check again, unchanged, and so stays open against its own condition.
    pub conditions: Vec<Condition>,
    /// The new defects that were confirmed.
    pub new: New,
    /// What the reviews of the repairs left and the check didn't clear. The next
    /// cycle's snapshot hands it to the search, and the resolution has it when none
    /// follows or has an answer on it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<Harm>,
    /// What the check saw beside the repairs and that isn't ultra-serious, a line each
    /// for the operator. It starts nothing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub noted: Vec<String>,
}

/// One repair child, as it was checked.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Repaired {
    pub step: String,
    /// The PRs that it landed. One that was dropped has none.
    pub prs: Vec<String>,
    /// The shared contracts, stored formats, trust boundaries and recovery that it
    /// changed, or why nobody can tell: see [`boundaries`]. A checker's words are
    /// among them, so they stay on this machine.
    pub boundaries: Vec<String>,
    /// A finding that it repairs is kept private, so what a check says of it is too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
}

/// Whether a finding's own condition holds.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    pub finding: Reference,
    pub step: String,
    pub done: bool,
    /// What shows it, or what is missing.
    pub why: String,
}

/// Refuse a check that isn't `ours` by its unit, or that names no revision.
fn bound(place: &Place, revisions: &[Revision], ours: bool) -> Result<(), String> {
    if !ours {
        return Err(format!("{place} is not such a check"));
    }
    if revisions.is_empty() {
        return Err(format!("{place} is bound to no revision"));
    }
    place.check()
}

/// The steps of `table` that do the work of `repair`: itself, and those that hold what it
/// left of its issue.
#[must_use]
pub fn parts<'a>(table: &'a StateTable, repair: &'a Step) -> Vec<&'a Step> {
    let issue = repair.issue.as_deref();
    let shared = issue.map_or_else(Vec::new, |it| table.sharing(it));
    let rest = shared.into_iter();
    let rest = rest.filter(|it| it.name != repair.name && repaired_by(it).is_empty());
    std::iter::once(repair).chain(rest).collect()
}

/// What a repair that changed `paths` changed of the shared `interfaces` in the
/// epic's map, and what its checkers `saw` beside that.
///
/// The checkers can only add: a map has no trust boundary and no recovery. Paths
/// that nobody could tell, with the reason, count as a changed boundary.
#[must_use]
pub fn boundaries(
    interfaces: &[Interface],
    paths: Result<&BTreeMap<&TreePath, usize>, &str>,
    saw: &[String],
) -> Vec<String> {
    let mut all: Vec<String> = match paths {
        Ok(paths) => (interfaces.iter())
            .filter(|it| it.is_touched(paths))
            .map(|it| it.name.clone())
            .collect(),
        Err(why) => vec![format!("its changed paths are unknown: {why}")],
    };
    all.extend(saw.iter().cloned());
    all.dedup();
    all
}

impl Record for Verified {
    const KIND: &'static str = "review-epic-verified";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        let ours = matches!(self.place.unit, Unit::Repairs { .. });
        bound(&self.place, &self.revisions, ours)?;
        distinct("a repair", self.repairs.iter().map(|it| &it.step))?;
        distinct(
            "a condition",
            self.conditions.iter().map(|it| (&it.finding, &it.step)),
        )?;
        distinct("a harm", self.left.iter().map(|it| &it.defect))?;
        for one in &self.conditions {
            filled(&one.finding.to_string(), "reason", &one.why)?;
            let own = self.repairs.iter().find(|it| it.step == one.step);
            if own.is_none() {
                return Err(format!(
                    "{}: {} is no repair that was checked",
                    one.finding, one.step
                ));
            }
        }
        Ok(())
    }
}

/// A PR that landed after the last snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Late {
    pub pr: String,
    pub step: String,
}

/// The focused check of work that landed after the last snapshot.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LateChecked {
    /// Of the unit [`Unit::Closing`].
    pub place: Place,
    pub revisions: Vec<Revision>,
    /// The PRs whose change was read.
    pub prs: Vec<String>,
    /// The serious defects that were confirmed, and what the children's reviews left
    /// and the check didn't clear.
    pub harms: Vec<Harm>,
}

impl Record for LateChecked {
    const KIND: &'static str = "review-epic-late";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        let ours = matches!(self.place.unit, Unit::Closing { .. });
        bound(&self.place, &self.revisions, ours)?;
        if self.prs.is_empty() {
            return Err("the check names no PR".to_owned());
        }
        distinct("a PR", &self.prs)?;
        distinct("a harm", self.harms.iter().map(|it| &it.defect))
    }
}

/// A serious defect whose condition doesn't hold.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Harm {
    /// Under its first name.
    pub defect: ItemId,
    pub severity: Severity,
    /// Its text is about security and stays out of public places.
    pub private: bool,
    /// What each project that it is still open in was told last. None for what a
    /// focused check found: `why` has it whole.
    pub findings: Vec<Reference>,
    /// In words for the whole epic. They can name any of its projects, so none is
    /// told them as they are.
    pub why: String,
    /// The PRs that it came with, where only some of those that were checked can have
    /// brought it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prs: Vec<String>,
    /// A focused check found it, and it is older than what was checked.
    #[serde(default)]
    pub older: bool,
    /// A checker couldn't tell whether it is there. It is told of, and no change is
    /// taken back for it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unshown: bool,
    /// The condition that was settled for it, where no finding has that. An earlier larch
    /// kept none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<Box<Due>>,
}

impl Harm {
    /// `why`, with the cases and the proof of its condition, for whoever searches next.
    #[must_use]
    pub fn told(&self) -> String {
        let mut text = self.why.clone();
        if let Some(due) = &self.due {
            for case in &due.cases {
                let _ = write!(text, "\nCase: {case}");
            }
            let _ = write!(text, "\nProof: {}", due.proof);
        }
        text
    }
}

/// A finished round. One that isn't complete has no figures, and so is none.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Round {
    pub place: Place,
    pub new: New,
    /// The defects of earlier rounds that it raised again: see
    /// [`back`](super::grand_review::back). Its findings, or those of an earlier
    /// round of its cycle, have each: see
    /// [`keep_open`](super::grand_review::keep_open).
    pub back: BTreeSet<ItemId>,
    /// What was handed on to it and it has an answer on: see
    /// [`answered`](super::grand_result::answered).
    pub answered: BTreeSet<ItemId>,
}

/// All that the decision is taken from.
pub struct Review<'a> {
    /// The last cycle whose snapshot is frozen, 0 before the first, or the present one
    /// that searches nothing.
    pub cycle: u8,
    /// Of every cycle, in order.
    pub rounds: &'a [Round],
    /// The findings of all rounds and checks.
    pub findings: &'a [Findings],
    /// In the order of their cycles.
    pub verified: &'a [Verified],
    pub table: &'a StateTable,
    /// The findings of children that the operator moved out of the epic.
    pub moved: &'a BTreeSet<Reference>,
    /// What the code had that each cycle searched.
    pub searched: &'a Searched,
    /// What landed after the last snapshot, but for the remedies of the resolution,
    /// which has checks of its own.
    pub late: &'a [Late],
    pub late_checked: &'a [LateChecked],
    /// Where the epic's record says that it stands, once the resolution has begun.
    /// No cycle follows any more.
    pub ended: Option<Position>,
}

/// Something that is due now.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    /// Freeze the state that this cycle reads.
    Freeze { cycle: u8 },
    /// Search the epic in this round, or go on with it.
    Search { cycle: u8, round: u8 },
    /// Turn what is left of this round or check into repair children.
    Repair(Place),
    /// These repairs have to land first.
    Wait(Vec<String>),
    /// Check the cycle's repairs on the merged result.
    Verify { cycle: u8 },
    /// Check the change of these PRs and the interfaces that it touches.
    CheckLate(Vec<String>),
    /// The review's loop is over, and this is still serious.
    Resolve(Vec<Harm>),
}

/// Where the review stands.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Course {
    pub position: Position,
    /// All of it may begin now.
    pub due: Vec<Action>,
    /// Each decision with its figures, from the first on, at its round or at the
    /// check of its cycle's repairs. Only the newest cycle's names all its reasons,
    /// so a log takes the line of a place once.
    pub decided: Vec<(Place, String)>,
}

/// The place of the check of the repairs of `cycle`.
#[must_use]
pub fn check_place(epic: &str, cycle: u8) -> Place {
    Place {
        subject: epic.to_owned(),
        unit: Unit::Repairs {
            cycle,
            check: CHECK.to_owned(),
        },
        round: 1,
    }
}

/// The place of the focused check `number` of late work, from 1.
#[must_use]
pub fn late_place(epic: &str, number: usize) -> Place {
    Place {
        subject: epic.to_owned(),
        unit: Unit::Closing {
            check: format!("late-{number}"),
        },
        round: 1,
    }
}

/// Whether the round or check at `one` comes before that at `other`.
fn is_before(one: &Place, other: &Place) -> bool {
    let at = |it: &Place| {
        let round = match it.unit {
            Unit::Repairs { .. } => u8::MAX,
            _ => it.round,
        };
        (cycle_of(it), round)
    };
    at(one) < at(other)
}

const fn cycle_of(place: &Place) -> u8 {
    match place.unit {
        Unit::Epic { cycle } | Unit::Repairs { cycle, .. } => cycle,
        // After every cycle.
        Unit::Resolution { .. } => u8::MAX,
        _ => 0,
    }
}

impl Review<'_> {
    /// Where the review stands and all that is due.
    ///
    /// # Errors
    /// Records that don't follow from each other, such as a round that nothing
    /// asked for, or a fourth one.
    pub fn course(&self) -> Result<Course, String> {
        self.check()?;
        let mut decided = Vec::new();
        for cycle in 1..=self.cycle {
            let own = |it: &&Round| cycle_of(&it.place) == cycle;
            for Round { place, new, .. } in self.rounds.iter().filter(own) {
                let New { critical, blocking } = new;
                let line = format!("round {}: C{critical} B{blocking}", place.round);
                decided.push((place.clone(), line));
            }
            let over = cycle < self.cycle || self.is_over(cycle);
            if over && let Some(line) = self.said(cycle) {
                decided.push((check_place(&self.rounds[0].place.subject, cycle), line));
            }
        }
        let (position, due) = self.now();
        Ok(Course {
            position,
            due,
            decided,
        })
    }

    fn of(&self, cycle: u8) -> impl Iterator<Item = New> + use<'_> {
        let own = move |it: &&Round| cycle_of(&it.place) == cycle;
        self.rounds.iter().filter(own).map(|it| it.new)
    }

    /// Whether the cycle still has to search the epic.
    fn searches(&self, cycle: u8) -> bool {
        cycle <= SEARCHES && self.of(cycle).next().is_none()
    }

    /// The last cycle that searched the epic, or that has a snapshot to search.
    fn searched(&self) -> u8 {
        let last = self.rounds.last().map_or(0, |it| cycle_of(&it.place));
        last.max(self.cycle.min(SEARCHES))
    }

    fn verified(&self, cycle: u8) -> Option<&Verified> {
        self.verified.iter().find(|it| cycle_of(&it.place) == cycle)
    }

    /// The repairs of `cycle`: those that its check read, or before it all that no
    /// earlier check read.
    #[must_use]
    pub fn repairs(&self, cycle: u8) -> Vec<&Step> {
        let read = |of: &Verified, step: &Step| of.repairs.iter().any(|it| it.step == step.name);
        let own = |step: &&Step| {
            if repaired_by(step).is_empty() {
                return false;
            }
            if let Some(of) = self.verified(cycle) {
                return read(of, step);
            }
            let due = |it: &Reference| it.repaired_in() <= cycle;
            !self.verified.iter().any(|of| read(of, step)) && repaired_by(step).iter().all(due)
        };
        self.table.steps.iter().filter(own).collect()
    }

    /// The rounds and checks with findings that still have to become children in
    /// `cycle`.
    fn unfiled(&self, cycle: u8) -> Vec<Place> {
        let mut all: Vec<Place> = Vec::new();
        for record in self.findings {
            let due = repaired_in(&record.place) <= cycle;
            if due && !all.contains(&record.place) {
                all.push(record.place.clone());
            }
        }
        all.retain(|place| {
            let left = left(self.findings, place, self.table, self.moved, self.searched);
            (left.iter()).any(|it| matches!(it, Left::Group(..) | Left::Again(..)))
        });
        all
    }

    /// Whether the cycle's search, its repairs and their check are done.
    fn is_over(&self, cycle: u8) -> bool {
        !self.searches(cycle)
            && (self.verified(cycle).is_some()
                || self.repairs(cycle).is_empty() && self.unfiled(cycle).is_empty())
    }

    /// Whether a cycle follows `cycle`, which is over. One that searches nothing needs
    /// something to repair.
    fn goes_on(&self, cycle: u8) -> bool {
        if cycle >= LIMIT || self.ended.is_some() {
            false
        } else if cycle < SEARCHES {
            !self.reasons(cycle).is_empty()
        } else {
            self.is_owed(cycle)
        }
    }

    /// Whether the check of `cycle` left something that a child can repair.
    fn is_owed(&self, cycle: u8) -> bool {
        !self.repairs(cycle + 1).is_empty() || !self.unfiled(cycle + 1).is_empty()
    }

    fn now(&self) -> (Position, Vec<Action>) {
        let cycle = self.cycle;
        let round = u8::try_from(self.of(cycle).count()).unwrap_or(LIMIT).max(1);
        let at = |phase, round| Position {
            phase,
            cycle,
            round,
        };
        if cycle == 0 {
            return (Position::START, vec![Action::Freeze { cycle: 1 }]);
        }
        let mut due: Vec<Action> = Vec::new();
        if !self.is_over(cycle) {
            due.extend(self.unfiled(cycle).into_iter().map(Action::Repair));
        }
        if self.searches(cycle) {
            due.push(Action::Search { cycle, round });
            return (at(Phase::GrandReview, round), due);
        }
        let repairs = at(Phase::Repairs, round);
        if !self.is_over(cycle) {
            let open = self.repairs(cycle).into_iter();
            let open = open.flat_map(|it| parts(self.table, it));
            let open = open.filter(|it| !it.state.is_finished());
            let open: Vec<String> = open.map(|it| it.name.clone()).collect();
            if !open.is_empty() {
                due.push(Action::Wait(open));
            } else if due.is_empty() {
                due.push(Action::Verify { cycle });
                let late = self.unread(true);
                if cycle >= SEARCHES && !late.is_empty() {
                    due.push(Action::CheckLate(late));
                }
            }
            return (repairs, due);
        }
        if self.goes_on(cycle) {
            let next = cycle + 1;
            if next <= SEARCHES {
                return (repairs, vec![Action::Freeze { cycle: next }]);
            }
            let position = Position {
                phase: Phase::Repairs,
                cycle: next,
                round: 1,
            };
            let places = self.unfiled(next).into_iter();
            return (position, places.map(Action::Repair).collect());
        }
        let resolution = (self.ended).unwrap_or_else(|| at(Phase::Resolution, round));
        let late = self.unread(false);
        if !late.is_empty() {
            due.push(Action::CheckLate(late));
            return (resolution, due);
        }
        let mut harms = self.harms();
        for late in self.late_checked.iter().flat_map(|it| &it.harms) {
            if harms.iter().all(|it| it.defect != late.defect) {
                harms.push(late.clone());
            }
        }
        due.push(Action::Resolve(harms));
        (resolution, due)
    }

    /// The late work that neither the check of a cycle's repairs nor a focused one
    /// read. With `coming`, the repairs that the next check reads don't count.
    fn unread(&self, coming: bool) -> Vec<String> {
        let own: Vec<&str> = if coming {
            let own = self.repairs(self.cycle).into_iter();
            own.flat_map(|it| parts(self.table, it))
                .map(|it| it.name.as_str())
                .collect()
        } else {
            Vec::new()
        };
        let read = self.late_checked.iter().flat_map(|it| &it.prs);
        let mut all: Vec<&String> = read.collect();
        let repairs = self.verified.iter().flat_map(|it| &it.repairs);
        all.extend(repairs.flat_map(|it| &it.prs));
        let is_new = |it: &&Late| !all.contains(&&it.pr) && !own.contains(&it.step.as_str());
        let new = self.late.iter().filter(is_new);
        new.map(|it| it.pr.clone()).collect()
    }

    /// What asks for a cycle after `cycle`, which is over, or is left when none may
    /// follow.
    fn reasons(&self, cycle: u8) -> Vec<String> {
        let mut all = Vec::new();
        let verified = self.verified(cycle);
        // These ask for another search.
        if cycle < SEARCHES {
            let landed = self.landed(cycle);
            if self.critical(&landed) > 0 {
                all.push("a critical defect was repaired".to_owned());
            }
            if landed.len() >= REPAIRS {
                all.push(format!("{} repairs were completed", landed.len()));
            }
            for one in verified.iter().flat_map(|it| &it.repairs) {
                if !one.boundaries.is_empty() {
                    all.push(format!("{} changed a shared boundary", one.step));
                }
            }
        }
        if verified.is_some_and(|it| it.new != New::default()) {
            all.push("the check of the repairs found a new defect".to_owned());
        }
        if cycle < self.cycle {
            return all;
        }
        let open = self.harms().len();
        if open > 0 {
            all.push(format!("serious and still open: {open}"));
        }
        let late = self.unread(false);
        if !late.is_empty() {
            all.push(format!("new work: {}", late.join(", ")));
        }
        all
    }

    /// The repairs of `cycle` that landed, however many findings each has.
    fn landed(&self, cycle: u8) -> Vec<&Repaired> {
        let all = self.verified(cycle).into_iter().flat_map(|it| &it.repairs);
        all.filter(|it| !it.prs.is_empty()).collect()
    }

    fn critical(&self, repairs: &[&Repaired]) -> usize {
        let is_critical = |reference: &Reference| {
            let found = named(self.findings, reference);
            found.is_some_and(|it| it.severity == Severity::Critical)
        };
        let steps = self.table.steps.iter();
        let own = steps.filter(|step| repairs.iter().any(|it| it.step == step.name));
        own.filter(|it| repaired_by(it).iter().any(is_critical))
            .count()
    }

    /// The figures of `cycle`, which is over, and what follows from them.
    fn said(&self, cycle: u8) -> Option<String> {
        if self.of(cycle).next().is_none() && self.verified(cycle).is_none() {
            return None;
        }
        let landed = self.landed(cycle);
        let mut line = format!(
            "cycle {cycle}: repairs {}, critical {}",
            landed.len(),
            self.critical(&landed)
        );
        if let Some(verified) = self.verified(cycle) {
            let changed = verified.repairs.iter();
            let changed = changed.filter(|it| !it.boundaries.is_empty()).count();
            let failed = verified.conditions.iter().filter(|it| !it.done).count();
            let New { critical, blocking } = verified.new;
            let _ = write!(
                line,
                ", boundaries changed by {changed}, conditions not met {failed}, new C{critical} B{blocking}"
            );
        }
        let reasons = self.reasons(cycle);
        let then = if cycle < self.cycle || self.goes_on(cycle) {
            "another cycle"
        } else if reasons.is_empty() {
            "enough"
        } else {
            "the last cycle"
        };
        let _ = write!(line, " = {then}");
        if !reasons.is_empty() {
            let _ = write!(line, ": {}", reasons.join("; "));
        }
        Some(line)
    }

    /// Every serious defect whose condition doesn't hold, by what the latest review
    /// or check of each of its projects says.
    #[must_use]
    pub fn harms(&self) -> Vec<Harm> {
        let conditions = self.verified.iter().flat_map(|it| &it.conditions);
        let mut verdicts: BTreeMap<(&ItemId, &str), &Condition> = BTreeMap::new();
        for one in conditions {
            if let Some(finding) = named(self.findings, &one.finding) {
                // An earlier repair of the defect is judged beside the one after it.
                let newest = verdicts
                    .entry((finding.known_as(), &one.finding.project))
                    .or_insert(one);
                if newest.finding.order() <= one.finding.order() {
                    *newest = one;
                }
            }
        }
        let repairs = self.verified.iter().flat_map(|it| &it.repairs);
        let private_steps: BTreeSet<&str> = repairs
            .filter(|it| it.private)
            .map(|it| it.step.as_str())
            .collect();
        // What the resolution did about a harm is in its own record.
        let of_a_cycle = |it: &&Findings| !matches!(it.place.unit, Unit::Resolution { .. });
        let mut records: Vec<&Findings> = self.findings.iter().filter(of_a_cycle).collect();
        records.sort_by_key(|it| it.reference(1).order());
        let mut last: BTreeMap<(&ItemId, &str), (Reference, &Finding)> = BTreeMap::new();
        for record in records {
            for finding in &record.findings {
                let defect = finding.known_as();
                let reference = record.reference(finding.number);
                last.insert((defect, &record.project), (reference, finding));
            }
        }
        let gone = moved_defects(self.findings, self.moved);
        let mut harms: Vec<Harm> = Vec::new();
        for ((defect, project), (reference, finding)) in last {
            let verdict = verdicts.get(&(defect, project));
            if gone.contains(&(project, defect))
                || verdict.is_some_and(|it| it.done && it.finding == reference)
            {
                continue;
            }
            let why = match verdict {
                Some(it) if it.done => format!("it is back after its repair by {}", it.step),
                Some(it) => format!("its repair by {} doesn't hold: {}", it.step, it.why),
                None => "nobody has repaired it".to_owned(),
            };
            // A checker's reason was never told as a finding's text is.
            let private = finding.private
                || verdict.is_some_and(|it| private_steps.contains(it.step.as_str()))
                || is_private(&why, []);
            if let Some(known) = harms.iter_mut().find(|it| it.defect == *defect) {
                known.severity = known.severity.max(finding.severity);
                known.private |= private;
                known.findings.push(reference);
            } else {
                harms.push(Harm {
                    defect: defect.clone(),
                    severity: finding.severity,
                    private,
                    findings: vec![reference],
                    why,
                    prs: Vec::new(),
                    older: false,
                    unshown: false,
                    due: None,
                });
            }
        }
        // What an earlier check left went to a search. What it showed to fail is open until one
        // has an answer on it.
        let searched = self.searched();
        let is_answered = |one: &Harm, cycle: u8| {
            self.rounds.iter().any(|it| {
                let of = cycle_of(&it.place);
                let mut seen = it.answered.iter();
                of > cycle && seen.any(|item| is_harm(item, &one.defect, of - 1))
            })
        };
        let left = self.verified.iter();
        let left = left.flat_map(|it| it.left.iter().map(move |one| (cycle_of(&it.place), one)));
        let left = left
            .filter(|(cycle, one)| *cycle >= searched || !one.unshown && !is_answered(one, *cycle));
        for (_, one) in left {
            if harms.iter().all(|it| it.defect != one.defect) {
                harms.push(one.clone());
            }
        }
        harms
    }

    /// Refuse findings of `place` that aren't those of its figures: a defect that
    /// only a figure tells of would be lost.
    fn has_all(&self, place: &Place, new: New) -> Result<(), String> {
        let is_own = |it: &&Findings| it.place == *place;
        let all = |own: bool| {
            let records = self.findings.iter().filter(move |it| is_own(it) == own);
            let records = records.filter(move |it| own || is_before(&it.place, place));
            records.flat_map(|it| &it.findings)
        };
        let known: BTreeSet<&ItemId> = all(false).map(Finding::known_as).collect();
        let mut found: BTreeMap<&ItemId, Severity> = BTreeMap::new();
        for finding in all(true).filter(|it| !known.contains(it.known_as())) {
            found.insert(finding.known_as(), finding.severity);
        }
        let count = |severity| found.values().filter(|it| **it == severity).count();
        let there = [Severity::Critical, Severity::Blocking].map(count);
        if there == [new.critical, new.blocking].map(|it| it as usize) {
            return Ok(());
        }
        Err(format!(
            "{place} confirmed C{} B{}, and its findings have C{} B{}",
            new.critical, new.blocking, there[0], there[1]
        ))
    }

    /// Whether the records follow from each other.
    fn check(&self) -> Result<(), String> {
        if self.cycle > LIMIT {
            return Err(format!("an epic's review has at most {LIMIT} cycles"));
        }
        let mut before = (0, 0);
        for Round {
            place, new, back, ..
        } in self.rounds
        {
            if !matches!(place.unit, Unit::Epic { .. }) {
                return Err(format!("{place} is no round of an epic's review"));
            }
            place.check()?;
            let at = (cycle_of(place), place.round);
            let follows = at == (before.0, before.1 + 1) || at.0 > before.0 && at.1 == 1;
            if !follows || at.0 > self.cycle {
                return Err(format!("nothing asked for {place}"));
            }
            before = at;
            self.has_all(place, *new)?;
            let cycle = |it: &&Findings| repaired_in(&it.place) == at.0;
            let here = self.findings.iter().filter(cycle);
            let here: BTreeSet<&ItemId> = here
                .flat_map(|it| it.findings.iter().map(Finding::known_as))
                .collect();
            if let Some(lost) = back.iter().find(|it| !here.contains(it)) {
                return Err(format!("{place}: {lost} is back and no finding has it"));
            }
        }
        for cycle in 1..=self.cycle {
            if cycle < self.cycle && !self.is_over(cycle) {
                return Err(format!(
                    "cycle {} began before cycle {cycle} was over",
                    cycle + 1
                ));
            }
        }
        let mut last = 0;
        for one in self.verified {
            one.check()?;
            let cycle = cycle_of(&one.place);
            if cycle <= last || cycle > self.cycle || self.searches(cycle) {
                return Err(format!("nothing asked for the {}", one.place));
            }
            last = cycle;
            self.has_all(&one.place, one.new)?;
            for failed in one.conditions.iter().filter(|it| !it.done) {
                let was = named(self.findings, &failed.finding);
                let mut own = self
                    .findings
                    .iter()
                    .filter(|it| it.place == one.place && it.project == failed.finding.project);
                let is_kept = own.any(|it| {
                    let mut all = it.findings.iter();
                    was.is_some_and(|was| all.any(|it| it.goes_on_as(was)))
                });
                if !is_kept {
                    return Err(format!("{} failed and is kept nowhere", failed.finding));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
