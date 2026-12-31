//! The map of a [`Snapshot`]: what answers each requirement, who produces and
//! consumes each interface, and which area each path, interface and carried
//! item is in.
//!
//! The driver judges what a program can't tell, in a [`Judged`]. The program
//! adds the rest and checks the [`Map`] against the snapshot's inventories, by
//! name: "none found" is an answer, and leaving one out is refused.

use super::{Snapshot, TreePath};
use crate::review_engine::{
    record::Record,
    subject::{Assignment, Digest, ItemId, Place, distinct, filled},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The most areas that a review is divided into at first (contract 17 of
/// #10465).
pub const AREAS: usize = 6;

/// Changed lines that make one area: less is never divided by the program.
const SMALL: usize = 1_000;

/// How many names a refusal gives.
const NAMED: usize = 10;

/// What somebody looked for.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Answer<T> {
    /// Nobody has answered yet. No map holds one.
    #[default]
    Open,
    Found(Vec<T>),
    /// There is none, for this reason.
    None(String),
}

impl<T> Answer<T> {
    /// What was found.
    #[must_use]
    pub fn all(&self) -> &[T] {
        match self {
            Self::Found(all) => all,
            Self::Open | Self::None(_) => &[],
        }
    }

    fn check(&self, what: &str) -> Result<(), String> {
        match self {
            Self::Open => Err(format!("{what} is not answered")),
            Self::Found(all) if all.is_empty() => Err(format!(
                "{what} is an empty list: write `none` with the reason"
            )),
            Self::Found(_) => Ok(()),
            Self::None(why) => filled(what, "reason for none", why),
        }
    }
}

/// Who says that one thing belongs to another.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum By {
    /// It follows from what was read.
    Program,
    Judgment,
}

/// What sort of thing an interface is.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Command,
    FileFormat,
    Schema,
    Api,
    Message,
    StoredState,
}

/// An interface that the epic changed.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Interface {
    pub name: String,
    pub kind: Kind,
    pub producers: Answer<TreePath>,
    pub consumers: Answer<TreePath>,
    /// The ids of the PRs' own words that it is told by.
    #[serde(default)]
    pub said: Vec<String>,
}

impl Interface {
    /// Every path that produces or consumes it.
    pub fn paths(&self) -> impl Iterator<Item = &TreePath> {
        self.producers.all().iter().chain(self.consumers.all())
    }

    /// Whether one of `changed` produces or consumes it.
    #[must_use]
    pub fn is_touched(&self, changed: &BTreeMap<&TreePath, usize>) -> bool {
        self.paths().any(|path| changed.contains_key(path))
    }
}

/// What answers one criterion.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Match {
    /// The children that answer it, by their names in the snapshot.
    pub children: Answer<String>,
    pub paths: Answer<TreePath>,
    pub tests: Answer<TreePath>,
}

/// An area as the driver draws it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Drawn {
    /// The name that the assignments go by.
    pub name: Assignment,
    pub title: String,
    /// Trees, folders and files: `<tree>` or `<tree>/<path>`. A changed path is
    /// in the area that names the longest beginning of it.
    pub within: Vec<String>,
}

impl Drawn {
    fn holds(&self, path: &TreePath) -> Option<usize> {
        longest(&self.within, path)
    }
}

/// The length of the longest beginning of `path` in `within`.
fn longest(within: &[String], path: &TreePath) -> Option<usize> {
    let starts = within.iter().map(|start| start.trim_end_matches('/'));
    let begins = |start: &&str| {
        path.as_str()
            .strip_prefix(start)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    starts.filter(begins).map(str::len).max()
}

/// Which of `areas` holds `path`. Of two that name the same, it is the last: a
/// part is drawn after the whole.
fn home(areas: &[Area], path: &TreePath) -> Option<usize> {
    let held = areas.iter().enumerate();
    held.filter_map(|(at, area)| Some((longest(&area.within, path)?, at)))
        .max()
        .map(|(_, at)| at)
}

/// What the driver judges, and nothing that a program can tell.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Judged {
    /// The id of the snapshot that it judges.
    pub snapshot: Digest,
    /// By the criterion's id.
    pub criteria: BTreeMap<String, Match>,
    pub interfaces: Answer<Interface>,
    /// The ids of a PR's own words on an interface that are none, and why.
    pub no_interface: BTreeMap<String, String>,
    pub areas: Vec<Drawn>,
}

