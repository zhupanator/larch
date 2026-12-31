//! What each project has to change for a defect of a whole epic (#9565).
//!
//! An epic may land in several projects, and what is posted in one of them holds
//! nothing of another. The settlement speaks of all at once. So the driver says
//! which projects have to change for each defect, and words the finding for each
//! of them alone. In an epic of one project nobody is asked.

use super::{
    asking::{Fields, Request, cited, condition_lines, one_line, sections, severity, shown},
    discussion::Sources,
    position::Condition,
    posted::public,
    record::{Record, RecordRef, write},
    settled::{Choice, Chosen, Item, Settled, Settlement},
    subject::{
        Evidence, EvidenceKind, ItemId, Party, Place, Severity, Unit, check_evidence, distinct,
        filled,
    },
};
use crate::implement_epic::{
    brief::section,
    panel_answer::{CLOSE, Fault, OPEN, no_key_mark, quoted},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fmt::Write as _};

const DRIVER: &str =
    include_str!("../../../../skills/implement-epic/references/v3/grand-driver.md");

/// The project of a frozen tree or of a path in one: `acme~app@main/src/a.rs`
/// is of `acme/app`. Neither a project nor a branch can hold a `~`.
#[must_use]
pub fn project_in(tree: &str) -> Option<String> {
    let (project, _) = tree.split_once('@')?;
    let named = project.contains('~') && !project.contains(['/', ' ']);
    named.then(|| project.replace('~', "/"))
}

/// The projects of every tree that `text` names, whatever stands around them.
pub(crate) fn projects_in(text: &str) -> BTreeSet<String> {
    let of_name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '~' | '.' | '_' | '-');
    let before = text.match_indices('@').map(|(at, _)| &text[..at]);
    let names = before.map(|it| &it[it.trim_end_matches(of_name).len()..]);
    let trees = names.filter(|it| it.contains('~'));
    trees.map(|it| it.replace('~', "/")).collect()
}

/// A settled item that is to be repaired: a defect of the epic.
#[derive(Clone, Copy)]
pub struct Defect<'a> {
    pub item: &'a Item,
    pub severity: Severity,
    pub choice: &'a Choice,
}

/// The defects that `settlement` confirms, in its order.
///
/// # Errors
/// Names one that has no chosen repair, as in a child's review.
pub fn defects(settlement: &Settlement) -> Result<Vec<Defect<'_>>, String> {
    let mut all = Vec::new();
    for item in &settlement.items {
        if let Settled::Repair {
            severity, choice, ..
        } = &item.outcome
        {
            let choice = (choice.as_ref())
                .ok_or_else(|| format!("nobody chose how {} is repaired", item.id))?;
            all.push(Defect {
                item,
                severity: *severity,
                choice,
            });
        }
    }
    Ok(all)
}

/// The driver's words on each defect for each project that has to change.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Locals {
    pub place: Place,
    pub settlement: RecordRef,
    pub by: Party,
    pub items: Vec<Local>,
}

/// One defect as one project is told it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Local {
    pub item: ItemId,
    pub project: String,
    pub title: String,
    /// What goes wrong in this project.
    pub failure: String,
    /// What has to hold in this project in its place.
    pub required: String,
    pub cases: Vec<String>,
    pub proof: String,
    pub evidence: Vec<Evidence>,
    /// This project's part of the chosen repair, or why none is possible.
    pub repair: String,
}

/// The labels of an answer.
const LABELS: [&str; 7] = [
    "title", "failure", "required", "case", "proof", "evidence", "repair",
];

impl Local {
    fn read(fields: &Fields, item: ItemId, project: &str, faults: &mut Vec<String>) -> Self {
        let what = format!("{item} in {project}");
        for (label, _) in (fields.0.iter()).filter(|(label, _)| !LABELS.contains(&label.as_str())) {
            faults.push(format!("{what} takes no `{label}:` line"));
        }
        let mut needed = |label: &str| fields.needed(label, &what, faults);
        Self {
            title: one_line(&needed("title")),
            failure: needed("failure"),
            required: needed("required"),
            proof: needed("proof"),
            repair: needed("repair"),
            cases: fields.all("case").map(str::to_owned).collect(),
            evidence: fields.pieces("evidence", &what, faults),
            item,
            project: project.to_owned(),
        }
    }

