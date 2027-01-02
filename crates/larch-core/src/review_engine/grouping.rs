//! Which confirmed findings of a whole epic one child repairs (#9566).
//!
//! The driver judges what belongs together, what builds on what and where a
//! repair lands. What can be counted is checked here: that every finding is in
//! one group, the limits of contract 20 of #10465, and the order that follows.

use super::{
    asking::{Fields, Request, cited, labelled, one_line, severity, shown},
    localizing::Audience,
    record::Record,
    subject::{Party, Place, Severity, distinct, filled},
};
use crate::implement_epic::{
    brief::section,
    grand_review::{Finding, Reference},
    is_token,
    panel_answer::{CLOSE, Fault, OPEN, no_key_mark, quoted},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::{self, Write as _},
};

const DRIVER: &str =
    include_str!("../../../../skills/implement-epic/references/v3/grand-driver.md");

/// The most findings that one child repairs (contract 20 of #10465).
pub const MOST: usize = 8;

/// Lines of a file that a repair changes, or all of it.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct Lines {
    path: String,
    from_to: Option<(u32, u32)>,
}

impl Lines {
    /// Read `<path>`, `<path>:<line>` or `<path>:<from>-<to>`.
    ///
    /// # Errors
    /// Refuses a text of another form.
    pub fn new(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let numbers = text.rsplit_once(':').and_then(|(path, lines)| {
            let (from, to) = lines.split_once('-').unwrap_or((lines, lines));
            Some((path, (from.parse().ok()?, to.parse().ok()?)))
        });
        let (path, from_to) = numbers.map_or((text, None), |(path, lines)| (path, Some(lines)));
        let ordered = from_to.is_none_or(|(from, to)| 0 < from && from <= to);
        if path.is_empty() || !ordered || path.contains(|c: char| c.is_whitespace() || c == '`') {
            return Err(format!("{} is no `<path>:<from>-<to>`", quoted(text)));
        }
        Ok(Self {
            path: path.to_owned(),
            from_to,
        })
    }

    /// The file.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    fn meets(&self, other: &Self) -> bool {
        let apart = match (self.from_to, other.from_to) {
            (Some((from, to)), Some((its_from, its_to))) => to < its_from || its_to < from,
            _ => false,
        };
        self.path == other.path && !apart
    }
}

impl fmt::Display for Lines {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.path)?;
        match self.from_to {
            Some((from, to)) if from == to => write!(f, ":{from}"),
            Some((from, to)) => write!(f, ":{from}-{to}"),
            None => Ok(()),
        }
    }
}

impl TryFrom<String> for Lines {
    type Error = String;
    fn try_from(text: String) -> Result<Self, String> {
        Self::new(&text)
    }
}

impl From<Lines> for String {
    fn from(lines: Lines) -> Self {
        lines.to_string()
    }
}

/// Another repair: a group of the same answer, or the step of an earlier one.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum On {
    Group(u32),
    Step(String),
}

/// A repair that has to be merged before this one can be written or tested.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Need {
    pub on: On,
    /// What this one needs from it.
    pub what: String,
}

/// An open issue that asks for this very repair, as the driver read it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Same {
    pub number: u64,
    pub why: String,
}

/// The findings that one child repairs.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub number: u32,
    pub project: String,
    pub title: String,
    pub findings: Vec<Reference>,
    /// Why this is one repair.
    pub why: String,
    /// The changed lines as the driver estimates them, tests included. No limit
    /// is taken from it.
    pub lines: u32,
    pub changes: Vec<Lines>,
    pub needs: Vec<Need>,
    /// The step of an earlier repair, not started yet, that it is a part of.
    pub joins: Option<String>,
    pub same: Option<Same>,
}

/// The driver's groups for one round of an epic's review.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Grouping {
    pub place: Place,
    pub by: Party,
    /// Whether the epic was known to take no more children.
    pub full: bool,
    pub groups: Vec<Group>,
}

impl Record for Grouping {
    const KIND: &'static str = "review-epic-groups";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        super::localizing::of_an_epic(&self.place)?;
        let findings = self.groups.iter().flat_map(|it| &it.findings);
        distinct("a finding", findings)?;
        distinct("a group", self.groups.iter().map(|it| it.number))?;
        distinct(
            "an earlier repair",
            self.groups.iter().filter_map(|it| it.joins.as_ref()),
        )?;
        let same = |it: &Group| Some((it.project.clone(), it.same.as_ref()?.number));
        distinct("an issue", self.groups.iter().filter_map(same))?;
        self.groups.iter().try_for_each(Group::check)
    }
}

/// An earlier repair of the same epic that isn't merged yet.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Child {
    pub step: String,
    pub project: String,
    pub title: String,
    pub findings: Vec<Reference>,
    /// `None` when its issue doesn't say: then it may be any.
    pub changes: Option<Vec<Lines>>,
    /// Whether an owner has begun.
    pub started: bool,
}