impl Judged {
    /// The questions that `snapshot`, whose id is `id`, leaves to judgment, with
    /// a proposal for the areas and what is known already.
    #[must_use]
    pub fn open(snapshot: &Snapshot, id: &Digest) -> Self {
        let gathered = &snapshot.gathered;
        let criteria = snapshot.criteria.iter().map(|criterion| {
            let own = gathered
                .children
                .iter()
                .any(|it| it.name == criterion.source);
            let children = if own {
                Answer::Found(vec![criterion.source.clone()])
            } else {
                Answer::Open
            };
            let open = Match {
                children,
                ..Match::default()
            };
            (criterion.id.clone(), open)
        });
        Self {
            snapshot: id.clone(),
            criteria: criteria.collect(),
            interfaces: match snapshot.touches.as_slice() {
                [] => Answer::Open,
                known => Answer::Found(known.to_vec()),
            },
            no_interface: BTreeMap::new(),
            areas: proposed(snapshot),
        }
    }
}

/// Areas by the largest folders that changed. A small epic has one.
fn proposed(snapshot: &Snapshot) -> Vec<Drawn> {
    let paths = snapshot.paths();
    let total: usize = paths.values().sum();
    let trees: BTreeSet<&str> = paths.keys().map(|path| path.tree()).collect();
    let mut trees: BTreeSet<String> = trees.into_iter().map(str::to_owned).collect();
    if trees.is_empty() {
        trees.extend(snapshot.revisions.iter().map(super::Pinned::tree));
    }
    let whole = Drawn {
        name: name(1),
        title: "The whole of the change".to_owned(),
        within: trees.into_iter().collect(),
    };
    // Each group is told by the start of its paths.
    let mut groups = vec![(whole, paths.into_iter().collect::<Vec<_>>())];
    let size = |group: &[(&TreePath, usize)]| group.iter().map(|(_, lines)| lines).sum::<usize>();
    while groups.len() < AREAS {
        // The largest one that has more than one part.
        let parts = groups.iter().enumerate().filter_map(|(at, (_, group))| {
            let lines = size(group);
            let part = largest_part(group)?;
            (lines > SMALL && lines * AREAS > total).then_some((lines, at, part))
        });
        let Some((_, at, part)) = parts.max_by_key(|(lines, at, _)| (*lines, usize::MAX - at))
        else {
            break;
        };
        let drawn = Drawn {
            name: name(groups.len() + 1),
            title: part.clone(),
            within: vec![part],
        };
        let all = std::mem::take(&mut groups[at].1);
        let (own, rest) = all
            .into_iter()
            .partition(|(path, _)| drawn.holds(path).is_some());
        groups[at].1 = rest;
        groups.push((drawn, own));
    }
    if groups.len() > 1 {
        "What is in no other area".clone_into(&mut groups[0].0.title);
    }
    groups.into_iter().map(|(drawn, _)| drawn).collect()
}

fn name(number: usize) -> Assignment {
    Assignment::new(&format!("area-{number}")).unwrap_or_else(|why| unreachable!("{why}"))
}

/// The folder or tree with the most changed lines that holds some of `group`
/// and not all: the first place where its paths part.
fn largest_part(group: &[(&TreePath, usize)]) -> Option<String> {
    let deepest = group
        .iter()
        .map(|(path, _)| path.as_str().split('/').count());
    for depth in 1..=deepest.max()? {
        let mut parts: BTreeMap<String, usize> = BTreeMap::new();
        for (path, lines) in group {
            let start: Vec<&str> = path.as_str().split('/').take(depth).collect();
            *parts.entry(start.join("/")).or_default() += lines;
        }
        if parts.len() > 1 {
            let largest = parts.into_iter().rev().max_by_key(|(_, lines)| *lines);
            return largest.map(|(part, _)| part);
        }
    }
    None
}

/// One criterion with what answers it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Requirement {
    pub id: String,
    pub by: By,
    pub answer: Match,
}

/// A child with its PRs.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChildRow {
    pub name: String,
    pub by: By,
    pub changes: Vec<String>,
}

/// A PR whose landed commits are not known to be exactly its change.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Unsure {
    pub pr: String,
    /// `partly: <why>` or `unknown: <why>`.
    pub why: String,
}

/// An area of the review.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Area {
    pub name: Assignment,
    pub title: String,
    pub by: By,
    /// The trees, folders and files that it was drawn with.
    pub within: Vec<String>,
    /// Its changed paths.
    pub paths: Vec<TreePath>,
    /// Those of its paths, and one between two areas in both.
    pub interfaces: Vec<String>,
    pub carried: Vec<ItemId>,
}

