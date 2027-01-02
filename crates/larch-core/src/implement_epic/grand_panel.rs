//! Who searches what in a round of an epic's final review (#9564).
//!
//! The assignments follow from the checked [`Map`]: the generic reviewer has one
//! for each area, or more where an area is too much for one conversation, and one
//! for the whole. It owes everything that the map names. Each specialist has one
//! for all areas, with a limited list to examine. They are on record before the
//! first call. What the generic reviewer leaves out goes into a new assignment,
//! with the attempts that are left for it. No epic's size moves the limits on how
//! many there are (#10748).

use super::{
    brief::section,
    epic_snapshot::{
        Snapshot, TreePath,
        map::{Area, Interface, Map},
    },
    sorting::record::{SECURITY, told_in_private},
};
use crate::review_engine::{
    call::CallId,
    claims::{Coverage, Examined, Inventory},
    conversation::{ATTEMPTS, attempt_of},
    examined::Looked,
    localizing::of_an_epic,
    panel::{Level, Panel, ROLES, Role, Specialty},
    record::Record,
    subject::{Assignment, ClaimRef, Digest, ItemId, Obligation, Party, Place, distinct},
};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

const SCOPE: &str = include_str!("../../../../skills/implement-epic/references/v3/scope-epic.md");
const DRIVER: &str =
    include_str!("../../../../skills/implement-epic/references/v3/grand-driver.md");

/// The most changed lines that one conversation has, while the work fits into
/// [`AREA_PARTS`] of them. A specialist has all of them in one.
pub const LINES: usize = 10_000;
/// The most things that one conversation examines one by one: always for a specialist,
/// and for the generic reviewer while [`AREA_PARTS`] and [`GAP_PARTS`] allow it.
pub const OWED: usize = 60;
/// The most conversations of the generic reviewer for areas. Above it they grow.
pub const AREA_PARTS: usize = 24;
/// The most conversations of a wave for what the generic reviewer left out.
pub const GAP_PARTS: usize = 4;
/// Where growth ends, in percent of what one conversation has at first.
const WIDEST: usize = 1_000_000_000;

/// What one reviewer has in one conversation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Assigned {
    pub reviewer: Party,
    pub assignment: Assignment,
    pub part: Part,
    /// The attempts that the reviewer and its stand-in have for it.
    pub attempts: [u32; 2],
}

/// The part of the epic that an assignment has.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub kind: Kind,
    pub areas: BTreeSet<Assignment>,
    /// The changed paths. The whole has every one, and names none.
    pub paths: BTreeSet<TreePath>,
    pub owes: Vec<Obligation>,
    /// How many more a specialist's focus asks about. They are no gap: the generic
    /// reviewer owes them.
    pub left_out: usize,
    /// For a gap, why each of these still counts as open, in their order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub why: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    #[default]
    Areas,
    Whole,
    /// Only what other answers left out.
    Gap,
}

/// The assignments of a round. Those of one wave start together.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Assignments {
    pub place: Place,
    /// Of the map, as it is written.
    pub map: Digest,
    pub waves: Vec<Vec<Assigned>>,
}

/// One answered assignment: the call that answered, and what it says.
pub type Answered<'a> = (&'a Assigned, &'a CallId, &'a [Looked]);

fn party(role: &Role) -> Result<Party, String> {
    Party::new(role.id)
}

fn is_specialist(id: &Party) -> bool {
    let mut roles = ROLES.iter();
    roles.any(|role| role.id == id.as_str() && role.specialty.is_some())
}

/// The specialist of `focus`.
fn specialist(focus: Specialty) -> Result<Party, String> {
    let role = ROLES.iter().find(|role| role.specialty == Some(focus));
    party(role.ok_or("no reviewer has that focus")?)
}

/// The name of an assignment. A later round has its own, and so conversations that
/// know nothing of the earlier one.
fn name(round: u8, own: &str) -> Result<Assignment, String> {
    if round == 1 {
        Assignment::new(own)
    } else {
        Assignment::new(&format!("round-{round}-{own}"))
    }
}

/// The paths that belong to `one` by `map`, wherever they are.
fn paths_of<'a>(map: &'a Map, one: &Obligation) -> BTreeSet<&'a TreePath> {
    let rows = map.requirements.iter();
    match one {
        Obligation::Requirement(id) => rows
            .filter(|it| it.id == *id)
            .flat_map(|it| &it.paths)
            .collect(),
        Obligation::Interface(name) => (map.interfaces.all().iter())
            .filter(|it| it.name == *name)
            .flat_map(Interface::paths)
            .collect(),
        Obligation::Carried(id) => rows
            .filter(|it| it.carried.iter().any(|it| it.item == *id))
            .flat_map(|it| &it.paths)
            .collect(),
    }
}

/// What the generic reviewer has in one area.
struct Work<'a> {
    area: Assignment,
    /// Each with its changed lines.
    paths: Vec<(&'a TreePath, usize)>,
    /// Each with the place of the first of its paths among `paths`.
    owes: Vec<(Obligation, Option<usize>)>,
}

