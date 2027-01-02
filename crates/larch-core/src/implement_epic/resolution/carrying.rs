//! What an operation of the resolution is to others: the children that make it, the
//! check of what they landed, and the texts by which people are told of a harm that
//! is left (#9568).

use super::{Event, Held, Operation, Series, State};
use crate::{
    implement_epic::{
        epic_check::{
            Confirmed, cause, landed_as, left_due, left_harms, note_leaves, note_left, told,
        },
        epic_snapshot::{Carried, is_kept_private},
        fell_short::{FellShort, is_kept, said},
        going_on::Harm,
        grand_review::{Finding, Findings, Reference, Told, operation},
        phases::mark_of,
        repair_children::redacted,
        sorting::record::is_private,
        table::{epic_for, epic_mark, one_line, project_of},
    },
    review_engine::{
        checked::Verdict,
        grouping::{Group, Grouping, Lines, Need, On},
        left::Cause,
        localizing::{Audience, project_in},
        record::Record,
        remedies::{Choice, Note, Open, Plan, plans},
        repairs::{Due, Repairs},
        subject::{ItemId, Party, Place, Revision, Severity, Unit},
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

/// The children of one operation, one for each project that changes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Handed {
    pub findings: Vec<Findings>,
    pub grouping: Grouping,
}

/// What one project changes.
struct Part<'a> {
    project: &'a str,
    title: &'a str,
    what: String,
    changes: &'a [Lines],
    needs: &'a [(String, String)],
    private: bool,
}

fn severity(all: &[Open]) -> Severity {
    let all = all.iter().map(|it| it.finding.severity);
    all.max().unwrap_or(Severity::Blocking)
}

const fn grade(severity: Severity) -> &'static str {
    match severity {
        Severity::Critical => "critical",
        Severity::Blocking => "blocking",
    }
}

/// How the line begins by which the issue that tells a harm is known.
const LEFT: &str = "<!-- larch:epic-left X";

impl Operation {
    /// What `project` is told of the harm that is left there. Only of a harm's
    /// documentation.
    #[must_use]
    pub fn note(&self, project: &str) -> Option<&Note> {
        let mut leaving = self.weighed.iter().filter_map(|it| it.leaving.as_ref());
        let mut notes = leaving.next()?.notes.iter();
        notes.find(|it| it.project == project)
    }

    /// The projects where something is left, and whether only the private file may
    /// tell of it there.
    #[must_use]
    pub fn told_in(&self) -> Vec<(String, bool)> {
        let mut all: Vec<(String, bool)> = Vec::new();
        for one in &self.targets {
            if all.iter().any(|(it, _)| *it == one.project) {
                continue;
            }
            let mut own = self.targets.iter().filter(|it| it.project == one.project);
            let texts = self.note(&one.project).map_or_else(String::new, |it| {
                format!("{}\n{}\n{}", it.title, it.effect, it.mitigation)
            });
            let private = own.any(|it| it.finding.private) || is_private(&texts, []);
            all.push((one.project.clone(), private));
        }
        all
    }

    /// What the checks said that found the targets in `project` still open, for the child
    /// that changes something there.
    #[must_use]
    pub fn fell_short(&self, project: &str) -> Vec<FellShort> {
        let mut all: Vec<FellShort> = Vec::new();
        // A note in the docs meets no condition.
        if self.choice == Choice::Document {
            return all;
        }
        let own = self.targets.iter().filter(|it| it.project == project);
        let told = own.filter_map(|it| it.finding.told.as_ref());
        for one in told.flat_map(|it| &it.fell_short) {
            if !all.contains(one) {
                all.push(one.clone());
            }
        }
        all
    }

