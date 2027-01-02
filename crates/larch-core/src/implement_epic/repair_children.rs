//! The children of an epic that repair its final review's findings (#9566).
//!
//! Which child repairs a finding stands in the note of that child's step,
//! `repairs C1-R1-F1 C1-R1-F3`. The note is part of the epic's posted state, so
//! any session on any machine finds it. The issue has a marker line with the same
//! names: it tells an issue that was filed and that no step records yet.

use super::{
    already_done,
    forge::Issue,
    going_on::Verified,
    grand_review::{Finding, Findings, Reference, Repair, named, repaired_in},
    landed::merged_prs,
    lift::{note_parts, note_without, with_note},
    phases::mark_of,
    resolution::{Event, Outcome, Resolution, State},
    sorting::record::{fit_in, is_private},
    table::{MovedRow, StateTable, Step, StepKind, StepState, epic_for, project_of},
};
use crate::{
    redact_issue_text_outbound, redact_sensitive_paths,
    review_engine::{
        asking::{cited, severity, shown},
        grouping::{Child, Group, Lines},
        remedies::{Choice, Open},
        subject::{Digest, ItemId, Place, Unit},
    },
};
use regex::Regex;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    sync::LazyLock,
};

const ENTRY: &str = "repairs ";
/// How an entry of a lost review begins, whose findings nobody has any more.
const RETIRED: &str = "repaired in review ";
const MARK: &str = "<!-- implement-epic:repairs ";
const WAITS: &str = "<!-- implement-epic:repair-waits ";
const COUNT: &str = "Findings to repair: ";
const WHERE: &str = "## Where";
/// What an issue says in place of its places, where one of its findings is private.
const PLACES_KEPT: &str = "Kept private.";
/// What an issue says in place of a private finding's text.
const TEXT_KEPT: &str = "This finding is private. The run gives its text to the owner of this child alone. Say nothing of it in a public place.";
/// The bytes of findings that an issue has room for beside its other text.
const ROOM: usize = 50_000;
/// The least room in which a finding can still be told.
const LEAST: usize = 2_000;
/// The most characters of a title.
const TITLE: usize = 200;
/// What a private file says when the driver's group isn't on this machine.
const UNGROUPED: &str = "The driver's places, and what it builds on, aren't on this machine. The evidence above names what was seen, and the plan names the steps that this one waits for.\n";

fn names<'a>(findings: impl IntoIterator<Item = &'a Reference>) -> String {
    let all: Vec<String> = findings.into_iter().map(Reference::name).collect();
    all.join(" ")
}

/// `note` with the `findings` that its step repairs as well.
#[must_use]
pub fn noted(note: &str, findings: &[Reference]) -> String {
    with_note(note, &format!("{ENTRY}{}", names(findings)))
}

/// The note of `step`, whose saved row is `saved`, with each entry of [`noted`] in that one.
///
/// A note is free text, and what a step repairs stays true. An entry tells of the
/// findings of its issue's project, so it ends where the step's issue is in another.
#[must_use]
pub fn kept(saved: Option<&Step>, step: &Step) -> String {
    let project = |it: &Step| it.issue.as_deref().and_then(project_of).map(str::to_owned);
    let saved = saved.filter(|it| project(it) == project(step));
    let entries = saved.into_iter().flat_map(|it| note_parts(&it.note));
    let retired: Vec<&str> = note_parts(&step.note).filter_map(of_retired).collect();
    (entries.filter(|it| is_entry(it)))
        .filter(|it| !(it.strip_prefix(ENTRY)).is_some_and(|names| retired.contains(&names)))
        .fold(step.note.clone(), |text, entry| with_note(&text, entry))
}

/// The findings that the entry `part` of a lost review names.
fn of_retired(part: &str) -> Option<&str> {
    let (review, names) = part.strip_prefix(RETIRED)?.split_once(' ')?;
    review
        .bytes()
        .all(|it| it.is_ascii_digit())
        .then_some(names)
}

/// `note` once the records of `review` are lost: what its step repaired there is history,
/// and no repair of a later review (#10677).
#[must_use]
pub fn retired(note: &str, review: u32) -> String {
    let own = |it: &&str| it.starts_with(ENTRY) && is_entry(it);
    let left = note_without(note, |it| own(&it));
    (note_parts(note).filter(own)).fold(left, |note, it| {
        let names = &it[ENTRY.len()..];
        with_note(&note, &format!("{RETIRED}{review} {names}"))
    })
}

