//! `step done <step> --answer <q>` (#10700): a step under way ends on the operator's
//! recorded answer alone, where no pull request ends it.
//!
//! larch words the question and reads the answer, so no agent can claim one. The
//! question names the last check that found the step insufficient: an answer given
//! before a later check is another question's.

use super::{
    Outcome, Run, Verb,
    binding::{Pace, with_forge},
    fell_short::last_said,
    lifting::loop_dir,
    named_step,
    operator_answers::{settle_question, withdrawn},
    recording::StateLock,
    settling_merged::{Settling, ask, free, save_settled},
    steps::{publish_done, settle_reads},
};
use larch_core::implement_epic::{
    ended_by_word::{asked, noted, of, question, told},
    operator_answers::{END_STEP, says_end_step},
    ops::{Op, apply, settled_effect},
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
/// Refuses, writing nothing, a step that isn't under way, has a PR or may still be
/// worked on, and any other question or answer.
pub fn end(run: &Run, name: &str, reference: &str, pace: &Pace) -> Verb {
    let refused = |why: String| format!("done: {why}");
    if !protocol::decides_alone(run.protocol()?) {
        return Err(refused("--answer is for protocol 3".to_owned()));
    }
    let step = named_step(&run.table()?, name)?.clone();
    let rows = run.waiting()?;
    let ended = step.state == StepState::Done && of(&step) == Some(reference);
    if ended {
        let row = rows.iter().find(|row| row.reference == reference);
        if let Some(row) = row.filter(|row| asked(row) == Some(name)) {
            settle(run, &step, row, true, pace).map_err(refused)?;
        }
    } else {
        let asks = question_of(run, &step).map_err(refused)?;
        free(run, name).map_err(refused)?;
        if reference == ASK {
            let mut lines = Vec::new();
            ask(run, &step, &asks, asked, &mut lines).map_err(refused)?;
            return Ok(Outcome::ok(lines));
        }
        let row = rows.iter().find(|row| row.reference == reference);
        let row = row
            .filter(|row| asked(row) == Some(name) && row.why == asks)
            .ok_or_else(|| {
                refused(format!(
                    "{reference} doesn't ask whether to end {name} as it is now: `step done {name} --answer {ASK}` asks that"
                ))
            })?;
        settle(run, &step, row, false, pace).map_err(refused)?;
    }
    let effect = settled_effect(&run.table()?, name);
    let text = told(name, reference);
    let mut lines = vec![format!("step {name} {}", StepState::Done)];
    lines.extend(with_forge(&run.epic(), async |forge, _| {
        publish_done(forge, &text, effect).await
    })?);
    Ok(Outcome::ok(lines))
}

/// The question whether to end `step` as it is now.
fn question_of(run: &Run, step: &Step) -> Result<String, String> {
    let name = &step.name;
    if step.state != StepState::Doing || !step.mr.is_empty() {
        return Err(format!(
            "--answer ends a step in {} without a PR, and `{name}` is in {} with {} PRs",
            StepState::Doing,
            step.state,
            step.mr.len()
        ));
    }
    let issue = step.issue.as_deref();
    let issue = issue.ok_or_else(|| format!("`{name}` has no issue"))?;
    let check = last_said(run, step)?.first().map(|it| it.cycle);
    Ok(question(name, issue, check))
}

/// End `step` by the answer to `row` and settle that, in one. `ended` says that an
/// earlier call ended it: the answer counted then.
fn settle(
    run: &Run,
    step: &Step,
    row: &WaitingRow,
    ended: bool,
    pace: &Pace,
) -> Result<(), String> {
    let (name, reference) = (&step.name, row.reference.as_str());
    let dir = loop_dir(run);
    let now = utc_now();
    let settle = |answer: Option<&str>, used: &dyn Fn() -> Result<(), String>| {
        if !ended {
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
        if !ended {
            free(run, name)?;
            if question_of(run, step)? != row.why {
                return Err(format!("{name} was checked meanwhile"));
            }
            let why = told(name, reference);
            apply(&mut table, &mut lists, name, &Op::Done(why))?;
            let step = table.get_mut(name)?;
            step.note = noted(&step.note, reference);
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