/// The checked map of one snapshot.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Map {
    pub place: Place,
    /// The id of its snapshot.
    pub snapshot: Digest,
    pub requirements: Vec<Requirement>,
    pub children: Vec<ChildRow>,
    pub interfaces: Answer<Interface>,
    pub no_interface: BTreeMap<String, String>,
    pub carried: Vec<ItemId>,
    pub unsure: Vec<Unsure>,
    pub areas: Vec<Area>,
}

impl Map {
    /// The map of `snapshot`, whose id is `id`, as `judged` has it.
    ///
    /// # Errors
    /// What [`Self::check`] refuses, and a changed path that no area holds.
    pub fn of(snapshot: &Snapshot, id: &Digest, judged: Judged) -> Result<Self, String> {
        if judged.snapshot != *id {
            return Err(format!(
                "it judges the snapshot {}, and this one is {id}",
                judged.snapshot
            ));
        }
        let areas = areas(snapshot, &judged)?;
        let requirement = |(id, answer)| Requirement {
            id,
            by: By::Judgment,
            answer,
        };
        let map = Self {
            place: snapshot.place.clone(),
            snapshot: judged.snapshot,
            requirements: judged.criteria.into_iter().map(requirement).collect(),
            children: children(snapshot),
            interfaces: judged.interfaces,
            no_interface: judged.no_interface,
            carried: carried(snapshot),
            unsure: unsure(snapshot),
            areas,
        };
        map.check(snapshot, id)?;
        Ok(map)
    }

    /// Refuse a map that is not the whole one of `snapshot`, whose id is `id`.
    ///
    /// # Errors
    /// Names what is left out, unknown, there twice or not answered.
    pub fn check(&self, snapshot: &Snapshot, id: &Digest) -> Result<(), String> {
        if (&self.snapshot, &self.place) != (id, &snapshot.place) {
            return Err(format!("it is the map of the snapshot {}", self.snapshot));
        }
        self.check_form()?;
        let gathered = &snapshot.gathered;
        same(
            "criterion",
            snapshot.criteria.iter().map(|it| it.id.as_str()),
            self.requirements.iter().map(|it| it.id.as_str()),
        )?;
        let known: BTreeSet<&str> = snapshot.children().map(|it| it.name.as_str()).collect();
        for one in &self.requirements {
            let children = one.answer.children.all();
            if let Some(child) = children.iter().find(|it| !known.contains(it.as_str())) {
                return Err(format!("{}: `{child}` is no child", one.id));
            }
        }
        if self.children != children(snapshot) {
            return Err("its children and their PRs are not the snapshot's".to_owned());
        }
        if self.unsure != unsure(snapshot) {
            return Err("what it says of uncertain landings is not the snapshot's".to_owned());
        }
        same(
            "carried item",
            gathered.carried.iter().map(|it| it.id.as_str()),
            self.carried.iter().map(ItemId::as_str),
        )?;
        let paths = snapshot.paths();
        same(
            "changed path",
            paths.keys().map(|it| it.as_str()),
            self.areas
                .iter()
                .flat_map(|it| &it.paths)
                .map(TreePath::as_str),
        )?;
        same(
            "carried item of an area",
            gathered.carried.iter().map(|it| it.id.as_str()),
            self.areas
                .iter()
                .flat_map(|it| &it.carried)
                .map(ItemId::as_str),
        )?;
        self.check_interfaces(snapshot)?;
        // Each answer is within the trees that are read.
        let trees: BTreeSet<String> = snapshot.revisions.iter().map(super::Pinned::tree).collect();
        if let Some(path) = self.answers().find(|path| !trees.contains(path.tree())) {
            return Err(format!("{path} is in no tree of the snapshot"));
        }
        Ok(())
    }

