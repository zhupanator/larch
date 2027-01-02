//! What a child's review sends to be filed once it has ended (#9565, #9738): the older
//! defects that lie outside the step's work.
//!
//! It holds up no agreement. Where an open issue may be the defect, or the review's
//! words can't be published, the session's agent says so in a file, and the same
//! command goes on with that.

use crate::{
    implement_epic_commands::{
        Run,
        binding::with_forge,
        finding::judged::{
            Due, Looked, file_judged,
            of_epic::{Sent, is_waiting},
        },
        named_step, read_optional_file,
        recovering::earlier_dirs,
        relocating,
        repair_children::has_private,
        review_first::child_panel,
        round_files::write_durable,
    },
    review_engine_commands::{
        child_rounds::{Child, folder},
        settling::SORTED,
    },
};
use larch_core::{
    implement_epic::{forge::RunForge, relocation::rename_project, sorting::record::is_private},
    read_optional_text,
    review_engine::{
        claims::Sorting,
        subject::{Place, Unit},
    },
};
use std::path::{Path, PathBuf};

/// What of it waits for the session's agent, in the step's directory.
const OLDER: &str = "older.md";

/// In the step's directory: its PRs were asked for the review that no run of the loop
/// has, and it didn't come back. Why not, where it is there.
const SOUGHT: &str = "older-sought";

/// The step's directories in the runs of the loop, the newest last.
fn dirs(run: &Run, step: &str) -> Result<Vec<PathBuf>, String> {
    let mut dirs = earlier_dirs(run, step)?;
    dirs.push(run.dir.join("steps").join(step));
    Ok(dirs)
}

/// Why the review of `step` is only on another machine, if [`seek`] was told so.
///
/// # Errors
/// It can't be read.
pub fn elsewhere(run: &Run, step: &str) -> Result<Option<String>, String> {
    for dir in dirs(run, step)?.iter().rev() {
        if let Some(why) = read_optional_text(&dir.join(SOUGHT))? {
            return Ok(Some(why).filter(|it| !it.is_empty()));
        }
    }
    Ok(None)
}

/// Whether `step` has a PR, and no run of the loop has a review of it or has asked the
/// PR for one: what it sent to be filed is unknown.
///
/// # Errors
/// A record that can't be read.
pub fn is_missing(run: &Run, step: &str) -> Result<bool, String> {
    if named_step(&run.table()?, step)?.mr.is_empty() {
        return Ok(false);
    }
    let moves = relocating::moves(run)?;
    for dir in dirs(run, step)? {
        let is_here = !loaded(&dir, &run.epic(), step, &moves)?.rounds().is_empty();
        if is_here || read_optional_text(&dir.join(SOUGHT))?.is_some() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Bring the review of `step` back from its PR where it [`is_missing`].
///
/// # Errors
/// The forge can't be read, or a file can't be read or written: it is missing still.
pub async fn seek(forge: &dyn RunForge, run: &Run, step: &str) -> Result<(), String> {
    if !is_missing(run, step)? {
        return Ok(());
    }
    let why = child_panel::restored(forge, run, step).await?.err();
    if is_missing(run, step)? {
        let why = why.unwrap_or_default();
        write_durable(&run.step_dir(step)?, SOUGHT, why.as_bytes(), None)?;
    }
    Ok(())
}

/// What the review of `step` sends to be filed, by the newest run of the loop that has
/// claims of it: the session that ends an epic has seldom reviewed its steps.
///
/// # Errors
/// A record that can't be read.
pub fn sent(run: &Run, step: &str) -> Result<Vec<Sent>, String> {
    let dirs = dirs(run, step)?;
    let moves = relocating::moves(run)?;
    // What lies beside a private finding can tell of it.
    let private = has_private(run, step)?;
    for dir in dirs.iter().rev() {
        let child = loaded(dir, &run.epic(), step, &moves)?;
        let rounds = child.rounds().iter();
        let judged = rounds.filter_map(|of| {
            let contest = of.contest.as_ref();
            Some((of.claims.as_ref()?, of.settlement.as_ref(), contest))
        });
        let all = judged
            // A step may be dropped before its claims are settled.
            .filter(|(claims, ..)| claims.sorting != Sorting::Pending)
            .map(|(claims, settled, contest)| {
                let talk = folder(dir, claims.place.round);
                let mut filings = Due::of(claims, settled.map(|it| (it, &[][..])))?.filings;
                for one in &mut filings {
                    // So can the fact that its owner brought against it.
                    let facts = contest.iter().flat_map(|it| it.items());
                    let own = facts.filter(|it| it.item.as_str() == one.older.claim.id);
                    one.private |= private || own.into_iter().any(|it| is_private(&it.fact, []));
                }
                let one = Sent {
                    filings,
                    claims: claims.clone(),
                    report: talk.join(SORTED),
                    talk,
                };
                one.renamed(&moves)
            })
            .collect::<Result<Vec<_>, String>>()?;
        if !all.is_empty() {
            return Ok(all);
        }
    }
    Ok(Vec::new())
}

/// The review of `step` in `dir`. Before one of `moves` it names the epic as it was.
fn loaded(dir: &Path, epic: &str, step: &str, moves: &[(String, String)]) -> Result<Child, String> {
    let of = |subject: &str| {
        let unit = Unit::Child {
            step: step.to_owned(),
        };
        let place = Place {
            subject: subject.to_owned(),
            unit,
            round: 1,
        };
        Child::load(dir, &place)
    };
    let mut name = epic.to_owned();
    let mut found = of(&name);
    for (from, to) in moves.iter().rev() {
        if found.is_ok() {
            break;
        }
        name = rename_project(&name, to, from);
        found = of(&name).or(found);
    }
    found
}

/// File what is to be filed of the ended review of `step`, a line for each, and keep
/// the lines that wait for the session's agent in [`OLDER`].
///
/// # Errors
/// A record that can't be read, and a forge error. The same again repeats nothing.
pub fn filed(run: &Run, step: &str, looked: &[Looked]) -> Result<Vec<String>, String> {
    let all = sent(run, step)?;
    if let Some(one) = (looked.iter()).find(|it| !all.iter().any(|sent| sent.due().has(it))) {
        return Err(format!(
            "`## {} {}`: the review sends no such defect to be filed",
            one.round, one.claim
        ));
    }
    let mut lines = Vec::new();
    let mut open = Vec::new();
    for sent in &all {
        let mut own = with_forge(&run.epic(), async |forge, _| {
            file_judged(forge, run, &sent.due(), looked).await
        })?
        .lines;
        let waits: Vec<_> = own.iter().filter(|it| is_waiting(it)).cloned().collect();
        if !waits.is_empty() {
            let read = sent.read();
            open.extend(waits.into_iter().chain(read.clone()));
            own.extend(read);
        }
        lines.extend(own);
    }
    let mut text = open.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    write_durable(&run.step_dir(step)?, OLDER, text.as_bytes(), None)?;
    Ok(lines)
}

/// Keep for the session's agent why the filing of the ended review failed.
///
/// # Errors
/// It can't be written.
pub(super) fn unfiled(dir: &Path, why: &str) -> Result<(), String> {
    write_durable(dir, OLDER, format!("failed {why}\n").as_bytes(), None)
}

/// What waits in the step's directory `dir` for the session's agent, a line each.
///
/// # Errors
/// It can't be read.
pub fn waiting(dir: &Path) -> Result<Vec<String>, String> {
    let text = read_optional_file(&dir.join(OLDER))?;
    Ok(text.lines().map(str::to_owned).collect())
}