    fn parts(&self, of: &Series) -> Vec<Part<'_>> {
        if self.choice != Choice::Document {
            let private = of.has_private() || self.targets.iter().any(|it| it.finding.private);
            let all = plans(&self.weighed, self.choice);
            // Nobody may learn from one project's text what the others keep.
            let text = |it: &Plan| format!("{}\n{}", it.title, it.what);
            let private = private || all.iter().any(|it| is_private(&text(it), []));
            let each = all.iter().map(|plan| {
                let mut what = plan.what.clone();
                if !plan.reverts.is_empty() {
                    let _ = write!(what, "\nTake back: {}", plan.reverts.join(", "));
                }
                Part {
                    project: &plan.project,
                    title: &plan.title,
                    what,
                    changes: &plan.changes,
                    needs: &plan.needs,
                    private,
                }
            });
            return each.collect();
        }
        let public = self.told_in().into_iter().filter(|(_, private)| !private);
        let public = public.filter(|(project, _)| !self.noted.contains(project));
        let notes = public.filter_map(|(project, _)| self.note(&project));
        let each = notes.map(|note| Part {
            project: &note.project,
            title: &note.title,
            what: format!(
                "Tell users of it where they would look. What fails: {}\nWhat a user can do: {}",
                note.effect, note.mitigation
            ),
            changes: &note.changes,
            needs: &[],
            private: false,
        });
        each.collect()
    }

    /// The children that make this operation of `of` in `epic`, whose branches stand at
    /// `revisions`. The same operation always gives the same ones. `None` when it
    /// changes no project.
    ///
    /// # Errors
    /// A project without a branch.
    pub fn children(
        &self,
        of: &Series,
        epic: &str,
        revisions: &[Revision],
    ) -> Result<Option<Handed>, String> {
        let place = operation(epic, self.number);
        let defect = ItemId::new(&format!("x{}", self.number))?;
        let (mut findings, mut groups) = (Vec::new(), Vec::new());
        let parts = self.parts(of);
        let numbers: BTreeMap<&str, u32> = parts.iter().map(|it| it.project).zip(1..).collect();
        for (number, part) in (1..).zip(parts) {
            let own = self.targets.iter().filter(|it| it.project == part.project);
            let own = own.filter(|it| !it.unworded);
            let own: Vec<&Due> = own
                .filter_map(|it| it.finding.told.as_ref())
                .map(|it| &it.due)
                .collect();
            let each = |of: fn(&Due) -> &str, none: &str| {
                let all: Vec<&str> = own.iter().map(|it| of(it)).collect();
                if all.is_empty() {
                    none.to_owned()
                } else {
                    all.join("\n")
                }
            };
            let (required, proof, cases) = if self.choice == Choice::Document {
                (
                    "The docs name the effect and what a user can do".to_owned(),
                    "The text says both, at a place where users of the part look".to_owned(),
                    Vec::new(),
                )
            } else {
                (
                    each(|it| &it.required, "The change is made as the repair says"),
                    each(|it| &it.proof, "A test that fails without the change"),
                    cases(&own),
                )
            };
            let finding = Finding {
                number: 1,
                defect: defect.clone(),
                first: None,
                severity: severity(&self.targets),
                private: part.private,
                told: Some(Box::new(Told {
                    title: part.title.to_owned(),
                    due: Due {
                        cause: Cause::Item(defect.clone()),
                        severity: severity(&self.targets),
                        failure: each(|it| &it.failure, part.title),
                        required,
                        cases,
                        proof,
                        evidence: own.iter().flat_map(|it| it.evidence.clone()).collect(),
                    },
                    repair: part.what.clone(),
                    fell_short: self.fell_short(part.project),
                })),
            };
            let is_own = |it: &&Revision| project_in(&it.of).as_deref() == Some(part.project);
            let record = Findings {
                place: place.clone(),
                review: None,
                project: part.project.to_owned(),
                revisions: revisions.iter().filter(is_own).cloned().collect(),
                findings: vec![finding],
            };
            record.check()?;
            groups.push(Group {
                number,
                project: part.project.to_owned(),
                title: part.title.to_owned(),
                findings: vec![record.reference(1)],
                why: part.what,
                lines: 0,
                changes: part.changes.to_vec(),
                needs: (part.needs.iter())
                    .filter_map(|(on, what)| {
                        Some(Need {
                            on: On::Group(*numbers.get(on.as_str())?),
                            what: what.clone(),
                        })
                    })
                    .collect(),
                joins: None,
                same: None,
            });
            findings.push(record);
        }
        if groups.is_empty() {
            return Ok(None);
        }
        let grouping = Grouping {
            place,
            by: Party::new("driver")?,
            full: true,
            groups,
        };
        Ok(Some(Handed { findings, grouping }))
    }

    /// The line by which the issue that tells `project` of `epic`'s harm is known.
    #[must_use]
    pub fn marker(&self, epic: &str, project: &str) -> String {
        format!("{LEFT}{} in {} -->", self.number, epic_mark(epic, project))
    }

    /// Whether `text` is an issue that tells a harm which a lost review of `epic` left: one
    /// before its `review`.
    #[must_use]
    pub fn is_left_before(text: &str, epic: &str, review: u32) -> bool {
        let marks = text.lines().filter(|it| it.starts_with(LEFT));
        let mut marks = marks.filter_map(|it| mark_of(it, epic));
        marks.any(|(_, of)| of < review)
    }

    /// The exit criteria that stay unmet and that `project` may read of: those of the
    /// epic without its name where the epic is of another one.
    fn unmet<'a>(&'a self, of: &'a Series, epic: &str, project: &str) -> Vec<&'a str> {
        let leaving = self.weighed.iter().filter_map(|it| it.leaving.as_ref());
        let all = leaving.flat_map(|it| &it.unmet).chain(&of.unmet);
        let mut all: Vec<&str> = all.map(|it| &**it).collect();
        all.sort_unstable();
        all.dedup();
        let of_project = |id: &str| id.split(':').next().and_then(project_of) == Some(project);
        let told = all.into_iter().filter_map(|id| {
            let own = id.strip_prefix(epic).and_then(|it| it.strip_prefix(':'));
            own.filter(|_| !of_project(epic))
                .or_else(|| (own.is_some() || of_project(id)).then_some(id))
        });
        told.collect()
    }

    /// Each thing that is left in `project`, the harm of `of` apart from what its
    /// remedies did, and the criteria.
    fn left(&self, of: &Series, epic: &str, project: &str) -> String {
        let mut text = String::from("\n## What is left\n\n");
        for one in self.targets.iter().filter(|it| it.project == project) {
            let name = one.key().0;
            let of_harm = of.harm.open.iter().any(|it| it.key().0 == name);
            let kind = if of_harm {
                "the harm itself"
            } else {
                "brought by what was tried"
            };
            let title = one.finding.told.as_ref().filter(|_| !one.unworded);
            let title = title.map_or_else(String::new, |it| format!(": {}", one_line(&it.title)));
            let grade = grade(one.finding.severity);
            let _ = writeln!(text, "- `{name}`, {grade}, {kind}{title}");
        }
        let unmet = self.unmet(of, epic, project);
        if !unmet.is_empty() {
            text.push_str("\n## Exit criteria that stay unmet\n\n");
            for id in unmet {
                let _ = writeln!(text, "- `{id}`");
            }
        }
        text
    }

    /// The title and the text of the issue outside the epic that tells `project` of
    /// the harm of `of`. A reason that is private stays out of it, and each one where a
    /// defect of `of` is private, or was, or where the project isn't `alone`: then nobody
    /// said of which one a reason tells.
    ///
    /// # Errors
    /// No note for the project, and a text whose secrets can't be taken out.
    pub fn issue(
        &self,
        of: &Series,
        (epic, project): (&str, &str),
        alone: bool,
        marker: &str,
    ) -> Result<(String, String), String> {
        let note = self.note(project);
        let note = note.ok_or_else(|| format!("nobody said what {project} is told"))?;
        let own = self.targets.iter().filter(|it| it.project == project);
        let own: Vec<Open> = own.cloned().collect();
        let grade = grade(severity(&own));
        let mut text = format!(
            "The final review of {} left this harm.\n\nSeverity: {grade}\n\n## What fails\n\n{}\n\n## What you can do\n\n{}\n",
            epic_for(epic, project),
            note.effect,
            note.mitigation
        );
        text.push_str(&self.left(of, epic, project));
        let _ = write!(
            text,
            "\n## Why it is left\n\nEvery choice was judged, in this order. Leaving it does less harm than what else can still be done.\n\n"
        );
        // They are in words for the whole epic, and nothing tells of which project.
        let mut read = of.harm.open.iter().chain(&self.targets);
        let alone = alone && !read.any(Open::is_untold);
        let fits = |it: &str| alone && !of.has_private() && !is_private(it, []);
        for (short, whole) in of.lines() {
            let told = if fits(&whole) { whole } else { short };
            let _ = writeln!(text, "- {}", one_line(&told));
        }
        let leaving = self.weighed.iter().find_map(|it| it.leaving.as_ref());
        if let Some(remains) = leaving.map(|it| &it.remains).filter(|it| fits(it)) {
            let _ = writeln!(text, "\nWhat remains: {remains}");
        }
        let _ = writeln!(text, "\n{marker}");
        let title = redacted(&note.title)?;
        let text = redacted(&text)?;
        Ok((title.trim().to_owned(), text))
    }

    /// All that is known of the harm of `of` in `project`, for the private file.
    #[must_use]
    pub fn private_file(&self, of: &Series, epic: &str, project: &str) -> String {
        let mut text = format!("{PRIVATE_TITLE}{project}\n");
        if let Some(note) = self.note(project) {
            let _ = write!(
                text,
                "\n{}\n\nWhat fails: {}\n\nWhat a user can do: {}\n",
                note.title, note.effect, note.mitigation
            );
        }
        text.push_str(&self.left(of, epic, project));
        for one in self.targets.iter().filter(|it| it.project == project) {
            let _ = writeln!(text, "\n## {}\n", one.key().0);
            if let Some(told) = &one.finding.told {
                let _ = writeln!(
                    text,
                    "{}\n\nFailure: {}\nRequired: {}",
                    told.title, told.due.failure, told.due.required
                );
            }
        }
        let _ = write!(text, "{TRIED}{}", of.history());
        text
    }
}