/// What the driver groups.
pub struct Ungrouped<'a> {
    pub place: &'a Place,
    /// Every project that the epic lands in, and what not everyone there can read.
    pub audience: Audience<'a>,
    /// Those that no child has yet, each project's in its order.
    pub findings: Vec<(Reference, &'a Finding)>,
    pub children: &'a [Child],
    /// Whether the forge takes no more children for the epic.
    pub full: bool,
}

/// The labels of an answer.
const LABELS: [&str; 8] = [
    "title", "finds", "why", "lines", "changes", "needs", "joins", "same as",
];

impl Group {
    fn read(fields: &Fields, number: u32, project: &str, faults: &mut Vec<String>) -> Self {
        let what = format!("group {number}");
        let mut findings = Vec::new();
        for name in fields.all("finds") {
            match format!("{project} {name}").parse() {
                Ok(finding) => findings.push(finding),
                Err(why) => faults.push(format!("{what}: {why}")),
            }
        }
        let mut changes = Vec::new();
        for one in fields.all("changes") {
            match Lines::new(one) {
                Ok(lines) => changes.push(lines),
                Err(why) => faults.push(format!("{what}: {why}")),
            }
        }
        let mut needs = Vec::new();
        for one in fields.all("needs") {
            let (on, needed) = one.split_once(':').unwrap_or((one, ""));
            let on = on.trim();
            let on = (on.parse()).map_or_else(|_| On::Step(on.to_owned()), On::Group);
            needs.push(Need {
                on,
                what: needed.trim().to_owned(),
            });
        }
        let lines = fields.needed("lines", &what, faults);
        let lines = lines.parse().unwrap_or_else(|_| {
            faults.push(format!("{what}: {} is no number of lines", quoted(&lines)));
            0
        });
        let same = fields.one("same as", &what, faults).and_then(|text| {
            let read = text.split_once(':').and_then(|(issue, why)| {
                let number = issue.trim().strip_prefix('#')?.parse().ok()?;
                let why = why.trim().to_owned();
                Some(Same { number, why })
            });
            if read.is_none() {
                faults.push(format!(
                    "{what}: {} is no `#<number>: <why>`",
                    quoted(&text)
                ));
            }
            read
        });
        Self {
            number,
            project: project.to_owned(),
            title: one_line(&fields.needed("title", &what, faults)),
            findings,
            why: fields.needed("why", &what, faults),
            lines,
            changes,
            needs,
            joins: fields.one("joins", &what, faults),
            same,
        }
    }

    /// Every word of the driver's in it.
    pub fn texts(&self) -> impl Iterator<Item = &str> {
        let needs = self.needs.iter().map(|it| it.what.as_str());
        let changes = self.changes.iter().map(|it| it.path.as_str());
        [self.title.as_str(), &self.why]
            .into_iter()
            .chain(self.same.iter().map(|it| it.why.as_str()))
            .chain(needs)
            .chain(changes)
    }

    fn check(&self) -> Result<(), String> {
        let what = format!("group {}", self.number);
        filled(&what, "title", &self.title)?;
        filled(&what, "reason", &self.why)?;
        if self.title.contains(['|', '\t']) {
            return Err(format!("{what}: the title holds a `|` or a tab"));
        }
        if self.findings.is_empty() {
            return Err(format!("{what} repairs no finding"));
        }
        if self.changes.is_empty() {
            return Err(format!("{what} needs a `changes:` line"));
        }
        if let Some(other) = self.findings.iter().find(|it| it.project != self.project) {
            return Err(format!("{what} is of {}, not of {other}'s", self.project));
        }
        distinct(
            &format!("a need of {what}"),
            self.needs.iter().map(|it| &it.on),
        )?;
        for need in &self.needs {
            filled(&what, "reason of a `needs:` line", &need.what)?;
            if need.on == On::Group(self.number) {
                return Err(format!("{what} needs itself"));
            }
        }
        if let Some(step) = &self.joins {
            if self.same.is_some() {
                return Err(format!("{what} joins {step} and is another issue"));
            }
            if self.needs.iter().any(|it| it.on != On::Step(step.clone())) {
                return Err(format!(
                    "{what} joins {step}, and so can't wait for another repair"
                ));
            }
        }
        (self.same.as_ref()).map_or(Ok(()), |same| {
            filled(&what, "reason of its `same as:` line", &same.why)
        })
    }

    /// Whether `other` changes lines that this one does.
    fn meets(&self, other: &[Lines]) -> bool {
        (self.changes.iter()).any(|own| other.iter().any(|it| own.meets(it)))
    }
}