impl Work<'_> {
    /// It as parts that one conversation each can have, with `percent` of what one has
    /// at first. An obligation goes where the first of its paths is.
    fn split(&self, percent: usize) -> Vec<Part> {
        let (most_lines, most_owed) = (LINES * percent / 100, OWED * percent / 100);
        let mut groups: Vec<(usize, BTreeSet<TreePath>, Vec<Obligation>)> = Vec::new();
        let mut homes = Vec::new();
        for (path, lines) in &self.paths {
            match groups.last_mut() {
                Some((held, group, _)) if *held + lines <= most_lines => {
                    *held += lines;
                    group.insert((*path).clone());
                }
                _ => groups.push((*lines, BTreeSet::from([(*path).clone()]), Vec::new())),
            }
            homes.push(groups.len() - 1);
        }
        if groups.is_empty() {
            groups.push((0, BTreeSet::new(), Vec::new()));
        }
        for (one, at) in &self.owes {
            let home = at.and_then(|at| homes.get(at).copied());
            groups[home.unwrap_or(0)].2.push(one.clone());
        }
        let part = |paths: &BTreeSet<TreePath>, owes: &[Obligation]| Part {
            kind: Kind::Areas,
            areas: BTreeSet::from([self.area.clone()]),
            paths: paths.clone(),
            owes: owes.to_vec(),
            ..Part::default()
        };
        let mut parts = Vec::new();
        for (_, paths, owes) in &groups {
            if owes.is_empty() {
                parts.push(part(paths, &[]));
            }
            parts.extend(owes.chunks(most_owed).map(|owes| part(paths, owes)));
        }
        parts
    }
}

/// What `split` gives for the least percentage, from 100 on, that needs no more than
/// `most` parts.
///
/// # Errors
/// More than `most` parts, however large they are.
fn within<T>(most: usize, split: impl Fn(usize) -> Vec<T>) -> Result<Vec<T>, String> {
    let mut percent = 100;
    while percent < WIDEST {
        let parts = split(percent);
        if parts.len() <= most {
            return Ok(parts);
        }
        percent += percent / 20;
    }
    Err(format!("the work can't be divided into {most} parts"))
}

/// The requirements and interfaces of `area`.
fn asked_in(area: &Area) -> impl Iterator<Item = Obligation> {
    let requirements = area.obligations.iter().cloned();
    let interfaces = area.interfaces.iter().cloned();
    (requirements.map(Obligation::Requirement)).chain(interfaces.map(Obligation::Interface))
}

fn carried_in(area: &Area) -> impl Iterator<Item = Obligation> {
    area.carried.iter().cloned().map(Obligation::Carried)
}

/// The parts of the generic reviewer over the areas of `map`, each with its name.
/// `changed` has the changed lines of a path.
fn of_the_areas(
    map: &Map,
    changed: impl Fn(&TreePath) -> usize,
) -> Result<Vec<(String, Part)>, String> {
    // What lies between two areas is in both. One conversation has it, with all its
    // paths, and so it has one allowance of attempts.
    let mut taken = BTreeSet::new();
    let mut works = Vec::new();
    for area in &map.areas {
        let mut owes = Vec::new();
        for one in asked_in(area).chain(carried_in(area)) {
            if taken.insert(one.clone()) {
                let own = paths_of(map, &one);
                let at = area.paths.iter().position(|it| own.contains(it));
                owes.push((one, at));
            }
        }
        works.push(Work {
            area: area.name.clone(),
            paths: area.paths.iter().map(|it| (it, changed(it))).collect(),
            owes,
        });
    }
    within(AREA_PARTS, |percent| {
        let mut all = Vec::new();
        for (number, work) in (1..).zip(&works) {
            let parts = work.split(percent);
            let is_one = parts.len() == 1;
            for (part, it) in (1..).zip(parts) {
                let own = format!("area-{number}");
                let own = if is_one {
                    own
                } else {
                    format!("{own}-part-{part}")
                };
                all.push((own, it));
            }
        }
        all
    })
}

/// What a specialist examines one by one of what `is_own`, and how many more there are:
/// its carried items first, and then what lies in the areas with the most changed lines.
fn selected(
    map: &Map,
    changed: impl Fn(&TreePath) -> usize,
    is_own: impl Fn(&Obligation) -> bool,
) -> (Vec<Obligation>, usize) {
    let mut areas: Vec<&Area> = map.areas.iter().collect();
    areas.sort_by_cached_key(|it| Reverse(it.paths.iter().map(&changed).sum::<usize>()));
    let carried = areas.iter().flat_map(|it| carried_in(it));
    let all = carried.chain(areas.iter().flat_map(|it| asked_in(it)));
    let mut seen = BTreeSet::new();
    let mut owes: Vec<_> = all
        .filter(|it| is_own(it) && seen.insert(it.clone()))
        .collect();
    let left_out = owes.len().saturating_sub(OWED);
    owes.truncate(OWED);
    (owes, left_out)
}

/// The specialist nearest to each carried item, as the earlier rounds of the cycle
/// had it.
#[must_use]
pub fn known(place: &Place, earlier: &[Inventory]) -> BTreeMap<ItemId, Party> {
    let own = earlier.iter().filter(|it| it.place.same_unit(place));
    own.flat_map(|it| &it.coverage)
        .filter(|it| is_specialist(&it.reviewer))
        .filter_map(|it| match &it.what {
            Obligation::Carried(id) => Some((id.clone(), it.reviewer.clone())),
            _ => None,
        })
        .collect()
}