/// How an [`Operation::private_file`] begins, and what its last part is called.
const PRIVATE_TITLE: &str = "# Left in ";
const TRIED: &str = "\n## What was tried\n\n";

/// The project that `text`, a whole [`Operation::private_file`], is about, by the name
/// of the day when it was written.
#[must_use]
pub fn private_project(text: &str) -> Option<&str> {
    let (project, rest) = text.strip_prefix(PRIVATE_TITLE)?.split_once('\n')?;
    rest.contains(TRIED).then_some(project)
}

/// What the check of an operation reads, frozen before its first call.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Owing {
    pub place: Place,
    /// Each target branch: from what was read before to what is read now.
    pub revisions: Vec<Revision>,
    pub prs: Vec<String>,
    /// What the operation had to take away.
    pub targets: Vec<Open>,
    /// The epic's exit criteria: id and text.
    pub criteria: Vec<(String, String)>,
    /// What the reviews of its children left.
    pub left: Vec<Carried>,
    /// What those reviews left without a repair, which is settled.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub leaves: Vec<Carried>,
    /// The PRs that other operations landed, each with its commits if they are known.
    pub beside: Vec<String>,
    /// The title and description of each of `prs`, by its reference.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub described: BTreeMap<String, String>,
    /// Whether the review of a step that landed for it is kept on this machine.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub kept: bool,
    /// What those of its children say that changed nothing and hold a check wrong.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disputed: Vec<String>,
}

