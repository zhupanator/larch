//! Who searches what in a round of an epic's final review (#9564).
//!
//! The assignments follow from the checked [`Map`]: the generic reviewer has one
//! for each area and one for the whole, and each specialist one for all areas,
//! or one for each when they are too much for one conversation. They are on
//! record before the first call. What an answer leaves out goes into a new
//! assignment, with the attempts that are left for it.

use super::{
    brief::section,
    epic_snapshot::{
        Snapshot, TreePath,
        map::{Interface, Map},
    },
};
use crate::review_engine::{
    call::CallId,
    claims::{Coverage, Examined, Inventory},
    conversation::{ATTEMPTS, attempt_of},
    examined::Looked,
    left::Gap,
    localizing::of_an_epic,
    panel::{Level, Panel, ROLES, Role, Specialty},
    record::Record,
    subject::{Assignment, ClaimRef, Digest, ItemId, Obligation, Party, Place, distinct},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

const SCOPE: &str = include_str!("../../../../skills/implement-epic/references/v3/scope-epic.md");
const DRIVER: &str =
    include_str!("../../../../skills/implement-epic/references/v3/grand-driver.md");

/// The most changed lines that one conversation has.
pub const LINES: usize = 10_000;
/// The most things that one conversation examines one by one.
pub const OWED: usize = 60;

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

/// `owes` and `paths` as parts that one conversation each can have. An obligation
/// goes where the first of its paths is, by `at`.
fn split(
    areas: &BTreeSet<Assignment>,
    paths: Vec<(&TreePath, usize)>,
    owes: &[Obligation],
    at: &dyn Fn(&Obligation, &BTreeSet<TreePath>) -> bool,
) -> Vec<Part> {
    let mut groups: Vec<(usize, BTreeSet<TreePath>)> = Vec::new();
    for (path, lines) in paths {
        match groups.last_mut() {
            Some((held, group)) if *held + lines <= LINES => {
                *held += lines;
                group.insert(path.clone());
            }
            _ => groups.push((lines, BTreeSet::from([path.clone()]))),
        }
    }
    let mut groups: Vec<_> = groups.into_iter().map(|(_, it)| (it, Vec::new())).collect();
    if groups.is_empty() {
        groups.push((BTreeSet::new(), Vec::new()));
    }
    for one in owes {
        let home = groups.iter().position(|(paths, _)| at(one, paths));
        groups[home.unwrap_or(0)].1.push(one.clone());
    }
    let part = |paths: &BTreeSet<TreePath>, owes: &[Obligation]| Part {
        kind: Kind::Areas,
        areas: areas.clone(),
        paths: paths.clone(),
        owes: owes.to_vec(),
        why: Vec::new(),
    };
    let mut parts = Vec::new();
    for (paths, owes) in &groups {
        if owes.is_empty() {
            parts.push(part(paths, &[]));
        }
        parts.extend(owes.chunks(OWED).map(|owes| part(paths, owes)));
    }
    parts
}

/// The specialist nearest to each carried item, as the earlier rounds of the cycle
/// had it.
#[must_use]
pub fn known(place: &Place, earlier: &[Inventory]) -> BTreeMap<ItemId, Party> {
    let own = earlier.iter().filter(|it| it.place.same_unit(place));
    let special = |id: &Party| {
        let mut roles = ROLES.iter();
        roles.any(|role| role.id == id.as_str() && role.specialty.is_some())
    };
    own.flat_map(|it| &it.coverage)
        .filter(|it| special(&it.reviewer))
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
    /// `written`. `nearest` has a specialist for each carried item.
    ///
    /// # Errors
    /// A carried item without one.
    pub fn first(
        (place, snapshot): (&Place, &Snapshot),
        (map, written): (&Map, Digest),
        panel: &Panel,
        nearest: &BTreeMap<ItemId, Party>,
    ) -> Result<Self, String> {
        if let Some(item) = map.carried.iter().find(|it| !nearest.contains_key(it)) {
            return Err(format!("no specialist is named for {item}"));
        }
        let lines = snapshot.paths();
        let [demands, sides] = [Specialty::Requirements, Specialty::Data].map(specialist);
        let (demands, sides) = (demands?, sides?);
        let at = |one: &Obligation, own: &BTreeSet<TreePath>| {
            paths_of(map, one).iter().any(|it| own.contains(*it))
        };
        let mut wave = Vec::new();
        for one in panel.finders(Level::Epic) {
            let reviewer = party(&one.role)?;
            let attempts = [
                ATTEMPTS,
                panel.substitute(&reviewer).map_or(0, |_| ATTEMPTS),
            ];
            let generic = one.role.specialty.is_none();
            let mut give = |own: &str, part: Part| {
                wave.push(Assigned {
                    reviewer: reviewer.clone(),
                    assignment: name(place.round, own)?,
                    part,
                    attempts,
                });
                Ok::<_, String>(())
            };
            let mut areas = Vec::new();
            // What lies between two areas is in both. One conversation of a reviewer
            // has it, with all its paths, and so it has one allowance of attempts.
            let mut taken = BTreeSet::new();
            for area in &map.areas {
                let requirements = area.obligations.iter().cloned();
                let mut owes: Vec<_> = requirements.map(Obligation::Requirement).collect();
                let interfaces = area.interfaces.iter().cloned();
                owes.extend(interfaces.map(Obligation::Interface));
                owes.extend(area.carried.iter().cloned().map(Obligation::Carried));
                owes.retain(|one| {
                    generic
                        || reviewer
                            == *match one {
                                Obligation::Requirement(_) => &demands,
                                Obligation::Interface(_) => &sides,
                                Obligation::Carried(id) => &nearest[id],
                            }
                });
                owes.retain(|one| taken.insert(one.clone()));
                let paths = area.paths.iter();
                let paths: Vec<_> = paths
                    .map(|it| (it, lines.get(it).copied().unwrap_or_default()))
                    .collect();
                areas.push((area.name.clone(), paths, owes));
            }
            if generic {
                let whole = Part {
                    kind: Kind::Whole,
                    ..Part::default()
                };
                give("whole", whole)?;
            } else {
                let owes = areas.iter().flat_map(|(_, _, owes)| owes.iter().cloned());
                let owes: Vec<_> = owes.collect();
                let paths = areas.iter().flat_map(|(_, paths, _)| paths.iter().copied());
                let names = areas.iter().map(|(name, _, _)| name.clone()).collect();
                let mut all = split(&names, paths.collect(), &owes, &at);
                if all.len() == 1 {
                    give("areas", all.remove(0))?;
                    continue;
                }
            }
            for (number, (area, paths, owes)) in (1..).zip(areas) {
                let parts = split(&BTreeSet::from([area]), paths, &owes, &at);
                let is_one = parts.len() == 1;
                for (part, it) in (1..).zip(parts) {
                    let own = format!("area-{number}");
                    let own = if is_one {
                        own
                    } else {
                        format!("{own}-part-{part}")
                    };
                    give(&own, it)?;
                }
            }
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

    /// Who has an assignment, each once.
    fn reviewers(&self) -> BTreeSet<&Party> {
        self.all().map(|it| &it.reviewer).collect()
    }

    /// The next wave: what `answers` left out, as far as attempts are left for it.
    ///
    /// # Errors
    /// A name that can't be given (there is none).
    pub fn next(&self, answers: &[Answered<'_>]) -> Result<Vec<Assigned>, String> {
        let mut wave = Vec::new();
        for reviewer in self.reviewers() {
            let own = || self.all().filter(|it| it.reviewer == *reviewer);
            let mut number = own().filter(|it| it.part.kind == Kind::Gap).count();
            let mut by: BTreeMap<[u32; 2], Vec<(&Obligation, String)>> = BTreeMap::new();
            for (what, why, attempts) in self.left(reviewer, answers) {
                if attempts != [0, 0] {
                    by.entry(attempts).or_default().push((what, why));
                }
            }
            for (attempts, owes) in by {
                for owes in owes.chunks(OWED) {
                    number += 1;
                    let from =
                        own().filter(|it| owes.iter().any(|one| it.part.owes.contains(one.0)));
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
        }
        Ok(wave)
    }

    /// What stays unexamined for good, with where it was last looked for.
    #[must_use]
    pub fn gaps(&self, answers: &[Answered<'_>]) -> Vec<Gap> {
        let mut gaps = Vec::new();
        for reviewer in self.reviewers() {
            for (what, why, _) in self.left(reviewer, answers) {
                let mut own = self.waves.iter().rev().flatten();
                let last = own.find(|it| it.reviewer == *reviewer && it.part.owes.contains(what));
                gaps.extend(last.map(|it| Gap {
                    reviewer: reviewer.clone(),
                    assignment: it.assignment.clone(),
                    what: Some(what.clone()),
                    why,
                }));
            }
        }
        gaps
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
                    let mut all = snapshot.gathered.carried.iter();
                    let facts = all.find(|it| it.id == *id).map(|it| it.what.facts());
                    let facts = facts.unwrap_or_default().join("\n   ");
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

/// The file `epic/earlier.md` for the round `place`: the claims of the review's
/// `rounds` before it.
///
/// # Errors
/// One whose claims aren't sorted.
pub fn earlier(place: &Place, rounds: &[Inventory]) -> Result<String, String> {
    let (mut closed, mut repaired) = (String::new(), String::new());
    // One that this cycle raised again already.
    let here = rounds.iter().filter(|it| it.place.same_unit(place));
    let again: Vec<&ClaimRef> = here.flat_map(|it| &it.known).map(|it| &it.claim).collect();
    for round in rounds {
        let routed = round.routed()?;
        let is_kept = |id| routed.kept.iter().any(|it| it.claims.contains(id));
        for claim in &round.claims {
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
    Ok(text)
}

impl Record for Assignments {
    const KIND: &'static str = "review-assignments";
    const VERSION: u32 = 1;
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
    use crate::review_engine::{
        claims::{Claim, Group, Known, Outcome, Sorting},
        decision::Decision,
        subject::{ClaimId, FindingRef, Unit},
    };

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

    /// What is due together stays below both limits, and nothing is lost.
    #[test]
    fn a_part_is_never_too_much() {
        let areas = BTreeSet::new();
        let paths: Vec<TreePath> = (0..5)
            .map(|it| TreePath::new(&format!("a~app@main/{it}")).expect("path"))
            .collect();
        let owes: Vec<Obligation> = (0..150)
            .map(|it| Obligation::Interface(format!("i{it}")))
            .collect();
        let at = |one: &Obligation, own: &BTreeSet<TreePath>| {
            own.contains(&paths[4]) && *one == Obligation::Interface("i7".to_owned())
        };
        let sizes = [4_000, 6_000, 1, 20_000, 5];
        let parts = split(&areas, paths.iter().zip(sizes).collect(), &owes, &at);
        // 10,000 lines, one, 20,000 in a single file, and the last.
        let mut held: Vec<usize> = parts.iter().map(|it| it.paths.len()).collect();
        held.dedup();
        assert_eq!(held, [2, 1]);
        assert_eq!(parts.len(), 3 + 1 + 1 + 1);
        assert!(parts.iter().all(|it| it.owes.len() <= OWED));
        assert_eq!(parts.iter().map(|it| it.owes.len()).sum::<usize>(), 150);
        assert_eq!(parts[5].owes, [Obligation::Interface("i7".to_owned())]);
        // Without a path there is still one conversation.
        assert_eq!(split(&areas, Vec::new(), &[], &at).len(), 1);
    }

    /// A defect that an earlier cycle kept may be back in the new trees. What was
    /// raised on the same trees, or is closed, isn't to be raised again.
    #[test]
    fn a_kept_claim_of_an_earlier_cycle_may_be_raised_again() {
        let place = |cycle, round| Place {
            subject: "a/app#1".to_owned(),
            unit: Unit::Epic { cycle },
            round,
        };
        let of = |cycle, title: &str, outcome| {
            let claim = ClaimId::new("B001").expect("claim");
            Inventory {
                place: place(cycle, 1),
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
                    carried: BTreeSet::new(),
                    kept: false,
                }],
                known: Vec::new(),
                sorting: Sorting::Ended {
                    calls: Vec::new(),
                    groups: vec![Group {
                        claims: vec![claim],
                        outcome,
                    }],
                    maybe_same: Vec::new(),
                    same: Vec::new(),
                },
            }
        };
        let discarded = || Outcome::Decided {
            decision: Decision::DiscardMinor,
            fact: "it heals".to_owned(),
        };
        let rounds = [
            of(1, "kept before", Outcome::Unfiltered),
            of(1, "closed before", discarded()),
            of(2, "kept here", Outcome::Unfiltered),
        ];
        let text = earlier(&place(2, 2), &rounds).expect("text");
        let (closed, repaired) = text.split_once("# Kept in an earlier").expect("both");
        assert!(closed.contains("closed before") && closed.contains("kept here"));
        assert!(repaired.contains("kept before"));
        assert!(!closed.contains("kept before") && !repaired.contains("closed"));

        // Raised again in this cycle, it is on these trees too.
        let mut rounds = rounds;
        let known = Known {
            kept: false,
            from: FindingRef {
                place: place(2, 1),
                finder: Party::new("epic-generic").expect("party"),
                assignment: Assignment::new("whole").expect("assignment"),
                number: 1,
                record: Digest::of("it"),
            },
            claim: ClaimRef {
                place: place(1, 1),
                claim: ClaimId::new("B001").expect("claim"),
            },
        };
        rounds[2].known.push(known);
        let text = earlier(&place(2, 2), &rounds[..]).expect("text");
        assert!(!text.contains("# Kept in an earlier"), "{text}");
    }
}
