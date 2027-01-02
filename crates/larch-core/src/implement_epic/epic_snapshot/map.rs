//! The map of a [`Snapshot`].
//!
//! It says what each line of its sources demands and what shows that it is met,
//! who produces and consumes each interface, and which area each obligation,
//! path, interface and carried item is in.
//!
//! The driver judges what a program can't tell, in a [`Judged`]. Its [`Ledger`]
//! has the obligations, and is checked as that of `/audit-epic` is. The program
//! adds the rest and checks the [`Map`] against the snapshot's inventories, by
//! name: "none found" is an answer, and leaving one out is refused.

use super::{Carried, Criterion, Demand, Handed, Role, Snapshot, TreePath, unmarked};
pub use crate::review_engine::ledger::Answer;
use crate::review_engine::{
    ledger::{
        self, At, Covered, Entry, Excluded, Inventory, Kind as Why, Ledger, Status, is_requirement,
    },
    record::Record,
    subject::{Assignment, Digest, ItemId, Obligation, Place, distinct, filled},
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
    /// What the lines of the snapshot's sources demand, and what shows that it
    /// is met. A piece of evidence is `<tree>/<path>`, with `:<line>` or
    /// `:<line>-<line>` and `: <what it shows>` after it as needed.
    pub ledger: Ledger,
    /// By the obligation's id, the children that answer it besides those that
    /// the program finds.
    #[serde(default)]
    pub children: BTreeMap<String, Answer<String>>,
    /// By the carried item's id, the obligations that it is about besides those
    /// that the program finds.
    #[serde(default)]
    pub about: BTreeMap<String, Answer<String>>,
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
        Self {
            ledger: opened(snapshot, id),
            children: BTreeMap::new(),
            about: BTreeMap::new(),
            interfaces: match snapshot.touches.as_slice() {
                [] => Answer::Open,
                known => Answer::Found(known.to_vec()),
            },
            no_interface: BTreeMap::new(),
            areas: proposed(snapshot),
        }
    }
}

/// The sources that a map has to account for, each its name, title and text, and each
/// comment of one as `<source>:comment:<n>`. What an earlier cycle read was accounted for
/// there.
fn sources(snapshot: &Snapshot) -> impl Iterator<Item = (String, &str, &str)> {
    let sources = snapshot.gathered.sources.iter();
    let sources = sources.filter(|it| it.role != Role::Earlier && !it.is_settled);
    sources.flat_map(|it| {
        let comments = (1..).zip(&it.comments).map(|(number, one)| {
            let name = format!("{}:comment:{number}", it.reference);
            (name, "", one.body.as_str())
        });
        let text = (it.reference.clone(), it.title.as_str(), it.body.as_str());
        std::iter::once(text).chain(comments)
    })
}

/// All that the ledger of `snapshot`, whose id is `id`, has to account for.
#[must_use]
pub fn inventory<'a>(snapshot: &'a Snapshot, id: &str) -> Inventory<'a> {
    let read_at = snapshot.revisions.iter().map(|it| At {
        project: it.project.clone(),
        revision: it.head.to_string(),
    });
    let mut inventory = Inventory::new(id, read_at, sources(snapshot));
    for criterion in &snapshot.criteria {
        criterion.demand(&mut inventory);
    }
    inventory
}