    pub(crate) fn texts(&self) -> impl Iterator<Item = &str> {
        let one = [
            &self.title,
            &self.failure,
            &self.required,
            &self.proof,
            &self.repair,
        ];
        let evidence = (self.evidence.iter()).flat_map(|it| [&it.reference, &it.shows]);
        one.into_iter()
            .chain(&self.cases)
            .chain(evidence)
            .map(String::as_str)
    }

    fn check(&self) -> Result<(), String> {
        let what = format!("{} in {}", self.item, self.project);
        for (part, text) in [
            ("project", &self.project),
            ("title", &self.title),
            ("failure", &self.failure),
            ("required result", &self.required),
            ("proof of a repair", &self.proof),
            ("repair", &self.repair),
        ] {
            filled(&what, part, text)?;
        }
        (self.cases.iter()).try_for_each(|case| filled(&what, "case", case))?;
        check_evidence(&what, &self.evidence, true)
    }

    /// Refuse a word of another of the `projects`.
    fn stays_in(&self, projects: &[String]) -> Result<(), String> {
        let what = format!("{} in {}", self.item, self.project);
        let texts: Vec<&str> = self.texts().collect();
        stays_in(&what, &self.project, (&texts, &self.evidence), projects)
    }
}

/// Refuse `texts` and `evidence` that are of another of the `projects` than
/// `own`, whose people are told `what`. In an epic of one project a place that
/// names no tree is that one's.
pub(crate) fn stays_in(
    what: &str,
    own: &str,
    (texts, evidence): (&[&str], &[Evidence]),
    projects: &[String],
) -> Result<(), String> {
    for other in projects.iter().filter(|it| *it != own) {
        if texts.iter().any(|text| names(text, other, own)) {
            return Err(format!(
                "{what} names another project of the epic: say it without that one's name, files and text"
            ));
        }
    }
    let several = projects.iter().any(|it| it != own);
    for one in evidence {
        let of = projects_in(&one.reference);
        let nowhere = of.is_empty() && several && one.kind == EvidenceKind::Code;
        if nowhere || of.iter().any(|it| it != own) {
            return Err(format!(
                "{what}: evidence {} is not in this project's tree",
                quoted(&one.reference)
            ));
        }
    }
    Ok(())
}

/// Whether `text` names the project `other`, by its path or by its tree. `own`,
/// the project that is told, may begin with the other's name.
fn names(text: &str, other: &str, own: &str) -> bool {
    let within = |last: char| last.is_ascii_alphanumeric() || matches!(last, '_' | '-');
    let text = text.to_lowercase();
    let forms = |project: &str| {
        let project = project.to_lowercase();
        [project.replace('/', "~"), project]
    };
    (forms(other).iter().zip(&forms(own))).any(|(other, own)| {
        text.match_indices(other.as_str()).any(|(at, _)| {
            let (before, here) = text.split_at(at);
            let longer = own.starts_with(other.as_str()) && here.starts_with(own.as_str());
            let whole = !here[other.len()..].starts_with(within);
            whole && !longer && !before.ends_with(within)
        })
    })
}

/// Refuse a place that is no round of an epic's final review.
pub(crate) fn of_an_epic(place: &Place) -> Result<(), String> {
    match place.unit {
        Unit::Epic { .. } | Unit::Repairs { .. } | Unit::Resolution { .. } => Ok(()),
        _ => Err(format!(
            "{place} is no round, check or resolution of an epic's review"
        )),
    }
}

impl Record for Locals {
    const KIND: &'static str = "review-epic-locals";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        of_an_epic(&self.place)?;
        if !self.settlement.is_of::<Settlement>(&self.place) {
            return Err("the words are of another round's settlement".to_owned());
        }
        let named = self.items.iter().map(|it| (&it.item, &it.project));
        distinct("a defect in a project", named)?;
        self.items.iter().try_for_each(Local::check)
    }
}