/// The question to the driver which specialist is nearest to each carried item.
/// `fault` says why its last answer could not be taken.
///
/// # Errors
/// The brief lacks the section (a test proves it doesn't).
pub fn ask_nearest(snapshot: &Snapshot, fault: Option<&str>) -> Result<String, String> {
    let mut text = format!("{}\n", section(DRIVER, "The nearest specialist")?);
    if let Some(fault) = fault {
        let _ = writeln!(text, "\nYour last answer could not be taken: {fault}");
    }
    for item in &snapshot.gathered.carried {
        let _ = writeln!(text, "\n## {}\n", item.id);
        for fact in item.what.facts() {
            let _ = writeln!(text, "- {}", fact.replace('\n', "\n  "));
        }
    }
    Ok(text)
}

/// Read the driver's `answer` to [`ask_nearest`].
///
/// # Errors
/// Its fault, in words for the driver.
pub fn read_nearest(snapshot: &Snapshot, answer: &str) -> Result<BTreeMap<ItemId, Party>, String> {
    let mut nearest = BTreeMap::new();
    for line in answer.lines().filter(|line| !line.trim().is_empty()) {
        let read = line.rsplit_once(':').and_then(|(item, focus)| {
            let item = item.trim().trim_start_matches("- ").trim_matches('`');
            let mut all = snapshot.gathered.carried.iter();
            let item = all.find(|it| it.id.as_str() == item)?.id.clone();
            let mut all = Specialty::ALL.into_iter();
            Some((item, all.find(|it| it.as_str() == focus.trim())?))
        });
        let Some((item, focus)) = read else {
            return Err(format!("`{line}` is no `<item>: <focus>`"));
        };
        if nearest.insert(item.clone(), specialist(focus)?).is_some() {
            return Err(format!("{item} stands there twice"));
        }
    }
    let mut all = snapshot.gathered.carried.iter();
    let left = all.find(|it| !nearest.contains_key(&it.id));
    left.map_or(Ok(nearest), |it| Err(format!("{} is left out", it.id)))
}

impl Assignments {
    /// The first wave of the round `place`, by the checked `map`, whose digest is
    /// `written`. `lines` has the changed lines of each path, and `nearest` a
    /// specialist for each carried item.
    ///
    /// # Errors
    /// A carried item without one.
    pub fn first(
        (place, lines): (&Place, &BTreeMap<&TreePath, usize>),
        (map, written): (&Map, Digest),
        panel: &Panel,
        nearest: &BTreeMap<ItemId, Party>,
    ) -> Result<Self, String> {
        if let Some(item) = map.carried.iter().find(|it| !nearest.contains_key(it)) {
            return Err(format!("no specialist is named for {item}"));
        }
        let [demands, sides] = [Specialty::Requirements, Specialty::Data].map(specialist);
        let (demands, sides) = (demands?, sides?);
        let changed = |it: &TreePath| lines.get(it).copied().unwrap_or_default();
        let mut wave = Vec::new();
        for one in panel.finders(Level::Epic) {
            let reviewer = party(&one.role)?;
            let attempts = [
                ATTEMPTS,
                panel.substitute(&reviewer).map_or(0, |_| ATTEMPTS),
            ];
            let mut give = |own: &str, part: Part| {
                wave.push(Assigned {
                    reviewer: reviewer.clone(),
                    assignment: name(place.round, own)?,
                    part,
                    attempts,
                });
                Ok::<_, String>(())
            };
            if one.role.specialty.is_none() {
                let whole = Part {
                    kind: Kind::Whole,
                    ..Part::default()
                };
                give("whole", whole)?;
                for (own, part) in of_the_areas(map, changed)? {
                    give(&own, part)?;
                }
                continue;
            }
            let is_own = |one: &Obligation| {
                reviewer
                    == *match one {
                        Obligation::Requirement(_) => &demands,
                        Obligation::Interface(_) => &sides,
                        Obligation::Carried(id) => &nearest[id],
                    }
            };
            let (owes, left_out) = selected(map, changed, is_own);
            let part = Part {
                kind: Kind::Areas,
                areas: map.areas.iter().map(|it| it.name.clone()).collect(),
                paths: (map.areas.iter())
                    .flat_map(|it| it.paths.iter().cloned())
                    .collect(),
                owes,
                left_out,
                ..Part::default()
            };
            give("areas", part)?;
        }
        Ok(Self {
            place: place.clone(),
            map: written,
            waves: vec![wave],
        })
    }

    /// Every assignment, in the order that they were given out.
    pub fn all(&self) -> impl Iterator<Item = &Assigned> {
        self.waves.iter().flatten()
    }

    /// What nobody examined of what `reviewer` has in an answered assignment, each
    /// once with why, and the attempts that are left for it: its own, then its
    /// stand-in's. What another of its answers covers, or an assignment that is
    /// still to be answered, is none.
    fn left<'a>(
        &'a self,
        reviewer: &Party,
        answers: &[Answered<'a>],
    ) -> Vec<(&'a Obligation, String, [u32; 2])> {
        let own = || answers.iter().filter(|(it, ..)| it.reviewer == *reviewer);
        let open = |what: &Obligation| {
            self.all().any(|it| {
                it.reviewer == *reviewer
                    && it.part.owes.contains(what)
                    && !own().any(|(one, ..)| one.assignment == it.assignment)
            })
        };
        let mut all: Vec<(&Obligation, String, [u32; 2])> = Vec::new();
        let mut seen = BTreeSet::new();
        for what in own().flat_map(|(it, ..)| &it.part.owes) {
            if !seen.insert(what) || open(what) {
                continue;
            }
            let mut why = String::new();
            let mut left = [ATTEMPTS; 2];
            let mut examined = false;
            for (given, call, looked) in own().filter(|(it, ..)| it.part.owes.contains(what)) {
                // Splitting or renaming renews no attempt, so they are counted
                // over all assignments. A reviewer that a stand-in replaced is out.
                let own = attempt_of(call.attempt);
                let spent = if call.stands_for.is_some() {
                    [ATTEMPTS, own]
                } else {
                    [own, 0]
                };
                left = [0, 1].map(|at| left[at].saturating_sub(spent[at]));
                left[1] = left[1].min(given.attempts[1]);
                match looked.iter().find(|it| it.what == *what) {
                    Some(it) => match &it.result {
                        Examined::Yes { .. } => examined = true,
                        Examined::No { why: said } => said.clone_into(&mut why),
                    },
                    None => "the answer says nothing of it".clone_into(&mut why),
                }
            }
            if !examined {
                all.push((what, why, left));
            }
        }
        all
    }