    fn check_interfaces(&self, snapshot: &Snapshot) -> Result<(), String> {
        let interfaces = self.interfaces.all();
        let names: BTreeSet<&str> = interfaces.iter().map(|it| it.name.as_str()).collect();
        let kept = snapshot.touches.iter().map(|it| it.name.as_str());
        let lost: Vec<&str> = kept.filter(|name| !names.contains(name)).collect();
        if !lost.is_empty() {
            return Err(format!(
                "it leaves out {}",
                some("touched interface", &lost)
            ));
        }
        let changes = snapshot.gathered.changes.iter();
        let said: BTreeSet<&str> = changes
            .flat_map(|it| &it.said)
            .map(|it| it.id.as_str())
            .collect();
        let told: BTreeSet<&str> = interfaces
            .iter()
            .flat_map(|it| &it.said)
            .chain(self.no_interface.keys())
            .map(String::as_str)
            .collect();
        same(
            "interface that a PR names",
            said.into_iter(),
            told.into_iter(),
        )?;
        for (at, area) in self.areas.iter().enumerate() {
            let listed: BTreeSet<&str> = area.interfaces.iter().map(String::as_str).collect();
            if let Some(name) = listed.iter().find(|name| !names.contains(*name)) {
                return Err(format!("area {}: `{name}` is no interface", area.name));
            }
            let own: BTreeSet<&TreePath> = area.paths.iter().collect();
            for one in interfaces {
                let is_here =
                    |path: &TreePath| own.contains(path) || home(&self.areas, path) == Some(at);
                if one.paths().any(is_here) && !listed.contains(one.name.as_str()) {
                    return Err(format!("area {} leaves out {}", area.name, one.name));
                }
            }
        }
        let placed: BTreeSet<&str> = self
            .areas
            .iter()
            .flat_map(|it| &it.interfaces)
            .map(String::as_str)
            .collect();
        let homeless: Vec<&str> = names.difference(&placed).copied().collect();
        if homeless.is_empty() {
            Ok(())
        } else {
            Err(format!("no area has {}", some("interface", &homeless)))
        }
    }

    /// Every path that an answer names.
    pub fn answers(&self) -> impl Iterator<Item = &TreePath> {
        let interfaces = self.interfaces.all().iter().flat_map(Interface::paths);
        let requirements = self.requirements.iter();
        interfaces.chain(requirements.flat_map(|it| paths_of(&it.answer)))
    }

    /// Refuse an answer that names nothing of the epic's: neither a file that
    /// `is_there` in a frozen tree nor one that a change of `snapshot` took away.
    ///
    /// # Errors
    /// Names those paths.
    pub fn check_paths(
        &self,
        snapshot: &Snapshot,
        is_there: impl Fn(&TreePath) -> bool,
    ) -> Result<(), String> {
        let changed = snapshot.paths();
        let lost: BTreeSet<&str> = self
            .answers()
            .filter(|path| !changed.contains_key(path) && !is_there(path))
            .map(TreePath::as_str)
            .collect();
        if lost.is_empty() {
            return Ok(());
        }
        let lost: Vec<&str> = lost.into_iter().collect();
        Err(format!(
            "the frozen trees don't have {}",
            some("path", &lost)
        ))
    }

    /// What its own parts can be refused for.
    fn check_form(&self) -> Result<(), String> {
        let open: Vec<&str> = self
            .requirements
            .iter()
            .filter(|it| {
                let answer = &it.answer;
                answer.children == Answer::Open
                    || [&answer.paths, &answer.tests].contains(&&Answer::Open)
            })
            .map(|it| it.id.as_str())
            .collect();
        if !open.is_empty() {
            return Err(format!("not answered: {}", some("criterion", &open)));
        }
        for one in &self.requirements {
            one.answer
                .children
                .check(&format!("{}: children", one.id))?;
            one.answer.paths.check(&format!("{}: paths", one.id))?;
            one.answer.tests.check(&format!("{}: tests", one.id))?;
        }
        self.interfaces.check("the list of changed interfaces")?;
        distinct(
            "an interface",
            self.interfaces.all().iter().map(|it| &it.name),
        )?;
        for one in self.interfaces.all() {
            filled("an interface", "name", &one.name)?;
            one.producers.check(&format!("{}: producers", one.name))?;
            one.consumers.check(&format!("{}: consumers", one.name))?;
        }
        for (id, why) in &self.no_interface {
            filled(id, "reason", why)?;
        }
        if self.areas.is_empty() || self.areas.len() > AREAS {
            return Err(format!(
                "it has {} areas, and a review has 1 to {AREAS}",
                self.areas.len()
            ));
        }
        distinct("an area", self.areas.iter().map(|it| &it.name))?;
        self.areas
            .iter()
            .try_for_each(|it| filled(it.name.as_str(), "title", &it.title))
    }
}

impl Record for Map {
    const KIND: &'static str = "epic-map";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        self.check_form()
    }
}

fn paths_of(answer: &Match) -> impl Iterator<Item = &TreePath> {
    answer.paths.all().iter().chain(answer.tests.all())
}

