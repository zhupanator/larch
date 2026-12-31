//! What an operation of the resolution is to others: the children that make it, the
//! check of what they landed, and the texts by which people are told of a harm that
//! is left (#9568).

use super::{Event, Held, Operation, State};
use crate::{
    implement_epic::{
        epic_check::{Confirmed, landed_as},
        going_on::Harm,
        grand_review::{Finding, Findings, Reference, Repair, Told, operation},
        sorting::record::is_private,
        table::project_of,
    },
    redact_issue_text_outbound,
    review_engine::{
        checked::Verdict,
        grouping::{Group, Grouping, Lines},
        left::Cause,
        localizing::{project_in, stays_in},
        record::Record,
        remedies::{Choice, Note, Open, plans},
        repairs::{Due, Repairs},
        subject::{ItemId, Party, Place, Revision, Severity, Unit},
    },
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fmt::Write as _};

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
    private: bool,
}

fn severity(all: &[Open]) -> Severity {
    let all = all.iter().map(|it| it.finding.severity);
    all.max().unwrap_or(Severity::Blocking)
}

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

    fn parts(&self) -> Vec<Part<'_>> {
        if self.choice != Choice::Document {
            let private = self.targets.iter().any(|it| it.finding.private);
            let each = plans(&self.weighed, self.choice).iter().map(|plan| {
                let mut what = plan.what.clone();
                if !plan.reverts.is_empty() {
                    let _ = write!(what, "\nTake back: {}", plan.reverts.join(", "));
                }
                Part {
                    project: &plan.project,
                    title: &plan.title,
                    what,
                    changes: &plan.changes,
                    private,
                }
            });
            return each.collect();
        }
        let public = self.told_in().into_iter().filter(|(_, private)| !private);
        let notes = public.filter_map(|(project, _)| self.note(&project));
        let each = notes.map(|note| Part {
            project: &note.project,
            title: &note.title,
            what: format!(
                "Tell users of it where they would look. What fails: {}\nWhat a user can do: {}",
                note.effect, note.mitigation
            ),
            changes: &note.changes,
            private: false,
        });
        each.collect()
    }

    /// The children that make this operation in `epic`, whose branches stand at
    /// `revisions`. The same operation always gives the same ones. `None` when it
    /// changes no project.
    ///
    /// # Errors
    /// A project without a branch.
    pub fn children(&self, epic: &str, revisions: &[Revision]) -> Result<Option<Handed>, String> {
        let place = operation(epic, self.number);
        let defect = ItemId::new(&format!("x{}", self.number))?;
        let (mut findings, mut groups) = (Vec::new(), Vec::new());
        for (number, part) in (1..).zip(self.parts()) {
            let own = self.targets.iter().filter(|it| it.project == part.project);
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
            let (required, proof) = if self.choice == Choice::Document {
                (
                    "The docs name the effect and what a user can do".to_owned(),
                    "The text says both, at a place where users of the part look".to_owned(),
                )
            } else {
                (
                    each(|it| &it.required, "The change is made as the repair says"),
                    each(|it| &it.proof, "A test that fails without the change"),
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
                        cases: Vec::new(),
                        proof,
                        evidence: own.iter().flat_map(|it| it.evidence.clone()).collect(),
                    },
                    repair: Repair::Agreed {
                        text: part.what.clone(),
                    },
                })),
            };
            let is_own = |it: &&Revision| project_in(&it.of).as_deref() == Some(part.project);
            let record = Findings {
                place: place.clone(),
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
                needs: Vec::new(),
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

    /// The line by which the issue that tells `epic`'s harm is known.
    #[must_use]
    pub fn marker(&self, epic: &str) -> String {
        format!("<!-- larch:epic-left X{} in {epic} -->", self.number)
    }

    /// The exit criteria that stay unmet and that `project` may read of.
    fn unmet(&self, epic: &str, project: &str) -> Vec<&str> {
        let leaving = self.weighed.iter().filter_map(|it| it.leaving.as_ref());
        let mut all: Vec<&str> = leaving.flat_map(|it| &it.unmet).map(|it| &**it).collect();
        all.sort_unstable();
        all.dedup();
        all.retain(|id| {
            id.strip_prefix(epic).is_some_and(|it| it.starts_with(':'))
                || (id.split(':').next()).and_then(project_of) == Some(project)
        });
        all
    }

    /// The title and the text of the issue outside the epic that tells `project` of
    /// the harm.
    ///
    /// # Errors
    /// No note for the project, and a text whose secrets can't be taken out.
    pub fn issue(&self, epic: &str, project: &str) -> Result<(String, String), String> {
        let note = self.note(project);
        let note = note.ok_or_else(|| format!("nobody said what {project} is told"))?;
        let own = self.targets.iter().filter(|it| it.project == project);
        let own: Vec<Open> = own.cloned().collect();
        let grade = match severity(&own) {
            Severity::Critical => "critical",
            Severity::Blocking => "blocking",
        };
        let mut text = format!(
            "The final review of epic {epic} left this harm. No remedy that is left does less harm than the harm itself.\n\nSeverity: {grade}\n\n## What fails\n\n{}\n\n## What you can do\n\n{}\n",
            note.effect, note.mitigation
        );
        let unmet = self.unmet(epic, project);
        if !unmet.is_empty() {
            text.push_str("\n## Exit criteria that stay unmet\n\n");
            for id in unmet {
                let _ = writeln!(text, "- `{id}`");
            }
        }
        let _ = writeln!(text, "\n{}", self.marker(epic));
        let redacted = |text: &str| redact_issue_text_outbound(text);
        let title = redacted(&note.title).map_err(|error| error.to_string())?;
        let text = redacted(&text).map_err(|error| error.to_string())?;
        Ok((title.trim().to_owned(), text))
    }

    /// All that is known of the harm in `project`, for the private file. `history`
    /// is what was tried.
    #[must_use]
    pub fn private_file(&self, project: &str, history: &str) -> String {
        let mut text = format!("{PRIVATE_TITLE}{project}\n");
        if let Some(note) = self.note(project) {
            let _ = write!(
                text,
                "\n{}\n\nWhat fails: {}\n\nWhat a user can do: {}\n",
                note.title, note.effect, note.mitigation
            );
        }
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
        let _ = write!(text, "\n## What was tried\n\n{history}");
        text
    }
}