impl Ungrouped<'_> {
    /// What the driver is asked, `None` when no finding is left to group.
    ///
    /// # Errors
    /// The brief lacks its section.
    pub fn request(&self) -> Result<Option<Request>, String> {
        if self.findings.is_empty() {
            return Ok(None);
        }
        let lead = Party::new("driver")?;
        let text = section(DRIVER, "The children that repair the findings")?;
        let mut body = format!(
            "# Findings to group\n\nYou speak as `{lead}`. These are of {}.\n\n{}\n\n# The findings\n\n",
            self.place,
            text.replace("{{open}}", OPEN).replace("{{close}}", CLOSE)
        );
        for (reference, finding) in &self.findings {
            let Some(told) = &finding.told else {
                return Err(format!("{reference} has no text here"));
            };
            let _ = writeln!(body, "## {reference}. {}\n", one_line(&told.title));
            let _ = writeln!(body, "It is {}.\n", severity(finding.severity));
            let mut text = format!(
                "failure: {}\nrequired: {}\n",
                told.due.failure, told.due.required
            );
            for case in &told.due.cases {
                let _ = writeln!(text, "case: {case}");
            }
            for one in &told.due.evidence {
                let _ = writeln!(text, "evidence: {}", shown(one));
            }
            let _ = writeln!(text, "repair: {}", told.repair);
            let _ = writeln!(body, "{}", cited(&text));
        }
        body.push_str("# Earlier repairs that aren't merged\n\n");
        if self.children.is_empty() {
            body.push_str("There are none.\n");
        }
        for child in self.children {
            let state = if child.started { "begun" } else { "not begun" };
            let _ = writeln!(
                body,
                "- `{}` in {}, {state}, {} findings: {}",
                child.step,
                child.project,
                child.findings.len(),
                one_line(&child.title)
            );
        }
        if self.full {
            body.push_str("\n# The epic is full\n\nThe forge takes no more children for it. Put findings together wherever they can still be one repair. Two groups of one project that change the same lines, and that the limits let you join, have to be one.\n");
        }
        self.audience.note_closed(&mut body);
        Ok(Some(Request::new(lead, Vec::new(), &body)))
    }

    /// The driver's `answer` to `request`, checked.
    ///
    /// # Errors
    /// Every fault, in words that can be told to the driver.
    pub fn take(&self, request: &Request, answer: &str) -> Result<Grouping, Fault> {
        no_key_mark(answer)?;
        let known = |label: &str| LABELS.contains(&label);
        let (sections, mut faults) = labelled(request, answer, &known)?;
        let mut groups = Vec::new();
        for (heading, fields) in &sections {
            let named = heading.split_once(" in ");
            let named = named.and_then(|(at, project)| Some((at.trim().parse().ok()?, project)));
            let Some((number, project)) = named else {
                faults.push(format!("{} is no `<number> in <project>`", quoted(heading)));
                continue;
            };
            groups.push(Group::read(fields, number, project.trim(), &mut faults));
        }
        if faults.is_empty() {
            faults = self.faults(&groups);
        }
        if !faults.is_empty() {
            return Err(Fault::new(faults.join("; ")));
        }
        let grouping = Grouping {
            place: self.place.clone(),
            by: request.role.clone(),
            full: self.full,
            groups,
        };
        grouping.check().map_err(Fault::new)?;
        Ok(grouping)
    }

    /// What no judgment can make right.
    fn faults(&self, groups: &[Group]) -> Vec<String> {
        let mut faults: Vec<String> = groups.iter().filter_map(|it| it.check().err()).collect();
        let mut held: BTreeMap<&Reference, u32> = BTreeMap::new();
        for reference in groups.iter().flat_map(|it| &it.findings) {
            *held.entry(reference).or_default() += 1;
        }
        for (reference, _) in &self.findings {
            match held.remove(reference) {
                Some(1) => {}
                Some(_) => faults.push(format!("{reference} is in more than one group")),
                None => faults.push(format!("{reference} is in no group")),
            }
        }
        faults.extend(held.keys().map(|it| format!("{it} is no finding to group")));
        for group in groups {
            faults.extend(self.group_faults(group, groups));
        }
        if order(groups, self.children).is_none() {
            faults.push("the groups need each other in a circle".to_owned());
        } else if self.full {
            let all: Vec<&Group> = groups.iter().collect();
            for (one, other) in combinable(&all, |it| self.is_critical(it)) {
                faults.push(format!(
                    "groups {one} and {other} change the same lines, and the epic takes no more children: make them one"
                ));
            }
        }
        faults
    }

    fn severity(&self, reference: &Reference) -> Option<Severity> {
        let own = self.findings.iter().find(|(it, _)| it == reference);
        own.map(|(_, finding)| finding.severity)
    }

    fn is_critical(&self, group: &Group) -> bool {
        (group.findings.iter()).any(|it| self.severity(it) == Some(Severity::Critical))
    }

    fn group_faults(&self, group: &Group, groups: &[Group]) -> Vec<String> {
        let what = format!("group {}", group.number);
        let mut faults = Vec::new();
        if group.findings.len() > MOST {
            faults.push(format!(
                "{what} has {} findings: {MOST} are the most",
                group.findings.len()
            ));
        }
        if group.findings.len() > 1 && self.is_critical(group) {
            faults.push(format!("{what}: a critical finding is repaired alone"));
        }
        let texts: Vec<&str> = group.texts().collect();
        faults.extend(
            self.audience
                .admits(&what, &group.project, (&texts, &[]))
                .err(),
        );
        for need in &group.needs {
            let there = match &need.on {
                On::Group(number) => groups.iter().any(|it| it.number == *number),
                On::Step(step) => self.children.iter().any(|it| it.step == *step),
            };
            if !there {
                faults.push(format!("{what} needs {:?}, which isn't there", need.on));
            }
        }
        if let Some(step) = &group.joins {
            let own = |it: &&Child| it.step == *step && it.project == group.project;
            if !is_token(step) || !self.children.iter().any(|it| own(&it)) {
                faults.push(format!(
                    "{what} joins {}, which is no earlier repair in {}",
                    quoted(step),
                    group.project
                ));
            }
        }
        faults
    }
}