impl Locals {
    /// Refuse words that don't fit `settlement`, whose epic lands in `projects`.
    ///
    /// # Errors
    /// Another settlement, a defect that no project has to change for, an item
    /// that is none, and words of one project in another's.
    pub fn fit(&self, settlement: &Settlement, projects: &[String]) -> Result<(), String> {
        if self.settlement != RecordRef::of(settlement, &write(settlement)?) {
            return Err("the findings were worded for another settlement".to_owned());
        }
        let defects: BTreeSet<&ItemId> = (defects(settlement)?.iter())
            .map(|it| &it.item.id)
            .collect();
        let worded: BTreeSet<&ItemId> = self.items.iter().map(|it| &it.item).collect();
        if let Some(missing) = defects.difference(&worded).next() {
            return Err(format!("{missing} is worded for no project"));
        }
        if let Some(other) = worded.difference(&defects).next() {
            return Err(format!("{other} is no defect to repair"));
        }
        for one in &self.items {
            if !projects.contains(&one.project) {
                return Err(format!("{} lands nothing in {}", self.place, one.project));
            }
            one.stays_in(projects)?;
        }
        Ok(())
    }
}

/// What the driver is asked, `None` when the epic lands in one project or
/// nothing is to be repaired.
///
/// # Errors
/// A condition whose text isn't there.
pub fn request(
    settlement: &Settlement,
    sources: &Sources<'_>,
    projects: &[String],
) -> Result<Option<Request>, String> {
    let defects = defects(settlement)?;
    if projects.len() < 2 || defects.is_empty() {
        return Ok(None);
    }
    let lead = Party::new("driver")?;
    let text = section(DRIVER, "The findings of several projects")?;
    let mut body = format!(
        "# Findings to word\n\nYou speak as `{lead}`.\n\n{}\n\n# The projects\n\n",
        text.replace("{{open}}", OPEN).replace("{{close}}", CLOSE)
    );
    for project in projects {
        let _ = writeln!(body, "- `{project}`");
    }
    body.push_str("\n# The defects\n\n");
    for defect in &defects {
        let item = defect.item;
        let title = title(item, sources).unwrap_or_default();
        let _ = writeln!(body, "## {}. {title}\n", item.id);
        let _ = writeln!(body, "It is {}.\n", severity(defect.severity));
        let mut text = String::new();
        condition_lines(&mut text, &condition(item, sources)?);
        for one in &item.evidence {
            let _ = writeln!(text, "evidence: {}", shown(one));
        }
        if let Chosen::Infeasible { why, .. } = &defect.choice.chosen {
            let _ = writeln!(text, "no repair is possible: {why}");
        } else {
            let repair = defect.choice.repair().unwrap_or_default();
            let _ = writeln!(text, "repair: {repair}");
        }
        let _ = writeln!(body, "{}", cited(&text));
    }
    let items = defects.iter().map(|it| it.item.id.clone()).collect();
    Ok(Some(Request::new(lead, items, &body)))
}

fn condition(item: &Item, sources: &Sources<'_>) -> Result<Condition, String> {
    let Settled::Repair { condition, .. } = &item.outcome else {
        return Err(format!("{} is no defect to repair", item.id));
    };
    sources.condition(condition)
}

/// The title of the first claim of `item`.
#[must_use]
pub fn title(item: &Item, sources: &Sources<'_>) -> Option<String> {
    let first = item.claims.first()?;
    let claim = sources.inventory.claim(&first.claim)?;
    Some(one_line(&claim.title))
}

/// The driver's `answer` to `request`, checked against the settlement.
///
/// # Errors
/// Every fault of its form, or what [`Locals::fit`] refuses, in words that can
/// be told to the driver.
pub fn take(
    request: &Request,
    settlement: &Settlement,
    projects: &[String],
    answer: &str,
) -> Result<Locals, Fault> {
    no_key_mark(answer)?;
    let (sections, mut faults) = sections(request, answer)?;
    let mut items = Vec::new();
    for (heading, fields) in &sections {
        let named = heading.split_once(" in ");
        let named = named.and_then(|(id, project)| Some((ItemId::new(id.trim()).ok()?, project)));
        let Some((item, project)) = named else {
            faults.push(format!("{} is no `<defect> in <project>`", quoted(heading)));
            continue;
        };
        items.push(Local::read(fields, item, project.trim(), &mut faults));
    }
    if !faults.is_empty() {
        return Err(Fault::new(faults.join("; ")));
    }
    let locals = Locals {
        place: settlement.place.clone(),
        settlement: RecordRef::of(settlement, &write(settlement).map_err(Fault::new)?),
        by: request.role.clone(),
        items,
    };
    let locals = public(&locals)?;
    locals.fit(settlement, projects).map_err(Fault::new)?;
    Ok(locals)
}
