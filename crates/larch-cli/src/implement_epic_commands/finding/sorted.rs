//! `found-sorted` (#9990): file the older defects that the independent judge
//! of a step's rounds sent to be filed, each through `found` and each once.
//!
//! The session agent runs it, since a filing adds a step; it reads the
//! disposition records and asks the owner nothing.

use super::file_found;
use crate::implement_epic_commands::{
    FoundArgs, Outcome, Run, StepOnlyArgs, Verb, binding::with_forge, named_step,
    read_optional_file, round_inputs, write_atomic,
};
use larch_core::{
    implement_epic::{
        checks::Files,
        forge::RunForge,
        found::{AGAINST_NONE, FoundKind},
        inputs,
        sorting::record::{self, Older},
        table::project_of,
    },
    redact_issue_text_outbound,
    review_engine::{
        claims::Inventory,
        subject::{ClaimRef, Unit},
    },
};
use std::{fmt::Write as _, path::Path};

/// One `<round> <claim> <issue>` row, tab-separated, for each filing that is
/// recorded.
const ROWS_FILE: &str = "sorted.tsv";

pub fn found_sorted(args: &StepOnlyArgs) -> Verb {
    let run = Run::open(&args.run)?;
    with_forge(&run.epic(), async |forge, _| {
        file_sorted(forge, &run, &args.step).await
    })
}

/// The recorded issue of `older`, if any.
fn row<'a>(rows: &'a str, older: &Older) -> Option<&'a str> {
    let key = format!("{}\t{}\t", older.round, older.claim.id);
    rows.lines().find_map(|line| line.strip_prefix(&key))
}

/// What the step's records send to be filed and no row records yet, and why a
/// record tells nothing.
///
/// # Errors
/// The step's files or the rows cannot be read.
fn due(dir: &Path) -> Result<(Vec<Older>, Vec<String>), String> {
    let (mut older, unread) = record::older(&round_inputs::trusted(dir)?);
    let rows = read_optional_file(&dir.join(ROWS_FILE))?;
    older.retain(|one| row(&rows, one).is_none());
    Ok((older, unread))
}

/// What `record` tells the session agent of step `name`: how many older
/// defects `found-sorted` still has to file, and each record that tells
/// nothing.
pub fn due_lines(dir: &Path, name: &str) -> Vec<String> {
    let (older, unread) = match due(dir) {
        Ok(due) => due,
        Err(why) => (Vec::new(), vec![why]),
    };
    let mut lines: Vec<String> = unread.iter().map(|why| format!("unread {why}")).collect();
    if !older.is_empty() {
        lines.push(format!(
            "older {}: file them with found-sorted --step {name}",
            older.len()
        ));
    }
    lines
}

/// The record of round `round`.
fn bound_to(files: &Files, round: u32) -> Result<inputs::Inputs, String> {
    inputs::of_round(files, round)?
        .ok_or_else(|| format!("round {round} has no record of its inputs"))
}

/// File each older defect of step `name` in the project of its round's first
/// PR, where the round's files are posted, against no merged step.
///
/// A stop between a filing and its row files nothing twice: the filing bears
/// the claim's marker, by which `found` knows it.
///
/// # Errors
/// A round's record of another step, before anything is filed, and what
/// `found` refuses; what was filed before stays recorded.
pub async fn file_sorted(forge: &dyn RunForge, run: &Run, name: &str) -> Verb {
    run.protocol()?;
    named_step(&run.table()?, name)?;
    let dir = run.step_dir(name)?;
    let files = round_inputs::trusted(&dir)?;
    let (all, unread) = record::older(&files);
    let mut lines: Vec<String> = unread.iter().map(|why| format!("unread {why}")).collect();
    // Before anything is filed: another step's files would file in its project.
    for older in &all {
        let bound = bound_to(&files, older.round)?;
        if bound.step != name {
            return Err(format!(
                "{} is of step {}, not of {name}: nothing was filed",
                inputs::Inputs::file(older.round),
                bound.step
            ));
        }
    }
    for older in all {
        let bound = bound_to(&files, older.round)?;
        let pr = &bound.prs.first().ok_or("the round names no PR")?.reference;
        lines.extend(file_one(forge, run, (name, pr), &older).await?);
    }
    Ok(Outcome::ok(lines))
}