impl Record for Owing {
    const KIND: &'static str = "review-epic-operation";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        let is_empty = self.prs.is_empty() || self.targets.is_empty() || self.revisions.is_empty();
        match self.place.unit {
            Unit::Resolution { .. } if !is_empty => self.place.check(),
            _ => Err(format!("{} has nothing of its own to check", self.place)),
        }
    }
}

const TARGET: &str = "target";
const EXIT: &str = "exit";

impl Owing {
    /// Whether something that is kept on this machine is among what it reads.
    #[must_use]
    pub fn is_kept(&self) -> bool {
        self.kept
            || self.targets.iter().any(|it| it.finding.private)
            || self.left.iter().any(|it| is_kept_private(&it.id))
    }

    /// The conditions as the checkers get them.
    ///
    /// # Errors
    /// A target whose text isn't on this machine.
    pub fn repairs(&self) -> Result<Repairs, String> {
        let head = &self.revisions.first().ok_or("no revision is read")?.head;
        let prs = self.prs.join(", ");
        let (mut due, mut answers) = (Vec::new(), Vec::new());
        for (number, one) in (1..).zip(&self.targets) {
            let told = one.finding.told.as_ref();
            let told = told.ok_or_else(|| format!("{} has no text here", one.key().0))?;
            let one = Due {
                cause: cause(TARGET, number)?,
                ..told.due.clone()
            };
            let cases = one.all_cases().len();
            let mut change = "It had to take this harm away, by whatever change".to_owned();
            if !told.fell_short.is_empty() {
                let _ = write!(change, "\n{}", said(&told.fell_short));
            }
            answers.push(landed_as(head, &prs, cases, &change));
            due.push(one);
        }
        for (number, (id, text)) in (1..).zip(&self.criteria) {
            due.push(Due {
                cause: cause(EXIT, number)?,
                severity: Severity::Blocking,
                failure: format!("The exit criterion {id} of the epic may not hold"),
                required: text.clone(),
                cases: Vec::new(),
                proof: "This asks for no repair. Answer `done` when the code as it is now meets the criterion, or when no code can show it, and say which. Else it is `not done`, and name what is missing".to_owned(),
                evidence: Vec::new(),
            });
            let change = "It may have changed whether the epic meets this";
            answers.push(landed_as(head, &prs, 1, change));
        }
        for (number, one) in (1..).zip(&self.left) {
            let (asks, change) = left_due(one, number)?;
            answers.push(landed_as(head, &prs, asks.all_cases().len(), &change));
            due.push(asks);
        }
        Ok(Repairs {
            place: self.place.clone(),
            revisions: self.revisions.clone(),
            due,
            answers,
            only_repairs: false,
        })
    }