/// The pairs of `groups` that have to be one while the epic takes no more
/// children: they change the same lines and wait for the same.
#[must_use]
pub fn combinable(groups: &[&Group], is_critical: impl Fn(&Group) -> bool) -> Vec<(u32, u32)> {
    let mut pairs = Vec::new();
    let needs =
        |it: &Group| -> BTreeSet<On> { it.needs.iter().map(|need| need.on.clone()).collect() };
    let free = |it: &Group| it.joins.is_none() && it.same.is_none() && !is_critical(it);
    for (at, one) in groups.iter().enumerate() {
        for other in &groups[at + 1..] {
            if one.project == other.project
                && one.meets(&other.changes)
                && one.findings.len() + other.findings.len() <= MOST
                && needs(one) == needs(other)
                && free(one)
                && free(other)
            {
                pairs.push((one.number, other.number));
            }
        }
    }
    pairs
}

/// A group in the order of the filings, and what it waits for.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Ordered<'a> {
    pub group: &'a Group,
    /// What it builds on.
    pub blocked_by: Vec<On>,
    /// What only has to land before it: a repair that changes the same lines.
    pub merge_after: Vec<On>,
}

/// The `groups` so that each comes after all that it waits for, `None` when they
/// need each other in a circle.
///
/// Those that join an earlier repair come first, since others may wait for that
/// one. Of two that change the same lines and don't wait for each other already,
/// the later one lands after the other.
#[must_use]
pub fn order<'a>(groups: &'a [Group], children: &[Child]) -> Option<Vec<Ordered<'a>>> {
    let mut left: Vec<&Group> = groups.iter().collect();
    left.sort_by_key(|it| (it.joins.is_none(), it.number));
    let mut all: Vec<Ordered<'a>> = Vec::new();
    // All that each group waits for, also through others.
    let mut before: BTreeMap<u32, BTreeSet<On>> = BTreeMap::new();
    while !left.is_empty() {
        let ready = left.iter().position(|it| {
            (it.needs.iter()).all(|need| match &need.on {
                On::Group(number) => before.contains_key(number),
                On::Step(_) => true,
            })
        })?;
        let group = left.remove(ready);
        let blocked_by: Vec<On> = group.needs.iter().map(|it| it.on.clone()).collect();
        let mut waits: BTreeSet<On> = BTreeSet::new();
        let wait = |on: &On, waits: &mut BTreeSet<On>| {
            if let On::Group(number) = on {
                waits.extend(before[number].iter().cloned());
            }
            waits.insert(on.clone());
        };
        for on in &blocked_by {
            wait(on, &mut waits);
        }
        let mut merge_after = Vec::new();
        // The nearest first: what it waits for needs no line of its own.
        for other in all.iter().rev().map(|it| it.group) {
            let on = On::Group(other.number);
            let same = other.project == group.project && group.meets(&other.changes);
            if same && !waits.contains(&on) {
                wait(&on, &mut waits);
                merge_after.push(on);
            }
        }
        for child in children.iter().filter(|it| it.project == group.project) {
            let on = On::Step(child.step.clone());
            let same = child.changes.as_ref().is_none_or(|it| group.meets(it));
            let itself = group.joins.as_ref() == Some(&child.step);
            if (same || itself) && !waits.contains(&on) {
                wait(&on, &mut waits);
                merge_after.push(on);
            }
        }
        before.insert(group.number, waits);
        all.push(Ordered {
            group,
            blocked_by,
            merge_after,
        });
    }
    Some(all)
}
