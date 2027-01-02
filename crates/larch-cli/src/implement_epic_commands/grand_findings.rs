//! A round's findings of an epic's final review, posted in each project (#9565)
//! and read back.
//!
//! This is the only place where they reach a forge. Each project's record goes on
//! the epic, where that is an issue of the project, and else on the first issue
//! or PR of a step there. A post that is there never changes: the run's account
//! alone counts, and another record of the same round and project is refused.

use super::{Run, progress, relocating};
use crate::review_engine_commands::keeping::{Keeper, records_of_all};
use larch_core::{
    implement_epic::{
        epic_snapshot::renamed,
        forge::RunForge,
        grand_review::{Findings, FindingsId},
        protocol,
        relocation::names_before,
        table::{StateTable, project_of},
    },
    review_engine::record::{Record as _, RecordRef},
};
use std::collections::BTreeSet;

/// Where the posts of `project` may be, the place for a new one first.
fn homes(table: &StateTable, epic: &str, project: &str) -> Vec<String> {
    let own = |it: &&String| project_of(it) == Some(project);
    let epic = epic.to_owned();
    if own(&&epic) {
        return vec![epic];
    }
    let of_steps = (table.steps.iter()).flat_map(|step| step.issue.iter().chain(&step.mr));
    let mut homes: Vec<String> = Vec::new();
    for one in of_steps.filter(own) {
        if !homes.contains(one) {
            homes.push(one.clone());
        }
    }
    homes
}

/// Post `findings` in their project, unless they are there, and say where. What
/// is private is posted without its text.
///
/// # Errors
/// Another epic's record, a project without a place for it, other findings of
/// the same round there, and a post that nothing shows to be there: done again,
/// it posts nothing twice.
pub async fn publish(
    forge: &dyn RunForge,
    run: &Run,
    keeper: &Keeper<'_>,
    findings: &Findings,
) -> Result<(String, RecordRef), String> {
    if !protocol::keeps_remainders(run.protocol()?) {
        return Err("only a review of protocol 3 posts such findings".to_owned());
    }
    let epic = run.epic();
    if findings.place.subject != epic {
        return Err(format!("the findings are of {}", findings.place));
    }
    let mut public = findings.public()?;
    public.review = Some(progress::review(run)?).filter(|it| *it > 1);
    let moves = relocating::moves(run)?;
    let id = public.id();
    let homes = homes(&run.table()?, &epic, &id.project);
    let new = homes.first().ok_or_else(|| {
        format!(
            "{} has no issue or PR of this epic: nothing was posted",
            id.project
        )
    })?;
    let other = || format!("{id} are posted already with another text, and that never changes");
    for home in &homes {
        match there(forge, (keeper, &moves), home, &id).await?.as_slice() {
            [] => {}
            [(own, name)] if *own == public => return Ok((home.clone(), name.clone())),
            _ => return Err(other()),
        }
    }
    let name = keeper.post_record(forge, new, &public).await?;
    // Another machine may have posted at the same time.
    if there(forge, (keeper, &moves), new, &id).await?.len() == 1 {
        Ok((new.clone(), name))
    } else {
        Err(other())
    }
}

/// The findings that `id` names, as their project shows them. `None` when no post
/// of the run's account holds them, which never says that there are none.
///
/// # Errors
/// Comments that can't be read, and two different records of the round.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "#9569 reads the posted records")
)]
pub async fn read(
    forge: &dyn RunForge,
    run: &Run,
    keeper: &Keeper<'_>,
    id: &FindingsId,
) -> Result<Option<Findings>, String> {
    let moves = relocating::moves(run)?;
    for home in homes(&run.table()?, &run.epic(), &id.project) {
        let mut all = there(forge, (keeper, &moves), &home, id).await?;
        if all.len() > 1 {
            return Err(format!("{home} has two records of {id}"));
        }
        if let Some((findings, _)) = all.pop() {
            return Ok(Some(findings));
        }
    }
    Ok(None)
}

/// The findings of each lost review of the epic that its projects show. None for its
/// first one.
///
/// # Errors
/// Comments that can't be read.
pub async fn before(forge: &dyn RunForge, run: &Run) -> Result<Vec<Findings>, String> {
    let (review, mut all) = (progress::review(run)?, Vec::new());
    if review == 1 {
        return Ok(all);
    }
    let (table, epic, moves) = (run.table()?, run.epic(), relocating::moves(run)?);
    let of_steps = table
        .steps
        .iter()
        .flat_map(|it| it.issue.iter().chain(&it.mr));
    let projects = std::iter::once(&epic).chain(of_steps);
    let projects: BTreeSet<&str> = projects.filter_map(|it| project_of(it)).collect();
    for project in projects {
        for home in homes(&table, &epic, project) {
            for named in names(&epic, &moves) {
                for (one, _) in records_of_all::<Findings>(forge, &named, &home).await? {
                    let one = renamed(&one, &moves)?;
                    if one.place.subject == epic
                        && one.review.unwrap_or(1) < review
                        && !all.contains(&one)
                    {
                        all.push(one);
                    }
                }
            }
        }
    }
    Ok(all)
}

/// The records of `id` at `home`, by the names of today. One that was posted before
/// one of `moves` has the epic's name of that day.
async fn there(
    forge: &dyn RunForge,
    (keeper, moves): (&Keeper<'_>, &[(String, String)]),
    home: &str,
    id: &FindingsId,
) -> Result<Vec<(Findings, RecordRef)>, String> {
    let mut all: Vec<(Findings, RecordRef)> = Vec::new();
    for subject in &names(keeper.subject, moves) {
        let keeper = Keeper { subject, ..*keeper };
        for (one, name) in keeper.records_on::<Findings>(forge, home).await? {
            let one = renamed(&one, moves)?;
            if one.id() == *id && !all.iter().any(|(_, it)| *it == name) {
                all.push((one, name));
            }
        }
    }
    Ok(all)
}

/// `epic` and the names that it had before `moves`: another project's record has only a
/// digest of the one it was written under.
fn names(epic: &str, moves: &[(String, String)]) -> Vec<String> {
    let mut all = vec![epic.to_owned()];
    all.extend(names_before(epic, moves));
    all
}
