//! `step done <step> --answer <q>` (#10700): a step under way ends on the operator's
//! recorded answer alone, where no pull request ends it.
//!
//! larch words the question and reads the answer, so no agent can claim one. The
//! question names the last check that found the step insufficient: an answer given
//! before a later check is another question's.

use super::{
    Outcome, Run, Verb,
    binding::{Pace, with_forge},
    fell_short::surely_said,
    lifting::loop_dir,
    named_step,
    operator_answers::{settle_question, withdrawn},
    recording::StateLock,
    round_inputs,
    settling_merged::{Settling, ask, free, save_settled},
    steps::{publish_done, settle_reads},
};
use larch_core::implement_epic::{
    ended_by_word::{Ended, asked, of, question, told},
    fell_short::FellShort,
    forge::{ChangeState, RunForge},
    operator_answers::{END_STEP, says_end_step},
    ops::{Op, add, apply, remove, settled_effect},
    protocol,
    table::{Step, StepState, WaitingRow},
    utc_now,
};

/// What `--answer` takes to ask the question.
const ASK: &str = "-";

/// End the step `name` by the answer to the question `reference`, or ask it for
/// [`ASK`]. Made again, it finishes what was cut off.
///
/// # Errors
/// Refuses, writing nothing, a step that isn't under way, has a PR that isn't closed or
/// may still be worked on, and any other question or answer.
pub fn end(run: &Run, name: &str, reference: &str, pace: &Pace) -> Verb {
    let refused = |why: String| format!("done: {why}");
    if !protocol::decides_alone(run.protocol()?) {
        return Err(refused("--answer is for protocol 3".to_owned()));
    }
    let step = named_step(&run.table()?, name)?.clone();
    let rows = run.waiting()?;
    let row = rows.iter().find(|row| row.reference == reference);
    let row = row.filter(|row| asked(row) == Some(name));
    let is_done = step.state == StepState::Done;
    let ended = of(&step).filter(|it| is_done && it.question == reference);
    let ended = if let Some(ended) = ended {
        same_issue(&step, &ended).map_err(refused)?;
        if let Some(row) = row {
            settle(run, &step, row, &Way::Again, pace).map_err(refused)?;
        }
        ended
    } else {
        let (issue, asks) = question_of(run, &step).map_err(refused)?;
        free(run, name).map_err(refused)?;
        with_forge(&run.epic(), async |forge, _| {
            no_open_pr(forge, run, name).await
        })
        .map_err(refused)?;
        if reference == ASK {
            let mut lines = Vec::new();
            ask(run, &step, &asks, asked, &mut lines).map_err(refused)?;
            return Ok(Outcome::ok(lines));
        }
        let row = row.filter(|row| row.why == asks).ok_or_else(|| {
            refused(format!(
                "{reference} doesn't ask whether to end {name} as it is now: `step done {name} --answer {ASK}` asks that"
            ))
        })?;
        let ended = Ended {
            question: reference.to_owned(),
            issue,
        };
        settle(run, &step, row, &Way::First(&ended), pace).map_err(refused)?;
        ended
    };
    let table = run.table()?;
    same_issue(named_step(&table, name)?, &ended).map_err(refused)?;
    let effect = settled_effect(&table, name);
    let text = told(name, reference);
    let mut lines = vec![format!("step {name} {}", StepState::Done)];
    lines.extend(with_forge(&run.epic(), async |forge, _| {
        publish_done(forge, &text, effect).await
    })?);
    Ok(Outcome::ok(lines))
}

/// Refuse a `step` whose issue isn't the one that the operator was asked about: their
/// word closes no other.
fn same_issue(step: &Step, ended: &Ended) -> Result<(), String> {
    if step.issue.as_ref() == Some(&ended.issue) {
        return Ok(());
    }
    Err(format!(
        "the operator's word was about {}, and `{}` has another issue now",
        ended.issue, step.name
    ))
}

