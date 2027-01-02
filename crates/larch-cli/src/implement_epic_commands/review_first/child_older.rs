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
        evidence_gate::has_ended_as,
        finding::judged::{
            Due, Looked, file_judged,
            of_epic::{Sent, is_waiting},
        },
        named_step, read_optional_file,
        recovering::{answered_question, earlier_dirs},
        relocating,
        repair_children::has_private,
        review_first::{child_inputs, child_panel},
        round_files::write_durable,
        waitlist::ask_once,
    },
    review_engine_commands::{
        child_rounds::{Child, folder},
        keeping::INPUTS,
        settling::SORTED,
    },
};
use larch_core::{
    implement_epic::{
        deciding,
        forge::{FailureKind, RunForge},
        operator_answers::{DELETED_PR, says_deleted},
        relocation::rename_project,
        remainder_record::{self, Named},
        sorting::record::is_private,
    },
    read_optional_text,
    review_engine::{
        claims::Sorting,
        subject::{Place, Unit},
    },
};
use std::path::{Path, PathBuf};

/// What of it waits for the session's agent, in the step's directory.
const OLDER: &str = "older.md";

/// In the step's directory: this run asked the step's PRs for the review that no run of the
/// loop has whole, and it didn't come back. What is lost by that, where there was one.
const SOUGHT: &str = "older-sought";

/// What is in [`SOUGHT`] where the operator said that the PR was deleted. It is so for
/// every later run too.
const DELETED: &str = "its pull request was deleted";

/// In the step's directory: the review as its PRs brought it back.
const BROUGHT: &str = "older-review";

/// The step's directories in the runs of the loop, the newest last.
fn dirs(run: &Run, step: &str) -> Result<Vec<PathBuf>, String> {
    let mut dirs = earlier_dirs(run, step)?;
    dirs.push(run.dir.join("steps").join(step));
    Ok(dirs)
}

/// Where the review of `step` may be, the newest first.
fn places(run: &Run, step: &str) -> Result<Vec<PathBuf>, String> {
    let newest = dirs(run, step)?.into_iter().rev();
    Ok(newest.flat_map(|it| [it.join(BROUGHT), it]).collect())
}

/// The newest place with the review as `step` names it: one that stopped there may have
/// ended on another machine.
fn whole(run: &Run, step: &str, named: &Named) -> Result<Option<PathBuf>, String> {
    let moves = relocating::moves(run)?;
    for dir in places(run, step)? {
        if let Ok(child) = loaded(&dir, &run.epic(), step, &moves)
            && has_ended_as(named, &child, &moves)?
        {
            return Ok(Some(dir));
        }
    }
    Ok(None)
}

/// What [`SOUGHT`] says for this run: its own, or that of an earlier one which still holds.
fn sought(run: &Run, step: &str) -> Result<Option<String>, String> {
    let own = run.dir.join("steps").join(step);
    for dir in dirs(run, step)?.iter().rev() {
        // What else is lost may be there for a later run.
        let why = read_optional_text(&dir.join(SOUGHT))?;
        if let Some(why) = why.filter(|it| it.is_empty() || it == DELETED || *dir == own) {
            return Ok(Some(why));
        }
    }
    Ok(None)
}

/// Why the review of `step` can't be had here, if [`seek`] found that there is one.
///
/// # Errors
/// It can't be read.
pub fn elsewhere(run: &Run, step: &str) -> Result<Option<String>, String> {
    Ok(sought(run, step)?.filter(|it| !it.is_empty()))
}

/// Whether `step` has a PR, no run of the loop has its whole review, and this run hasn't
/// asked the PR for one, nor an earlier one learned that there is none: what it sent to
/// be filed is unknown.
///
/// # Errors
/// A record that can't be read.
pub fn is_missing(run: &Run, step: &str) -> Result<bool, String> {
    Ok(sought(run, step)?.is_none() && is_lost(run, step)?)
}

/// [`is_missing`], whether the PR was asked or not.
fn is_lost(run: &Run, step: &str) -> Result<bool, String> {
    let table = run.table()?;
    let row = named_step(&table, step)?;
    if row.mr.is_empty() {
        return Ok(false);
    }
    Ok(match remainder_record::of(row) {
        Some(named) => whole(run, step, &named)?.is_none(),
        // They are written last when a review comes back.
        None => !(places(run, step)?.iter()).any(|it| folder(it, 1).join(INPUTS).exists()),
    })
}