/// The ledger as far as a program can tell it: an obligation for each listed
/// criterion, which is refused until somebody says how it stands, and the lines that only give a text its
/// form. The other lines are left out.
fn opened(snapshot: &Snapshot, id: &Digest) -> Ledger {
    let inventory = inventory(snapshot, id.as_str());
    let mut obligations: Vec<Entry> = Vec::new();
    let mut coverage: Vec<Covered> = Vec::new();
    let listed: Vec<&Criterion> = snapshot
        .criteria
        .iter()
        .filter(|it| !it.is_whole())
        .collect();
    let mut names: BTreeMap<&str, String> = BTreeMap::new();
    for item in inventory.items() {
        let mut record = Covered {
            items: item.id.clone(),
            obligations: Vec::new(),
            excluded: None,
        };
        if let Some(criterion) = listed.iter().find(|it| it.has(&item.id)) {
            let name = names.entry(&criterion.id).or_insert_with(|| {
                let name = entry_name(&criterion.id, &obligations);
                obligations.push(Entry {
                    id: name.clone(),
                    requirement: demanded(criterion, &inventory),
                    status: Status::Blocked,
                    read_at: Answer::Open,
                    code_evidence: Answer::Open,
                    test_evidence: Answer::Open,
                    reason: String::new(),
                });
                name
            });
            record.obligations.push(name.clone());
        } else if item.is_layout {
            record.excluded = Some(Excluded {
                kind: Why::Formatting,
                reason: "it only gives the text its form".to_owned(),
            });
        } else {
            continue;
        }
        coverage.push(record);
    }
    Ledger {
        version: ledger::VERSION,
        snapshot_sha256: id.to_string(),
        coverage,
        obligations,
    }
}

/// All that `criterion` says, in one line without its list's mark. Without room
/// for all of it, it is left open.
fn demanded(criterion: &Criterion, inventory: &Inventory<'_>) -> String {
    let own = inventory.items().iter().filter(|it| criterion.has(&it.id));
    let lines: Vec<&str> = own.map(|it| it.text.trim()).collect();
    let text = lines.join(" ");
    let text = unmarked(&text).unwrap_or(&text).trim();
    if is_requirement(text) {
        text.to_owned()
    } else {
        String::new()
    }
}

/// The name of the obligation of `criterion`: its own, as far as a name can hold
/// it. It is the same in every cycle.
fn entry_name(criterion: &str, taken: &[Entry]) -> String {
    let kept = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    let name = criterion.replace(|c| !kept(c), "-");
    let name = &name[name.len().saturating_sub(100)..];
    let is_free = |name: &str| !taken.iter().any(|it| it.id == name);
    let numbered = (2..).map(|number| format!("{name}.{number}"));
    let mut names = std::iter::once(name.to_owned()).chain(numbered);
    names.find(|it| is_free(it)).unwrap_or_default()
}

/// The path that a piece of evidence names.
///
/// # Errors
/// It names none.
fn path_in(evidence: &str) -> Result<TreePath, String> {
    let path = evidence.split_once(": ").map_or(evidence, |(path, _)| path);
    let is_lines = |text: &str| {
        !text.is_empty()
            && text
                .bytes()
                .all(|byte| byte.is_ascii_digit() || byte == b'-')
    };
    let path = match path.rsplit_once(':') {
        Some((path, lines)) if is_lines(lines) => path,
        _ => path,
    };
    TreePath::new(path)
}

/// The paths of `entry`'s evidence.
fn evidence(entry: &Entry) -> Result<BTreeSet<TreePath>, String> {
    let all = entry
        .code_evidence
        .all()
        .iter()
        .chain(entry.test_evidence.all());
    all.map(|one| path_in(one).map_err(|why| format!("{}: {why}", entry.id)))
        .collect()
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

/// A carried item that an obligation has to do with.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Linked {
    pub item: ItemId,
    /// The program's when the item names the obligation, or comes from the review
    /// of one of its `children`. Judgment when somebody named the child or the
    /// obligation.
    pub by: By,
}

/// What an obligation of the ledger has to do with the rest of the map.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Requirement {
    /// Its id in the ledger.
    pub id: String,
    /// Always judgment: its lines, its evidence and all that goes by these are
    /// what somebody wrote into the ledger.
    pub by: By,
    /// The items of the sources that it comes from.
    pub sources: Vec<String>,
    /// The exit and acceptance criteria that these belong to.
    pub criteria: Vec<String>,
    /// The children whose own texts demand it, or whose PRs changed a path of its
    /// evidence.
    pub children: Vec<String>,
    /// The other children that answer it, by judgment.
    pub said: Answer<String>,
    /// The paths of its evidence that the epic changed.
    pub paths: Vec<TreePath>,
    pub interfaces: Vec<String>,
    pub carried: Vec<Linked>,
    /// Whoever is assigned one of these has to examine it.
    pub areas: Vec<Assignment>,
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
    /// The ids of those with evidence in it. One without any is where its
    /// children changed the most.
    pub obligations: Vec<String>,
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
    pub ledger: Ledger,
    pub requirements: Vec<Requirement>,
    /// What somebody said of carried items: see [`Judged::about`].
    pub about: BTreeMap<String, Answer<String>>,
    pub children: Vec<ChildRow>,
    pub interfaces: Answer<Interface>,
    pub no_interface: BTreeMap<String, String>,
    pub carried: Vec<ItemId>,
    pub unsure: Vec<Unsure>,
    pub areas: Vec<Area>,
}