/// The issue of `step`, and the question whether to end the step as it is now.
fn question_of(run: &Run, step: &Step) -> Result<(String, String), String> {
    let name = &step.name;
    if step.state != StepState::Doing {
        return Err(format!(
            "--answer ends a step in {}, and `{name}` is in {}",
            StepState::Doing,
            step.state
        ));
    }
    let issue = step.issue.clone();
    let issue = issue.ok_or_else(|| format!("`{name}` has no issue"))?;
    let check = surely_said(run, step)?.first().map(FellShort::check);
    let asks = question(name, &issue, check.as_deref());
    Ok((issue, asks))
}

/// Refuse the step `name` unless the forge shows each PR of it closed without a merge.
/// Its row lacks one that its owner opened and never handed back, and the rounds' files have it.
async fn no_open_pr(forge: &dyn RunForge, run: &Run, name: &str) -> Result<(), String> {
    let dir = run.step_dir(name)?;
    let files = round_inputs::verified(forge, run, name, &dir, &[]).await?;
    for pr in round_inputs::complete(forge, run, name, &dir, &files).await? {
        let change = forge.read_change(&pr).await;
        let change = change.map_err(|error| format!("cannot read {pr}: {error}"))?;
        if change.state != ChangeState::Closed {
            return Err(format!(
                "{pr} is a PR of {name}, and it isn't closed: its owner hands it back"
            ));
        }
    }
    Ok(())
}

/// How an answer is settled.
enum Way<'a> {
    /// It ends the step.
    First(&'a Ended),
    /// It ended the step in a call that was cut off.
    Again,
}

/// Settle the answer to `row`, and with it end `step`, in one.
fn settle(
    run: &Run,
    step: &Step,
    row: &WaitingRow,
    way: &Way<'_>,
    pace: &Pace,
) -> Result<(), String> {
    let (name, reference) = (&step.name, row.reference.as_str());
    let dir = loop_dir(run);
    let now = utc_now();
    let settle = |answer: Option<&str>, used: &dyn Fn() -> Result<(), String>| {
        if matches!(way, Way::First(_)) {
            let answer = answer.ok_or_else(|| {
                format!("the operator's answer to {reference} isn't recorded: {name} goes on")
            })?;
            if !says_end_step(answer) {
                return Err(format!(
                    "the operator's answer to {reference} is not `{END_STEP}`: {name} goes on; settle {reference} with `waiting-settle`"
                ));
            }
            if let Some(dir) = &dir
                && withdrawn(dir, row)?
            {
                return Err(format!(
                    "{reference} was taken back: settle it with `waiting-settle --withdrawn <why>`"
                ));
            }
        }
        let lock = StateLock::take(run, name)?;
        settle_reads(run)?;
        let (rows, mut table, mut lists) = (run.waiting()?, run.table()?, run.lists()?);
        // Nobody may have begun on the step, or checked it, meanwhile.
        if !rows.contains(row) || table.get(name) != Some(step) {
            return Err(format!("{name} or {reference} changed meanwhile"));
        }
        match way {
            Way::First(ended) => {
                free(run, name)?;
                if question_of(run, step)?.1 != row.why {
                    return Err(format!("{name} was checked meanwhile"));
                }
                let why = told(name, reference);
                // Each is closed without a merge.
                let row = table.get_mut(name)?;
                row.mr.clear();
                row.head.clear();
                apply(&mut table, &mut lists, name, &Op::Done(why))?;
                let step = table.get_mut(name)?;
                step.note = ended.noted(&step.note);
            }
            // The step is saved before the lists.
            Way::Again => {
                add(&mut lists.finished, name);
                remove(&mut lists.running, name);
            }
        }
        let settling = Settling {
            name,
            row,
            words: Some(END_STEP),
            notes: vec![told(name, reference)],
            now: &now,
        };
        save_settled(run, &lock, &settling, (&table, &lists, rows), used)
    };
    let places = dir.as_deref().map(|dir| (dir, run.dir.as_path()));
    settle_question(pace, places, row, &now, settle)
}
