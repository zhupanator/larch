//! The children of an epic that repair its final review's findings (#9566).
//!
//! Which child repairs a finding stands in the note of that child's step,
//! `repairs C1-R1-F1 C1-R1-F3`. The note is part of the epic's posted state, so
//! any session on any machine finds it. The issue has a marker line with the same
//! names: it tells an issue that was filed and that no step records yet.

use super::{
    forge::Issue,
    grand_review::{Finding, Findings, Reference, Repair},
    lift::{note_parts, with_note},
    sorting::record::{fit_in, is_private},
    table::{StateTable, Step, StepState, project_of},
};
use crate::{
    redact_issue_text_outbound,
    review_engine::{
        asking::{cited, severity, shown},
        checked::Verdict,
        grouping::{Child, Group, Lines},
        left::Cause,
        subject::{ItemId, Place},
    },
};
use std::{collections::BTreeMap, fmt::Write as _};

const ENTRY: &str = "repairs ";
const MARK: &str = "<!-- implement-epic:repairs ";
const COUNT: &str = "Findings to repair: ";
const WHERE: &str = "## Where";
/// The bytes of findings that an issue has room for beside its other text.
const ROOM: usize = 50_000;
/// The least room in which a finding can still be told.
const LEAST: usize = 2_000;
/// The most characters of a title.
const TITLE: usize = 200;

fn names<'a>(findings: impl IntoIterator<Item = &'a Reference>) -> String {
    let all: Vec<String> = findings.into_iter().map(Reference::name).collect();
    all.join(" ")
}

/// `note` with the `findings` that its step repairs as well.
#[must_use]
pub fn noted(note: &str, findings: &[Reference]) -> String {
    with_note(note, &format!("{ENTRY}{}", names(findings)))
}

/// The findings that `step` repairs.
#[must_use]
pub fn repaired_by(step: &Step) -> Vec<Reference> {
    let Some(project) = step.issue.as_deref().and_then(project_of) else {
        return Vec::new();
    };
    let mut all: Vec<Reference> = Vec::new();
    for entry in note_parts(&step.note).filter_map(|it| it.strip_prefix(ENTRY)) {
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

/// A finding of the round that has no child yet.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Left<'a> {
    /// To be grouped.
    Group(Reference, &'a Finding),
    /// The same defect was found before in this cycle, and this step repairs it.
    Again(Reference, &'a Finding, String),
    /// No repair is possible: it stays open.
    Open(Reference),
    /// Its text is private and on another machine.
    Untold(Reference),
}

/// What of the findings at `place` no step of `table` repairs yet. `all` are the
/// findings of every round, whole.
#[must_use]
pub fn left<'a>(all: &'a [Findings], place: &Place, table: &StateTable) -> Vec<Left<'a>> {
    let mut held: BTreeMap<Reference, &str> = BTreeMap::new();
    for step in &table.steps {
        held.extend(
            repaired_by(step)
                .into_iter()
                .map(|it| (it, step.name.as_str())),
        );
    }
    // A cycle's rounds read the same frozen code.
    let cycle = |it: &&Findings| it.place.same_unit(place);
    let mut before: BTreeMap<(&str, &ItemId), &str> = BTreeMap::new();
    for record in all.iter().filter(cycle) {
        for finding in &record.findings {
            if let Some(step) = held.get(&record.reference(finding.number)) {
                let defect = finding.first.as_ref().unwrap_or(&finding.defect);
                before.insert((&record.project, defect), step);
            }
        }
    }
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
            found.push(if open {
                Left::Open(reference)
            } else if let Some(step) = before.get(&(&record.project, first)) {
                Left::Again(reference, finding, (*step).to_owned())
            } else if finding.told.is_none() {
                Left::Untold(reference)
            } else {
                Left::Group(reference, finding)
            });
        }
    }
    found
}