/// File what the judge of protocol 3 sent to be filed for step `name` in a round
/// of `inventory` (#9553), as [`file_sorted`] does it: each defect once. Those
/// held back beside a kept claim wait for settlement, which says what it
/// `released`. What is about security goes to no forge: a line names it, and it
/// stays in the review's own record.
///
/// # Errors
/// Claims not sorted to the end, another step's, before anything is filed, and
/// what `found` refuses; what was filed before stays recorded.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "protocol 3's one command, #9738, is its first caller"
    )
)]
pub async fn file_judged(
    forge: &dyn RunForge,
    run: &Run,
    name: &str,
    (inventory, released): (&Inventory, Option<&[&ClaimRef]>),
) -> Verb {
    run.protocol()?;
    named_step(&run.table()?, name)?;
    let step = name.to_owned();
    if inventory.place.unit != (Unit::Child { step }) || inventory.place.subject != run.epic() {
        return Err(format!(
            "the claims are of {}, not of step {name}: nothing was filed",
            inventory.place
        ));
    }
    let pr = &inventory
        .revisions
        .first()
        .ok_or("the round names no PR")?
        .of;
    let mut lines = Vec::new();
    for one in record::to_file(inventory, released)? {
        if one.private {
            let (round, id) = (one.older.round, &one.older.claim.id);
            lines.push(format!(
                "private {round} {id}: about security, so not filed"
            ));
        } else {
            lines.extend(file_one(forge, run, (name, pr), &one.older).await?);
        }
    }
    Ok(Outcome::ok(lines))
}

/// File `older`, found while `pr` was reviewed, or tell the issue it has.
async fn file_one(
    forge: &dyn RunForge,
    run: &Run,
    (name, pr): (&str, &str),
    older: &Older,
) -> Result<Vec<String>, String> {
    let path = run.step_dir(name)?.join(ROWS_FILE);
    let mut rows = read_optional_file(&path)?;
    let id = &older.claim.id;
    if let Some(issue) = row(&rows, older) {
        return Ok(vec![format!("kept {} {id} {issue}", older.round)]);
    }
    let project = project_of(pr).ok_or_else(|| format!("`{pr}` names no project"))?;
    let marker = older.marker(&run.epic(), name);
    let judged: Vec<String> = (older.line.lines())
        .map(|line| format!("`{}`", line.replace('`', "'")))
        .collect();
    let text = format!(
        "{}\n\nFound while {pr} was reviewed: older than that change, so not repaired there. The independent judge of the review's findings says:\n\n{}\n\n{marker}\n",
        older.claim.texts.join("\n\n").trim(),
        judged.join("\n\n"),
    );
    let redacted = |text: &str| redact_issue_text_outbound(text).map_err(|why| why.to_string());
    let args = FoundArgs {
        run: run.dir.clone(),
        kind: "bug".to_owned(),
        step: name.to_owned(),
        project: project.to_owned(),
        title: redacted(&older.title())?.trim().to_owned(),
        against: Some(AGAINST_NONE.to_owned()),
        marker: Some(marker),
        ..FoundArgs::default()
    };
    let done = file_found(forge, run, &args, FoundKind::Bug, &redacted(&text)?).await?;
    let issue = done
        .lines
        .first()
        .and_then(|line| line.split('\t').nth(1))
        .ok_or("found named no issue")?;
    if !rows.is_empty() && !rows.ends_with('\n') {
        rows.push('\n');
    }
    let _ = writeln!(rows, "{}\t{id}\t{issue}", older.round);
    write_atomic(&path, &rows)?;
    Ok(done.lines)
}