    /// Who has to examine all that it is assigned, each once: the generic reviewer. What a
    /// specialist leaves out is no gap.
    fn complete(&self) -> BTreeSet<&Party> {
        let all = self.all().map(|it| &it.reviewer);
        all.filter(|it| !is_specialist(it)).collect()
    }

    /// The next wave: what `answers` left out, as far as attempts are left for it, in
    /// [`GAP_PARTS`] conversations at most.
    ///
    /// # Errors
    /// A name that can't be given, and more kinds of attempts than conversations (there
    /// is neither).
    pub fn next(&self, answers: &[Answered<'_>]) -> Result<Vec<Assigned>, String> {
        let mut wave = Vec::new();
        for reviewer in self.complete() {
            let own = || self.all().filter(|it| it.reviewer == *reviewer);
            let before = own().filter(|it| it.part.kind == Kind::Gap).count();
            let mut by: BTreeMap<[u32; 2], Vec<(&Obligation, String)>> = BTreeMap::new();
            for (what, why, attempts) in self.left(reviewer, answers) {
                if attempts != [0, 0] {
                    by.entry(attempts).or_default().push((what, why));
                }
            }
            let parts = within(GAP_PARTS, |percent| {
                let most = OWED * percent / 100;
                let all = by.iter();
                all.flat_map(|(attempts, owes)| owes.chunks(most).map(|it| (*attempts, it)))
                    .collect()
            })?;
            for (number, (attempts, owes)) in (before + 1..).zip(parts) {
                let from = own().filter(|it| owes.iter().any(|one| it.part.owes.contains(one.0)));
                let mut part = Part {
                    kind: Kind::Gap,
                    owes: owes.iter().map(|it| it.0.clone()).collect(),
                    why: owes.iter().map(|it| it.1.clone()).collect(),
                    ..Part::default()
                };
                for one in from {
                    part.areas.extend(one.part.areas.iter().cloned());
                    part.paths.extend(one.part.paths.iter().cloned());
                }
                wave.push(Assigned {
                    reviewer: reviewer.clone(),
                    assignment: name(self.place.round, &format!("gap-{number}"))?,
                    part,
                    attempts,
                });
            }
        }
        Ok(wave)
    }
}

/// What each of `answers` says of what it was assigned.
#[must_use]
pub fn coverage(answers: &[Answered<'_>]) -> Vec<Coverage> {
    let one = |(given, call, looked): &Answered<'_>| {
        let (assignment, call) = (given.assignment.clone(), (*call).clone());
        let of = move |it: &Looked| Coverage {
            what: it.what.clone(),
            reviewer: call.reviewer.clone(),
            assignment: assignment.clone(),
            result: it.result.clone(),
        };
        looked.iter().map(of).collect::<Vec<_>>()
    };
    answers.iter().flat_map(one).collect()
}

impl Assigned {
    /// The changed or named paths that it is about: its own, and those of what it
    /// has to examine.
    #[must_use]
    pub fn paths<'a>(&'a self, map: &'a Map) -> BTreeSet<&'a TreePath> {
        let owed = self.part.owes.iter().flat_map(|it| paths_of(map, it));
        owed.chain(&self.part.paths).collect()
    }

    /// What its reviewer is told of the subject. `files` says what the material's
    /// files are.
    ///
    /// # Errors
    /// The brief lacks a section (a test proves it doesn't).
    pub fn scope(&self, files: &str, later: bool) -> Result<String, String> {
        let own = match self.part.kind {
            Kind::Areas => "Your areas",
            Kind::Whole => "The whole epic",
            Kind::Gap => "Only what was left out",
        };
        let mut text = format!("{files}\n\n{}\n\n", section(SCOPE, "The epic")?);
        text.push_str(&section(SCOPE, own)?);
        for (due, heading) in [
            (later, "A later round"),
            (!self.part.owes.is_empty(), "What you have to examine"),
            (self.part.left_out > 0, "A selection"),
        ] {
            if due {
                let _ = write!(text, "\n\n{}", section(SCOPE, heading)?);
            }
        }
        Ok(text)
    }