/// The entries of `note` that name what its step repairs, and nothing else of it. `None`
/// where there are none.
#[must_use]
pub fn entries(note: &str) -> Option<String> {
    let all: Vec<&str> = note_parts(note).filter(|it| is_entry(it)).collect();
    (!all.is_empty()).then(|| all.join("; "))
}

/// The step that the child of `row` had when it was moved out of the epic, as far as it
/// says what it repaired.
#[must_use]
pub fn step_moved(row: &MovedRow) -> Step {
    let mut step = Step::new("-", StepKind::Issue, Some(&row.issue));
    step.note = row.repairs.clone().unwrap_or_default();
    step
}

/// How the name of a file begins that keeps something of a private finding on this
/// machine, for the owner of the step in whose directory it is.
pub const PRIVATE_FILE: &str = "private-";

/// The name of the private file about `what`.
#[must_use]
pub fn private_file(what: &str) -> String {
    format!("{PRIVATE_FILE}{what}.md")
}

/// Whether `part` of a note is one of [`noted`], and nothing else.
#[must_use]
pub fn is_entry(part: &str) -> bool {
    let names = part.strip_prefix(ENTRY).or_else(|| of_retired(part));
    names.is_some_and(|names| {
        names
            .split(' ')
            .all(|name| format!("o/r {name}").parse::<Reference>().is_ok())
    })
}

/// The findings of the epic's present review that `step` repairs.
#[must_use]
pub fn repaired_by(step: &Step) -> Vec<Reference> {
    named_by(step, |part| part.strip_prefix(ENTRY))
}

/// As [`repaired_by`], for the present review and each lost one.
#[must_use]
pub fn ever_repaired_by(step: &Step) -> Vec<Reference> {
    named_by(step, |part| {
        part.strip_prefix(ENTRY).or_else(|| of_retired(part))
    })
}

/// The findings that `step` repaired in `review`, whose records are lost.
#[must_use]
pub fn repaired_before(step: &Step, review: u32) -> Vec<Reference> {
    let of = format!("{RETIRED}{review} ");
    named_by(step, |part| part.strip_prefix(&of))
}

fn named_by<'a>(step: &'a Step, names: impl Fn(&'a str) -> Option<&'a str>) -> Vec<Reference> {
    let Some(project) = step.issue.as_deref().and_then(project_of) else {
        return Vec::new();
    };
    let mut all: Vec<Reference> = Vec::new();
    for entry in note_parts(&step.note).filter_map(names) {
        let read = entry.split(' ').map(|it| format!("{project} {it}").parse());
        // A sentence may begin with the same word.
        for one in read.collect::<Result<Vec<_>, _>>().unwrap_or_default() {
            if !all.contains(&one) {
                all.push(one);
            }
        }
    }
    all
}

/// What the plan of `epic` calls each repair in `table` that isn't in the epic's
/// own project, by issue. Others may read the plan than that project, and the
/// issue's title tells of its code.
#[must_use]
pub fn plan_titles(epic: &str, table: &StateTable) -> BTreeMap<String, String> {
    let mut titles = BTreeMap::new();
    for step in &table.steps {
        let findings = ever_repaired_by(step);
        let (Some(first), Some(issue)) = (findings.first(), &step.issue) else {
            continue;
        };
        let elsewhere = project_of(epic).is_none_or(|own| own != first.project);
        if elsewhere {
            titles.insert(issue.clone(), format!("Repair {}", names(&findings)));
        }
    }
    titles
}

/// The line by which the issue that repairs `findings` is known.
#[must_use]
pub fn marker(epic: &str, findings: &[Reference]) -> String {
    format!("{MARK}{} in {epic} -->", names(findings))
}

/// The findings of `project` that the issue text `body` is marked with in `epic`.
#[must_use]
pub fn marked(body: &str, epic: &str, project: &str) -> Vec<Reference> {
    let end = format!(" in {epic} -->");
    let all = body.lines().filter_map(|line| {
        let names = line.strip_prefix(MARK)?.strip_suffix(&end)?;
        let read = names.split(' ').map(|it| format!("{project} {it}").parse());
        read.collect::<Result<Vec<_>, _>>().ok()
    });
    all.flatten().collect()
}