impl Map {
    /// It with other ids for the carried items: `names` has the new one by the old.
    #[must_use]
    pub fn with_items(mut self, names: &BTreeMap<ItemId, ItemId>) -> Self {
        let linked = self.requirements.iter_mut().flat_map(|it| &mut it.carried);
        let ids = linked.map(|it| &mut it.item).chain(&mut self.carried);
        let ids = ids.chain(self.areas.iter_mut().flat_map(|it| &mut it.carried));
        for id in ids {
            if let Some(other) = names.get(id) {
                *id = other.clone();
            }
        }
        for (id, other) in names {
            if let Some(about) = self.about.remove(id.as_str()) {
                self.about.insert(other.to_string(), about);
            }
        }
        self
    }

    /// The map of `snapshot`, whose id is `id`, as `judged` has it.
    ///
    /// # Errors
    /// What [`Self::check`] refuses, and a changed path that no area holds.
    pub fn of(snapshot: &Snapshot, id: &Digest, judged: Judged) -> Result<Self, String> {
        let ledger = judged.ledger;
        ledger
            .check(&inventory(snapshot, id.as_str()))
            .map_err(|why| why.to_string())?;
        let mut areas = areas(snapshot, &judged.areas, &judged.interfaces)?;
        let requirements = requirements(
            snapshot,
            &inventory(snapshot, id.as_str()),
            &ledger,
            judged.children,
            &judged.about,
            &judged.interfaces,
            &areas,
        )?;
        for item in &snapshot.gathered.carried {
            let at = home_of(snapshot, item, &requirements, &areas);
            areas[at].carried.push(item.id.clone());
        }
        for one in &requirements {
            let own = areas.iter_mut().filter(|it| one.areas.contains(&it.name));
            own.for_each(|it| it.obligations.push(one.id.clone()));
        }
        let map = Self {
            place: snapshot.place.clone(),
            snapshot: id.clone(),
            ledger,
            requirements,
            about: judged.about,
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
        let inventory = inventory(snapshot, id.as_str());
        self.ledger
            .check(&inventory)
            .map_err(|why| why.to_string())?;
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
        self.check_requirements(snapshot, &inventory)?;
        // Each answer is within the trees that are read.
        let trees: BTreeSet<String> = snapshot.revisions.iter().map(super::Pinned::tree).collect();
        let answers = self.answers()?;
        if let Some(path) = answers.iter().find(|path| !trees.contains(path.tree())) {
            return Err(format!("{path} is in no tree of the snapshot"));
        }
        Ok(())
    }

    /// Refuse it unless it says of each obligation, and of each area, what the
    /// `snapshot` and the ledger give.
    fn check_requirements(
        &self,
        snapshot: &Snapshot,
        inventory: &Inventory<'_>,
    ) -> Result<(), String> {
        let ids = self.ledger.obligations.iter().map(|it| it.id.as_str());
        same(
            "obligation",
            ids,
            self.requirements.iter().map(|it| it.id.as_str()),
        )?;
        let said = self.requirements.iter();
        let said = said.map(|it| (it.id.clone(), it.said.clone())).collect();
        let wanted = requirements(
            snapshot,
            inventory,
            &self.ledger,
            said,
            &self.about,
            &self.interfaces,
            &self.areas,
        )?;
        // A project's new name can put its paths in another order.
        let is_other = |(row, wanted): &(&Requirement, &Requirement)| {
            let mut row = Requirement::clone(row);
            row.paths.sort();
            row != **wanted
        };
        let mut rows = self.requirements.iter().zip(&wanted);
        if let Some((row, _)) = rows.find(is_other) {
            return Err(format!(
                "{}: what belongs to it is not the snapshot's",
                row.id
            ));
        }
        for area in &self.areas {
            let own = wanted.iter().filter(|it| it.areas.contains(&area.name));
            same(
                &format!("obligation of area {}", area.name),
                own.map(|it| it.id.as_str()),
                area.obligations.iter().map(String::as_str),
            )?;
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
    ///
    /// # Errors
    /// A piece of evidence that names none.
    pub fn answers(&self) -> Result<BTreeSet<TreePath>, String> {
        let interfaces = self.interfaces.all().iter().flat_map(Interface::paths);
        let mut all: BTreeSet<TreePath> = interfaces.cloned().collect();
        for entry in &self.ledger.obligations {
            all.extend(evidence(entry)?);
        }
        Ok(all)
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
        let answers = self.answers()?;
        let lost: Vec<&str> = answers
            .iter()
            .filter(|path| !changed.contains_key(path) && !is_there(path))
            .map(TreePath::as_str)
            .collect();
        if lost.is_empty() {
            return Ok(());
        }
        Err(format!(
            "the frozen trees don't have {}",
            some("path", &lost)
        ))
    }

    /// What its own parts can be refused for.
    fn check_form(&self) -> Result<(), String> {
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

/// What belongs to each obligation of `ledger`, with the children that are `said`
/// to answer it, and what each carried item is `about`.
fn requirements(
    snapshot: &Snapshot,
    inventory: &Inventory<'_>,
    ledger: &Ledger,
    mut said: BTreeMap<String, Answer<String>>,
    about: &BTreeMap<String, Answer<String>>,
    interfaces: &Answer<Interface>,
    areas: &[Area],
) -> Result<Vec<Requirement>, String> {
    let gathered = &snapshot.gathered;
    let changed = snapshot.paths();
    let sources = ledger.sources(inventory);
    let known: BTreeSet<&str> = snapshot.children().map(|it| it.name.as_str()).collect();
    let mut rows = Vec::new();
    let mut open = Vec::new();
    for entry in &ledger.obligations {
        let id = entry.id.as_str();
        let evidence = evidence(entry)?;
        if let Some(path) = evidence
            .iter()
            .find(|path| !is_read_at(snapshot, entry, path))
        {
            return Err(format!("{id}: {path} is in no tree that it was read at"));
        }
        let sources = sources.get(id).map_or(&[][..], Vec::as_slice);
        let criteria = snapshot.criteria.iter();
        let criteria = criteria.filter(|it| sources.iter().any(|item| it.has(item)));
        let demands: Vec<Demand> = criteria.clone().map(|it| snapshot.demand(it)).collect();
        let is_own = |child: &str| {
            let mut sources = sources.iter().filter_map(|it| it.strip_prefix(child));
            let demands = sources.any(|it| {
                it == ":title" || it.starts_with(":body:") || it.starts_with(":comment:")
            });
            let mut own = gathered.changes.iter().filter(|it| it.child == child);
            demands || own.any(|it| it.paths.iter().any(|it| evidence.contains(&it.path)))
        };
        let own = snapshot.children().filter(|it| is_own(&it.name));
        let mut children: Vec<&super::Child> = own.collect();
        let names: Vec<String> = children.iter().map(|it| it.name.clone()).collect();
        let said = said.remove(id).unwrap_or_default();
        if said == Answer::Open {
            let is_examined = matches!(entry.status, Status::Satisfied | Status::Gap);
            if is_examined && names.is_empty() {
                open.push(id);
            }
        } else {
            said.check(&format!("{id}: children"))?;
        }
        if let Some(child) = said.all().iter().find(|it| !known.contains(it.as_str())) {
            return Err(format!("{id}: `{child}` is no child"));
        }
        let own_steps = children.iter().map(|it| it.steps.len()).sum();
        children.extend(
            snapshot
                .children()
                .filter(|it| said.all().contains(&it.name)),
        );
        let steps: Vec<&String> = children.iter().flat_map(|it| &it.steps).collect();
        let own_steps = &steps[..own_steps];
        let is_near = |path: &TreePath| evidence.contains(path);
        let near = interfaces.all().iter().filter(|it| it.paths().any(is_near));
        let carried = gathered.carried.iter().filter_map(|item| {
            let by = links(item, (id, &demands), [own_steps, &steps], about)?;
            let item = item.id.clone();
            Some(Linked { item, by })
        });
        let mut own: BTreeSet<usize> = evidence.iter().filter_map(|it| home(areas, it)).collect();
        if own.is_empty() {
            own.insert(busiest(snapshot, areas, |it| steps.contains(&it)));
        }
        rows.push(Requirement {
            id: id.to_owned(),
            by: By::Judgment,
            sources: sources.iter().map(|it| (*it).to_owned()).collect(),
            criteria: criteria.map(|it| it.id.clone()).collect(),
            children: names,
            said,
            paths: evidence
                .iter()
                .filter(|it| changed.contains_key(it))
                .cloned()
                .collect(),
            interfaces: near.map(|it| it.name.clone()).collect(),
            carried: carried.collect(),
            areas: own.into_iter().map(|at| areas[at].name.clone()).collect(),
        });
    }
    if !open.is_empty() {
        let open = some("obligation", &open);
        return Err(format!(
            "no child is known to answer {open}: name one, or say why there is none"
        ));
    }
    if let Some(id) = said.keys().next() {
        return Err(format!("`{id}`, whose children it names, is no obligation"));
    }
    check_about(snapshot, &rows, about)?;
    Ok(rows)
}

impl Carried {
    /// Keep what the obligation demanded that this names by the id it has in `map`,
    /// the map of `snapshot`, which is the last cycle's.
    pub fn bind(&mut self, snapshot: &Snapshot, map: &Map) {
        if let Some(name) = self.obligation() {
            let row = map.requirements.iter().find(|it| it.id == name);
            let is_own = |it: &&Criterion| row.is_some_and(|row| row.criteria.contains(&it.id));
            let own = snapshot.criteria.iter().filter(is_own);
            self.demands = Some(own.map(|it| snapshot.demand(it)).collect());
        }
    }

    /// Whether the thing that a gap names is what has that name in `map`, the map of
    /// `snapshot`, which has this. An obligation's id goes by where it stands.
    #[must_use]
    pub fn names_same(&self, snapshot: &Snapshot, map: &Map) -> bool {
        let mut now = self.clone();
        now.bind(snapshot, map);
        match (&self.demands, &now.demands) {
            (Some(was), Some(now)) => was == now || now.iter().any(|it| was.contains(it)),
            _ => true,
        }
    }

    /// The obligation that a gap names.
    fn obligation(&self) -> Option<&str> {
        match &self.what {
            Handed::Gap(gap) => match &gap.what {
                Some(Obligation::Requirement(name)) => Some(name),
                _ => None,
            },
            _ => None,
        }
    }
}

/// Who says that `item` has to do with the obligation `id` of these demands, whose
/// children had the `steps`: first those that the program found, then all of them.
fn links(
    item: &Carried,
    (id, demands): (&str, &[Demand]),
    steps: [&[&String]; 2],
    about: &BTreeMap<String, Answer<String>>,
) -> Option<By> {
    let is_named = item.obligation().is_some_and(|name| {
        let was = item.demands.as_ref();
        was.map_or(name == id, |was| demands.iter().any(|it| was.contains(it)))
    });
    let [own, all] = steps.map(|it| item.step.as_ref().is_some_and(|step| it.contains(&step)));
    let is_said = |said: &Answer<String>| said.all().iter().any(|it| it == id);
    if is_named || own {
        Some(By::Program)
    } else if all || about.get(item.id.as_str()).is_some_and(is_said) {
        Some(By::Judgment)
    } else {
        None
    }
}

/// Refuse what is said `about` the carried items unless it names what is there, and
/// each item has an obligation among `rows` or a reason for none.
fn check_about(
    snapshot: &Snapshot,
    rows: &[Requirement],
    about: &BTreeMap<String, Answer<String>>,
) -> Result<(), String> {
    let carried = &snapshot.gathered.carried;
    for (item, said) in about {
        if !carried.iter().any(|it| it.id.as_str() == item) {
            return Err(format!(
                "`{item}`, whose obligations it names, is no carried item"
            ));
        }
        said.check(&format!("{item}: obligations"))?;
        let is_row = |id: &str| rows.iter().any(|row| row.id == id);
        if let Some(id) = said.all().iter().find(|id| !is_row(id.as_str())) {
            return Err(format!("{item}: `{id}` is no obligation"));
        }
    }
    let linked = rows.iter().flat_map(|it| &it.carried);
    let linked: BTreeSet<&ItemId> = linked.map(|it| &it.item).collect();
    let is_open = |id: &ItemId| !linked.contains(id) && !about.contains_key(id.as_str());
    let open = carried.iter().map(|it| &it.id).filter(|id| is_open(id));
    let open: Vec<&str> = open.map(ItemId::as_str).collect();
    if open.is_empty() {
        return Ok(());
    }
    let open = some("carried item", &open);
    Err(format!(
        "no obligation is known for {open}: name one in `about`, or say why there is none"
    ))
}

/// The area of a carried `item`: where its step changed the most. One of the epic's
/// own review is where the first obligation is that it has to do with.
fn home_of(snapshot: &Snapshot, item: &Carried, rows: &[Requirement], areas: &[Area]) -> usize {
    let own = rows.iter().filter(|_| item.step.is_none());
    let links = own.flat_map(|row| row.carried.iter().map(move |it| (row, it)));
    let mut links: Vec<_> = links.filter(|(_, it)| it.item == item.id).collect();
    // The obligation that the item itself names comes first.
    links.sort_by_key(|(_, it)| it.by != By::Program);
    let row = links.first().map(|(row, _)| row);
    let near = row.and_then(|row| areas.iter().position(|it| row.areas.contains(&it.name)));
    near.unwrap_or_else(|| busiest(snapshot, areas, |step| Some(step) == item.step.as_ref()))
}

/// Whether `path` is in a tree that `entry` names as read.
fn is_read_at(snapshot: &Snapshot, entry: &Entry, path: &TreePath) -> bool {
    let mut trees = snapshot.revisions.iter();
    trees.any(|tree| {
        let is_it = |at: &At| at.project == tree.project && at.revision == tree.head.as_str();
        tree.tree() == path.tree() && entry.read_at.all().iter().any(is_it)
    })
}

/// The area where the steps that `is_step` takes changed the most.
fn busiest(snapshot: &Snapshot, areas: &[Area], is_step: impl Fn(&String) -> bool) -> usize {
    let mut lines = vec![0; areas.len()];
    for change in snapshot
        .gathered
        .changes
        .iter()
        .filter(|it| is_step(&it.step))
    {
        for touched in &change.paths {
            if let Some(at) = home(areas, &touched.path) {
                lines[at] += touched.lines.max(1);
            }
        }
    }
    let most = (0..lines.len()).rev().max_by_key(|at| lines[*at]);
    most.unwrap_or_default()
}

/// The areas that are `drawn`, with the paths and `interfaces` of each.
fn areas(
    snapshot: &Snapshot,
    drawn: &[Drawn],
    interfaces: &Answer<Interface>,
) -> Result<Vec<Area>, String> {
    let mut areas: Vec<Area> = drawn
        .iter()
        .map(|drawn| Area {
            name: drawn.name.clone(),
            title: drawn.title.clone(),
            by: By::Judgment,
            within: drawn.within.clone(),
            paths: Vec::new(),
            obligations: Vec::new(),
            interfaces: Vec::new(),
            carried: Vec::new(),
        })
        .collect();
    if areas.is_empty() {
        return Err("it draws no area".to_owned());
    }
    let mut outside: Vec<&str> = Vec::new();
    for path in snapshot.paths().into_keys() {
        match home(&areas, path) {
            Some(at) => areas[at].paths.push(path.clone()),
            None => outside.push(path.as_str()),
        }
    }
    if !outside.is_empty() {
        return Err(format!("no area holds {}", some("changed path", &outside)));
    }
    for one in interfaces.all() {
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