    /// The file `assigned.md`: its areas and paths, and what it has to examine.
    #[must_use]
    pub fn list(&self, map: &Map, snapshot: &Snapshot) -> String {
        let mut text = String::from("# Assigned to you\n");
        for area in map
            .areas
            .iter()
            .filter(|it| self.part.areas.contains(&it.name))
        {
            let _ = writeln!(text, "\nArea `{}`: {}", area.name, area.title);
        }
        if self.part.kind == Kind::Whole {
            text.push_str("\nThe whole epic. Its areas are in `epic/map.json`.\n");
        }
        if !self.part.paths.is_empty() {
            let lines = snapshot.paths();
            text.push_str("\n## What the epic changed there, with the changed lines\n\n");
            for path in &self.part.paths {
                let count = lines.get(path).copied().unwrap_or_default();
                let _ = writeln!(text, "- `{path}`: {count}");
            }
        }
        if !self.part.owes.is_empty() {
            text.push_str("\n## Examine\n\n");
        }
        if self.part.left_out > 0 {
            let more = self.part.left_out;
            let _ = writeln!(text, "A selection: {more} more are not listed.\n");
        }
        for (at, one) in self.part.owes.iter().enumerate() {
            let number = at + 1;
            let _ = match one {
                Obligation::Requirement(id) => {
                    let entry = map.ledger.obligations.iter().find(|it| it.id == *id);
                    let row = map.requirements.iter().find(|it| it.id == *id);
                    let paths: Vec<&str> = paths_of(map, one)
                        .into_iter()
                        .map(TreePath::as_str)
                        .collect();
                    writeln!(
                        text,
                        "{number}: The requirement `{id}`: {}\n   It comes from: {}\n   Changed for it: {}",
                        entry.map_or("", |it| &it.requirement),
                        row.map_or(String::new(), |it| it.sources.join(", ")),
                        paths.join(", ")
                    )
                }
                Obligation::Interface(name) => {
                    let found = map.interfaces.all().iter().find(|it| it.name == *name);
                    let paths = found.map_or(String::new(), |it| {
                        let paths = |all: &[TreePath]| {
                            let all: Vec<&str> = all.iter().map(TreePath::as_str).collect();
                            all.join(", ")
                        };
                        format!(
                            "its producers are {}; its consumers {}",
                            paths(it.producers.all()),
                            paths(it.consumers.all())
                        )
                    });
                    writeln!(text, "{number}: The interface `{name}`: {paths}")
                }
                Obligation::Carried(id) => {
                    let facts = facts_of(snapshot, id).join("\n   ");
                    writeln!(
                        text,
                        "{number}: The item `{id}` of `epic/carried.json`:\n   {facts}"
                    )
                }
            };
            if let Some(why) = self.part.why.get(at) {
                let _ = writeln!(text, "   It is still open, since: {why}");
            }
        }
        text
    }
}

/// What `snapshot` says of the item `id` that an earlier review handed on.
pub(super) fn facts_of(snapshot: &Snapshot, id: &ItemId) -> Vec<String> {
    let mut all = snapshot.gathered.carried.iter();
    let item = all.find(|it| it.id == *id);
    item.map_or_default(|it| it.what.facts())
}

/// The file `epic/earlier.md` for the round `place`: the claims of the review's
/// `rounds` before it, as `reviewer` may see them.
///
/// One that is private is told only to the reviewer whose findings are all private: what
/// another says of it, or of the same mistake elsewhere, can't be told from the rest.
///
/// # Errors
/// One whose claims aren't sorted.
pub fn earlier(place: &Place, rounds: &[Inventory], reviewer: &Party) -> Result<String, String> {
    let (mut closed, mut repaired) = (String::new(), String::new());
    let mut withheld = 0;
    // One that this cycle raised again already.
    let here = rounds.iter().filter(|it| it.place.same_unit(place));
    let again: Vec<&ClaimRef> = here.flat_map(|it| &it.known).map(|it| &it.claim).collect();
    for round in rounds {
        let routed = round.routed()?;
        let is_kept = |id| routed.repair.iter().any(|it| it.claims.contains(id));
        for claim in &round.claims {
            if reviewer.as_str() != SECURITY && told_in_private(round, [&claim.id]) {
                withheld += 1;
                continue;
            }
            // An earlier cycle read other trees.
            let own = ClaimRef {
                place: round.place.clone(),
                claim: claim.id.clone(),
            };
            let is_back = again.contains(&&own);
            let to = if !round.place.same_unit(place) && is_kept(&claim.id) && !is_back {
                &mut repaired
            } else {
                &mut closed
            };
            let _ = write!(
                to,
                "\n## {} at {}\n\n{}\n",
                claim.title,
                claim.at,
                claim.texts.first().map_or("", String::as_str)
            );
        }
    }
    let mut text = String::new();
    for (heading, claims) in [
        ("Raised on these trees, or closed", closed),
        ("Kept in an earlier cycle, on earlier trees", repaired),
    ] {
        if !claims.is_empty() {
            let _ = write!(text, "# {heading}\n{claims}\n");
        }
    }
    if withheld > 0 {
        let _ = writeln!(
            text,
            "# Not shown\n\n{withheld} claims are another reviewer's alone."
        );
    }
    Ok(text)
}

impl Record for Assignments {
    const KIND: &'static str = "review-assignments";
    /// 2 since #10748: one conversation for each specialist, and a limit for the others.
    const VERSION: u32 = 2;
    type Id = Place;

    fn check(&self) -> Result<(), String> {
        of_an_epic(&self.place)?;
        distinct(
            "an assignment",
            self.all().map(|it| (&it.reviewer, &it.assignment)),
        )?;
        for one in self.all() {
            distinct("an assigned thing", &one.part.owes)?;
            if one.attempts == [0, 0] {
                return Err(format!("nobody may answer {}", one.assignment));
            }
        }
        if self.waves.iter().any(Vec::is_empty) {
            return Err("it has an empty wave".to_owned());
        }
        Ok(())
    }