/// As [`marked`], for every final review of `epic`, each finding with its review.
#[must_use]
pub fn marked_ever(body: &str, epic: &str, project: &str) -> Vec<(u32, Reference)> {
    let all = body.lines().filter_map(|line| {
        let (names, review) = mark_of(line.strip_prefix(MARK)?, epic)?;
        let read = names.split(' ').map(|it| format!("{project} {it}").parse());
        let read = read.collect::<Result<Vec<_>, _>>().ok()?;
        Some(read.into_iter().map(move |it| (review, it)))
    });
    all.flatten().collect()
}

/// `body` without its marker lines.
#[must_use]
pub fn unmarked(body: &str) -> String {
    let is_own = |line: &&str| !line.starts_with(MARK) && !line.starts_with(WAITS);
    body.lines().filter(is_own).collect::<Vec<_>>().join("\n")
}

/// The findings of each marker line of `body` by itself.
#[must_use]
pub fn markers(body: &str, epic: &str, project: &str) -> Vec<Vec<Reference>> {
    let each = body.lines().map(|line| marked(line, epic, project));
    each.filter(|it| !it.is_empty()).collect()
}

/// The issues that a repair waits for.
///
/// Its own issue names them by a digest alone, since they may be of another
/// project. So a machine that lacks the groups still finds the order.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Waits {
    pub blocked_by: Vec<String>,
    pub merge_after: Vec<String>,
}

/// How [`Waits`] names `issue`.
#[must_use]
pub fn waited(epic: &str, issue: &str) -> String {
    Digest::of(&format!("{epic} {issue}")).as_str()[..16].to_owned()
}

impl Waits {
    fn line(&self, epic: &str) -> String {
        let all = |of: &[String]| -> String {
            let each: Vec<String> = of.iter().map(|it| waited(epic, it)).collect();
            each.join(",")
        };
        let (blocked_by, merge_after) = (all(&self.blocked_by), all(&self.merge_after));
        format!("{WAITS}{blocked_by};{merge_after} -->")
    }

    /// What the texts of a repair's issue say, each issue still by its digest.
    #[must_use]
    pub fn read(body: &str) -> Self {
        let mut all = Self::default();
        for line in body.lines() {
            let inner = line
                .strip_prefix(WAITS)
                .and_then(|it| it.strip_suffix(" -->"));
            let Some((blocked_by, merge_after)) = inner.and_then(|it| it.split_once(';')) else {
                continue;
            };
            let named = |of: &str| -> Vec<String> {
                of.split(',')
                    .filter(|it| !it.is_empty())
                    .map(str::to_owned)
                    .collect()
            };
            all.blocked_by.extend(named(blocked_by));
            all.merge_after.extend(named(merge_after));
        }
        all
    }
}

/// The PRs in the code that the epic's review searched, each with the first cycle
/// whose snapshot has it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Searched(BTreeMap<String, u8>);

impl FromIterator<(u8, String)> for Searched {
    fn from_iter<T: IntoIterator<Item = (u8, String)>>(all: T) -> Self {
        let mut first = BTreeMap::new();
        for (cycle, pr) in all {
            let held = first.entry(pr).or_insert(cycle);
            *held = cycle.min(*held);
        }
        Self(first)
    }
}

impl Searched {
    /// Whether any cycle's code has `pr`.
    #[must_use]
    pub fn has(&self, pr: &str) -> bool {
        self.0.contains_key(pr)
    }

    /// Whether the code that `cycle` searched lacks a repair that `step` of `table`, or
    /// another step for the same issue, still brings or has brought since.
    fn lacks_work_of(&self, step: &Step, table: &StateTable, cycle: u8) -> bool {
        let lacks = |pr: &String| self.0.get(pr).is_none_or(|first| *first > cycle);
        let issue = step.issue.as_deref();
        let all = issue.map_or_else(|| vec![step], |it| table.sharing(it));
        all.into_iter().any(|it| {
            // A PR from outside the epic is in no snapshot, and so tells nothing.
            let other = already_done::of(&it.note).filter(|pr| {
                let mut landed = table.steps.iter().flat_map(merged_prs);
                landed.any(|one| one.eq_ignore_ascii_case(pr) && lacks(one))
            });
            !(it.state.is_finished() || it.state.is_landed())
                || merged_prs(it).any(lacks)
                || other.is_some()
        })
    }
}