/// Bring the review of `step` back from its PR where it [`is_missing`].
///
/// # Errors
/// The forge can't be read, or a file can't be read or written: it is missing still. So it
/// is while the operator hasn't said that a PR which isn't there was deleted.
pub async fn seek(forge: &dyn RunForge, run: &Run, step: &str) -> Result<(), String> {
    if !is_missing(run, step)? {
        return Ok(());
    }
    let table = run.table()?;
    let row = named_step(&table, step)?;
    let has_ended = remainder_record::of(row).is_some();
    let dir = run.step_dir(step)?.join(BROUGHT);
    let (mut why, mut unread, mut gone) = ("", None, Vec::new());
    for pr in &row.mr {
        match child_panel::brought_into(&dir, forge, (run, step), pr).await {
            Ok(Ok(_)) if !is_lost(run, step)? => return Ok(()),
            Ok(Ok(_)) => {}
            Ok(Err(_)) => why = "it is only on the machine that ran the review",
            Err(error) => {
                let now = forge.read_change(pr).await;
                let is_there = now.map_or_else(|it| it.kind != FailureKind::NotFound, |_| true);
                if is_there {
                    unread = Some(format!("{pr}: {error}"));
                } else if has_ended {
                    gone.push(pr);
                }
                // A review that didn't end owes no filing, so a PR that is gone holds nothing.
            }
        }
    }
    if let Some(error) = unread {
        return Err(error);
    }
    // No account can tell a deleted PR from one that it can't read.
    let mut open = Vec::new();
    for pr in &gone {
        open.extend(unsaid(run, step, pr)?);
    }
    if !open.is_empty() {
        return Err(open.join("; "));
    }
    if why.is_empty() && !gone.is_empty() {
        why = DELETED;
    }
    if why.is_empty() && has_ended {
        why = "it is whole neither here nor on its PR";
    }
    write_durable(&run.step_dir(step)?, SOUGHT, why.as_bytes(), None)
}

/// What is still to be said of `pr` of `step`, which the forge doesn't have: nothing once the
/// operator answered that it was deleted. They are asked once.
fn unsaid(run: &Run, step: &str, pr: &str) -> Result<Option<String>, String> {
    let asked = ask_once(run, &[], &question(step, pr)?)?;
    let answer = answered_question(run, &asked);
    if answer.is_ok_and(|(.., answer)| says_deleted(&answer)) {
        return Ok(None);
    }
    Ok(Some(format!(
        "{pr} isn't there: {asked} asks the operator whether it was deleted. Make this call again once they answered, and settle {asked} after it"
    )))
}

/// Whether `pr` of `step` was deleted, as the operator is asked.
fn question(step: &str, pr: &str) -> Result<String, String> {
    let question = format!(
        "Was {pr} deleted? The forge doesn't show it, and no run has the review of the finished step {step}. \"{DELETED_PR}\" gives up the older defects that this review sent to be filed, and lets the epic end. With any other answer it waits."
    );
    deciding::at_wall("access", &question)
}

/// The step whose review the operator's `answer` to the question `why` gives up, while
/// [`seek`] hasn't taken it: settled before, it would do nothing.
///
/// # Errors
/// A record that can't be read.
pub fn gives_up(run: &Run, why: &str, answer: Option<&str>) -> Result<Option<String>, String> {
    if !answer.is_some_and(says_deleted) {
        return Ok(None);
    }
    for step in run.table()?.steps {
        for pr in &step.mr {
            if question(&step.name, pr)? == why && is_missing(run, &step.name)? {
                return Ok(Some(step.name));
            }
        }
    }
    Ok(None)
}

/// What the review of `step` sends to be filed, by the newest run of the loop that has
/// claims of it: the session that ends an epic has seldom reviewed its steps.
///
/// # Errors
/// A record that can't be read.
pub fn sent(run: &Run, step: &str) -> Result<Vec<Sent>, String> {
    let moves = relocating::moves(run)?;
    // What lies beside a private finding can tell of it.
    let private = has_private(run, step)?;
    let table = run.table()?;
    let row = table.get(step);
    let issue = row.and_then(|it| it.issue.clone());
    // One that goes on may have more by now than its row names.
    let done = row.filter(|it| it.state.is_finished());
    let named = done.and_then(remainder_record::of);
    let own = named.as_ref().map(|it| whole(run, step, it)).transpose()?;
    let own = own.flatten();
    let all = own.map_or_else(|| places(run, step), |it| Ok(vec![it]))?;
    for dir in &all {
        let child = match loaded(dir, &run.epic(), step, &moves) {
            Ok(child) => child,
            // It is asked from the PR, which has all of it. Without its first round it is
            // only what a stop left of a review that was coming back.
            Err(_) if named.is_some() || !folder(dir, 1).is_dir() => continue,
            Err(why) => return Err(why),
        };
        // Where that can't be read, nobody knows it.
        let given = child_inputs::given(dir).unwrap_or_default();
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
                let prs = claims.revisions.iter().map(|it| &it.of);
                let read = given.as_ref().map(|named| {
                    let own = named.iter().chain(&issue).chain([&claims.place.subject]);
                    own.chain(prs).cloned().collect()
                });
                let one = Sent {
                    filings,
                    read,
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
pub fn unfiled(dir: &Path, why: &str) -> Result<(), String> {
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