    fn id(&self) -> Place {
        self.place.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        implement_epic::epic_snapshot::map::{self, Area, By, Requirement},
        review_engine::{
            call::Duty,
            claims::{Claim, Group, Known, Outcome, Sorting},
            ledger::{Answer, Ledger},
            subject::{ClaimId, FindingRef, Unit},
            verdict::Side,
        },
    };

    fn cycle(cycle: u8, round: u8) -> Place {
        Place {
            subject: "a/app#1".to_owned(),
            unit: Unit::Epic { cycle },
            round,
        }
    }

    fn assigned(kind: Kind, owes: Vec<Obligation>) -> Assigned {
        Assigned {
            reviewer: Party::new("epic-generic").expect("party"),
            assignment: Assignment::new("whole").expect("assignment"),
            part: Part {
                kind,
                owes,
                ..Part::default()
            },
            attempts: [2, 2],
        }
    }

    /// Each kind of assignment has its own section, and no more of the others.
    #[test]
    fn a_scope_has_the_sections_that_are_due() {
        let kinds = [
            (Kind::Areas, "You have these areas"),
            (Kind::Whole, "two implementations"),
            (Kind::Gap, "Examine these things alone"),
        ];
        for (kind, own) in kinds {
            for later in [false, true] {
                for owes in [vec![], vec![Obligation::Interface("run".to_owned())]] {
                    let one = assigned(kind, owes);
                    let text = one.scope("The files.", later).expect("scope");
                    assert!(
                        text.starts_with("The files.\n\nEach child's change"),
                        "{text}"
                    );
                    assert!(!text.contains("two reviewers"), "{text}");
                    for (other, words) in kinds {
                        assert_eq!(text.contains(words), other == kind, "{own}");
                    }
                    assert_eq!(text.contains("Look elsewhere"), later);
                    let numbered = text.contains("numbers what you answer for");
                    assert_eq!(numbered, !one.part.owes.is_empty());
                }
            }
        }
    }

    fn path(number: usize) -> TreePath {
        TreePath::new(&format!("a~app@main/{number}")).expect("path")
    }

    /// The map of a large epic in six areas, the second of them the largest: `paths`
    /// changed paths, and as many requirements, interfaces and carried items as said.
    fn large([paths, requirements, interfaces, carried]: [usize; 4]) -> Map {
        let home = |path: usize| [0, 1, 1, 1, 1, 2, 3, 4, 5][path % 9];
        let item = |number: usize| ItemId::new(&format!("s1.q{number}")).expect("item");
        let mut areas: Vec<Area> = (1..=6)
            .map(|area| Area {
                name: Assignment::new(&format!("drawn-{area}")).expect("name"),
                title: format!("Part {area}"),
                by: By::Program,
                within: Vec::new(),
                paths: Vec::new(),
                obligations: Vec::new(),
                interfaces: Vec::new(),
                carried: Vec::new(),
            })
            .collect();
        for number in 0..paths {
            areas[home(number)].paths.push(path(number));
        }
        // Most of them lie between two areas, and are in both.
        let at = |number: usize| [number % paths, (number * 5 + 1) % paths];
        let both = |number: usize| at(number).map(home).into_iter().collect::<BTreeSet<_>>();
        let rows = (0..requirements).map(|number| {
            let own = both(number);
            for area in &own {
                areas[*area].obligations.push(format!("r{number}"));
            }
            Requirement {
                id: format!("r{number}"),
                by: By::Judgment,
                sources: Vec::new(),
                criteria: Vec::new(),
                children: Vec::new(),
                said: Answer::None(String::new()),
                paths: at(number).map(path).into(),
                interfaces: Vec::new(),
                carried: Vec::new(),
                areas: Vec::new(),
            }
        });
        let rows = rows.collect();
        for number in 0..interfaces {
            for area in both(number) {
                areas[area].interfaces.push(format!("i{number}"));
            }
        }
        let sides = (0..interfaces).map(|number| {
            let [producer, consumer] = at(number).map(|it| Answer::Found(vec![path(it)]));
            Interface {
                name: format!("i{number}"),
                kind: map::Kind::Command,
                producers: producer,
                consumers: consumer,
                said: Vec::new(),
            }
        });
        for number in 0..carried {
            areas[number % 6].carried.push(item(number));
        }
        Map {
            place: cycle(1, 1),
            snapshot: Digest::of("snapshot"),
            ledger: Ledger {
                version: 1,
                snapshot_sha256: String::new(),
                coverage: Vec::new(),
                obligations: Vec::new(),
            },
            requirements: rows,
            about: BTreeMap::new(),
            children: Vec::new(),
            interfaces: Answer::Found(sides.collect()),
            no_interface: BTreeMap::new(),
            carried: (0..carried).map(item).collect(),
            unsure: Vec::new(),
            areas,
        }
    }

    /// Its first wave, where each path has `lines` changed lines. The carried items go to
    /// the specialists in turn.
    fn given_out(map: &Map, lines: usize) -> Assignments {
        let changed = map.areas.iter().flat_map(|it| &it.paths);
        let lines = changed.map(|it| (it, lines)).collect();
        let nearest = (map.carried.iter().cloned()).zip(Specialty::ALL.into_iter().cycle());
        let nearest = nearest.map(|(item, focus)| (item, specialist(focus).expect("one")));
        let panel = Panel::shipped().expect("panel");
        let written = Digest::of("map");
        Assignments::first(
            (&map.place, &lines),
            (map, written),
            &panel,
            &nearest.collect(),
        )
        .expect("assignments")
    }