/// A finding of the round that has no child yet.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Left<'a> {
    /// To be grouped.
    Group(Reference, &'a Finding),
    /// The same defect was found before, and this step of the same cycle repairs it: the
    /// code that was read lacks that repair.
    Again(Reference, &'a Finding, String),
    /// No repair is possible: it stays open.
    Open(Reference),
    /// Its text is private and on another machine.
    Untold(Reference),
    /// The operator moved the child that repairs it out of the epic.
    Moved(Reference),
}

/// The defects, each with its project, whose child the operator moved out of the
/// epic. They are no longer the epic's, also when a later round finds them again.
pub(super) fn moved_defects<'a>(
    all: &'a [Findings],
    moved: &BTreeSet<Reference>,
) -> BTreeSet<(&'a str, &'a ItemId)> {
    let mut gone = BTreeSet::new();
    for record in all {
        for finding in &record.findings {
            if moved.contains(&record.reference(finding.number)) {
                gone.insert((record.project.as_str(), finding.known_as()));
            }
        }
    }
    gone
}

/// What of the findings at `place` no step of `table` repairs yet.
///
/// `all` are the findings of every round, whole, and `moved` those of children that left
/// the epic. A repair that is in the code which `place` read, by `searched`, didn't hold, so it
/// repairs nothing that was found there.
#[must_use]
pub fn left<'a>(
    all: &'a [Findings],
    place: &Place,
    table: &StateTable,
    moved: &BTreeSet<Reference>,
    searched: &Searched,
) -> Vec<Left<'a>> {
    let mut held: BTreeMap<Reference, &Step> = BTreeMap::new();
    for step in &table.steps {
        held.extend(repaired_by(step).into_iter().map(|it| (it, step)));
    }
    // Only the repairs of the same cycle are checked after this.
    // An operation of the resolution never counts on the repair of another.
    let cycle = |it: &&Findings| {
        let one = matches!(place.unit, Unit::Resolution { .. });
        repaired_in(&it.place) == repaired_in(place) && (!one || it.place == *place)
    };
    let cycle_read = match place.unit {
        Unit::Epic { cycle } | Unit::Repairs { cycle, .. } => cycle,
        _ => u8::MAX,
    };
    let mut before: BTreeMap<(&str, &ItemId), &str> = BTreeMap::new();
    for record in all.iter().filter(cycle) {
        for finding in &record.findings {
            if let Some(step) = held.get(&record.reference(finding.number))
                && searched.lacks_work_of(step, table, cycle_read)
            {
                before.insert((&record.project, finding.known_as()), &step.name);
            }
        }
    }
    let gone = moved_defects(all, moved);
    let mut found = Vec::new();
    for record in all.iter().filter(|it| it.place == *place) {
        for finding in &record.findings {
            let reference = record.reference(finding.number);
            let first = finding.first.as_ref().unwrap_or(&finding.defect);
            let open = (finding.told.as_ref())
                .is_some_and(|told| matches!(told.repair, Repair::Open { .. }));
            if held.contains_key(&reference) {
                continue;
            }
            found.push(
                if moved.contains(&reference) || gone.contains(&(record.project.as_str(), first)) {
                    Left::Moved(reference)
                } else if open {
                    Left::Open(reference)
                } else if let Some(step) = before.get(&(&record.project, first)) {
                    Left::Again(reference, finding, (*step).to_owned())
                } else if finding.told.is_none() {
                    Left::Untold(reference)
                } else {
                    Left::Group(reference, finding)
                },
            );
        }
    }
    found
}

/// The issues and PRs in its own project of each step of `table` that landed a repair of
/// the same defect as `reference` and before it. That repair didn't hold.
#[must_use]
pub fn outlived(all: &[Findings], reference: &Reference, table: &StateTable) -> Vec<String> {
    let Some(defect) = named(all, reference).map(Finding::known_as) else {
        return Vec::new();
    };
    let is_earlier = |it: &Reference| {
        it.project == reference.project
            && it.order() < reference.order()
            && named(all, it).is_some_and(|it| it.known_as() == defect)
    };
    let mut told = Vec::new();
    // A new step is the first of the table.
    for step in table.steps.iter().rev() {
        let Some(issue) = (step.issue.as_deref())
            .filter(|_| step.state.is_landed() && repaired_by(step).iter().any(is_earlier))
        else {
            continue;
        };
        let prs = merged_prs(step).map(String::as_str);
        let prs = prs.chain(already_done::of(&step.note));
        let mut prs = prs.filter(|it| project_of(it) == Some(&reference.project));
        if let Some(first) = prs.next() {
            told.push(prs.fold(format!("{issue}, by {first}"), |all, it| all + ", " + it));
        }
    }
    told
}