/// How an [`Operation::private_file`] begins.
pub const PRIVATE_TITLE: &str = "# Left in ";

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
}

impl Record for Owing {
    const KIND: &'static str = "review-epic-operation";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        let ours = matches!(self.place.unit, Unit::Resolution { .. });
        if !ours || self.prs.is_empty() || self.targets.is_empty() || self.revisions.is_empty() {
            return Err(format!("{} has nothing of its own to check", self.place));
        }
        self.place.check()
    }
}

const TARGET: &str = "target";
const EXIT: &str = "exit";

fn cause(kind: &str, number: usize) -> Result<Cause, String> {
    ItemId::new(&format!("{kind}-{number}")).map(Cause::Item)
}

impl Owing {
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
            let change = "It had to take this harm away, by whatever change";
            answers.push(landed_as(head, &prs, cases, change));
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
        Ok(Repairs {
            place: self.place.clone(),
            revisions: self.revisions.clone(),
            due,
            answers,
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
        text
    }

    /// What the check came to: the operation's end, and each defect that is older
    /// than it and that `state` doesn't know.
    ///
    /// # Errors
    /// A condition that nobody judged, and a defect that no project was told of.
    pub fn events(
        &self,
        number: u16,
        (verdicts, confirmed, findings): (&[Verdict], &[Confirmed], &[Findings]),
        state: &State,
    ) -> Result<(Event, Vec<Vec<Open>>), String> {
        let judged = |kind: &str, number: usize| {
            let cause = cause(kind, number)?;
            let own = verdicts.iter().find(|it| it.cause == cause);
            own.ok_or_else(|| format!("nobody judged {cause}"))
        };
        let mut conditions = Vec::new();
        for (at, one) in (1..).zip(&self.targets) {
            let told = judged(TARGET, at)?;
            conditions.push(Held {
                defect: one.key().0.clone(),
                project: one.project.clone(),
                done: told.done,
                why: told.why.clone(),
            });
        }
        let mut unmet = Vec::new();
        for (at, (id, _)) in (1..).zip(&self.criteria) {
            if !judged(EXIT, at)?.done {
                unmet.push(id.clone());
            }
        }
        let (mut regressions, mut older) = (Vec::new(), Vec::new());
        for one in confirmed.iter().filter(|it| !state.is_open(&it.defect)) {
            let mut open = Vec::new();
            for record in findings {
                let own = record.findings.iter();
                let own = own.filter(|it| *it.known_as() == one.defect);
                open.extend(own.map(|it| Open {
                    project: record.project.clone(),
                    finding: it.clone(),
                }));
            }
            if open.is_empty() {
                return Err(format!("no project was told of {}", one.defect));
            }
            if one.older {
                older.push(open);
            } else {
                regressions.extend(open);
            }
        }
        let checked = Event::Checked {
            number,
            prs: self.prs.clone(),
            conditions,
            unmet,
            regressions,
        };
        Ok((checked, older))
    }
}

/// The defect `harm` that a check found in the change of `prs`, for each of their
/// projects. Nobody worded it for one of them, so a text that tells of another of
/// `projects` stays private.
#[must_use]
pub fn found_late(harm: &Harm, prs: &[String], projects: &[String]) -> Vec<Open> {
    let of: BTreeSet<&str> = prs.iter().filter_map(|it| project_of(it)).collect();
    let stays = |project: &&str| stays_in("it", project, (&[&harm.why], &[]), projects).is_ok();
    let private = harm.private || !of.iter().all(stays);
    let title = harm.why.lines().next().unwrap_or_default();
    let each = of.into_iter().map(|project| Open {
        project: project.to_owned(),
        finding: Finding {
            number: 1,
            defect: harm.defect.clone(),
            first: None,
            severity: harm.severity,
            private,
            told: Some(Box::new(Told {
                title: title.chars().take(100).collect(),
                due: Due {
                    cause: Cause::Item(harm.defect.clone()),
                    severity: harm.severity,
                    failure: harm.why.clone(),
                    required: "It doesn't fail like this any more".to_owned(),
                    cases: Vec::new(),
                    proof: "A test that fails without the change".to_owned(),
                    evidence: Vec::new(),
                },
                repair: Repair::Open {
                    why: "no repair was settled".to_owned(),
                },
            })),
        },
    });
    each.collect()
}

/// The findings that the child of operation `number` in `project` repairs.
#[must_use]
pub fn repaired(project: &str, epic: &str, number: u16) -> Reference {
    let record = Findings {
        place: operation(epic, number),
        project: project.to_owned(),
        revisions: Vec::new(),
        findings: Vec::new(),
    };
    record.reference(1)
}