    /// What the checkers are told, as their `note.md`.
    #[must_use]
    pub fn note(&self) -> String {
        let mut text = format!(
            "# What you check\n\nAfter the final review of an epic a harm was left, and these PRs landed to take it away, to switch it off or to take a change back: {}. The code is that of the target branches after that. Judge each condition there, whatever the review of a child said of it. Then look for serious defects that these PRs brought. Say of each defect that was there before them that it is older. Other work can have landed as well.\n\n",
            self.prs.join(", ")
        );
        for (number, one) in (1..).zip(&self.targets) {
            let (name, project) = one.key();
            let _ = writeln!(text, "- `{TARGET}-{number}`: {name} in {project}");
        }
        for (number, (id, _)) in (1..).zip(&self.criteria) {
            let _ = writeln!(text, "- `{EXIT}-{number}`: {id}");
        }
        if !self.beside.is_empty() {
            let _ = writeln!(
                text,
                "\nThese PRs landed for other harms, and each has a check of its own: {}. Raise no defect that one of them alone brought. The history of each tree in `trees/` tells their changes apart.",
                self.beside.join(", ")
            );
        }
        for one in &self.disputed {
            let _ = writeln!(text, "\n{one}");
        }
        note_left(&self.left, &mut text);
        note_leaves(&self.leaves, &mut text);
        text
    }