fn children(snapshot: &Snapshot) -> Vec<ChildRow> {
    let gathered = &snapshot.gathered;
    let of = |name: &str| {
        let changes = gathered.changes.iter().filter(|it| it.child == name);
        changes.map(|it| it.pr.clone()).collect()
    };
    gathered
        .children
        .iter()
        .map(|child| ChildRow {
            name: child.name.clone(),
            by: By::Program,
            changes: of(&child.name),
        })
        .collect()
}

fn carried(snapshot: &Snapshot) -> Vec<ItemId> {
    let items = snapshot.gathered.carried.iter();
    items.map(|it| it.id.clone()).collect()
}

fn unsure(snapshot: &Snapshot) -> Vec<Unsure> {
    let changes = snapshot.gathered.changes.iter();
    changes
        .filter(|change| !change.is_sure())
        .map(|change| Unsure {
            pr: change.pr.clone(),
            why: change.sure.clone(),
        })
        .collect()
}

/// The areas that `judged` draws, with what belongs to each.
fn areas(snapshot: &Snapshot, judged: &Judged) -> Result<Vec<Area>, String> {
    let mut areas: Vec<Area> = judged
        .areas
        .iter()
        .map(|drawn| Area {
            name: drawn.name.clone(),
            title: drawn.title.clone(),
            by: By::Judgment,
            within: drawn.within.clone(),
            paths: Vec::new(),
            interfaces: Vec::new(),
            carried: Vec::new(),
        })
        .collect();
    if areas.is_empty() {
        return Err("it draws no area".to_owned());
    }
    let mut outside: Vec<&str> = Vec::new();
    let mut at_home: BTreeMap<&TreePath, usize> = BTreeMap::new();
    for path in snapshot.paths().into_keys() {
        match home(&areas, path) {
            Some(at) => {
                areas[at].paths.push(path.clone());
                at_home.insert(path, at);
            }
            None => outside.push(path.as_str()),
        }
    }
    if !outside.is_empty() {
        return Err(format!("no area holds {}", some("changed path", &outside)));
    }
    for one in judged.interfaces.all() {
        // A side that nobody changed counts too.
        let sides = one.paths().filter_map(|path| home(&areas, path));
        let mut own: BTreeSet<usize> = sides.collect();
        if own.is_empty() {
            own.insert(0);
        }
        for at in own {
            areas[at].interfaces.push(one.name.clone());
        }
    }
    for item in &snapshot.gathered.carried {
        // Where its step changed the most.
        let mut lines = vec![0; areas.len()];
        for change in &snapshot.gathered.changes {
            if Some(&change.step) == item.step.as_ref() {
                for touched in &change.paths {
                    if let Some(at) = at_home.get(&touched.path) {
                        lines[*at] += touched.lines.max(1);
                    }
                }
            }
        }
        let most = (0..lines.len()).rev().max_by_key(|at| lines[*at]);
        areas[most.unwrap_or_default()]
            .carried
            .push(item.id.clone());
    }
    Ok(areas)
}

/// Refuse `there` unless it has each of `wanted` once and nothing else.
fn same<'a>(
    what: &str,
    wanted: impl Iterator<Item = &'a str>,
    there: impl Iterator<Item = &'a str>,
) -> Result<(), String> {
    let wanted: BTreeSet<&str> = wanted.collect();
    let mut seen = BTreeSet::new();
    let mut twice = BTreeSet::new();
    for one in there {
        if !seen.insert(one) {
            twice.insert(one);
        }
    }
    let left_out: Vec<&str> = wanted.difference(&seen).copied().collect();
    let unknown: Vec<&str> = seen.difference(&wanted).copied().collect();
    let twice: Vec<&str> = twice.into_iter().collect();
    let faults: Vec<String> = [
        ("it leaves out", left_out),
        ("the snapshot doesn't have", unknown),
        ("it has twice", twice),
    ]
    .into_iter()
    .filter(|(_, names)| !names.is_empty())
    .map(|(how, names)| format!("{how} {}", some(what, &names)))
    .collect();
    if faults.is_empty() {
        Ok(())
    } else {
        Err(faults.join("; "))
    }
}

/// `names`, each a `what`, by their number and the first few.
fn some(what: &str, names: &[&str]) -> String {
    let first = names.iter().take(NAMED).copied().collect::<Vec<_>>();
    let more = if names.len() > NAMED { ", …" } else { "" };
    format!("{} {what}(s): {}{more}", names.len(), first.join(", "))
}