    fn of<'a>(wave: &'a [Assigned], reviewer: &str) -> Vec<&'a Assigned> {
        let all = wave.iter();
        all.filter(|it| it.reviewer.as_str() == reviewer).collect()
    }

    /// The sizes of epic #10465.
    const LARGE: [usize; 4] = [816, 2_824, 768, 742];

    /// #10748: the size of an epic multiplies no calls, and the generic reviewer still has
    /// all of it.
    #[test]
    fn a_large_epic_has_thirty_calls_at_most_and_all_of_it_is_owed_once() {
        for lines in [282, 20_000] {
            let map = large(LARGE);
            let plan = given_out(&map, lines);
            let wave = &plan.waves[0];
            for role in ROLES.iter().filter(|it| it.specialty.is_some()) {
                let own = of(wave, role.id);
                assert_eq!(own.len(), 1, "{}", role.id);
                assert_eq!(own[0].part.areas.len(), 6);
                assert_eq!(own[0].part.paths.len(), 816);
                assert!(own[0].part.owes.len() <= 60);
            }
            let own = of(wave, "epic-generic");
            assert!((20..=25).contains(&own.len()), "{}", own.len());
            assert_eq!(wave.len(), own.len() + 5);
            let owed: Vec<_> = own.iter().flat_map(|it| &it.part.owes).collect();
            assert_eq!(owed.len(), 2_824 + 768 + 742);
            assert_eq!(owed.iter().collect::<BTreeSet<_>>().len(), owed.len());
            let paths: BTreeSet<_> = own.iter().flat_map(|it| &it.part.paths).collect();
            assert_eq!(paths.len(), 816);
            // They grow together: none has a multiple of what it would have alone.
            let most = own.iter().map(|it| it.part.owes.len()).max();
            assert!(most <= Some(3 * owed.len() / 24), "{most:?}");
            // It can be written and read again.
            assert_eq!(plan.check(), Ok(()));
        }
    }

    /// #10748: what a specialist examines one by one: first its carried items, then what
    /// its focus asks in the areas with the most changed lines.
    #[test]
    fn a_specialist_has_the_nearest_sixty() {
        let map = large([816, 2_824, 768, 150]);
        let wave = given_out(&map, 282).waves.remove(0);
        let count = |it: &Assigned| {
            let carried = |it: &&Obligation| matches!(it, Obligation::Carried(_));
            it.part.owes.iter().filter(carried).count()
        };
        for (reviewer, all) in [("epic-data", 768 + 30), ("epic-requirements", 2_824 + 30)] {
            let own = of(&wave, reviewer)[0];
            assert_eq!([own.part.owes.len(), count(own)], [60, 30]);
            assert!(
                own.part.owes[..30]
                    .iter()
                    .all(|it| matches!(it, Obligation::Carried(_)))
            );
            assert_eq!(own.part.left_out, all - 60);
            for one in &own.part.owes[30..] {
                let is_there = match one {
                    Obligation::Requirement(id) => map.areas[1].obligations.contains(id),
                    Obligation::Interface(name) => map.areas[1].interfaces.contains(name),
                    Obligation::Carried(_) => false,
                };
                assert!(is_there, "{one:?}");
            }
            let told = own.scope("The files.", false).expect("scope");
            assert!(told.contains("a selection"), "{told}");
            assert!(told.contains("over all areas"), "{told}");
        }
        let own = of(&wave, "epic-state")[0];
        assert_eq!([own.part.owes.len(), own.part.left_out], [30, 0]);
        let told = own.scope("The files.", false).expect("scope");
        assert!(!told.contains("a selection"), "{told}");
        // What fits is split as before.
        let small = given_out(&large([27, 100, 20, 10]), 1_000).waves.remove(0);
        let names = of(&small, "epic-generic");
        let names: Vec<&str> = names.iter().map(|it| it.assignment.as_str()).collect();
        assert_eq!(names.len(), 1 + 6 + 1, "{names:?}");
        assert!(names.contains(&"area-2-part-2"), "{names:?}");
    }

    /// #10748: what the answers leave out is given out in four conversations at most, all
    /// of it and with the attempts that are left. A specialist's goes to nobody.
    #[test]
    fn what_is_left_out_multiplies_no_calls() {
        let map = large(LARGE);
        let mut plan = given_out(&map, 282);
        let call = |it: &Assigned| CallId {
            place: map.place.clone(),
            reviewer: it.reviewer.clone(),
            stands_for: None,
            assignment: it.assignment.clone(),
            duty: Duty::Search,
            part: 1,
            // Some answers came only at the second attempt.
            attempt: 1 + u32::from(it.assignment.as_str() == "area-1-part-1"),
        };
        let first: Vec<_> = plan.all().map(|it| (it.clone(), call(it))).collect();
        let answers: Vec<Answered<'_>> =
            first.iter().map(|(it, call)| (it, call, &[][..])).collect();
        let next = plan.next(&answers).expect("a wave");
        assert!((2..=4).contains(&next.len()), "{}", next.len());
        assert_eq!(of(&next, "epic-generic").len(), next.len());
        let attempts: BTreeSet<_> = next.iter().map(|it| it.attempts).collect();
        assert_eq!(attempts, BTreeSet::from([[0, 2], [1, 2]]));
        let owed: Vec<_> = next.iter().flat_map(|it| &it.part.owes).collect();
        assert_eq!(owed.len(), 2_824 + 768 + 742);
        assert_eq!(owed.iter().collect::<BTreeSet<_>>().len(), owed.len());
        plan.waves.push(next);
        assert_eq!(plan.check(), Ok(()));
    }

    /// What is due together stays below both limits, and nothing is lost.
    #[test]
    fn a_part_is_never_too_much() {
        let paths: Vec<TreePath> = (0..5).map(path).collect();
        let interface = |number| Obligation::Interface(format!("i{number}"));
        let mut work = Work {
            area: Assignment::new("drawn-1").expect("name"),
            paths: paths.iter().zip([4_000, 6_000, 1, 20_000, 5]).collect(),
            owes: (0..150)
                .map(|it| (interface(it), (it == 7).then_some(4)))
                .collect(),
        };
        let parts = work.split(100);
        // 10,000 lines, one, 20,000 in a single file, and the last.
        let mut held: Vec<usize> = parts.iter().map(|it| it.paths.len()).collect();
        held.dedup();
        assert_eq!(held, [2, 1]);
        assert_eq!(parts.len(), 3 + 1 + 1 + 1);
        assert!(parts.iter().all(|it| it.owes.len() <= OWED));
        assert_eq!(parts.iter().map(|it| it.owes.len()).sum::<usize>(), 150);
        assert_eq!(parts[5].owes, [interface(7)]);
        // With room for more, both limits grow.
        assert_eq!(work.split(400).len(), 1);
        // Without a path there is still one conversation.
        work.paths.clear();
        work.owes.clear();
        assert_eq!(work.split(100).len(), 1);
    }

    /// Parts grow until they are few enough, and work that can't be is refused.
    #[test]
    fn the_least_growth_that_fits_is_taken() {
        let split = |percent: usize| vec![percent; 1_000_usize.div_ceil(percent)];
        assert_eq!(within(10, split), Ok(vec![100; 10]));
        let parts = within(4, split).expect("parts");
        assert!(parts.len() == 4 && parts[0] < 270, "{parts:?}");
        assert!(within(4, |_| vec![(); 5]).is_err());
    }

    /// A defect that an earlier cycle kept may be back in the new trees. What was
    /// raised on the same trees, or is closed, isn't to be raised again.
    #[test]
    fn a_kept_claim_of_an_earlier_cycle_may_be_raised_again() {
        let of = |number, title: &str, outcome| {
            let claim = ClaimId::new("B001").expect("claim");
            Inventory {
                place: cycle(number, 1),
                revisions: Vec::new(),
                answered: Vec::new(),
                coverage: Vec::new(),
                claims: vec![Claim {
                    id: claim.clone(),
                    title: title.to_owned(),
                    at: "a.rs:1".to_owned(),
                    texts: vec!["it is lost".to_owned()],
                    from: Vec::new(),
                    older: None,
                    beside: None,
                    carried: BTreeSet::new(),
                    unseen: None,
                    kept: false,
                }],
                known: Vec::new(),
                sorting: Sorting::Ended {
                    calls: Vec::new(),
                    groups: vec![Group {
                        claims: vec![claim],
                        outcome,
                    }],
                },
            }
        };
        // One voice wanted it repaired, and it was left.
        let mut apart = Outcome::tested(Side::Leave);
        apart.said[0].verdict.side = Side::Repair;
        let party = |name: &str| Party::new(name).expect("party");
        let rounds = [
            of(1, "kept before", Outcome::tested(Side::Repair)),
            of(1, "closed before", Outcome::tested(Side::Leave)),
            of(1, "filed before", Outcome::tested(Side::File)),
            of(1, "apart and left", apart),
            of(2, "kept here", Outcome::tested(Side::Repair)),
        ];
        let text = earlier(&cycle(2, 2), &rounds, &party("epic-data")).expect("text");
        let (closed, repaired) = text.split_once("# Kept in an earlier").expect("both");
        assert!(closed.contains("closed before") && closed.contains("kept here"));
        assert!(closed.contains("filed before") && closed.contains("apart and left"));
        assert!(repaired.contains("kept before"));
        assert!(!closed.contains("kept before") && !repaired.contains("closed"));
        assert!(!repaired.contains("filed") && !repaired.contains("apart"));

        // Raised again in this cycle, it is on these trees too.
        let mut rounds = rounds;
        let known = Known {
            kept: false,
            from: FindingRef {
                place: cycle(2, 1),
                finder: Party::new("epic-generic").expect("party"),
                assignment: Assignment::new("whole").expect("assignment"),
                number: 1,
                record: Digest::of("it"),
            },
            claim: ClaimRef {
                place: cycle(1, 1),
                claim: ClaimId::new("B001").expect("claim"),
            },
        };
        rounds[4].known.push(known);
        let text = earlier(&cycle(2, 2), &rounds[..], &party("epic-data")).expect("text");
        assert!(!text.contains("# Kept in an earlier"), "{text}");

        // Only whose every finding is private sees a private one.
        rounds[4].claims[0].texts = vec!["an attacker reads it".to_owned()];
        for (reviewer, sees) in [("epic-data", false), ("epic-security", true)] {
            let text = earlier(&cycle(2, 2), &rounds, &party(reviewer)).expect("text");
            assert_eq!(text.contains("kept here"), sees, "{text}");
            assert_eq!(text.contains("attacker"), sees, "{text}");
            assert!(text.contains("closed before"), "{text}");
        }
    }
}