/// The repairs in `table` that aren't merged, `issues` being their issues.
#[must_use]
pub fn unmerged(table: &StateTable, issues: &[Issue]) -> Vec<Child> {
    let mut all = Vec::new();
    for step in table.steps.iter().filter(|it| !it.state.is_finished()) {
        let findings = repaired_by(step);
        let (Some(first), Some(issue)) = (findings.first(), &step.issue) else {
            continue;
        };
        let read = issues.iter().find(|it| it.reference == *issue);
        all.push(Child {
            step: step.name.clone(),
            project: first.project.clone(),
            title: read.map(|it| it.title.clone()).unwrap_or_default(),
            findings,
            changes: read.and_then(|it| changes_in(&it.body)),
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
pub struct Repaired<'a> {
    pub epic: &'a str,
    pub group: &'a Group,
    pub findings: Vec<(Reference, &'a Finding)>,
}

impl Repaired<'_> {
    /// Whether the driver's words on the group stay on this machine: one of its
    /// findings is private, or they are about security themselves.
    #[must_use]
    pub fn is_private(&self) -> bool {
        let texts: Vec<&str> = self.group.texts().collect();
        self.findings.iter().any(|(_, it)| it.private) || is_private(&texts.join("\n"), [])
    }

    /// The line by which its issue is known.
    #[must_use]
    pub fn marker(&self) -> String {
        marker(self.epic, &self.group.findings)
    }

    /// The texts of its private findings, for the step's owner alone.
    #[must_use]
    pub fn kept_back(&self) -> Option<String> {
        if !self.is_private() {
            return None;
        }
        let mut text = format!(
            "# Private: this goes into no issue, PR, commit or comment\n\n{}\n",
            self.group.why
        );
        for (reference, finding) in &self.findings {
            let _ = write!(text, "\n{}", block(reference, finding, false));
        }
        Some(text)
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
            self.group.title.chars().take(TITLE).collect()
        };
        let mut text = format!(
            "This is a child of epic {}. It repairs what the epic's final review found.\n\n{COUNT}{}\n",
            self.epic,
            self.findings.len()
        );
        if !private {
            let _ = write!(text, "\n## Why one repair\n\n{}", cited(&self.group.why));
            for (at, (issue, what)) in beside.blocked_by.iter().enumerate() {
                let heading = if at == 0 { "\n## Blocked by\n\n" } else { "" };
                let _ = write!(text, "{heading}{issue}:\n\n{}", cited(what));
            }
        }
        if let Some((issue, why)) = &beside.related {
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
            "This issue repairs what the final review of epic {} found.\n\n## Findings\n\n{}",
            self.epic,
            self.told(ROOM)?
        ))
    }

    /// The findings in at most `room` bytes, where they lie, what shows their
    /// repair, and the marker.
    fn told(&self, room: usize) -> Result<String, String> {
        let private = self.is_private();
        let mut blocks = Vec::new();
        let mut proofs = Vec::new();
        for (reference, finding) in &self.findings {
            blocks.push(redacted(&block(reference, finding, finding.private))?);
            let proof = match finding.told.as_ref().filter(|_| !finding.private) {
                Some(told) => told.due.proof.as_str(),
                None => "as its private text says.",
            };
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
            let _ = writeln!(text, "\n{WHERE}\n\nKept private.");
        } else if !self.group.changes.is_empty() {
            let _ = write!(text, "\n{WHERE}\n\n");
            for lines in &self.group.changes {
                let _ = writeln!(text, "- `{lines}`");
            }
        }
        let _ = write!(
            text,
            "\n## Acceptance\n\nA test for each finding fails without its repair. What shows a real repair:\n\n{}\n{}\n",
            proofs.join("\n"),
            self.marker()
        );
        Ok(text)
    }
}

fn redacted(text: &str) -> Result<String, String> {
    redact_issue_text_outbound(text).map_err(|error| error.to_string())
}

/// One finding, without its text when it is `withheld`.
fn block(reference: &Reference, finding: &Finding, withheld: bool) -> String {
    let heading = format!("### {}, {}", reference.name(), severity(finding.severity));
    let Some(told) = finding.told.as_ref().filter(|_| !withheld) else {
        return format!(
            "{heading}\n\nThis finding is private. The run gives its text to the owner of this child alone. Say nothing of it in a public place.\n"
        );
    };
    let due = &told.due;
    let title = told.title.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut text = format!(
        "{heading}: {title}\n\nWhat was seen:\n\n{}\nWhat the repair must achieve:\n\n{}",
        cited(&due.failure),
        cited(&due.required)
    );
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

/// What became of one finding.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Traced<'a> {
    pub finding: Reference,
    /// The step that repairs it, with its issue, PRs and state.
    pub step: Option<&'a Step>,
    /// The last verdict on its repair.
    pub verdict: Option<&'a Verdict>,
}

/// Each finding of `all` with its repair in `table` and the last of the `verdicts`
/// on it, which stand from first to last.
#[must_use]
pub fn traced<'a>(
    all: &[Findings],
    table: &'a StateTable,
    verdicts: &'a [Verdict],
) -> Vec<Traced<'a>> {
    let mut found = Vec::new();
    for record in all {
        for finding in &record.findings {
            let reference = record.reference(finding.number);
            let holds = |step: &&Step| repaired_by(step).contains(&reference);
            let cause = Cause::Item(finding.defect.clone());
            found.push(Traced {
                step: table.steps.iter().find(holds),
                verdict: verdicts.iter().rfind(|it| it.cause == cause),
                finding: reference,
            });
        }
    }
    found
}

#[cfg(test)]
mod tests;