/// The repairs in `table` that aren't merged, `issues` being their issues, each
/// with the run's comments in its text. What `epic` marked there tells whether the
/// text names the places of all findings.
#[must_use]
pub fn unmerged(epic: &str, table: &StateTable, issues: &[Issue]) -> Vec<Child> {
    let mut all = Vec::new();
    for step in table.steps.iter().filter(|it| !it.state.is_finished()) {
        let findings = repaired_by(step);
        let (Some(first), Some(issue)) = (findings.first(), &step.issue) else {
            continue;
        };
        let read = issues.iter().find(|it| it.reference == *issue);
        let whole = |it: &Issue| {
            let told = marked(&it.body, epic, &first.project);
            findings.iter().all(|one| told.contains(one))
        };
        all.push(Child {
            step: step.name.clone(),
            project: first.project.clone(),
            title: read.map_or_default(|it| it.title.clone()),
            changes: read
                .filter(|it| whole(it))
                .and_then(|it| changes_in(&it.body)),
            findings,
            started: step.state != StepState::Todo,
        });
    }
    all
}

/// The changed lines that an issue's text names, `None` when it doesn't say.
fn changes_in(body: &str) -> Option<Vec<Lines>> {
    let mut all = Vec::new();
    let mut here = false;
    for line in body.lines().map(str::trim_end) {
        if line.starts_with("## ") {
            here = line == WHERE;
        } else if here && !line.is_empty() {
            let path = line.strip_prefix("- `")?.strip_suffix('`')?;
            all.push(Lines::new(path).ok()?);
        }
    }
    (!all.is_empty()).then_some(all)
}

/// What the issue of a group says beside its findings.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Beside {
    /// The issues that it waits for in its own project, with what it needs.
    pub blocked_by: Vec<(String, String)>,
    /// An issue of its project that asks for the same, and why it isn't used.
    pub related: Option<(String, String)>,
}

/// A group with the findings that it repairs.
#[derive(Clone)]
pub struct Repaired<'a> {
    pub epic: &'a str,
    pub group: &'a Group,
    pub findings: Vec<(Reference, &'a Finding)>,
    /// What [`outlived`] tells of each finding.
    pub outlived: BTreeMap<Reference, Vec<String>>,
    pub waits: Waits,
}