    /// What the check came to, in this order: what else it says of defects that `state`
    /// knows as open, the operation's end, and each defect that is older than it.
    ///
    /// `findings` has what the check told the projects, and `earlier` what they were told
    /// before it.
    ///
    /// # Errors
    /// A condition that nobody judged.
    pub fn events(
        &self,
        number: u16,
        (verdicts, confirmed, findings): (&[Verdict], &[Confirmed], &[Findings]),
        earlier: &[Findings],
        (state, audience): (&State, Audience<'_>),
    ) -> Result<Vec<Event>, String> {
        let mut unmet = Vec::new();
        // A criterion tells of no one target, so its words count for each.
        let mut is_exposed = false;
        for (at, (id, _)) in (1..).zip(&self.criteria) {
            let told = told(verdicts, EXIT, at)?;
            if !told.done {
                unmet.push(id.clone());
                is_exposed |= is_private(&told.why, []);
            }
        }
        let mut conditions = Vec::new();
        for (at, one) in (1..).zip(&self.targets) {
            let told = told(verdicts, TARGET, at)?;
            // The next remedy's child is told why, where its words are told at all.
            let is_named = || {
                is_private(&told.why, [])
                    || !one.unworded && is_kept(&told.why, &one.project, audience.projects)
            };
            conditions.push(Held {
                defect: one.key().0.clone(),
                project: one.project.clone(),
                done: told.done,
                why: told.why.clone(),
                private: !told.done && (self.is_kept() || is_exposed || is_named()),
                // Its checkers read the words of the checks before.
                untold: one.unworded || audience.has_others() || one.is_untold(),
            });
        }
        let mut harms: Vec<(Vec<Open>, bool)> = Vec::new();
        for one in confirmed {
            let told = |all: &[Findings]| {
                let mut last: BTreeMap<&str, &Finding> = BTreeMap::new();
                for record in all {
                    let own = record.findings.iter();
                    let own = own.filter(|it| *it.known_as() == one.defect);
                    last.extend(own.map(|it| (record.project.as_str(), it)));
                }
                let last = last.into_iter().map(|(project, it)| Open {
                    project: project.to_owned(),
                    finding: Finding {
                        private: it.private || one.private,
                        ..it.clone()
                    },
                    unworded: false,
                });
                last.collect::<Vec<_>>()
            };
            let mut open = told(findings);
            if open.is_empty() {
                // It was only repeated, and nobody worded it anew.
                open = told(earlier);
            }
            if open.is_empty() {
                // A focused check found it first.
                open = found_late(&Harm::from(one.clone()), &self.prs, audience);
            }
            harms.push((open, one.older));
        }
        for one in left_harms(&self.left, verdicts)? {
            harms.push((
                found_late(&one, &self.prs, audience),
                one.older || one.unshown,
            ));
        }
        let (mut before, mut regressions, mut after) = (Vec::new(), Vec::new(), Vec::new());
        for (open, older) in harms {
            let open = state.news(open);
            let Some(first) = open.first() else {
                continue;
            };
            let is_open = state.is_open(first.key().0);
            if !older && !is_open {
                regressions.extend(open);
                continue;
            }
            let found = Event::Found {
                harm: super::Harm {
                    open,
                    touches: BTreeSet::new(),
                },
                change: None,
                of: None,
            };
            if is_open {
                before.push(found);
            } else {
                after.push(found);
            }
        }
        before.push(Event::Checked {
            number,
            prs: self.prs.clone(),
            conditions,
            unmet,
            regressions,
        });
        before.extend(after);
        Ok(before)
    }
}

/// The defect `harm` that a check found in the change of `prs`, for each of their
/// projects.
///
/// Only those PRs count that it came with, where that is known. Its words are for all of
/// `audience`: where not everyone there can read what they come from, none is told them.
#[must_use]
pub fn found_late(harm: &Harm, prs: &[String], audience: Audience<'_>) -> Vec<Open> {
    let prs = if harm.prs.is_empty() { prs } else { &harm.prs };
    let mut of: BTreeSet<&str> = prs.iter().filter_map(|it| project_of(it)).collect();
    if of.is_empty() {
        // Nobody can tell which, and it must not get lost.
        of.extend(audience.projects.iter().map(String::as_str));
    }
    let title = harm.why.lines().next().unwrap_or_default();
    // What was settled for it holds, every case of it. `why` also tells what was seen since.
    let due = harm.due.as_deref().cloned().unwrap_or_else(|| Due {
        cause: Cause::Item(harm.defect.clone()),
        severity: harm.severity,
        failure: String::new(),
        required: "It doesn't fail like this any more".to_owned(),
        cases: Vec::new(),
        proof: "A test that fails without the change".to_owned(),
        evidence: Vec::new(),
    });
    let each = of.into_iter().map(|project| Open {
        project: project.to_owned(),
        unworded: audience.has_others(),
        finding: Finding {
            number: 1,
            defect: harm.defect.clone(),
            first: None,
            severity: harm.severity,
            private: harm.private,
            told: Some(Box::new(Told {
                title: title.chars().take(100).collect(),
                due: Due {
                    cause: Cause::Item(harm.defect.clone()),
                    severity: harm.severity,
                    failure: harm.why.clone(),
                    ..due.clone()
                },
                repair: "No repair was settled.".to_owned(),
                fell_short: Vec::new(),
            })),
        },
    });
    each.collect()
}

/// The cases that all of `own` name. What names none has its failure for one.
fn cases(own: &[&Due]) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    if own.iter().any(|it| !it.cases.is_empty()) {
        for case in own.iter().flat_map(|it| it.all_cases()) {
            if !all.contains(case) {
                all.push(case.clone());
            }
        }
    }
    all
}

/// The findings that the child of operation `number` in `project` repairs.
#[must_use]
pub fn repaired(project: &str, epic: &str, number: u16) -> Reference {
    let record = Findings {
        place: operation(epic, number),
        review: None,
        project: project.to_owned(),
        revisions: Vec::new(),
        findings: Vec::new(),
    };
    record.reference(1)
}