impl Repaired<'_> {
    /// Whether the driver's words on the group stay on this machine: one of its
    /// findings is private, or they are about security themselves.
    #[must_use]
    pub fn is_private(&self) -> bool {
        let texts: Vec<&str> = self.group.texts().collect();
        self.findings.iter().any(|(_, it)| it.private) || is_private(&texts.join("\n"), [])
    }

    fn outlived(&self, reference: &Reference) -> &[String] {
        self.outlived.get(reference).map_or(&[], Vec::as_slice)
    }

    /// The line by which its issue is known.
    #[must_use]
    pub fn marker(&self) -> String {
        marker(self.epic, &self.group.findings)
    }

    /// A file for each finding whose text, or whose group's, the issue withholds:
    /// its name and what the step's owner reads in it. None for a finding whose
    /// text isn't here.
    #[must_use]
    pub fn kept_back(&self) -> Vec<(String, String)> {
        if !self.is_private() {
            return Vec::new();
        }
        let mut group = format!(
            "\nWhy one repair:\n\n{}\nWhere:\n\n",
            cited(&self.group.why)
        );
        for lines in &self.group.changes {
            let _ = writeln!(group, "- `{lines}`");
        }
        if self.group.changes.is_empty() {
            group.push_str(UNGROUPED);
        }
        for need in &self.group.needs {
            let _ = write!(
                group,
                "\nIt builds on another repair:\n\n{}",
                cited(&need.what)
            );
        }
        let each = self.findings.iter().filter_map(|(reference, finding)| {
            let (name, text) = private_text(reference, finding, self.outlived(reference))?;
            Some((name, text + &group))
        });
        each.collect()
    }

    /// The title and the text of its issue.
    ///
    /// # Errors
    /// A text whose secrets can't be taken out.
    pub fn issue(&self, beside: &Beside) -> Result<(String, String), String> {
        let private = self.is_private();
        let title = if private {
            format!("Repair {}", names(&self.group.findings))
        } else {
            // Whole first: a part of a secret isn't known as one.
            redacted(&self.group.title)?.chars().take(TITLE).collect()
        };
        let mut text = format!(
            "This is a child of {}. It repairs what the epic's final review found.\n\n{COUNT}{}\n",
            epic_for(self.epic, &self.group.project),
            self.findings.len()
        );
        if !private {
            let _ = write!(text, "\n## Why one repair\n\n{}", cited(&self.group.why));
            for (at, (issue, what)) in beside.blocked_by.iter().enumerate() {
                let heading = if at == 0 { "\n## Blocked by\n\n" } else { "" };
                let _ = write!(text, "{heading}{issue}:\n\n{}", cited(what));
            }
        }
        if !private && let Some((issue, why)) = &beside.related {
            let _ = write!(text, "\n## Related\n\n- {issue}, not used here: {why}\n");
        }
        let told = self.told(ROOM)?;
        let _ = write!(text, "\n## Findings\n\n{told}");
        Ok((redacted(&title)?.trim().to_owned(), redacted(&text)?))
    }

    /// `body`, the text of an unstarted child's issue, with these findings added,
    /// so that it has `count`. `None` when it has no room for them. A body that
    /// has them already is not changed.
    ///
    /// # Errors
    /// A text whose secrets can't be taken out.
    pub fn added_to(&self, body: &str, count: usize) -> Result<Option<String>, String> {
        let marker = self.marker();
        if body.lines().any(|line| line == marker) {
            return Ok(Some(body.to_owned()));
        }
        let room = (ROOM + 10_000).saturating_sub(body.len());
        if room < LEAST * self.findings.len() {
            return Ok(None);
        }
        let mut text = String::new();
        if !body.lines().any(|line| line.starts_with(COUNT)) {
            let _ = writeln!(text, "{COUNT}{count}\n");
        }
        for line in body.trim_end().lines() {
            if line.starts_with(COUNT) {
                let _ = writeln!(text, "{COUNT}{count}");
            } else {
                let _ = writeln!(text, "{line}");
            }
        }
        let _ = write!(
            text,
            "\n## Findings added before the start\n\n{}",
            self.told(room - room / 4)?
        );
        redacted(&text).map(Some)
    }

    /// The comment on an issue that repairs these findings already, or that is
    /// used for them.
    ///
    /// # Errors
    /// A text whose secrets can't be taken out.
    pub fn comment(&self) -> Result<String, String> {
        redacted(&format!(
            "This issue repairs what the final review of {} found.\n\n## Findings\n\n{}",
            epic_for(self.epic, &self.group.project),
            self.told(ROOM)?
        ))
    }

    /// As [`Self::comment`], on the issue of an unstarted child, which then has `count`
    /// findings.
    ///
    /// # Errors
    /// A text whose secrets can't be taken out.
    pub fn added_comment(&self, count: usize) -> Result<String, String> {
        Ok(format!("{COUNT}{count}\n\n{}", self.comment()?))
    }

    /// The findings in at most `room` bytes, where they lie, what shows their
    /// repair, and the marker.
    fn told(&self, room: usize) -> Result<String, String> {
        let private = self.is_private();
        let mut blocks = Vec::new();
        let mut proofs = Vec::new();
        for (reference, finding) in &self.findings {
            blocks.push(redacted(&block(
                reference,
                finding,
                self.outlived(reference),
                finding.private,
            ))?);
            let told = finding.told.as_ref().filter(|_| !finding.private);
            let proof = told.map_or("as its private text says.", |told| told.due.proof.as_str());
            proofs.push(redacted(&format!(
                "**{}**\n\n{}",
                reference.name(),
                cited(proof)
            ))?);
        }
        let cut = fit_in(blocks.iter_mut().chain(&mut proofs).collect(), room);
        let mut text = blocks.join("\n");
        if cut {
            text.push_str("\nThe findings are cut to fit, where `…` stands at their end. The epic's review has them whole.\n");
        }
        if private {
            let _ = writeln!(text, "\n{WHERE}\n\n{PLACES_KEPT}");
        } else if !self.group.changes.is_empty() {
            let _ = write!(text, "\n{WHERE}\n\n");
            for lines in &self.group.changes {
                let _ = writeln!(text, "- `{lines}`");
            }
        }
        let _ = write!(
            text,
            "\n## Acceptance\n\nA test for each finding fails without its repair. What shows a real repair:\n\n{}\n{}\n{}\n",
            proofs.join("\n"),
            self.waits.line(self.epic),
            self.marker()
        );
        Ok(text)
    }
}

/// A path of this machine to a folder of a loop or a run, whatever lies above it.
static RUN_PATHS: LazyLock<Regex> = LazyLock::new(|| {
    let (start, part) = (r"(^|[^A-Za-z0-9_./-])", r#"[^/\s"\\]+/"#);
    let of_temp = r"(?:private/)?(?:tmp|var/folders/[^/\s]+/[^/\s]+/T)/";
    let name = r"[A-Za-z0-9_.-]";
    let of_run = format!(r"(?:loop-{name}+|{name}*\d{{8}}T\d{{6}}Z{name}*)");
    Regex::new(&format!(
        r"(?m){start}/(?:{of_temp}(?:{part})*?implement-epic/{name}+|(?:{part})*?implement-epic/{of_run})"
    ))
    .expect("static path regex must compile")
});

/// `text` for an issue: without secrets and the paths of this machine.
fn redacted(text: &str) -> Result<String, String> {
    let text = RUN_PATHS.replace_all(text, "$1<TMPDIR>");
    redact_issue_text_outbound(&redact_sensitive_paths(&text)).map_err(|error| error.to_string())
}

/// Whether the issue with the text `body` keeps back what it is about. One that doesn't
/// show all of `findings`, those of `epic` that its step repairs, says too little to tell
/// that it doesn't.
#[must_use]
pub fn keeps_back(body: &str, epic: &str, project: &str, findings: &[Reference]) -> bool {
    let shown: BTreeSet<Reference> = (marked_ever(body, epic, project).into_iter())
        .map(|(_, it)| it)
        .collect();
    (body.lines()).any(|line| [PLACES_KEPT, TEXT_KEPT].contains(&line.trim_end()))
        || !findings.iter().all(|it| shown.contains(it))
}

/// Whether the issue with the text `body` withholds what `finding` says.
#[must_use]
pub fn withholds(body: &str, finding: &Reference) -> bool {
    let heading = format!("### {}, ", finding.name());
    let mut lines = body.lines().filter(|line| !line.trim().is_empty());
    while let Some(line) = lines.next() {
        if line.starts_with(&heading) {
            return lines.next().is_some_and(|it| it.trim_end() == TEXT_KEPT);
        }
    }
    false
}

/// One finding, without its text when it is `withheld`.
fn block(reference: &Reference, finding: &Finding, outlived: &[String], withheld: bool) -> String {
    let heading = format!("### {}, {}", reference.name(), severity(finding.severity));
    let Some(told) = finding.told.as_ref().filter(|_| !withheld) else {
        return format!("{heading}\n\n{TEXT_KEPT}\n");
    };
    let due = &told.due;
    let title = told.title.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut text = format!(
        "{heading}: {title}\n\nWhat was seen:\n\n{}\nWhat the repair must achieve:\n\n{}",
        cited(&due.failure),
        cited(&due.required)
    );
    for one in outlived {
        let _ = write!(
            text,
            "\nAn earlier repair didn't hold, {one}. The defect was found again after it. Find out why before you repair it anew.\n"
        );
    }
    for one in &told.fell_short {
        // What is private is in a file of this machine alone.
        let why = if finding.private {
            &one.why
        } else {
            one.told()
        };
        let cycle = one.cycle;
        let _ = write!(
            text,
            "\nWhy it isn't met yet, by the check of the repairs of cycle {cycle}. What had landed before that check isn't enough:\n\n{}",
            cited(why)
        );
    }
    for case in &due.cases {
        let _ = write!(text, "\nA case to cover:\n\n{}", cited(case));
    }
    for one in &due.evidence {
        let _ = write!(text, "\nEvidence:\n\n{}", cited(&shown(one)));
    }
    let settled = if told.repair.needs_check() {
        "The repair, chosen by the driver, so that its result is checked once more:"
    } else {
        "The repair that was agreed:"
    };
    let _ = write!(text, "\n{settled}\n\n{}", cited(told.repair.text()));
    text
}

/// The private file of one finding whose group isn't known here, `None` when its
/// text isn't either.
#[must_use]
pub fn kept_alone(
    reference: &Reference,
    finding: &Finding,
    outlived: &[String],
) -> Option<(String, String)> {
    let (name, text) = private_text(reference, finding, outlived)?;
    Some((name, format!("{text}\nWhere:\n\n{UNGROUPED}")))
}

fn private_text(
    reference: &Reference,
    finding: &Finding,
    outlived: &[String],
) -> Option<(String, String)> {
    let told = finding.told.as_ref()?;
    let text = format!(
        "# Private: this goes into no issue, PR, commit or comment\n\n{}\nWhat shows a real repair:\n\n{}",
        block(reference, finding, outlived, false),
        cited(&told.due.proof)
    );
    Some((private_file(&reference.name()), text))
}

/// The step with its issue, PRs and state.
fn told_step(step: &Step) -> String {
    let mut text = step.name.clone();
    for one in step.issue.iter().chain(&step.mr) {
        let _ = write!(text, ", {one}");
    }
    let _ = write!(text, ", {}", step.state);
    text
}

/// What a check said, without its words where they are `private`.
fn verdict(done: bool, why: &str, private: bool) -> String {
    if done {
        return "; checked: it holds".to_owned();
    }
    if private {
        return "; checked: it doesn't hold".to_owned();
    }
    let why = why.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("; checked: it doesn't hold: {why}")
}

/// The last operation that was to take `defect` away in `project`, with its steps in
/// `table` and what its check said. Empty where there is none.
fn remedied(
    (defect, project): (&ItemId, &str),
    private: bool,
    (resolution, state): (&Resolution, &State),
    table: &StateTable,
) -> String {
    let is_of = |it: &&Open| it.key() == (defect, project);
    let all = state.series.iter().flatten().flat_map(|it| &it.operations);
    let own =
        all.filter(|it| it.choice != Choice::Document && it.targets.iter().any(|it| is_of(&it)));
    let Some(last) = own.max_by_key(|it| it.number) else {
        return String::new();
    };
    let private = private
        || last
            .targets
            .iter()
            .filter(is_of)
            .any(|it| it.finding.private);
    let mut text = format!("; then `{}` in the resolution", last.choice);
    for step in &table.steps {
        let names = repaired_by(step);
        if names
            .iter()
            .any(|it| it.is_remedied() && it.round == last.number && it.project == project)
        {
            let _ = write!(text, ": {}", told_step(step));
        }
    }
    let held = resolution
        .events
        .iter()
        .rev()
        .find_map(|event| match event {
            Event::Checked {
                number, conditions, ..
            } if *number == last.number => conditions
                .iter()
                .find(|it| (&it.defect, it.project.as_str()) == (defect, project)),
            _ => None,
        });
    text += &match (held, &last.outcome) {
        (Some(it), _) => verdict(it.done, &it.why, private),
        (None, Some(Outcome::Unlanded(_))) => "; it changed nothing".to_owned(),
        (None, _) => "; not checked".to_owned(),
    };
    text
}

/// What became of each finding of `all`, a line each.
///
/// A line has the step that repairs it in `table`, with its issue, PRs and state, and what
/// the last of the `checks` on it said. A private one is named without its words and the
/// checker's, so its line tells no more than its number. What `resolution` did about it
/// afterwards stands behind that.
///
/// # Errors
/// A resolution whose events don't follow from each other.
pub fn traced(
    all: &[Findings],
    table: &StateTable,
    checks: &[Verified],
    resolution: &Resolution,
) -> Result<Vec<String>, String> {
    let state = resolution.state()?;
    let left = state.account().left;
    let mut lines = Vec::new();
    for record in all {
        for finding in &record.findings {
            let name = record.reference(finding.number);
            let told = finding.told.as_ref().filter(|_| !finding.private);
            let mut line = name.to_string();
            if finding.private {
                line += " (private)";
            }
            if let Some(told) = told {
                let _ = write!(line, " \"{}\"", told.title);
            }
            let step = table
                .steps
                .iter()
                .find(|it| repaired_by(it).contains(&name));
            let of = (finding.known_as(), name.project.as_str());
            let mut after = remedied(of, finding.private, (resolution, &state), table);
            if left
                .iter()
                .any(|it| (it.name.as_str(), it.project.as_str()) == (of.0.as_str(), of.1))
            {
                after += "; it stays, as told below";
            }
            let Some(step) = step else {
                let where_to = if after.is_empty() { "" } else { " in a cycle" };
                lines.push(format!("{line}: no repair{where_to}{after}"));
                continue;
            };
            let _ = write!(line, ": {}", told_step(step));
            let mut conditions = checks.iter().flat_map(|it| &it.conditions);
            match conditions.rfind(|it| it.finding == name) {
                None => line += "; not checked",
                Some(it) => line += &verdict(it.done, &it.why, finding.private),
            }
            lines.push(line + &after);
        }
    }
    Ok(lines)
}

#[cfg(test)]
mod tests;
