//! A step whose PRs merged while no record says so (#10719): its run broke off right after
//! the merge, or its folder is lost, or somebody else merged them.
//!
//! The merge is settled with the review that the step has, before an owner or a landing
//! starts for it. Where no review covers what merged, it is recorded as unread, and the
//! epic's final review reads it.

use super::{
    Run, attempts,
    binding::{Pace, with_forge},
    deciding_alone::settle_later,
    evidence_gate::{When, left_lost, name_again},
    outcomes,
    recording::StateLock,
    review_first::child_panel,
    reviewing,
    settling_merged::{ask_lost_rest, free, keep_rest, rest_asked},
    steps::note_once,
};
use larch_core::implement_epic::{
    elsewhere,
    forge::{ChangeState, RunForge},
    ops::{Op, apply},
    reviewed::Verdict,
    table::{Step, StepState},
};

/// What a merge that no record tells of comes to.
enum Found {
    /// Not all of its PRs are merged, or a landing has to say how they are.
    Other,
    /// Its review agreed, and its landing has to say the rest.
    Agreed,
    /// Recorded as merged, with these lines.
    Read(Vec<String>),
    Unread,
}

/// Whether `step` can have merged without a record. A merge at another head than the one
/// that was agreed has a question of its own (#9788).
fn may_have_merged(run: &Run, step: &Step) -> Result<bool, String> {
    Ok(matches!(step.state, StepState::Review | StepState::Agreed)
        && !step.mr.is_empty()
        && elsewhere::all(&step.note).next().is_none()
        && reviewing::by_evidence(run, step)?)
}

/// The heads at which the PRs of `step` merged, once all did.
async fn merged(forge: &dyn RunForge, step: &Step) -> Result<Option<Vec<String>>, String> {
    let (changes, _) = reviewing::current(forge, &step.mr).await?;
    let all = changes.iter().all(|it| it.state == ChangeState::Merged);
    Ok(all.then(|| changes.into_iter().map(|it| it.head).collect()))
}

/// Whether `pr` is a PR of `step` itself, and all of them merged: then an `already-done`
/// that names it tells of this very merge, and [`settled`] does the rest.
///
/// # Errors
/// A PR that can't be read.
pub(super) fn is_done_by(run: &Run, step: &Step, pr: &str) -> Result<bool, String> {
    if !may_have_merged(run, step)? || !step.mr.iter().any(|own| own == pr) {
        return Ok(false);
    }
    with_forge(&run.epic(), async |forge, _| {
        Ok(merged(forge, step).await?.is_some())
    })
}

/// End the step `name` when its PRs merged and no record says so. Whether it did: then no
/// owner and no landing is due for it. Nor is one while the session has yet to hear of a
/// rest that a lost loop left.
///
/// # Errors
/// What can't be read or written, so nobody knows yet.
pub(super) fn settled(run: &Run, name: &str, pace: &Pace) -> Result<bool, String> {
    let step = super::named_step(&run.table()?, name)?.clone();
    if !may_have_merged(run, &step)? || free(run, name).is_err() {
        return Ok(false);
    }
    let (dir, told_as) = (run.step_dir(name)?, format!("{name}:merged"));
    if step.state == StepState::Agreed && ask_lost_rest(run, &step, &told_as)? {
        return Ok(true);
    }
    let found = with_forge(&run.epic(), async |forge, _| {
        let Some(heads) = merged(forge, &step).await? else {
            return Ok(Found::Other);
        };
        if let Err(why) = child_panel::restored(forge, run, name).await? {
            note_once(run, name, &format!("its review is not here: {why}"))?;
            return Ok(Found::Unread);
        }
        name_again(forge, run, &step).await?;
        let step = super::named_step(&run.table()?, name)?.clone();
        let verdict = judged(forge, run, &step, &heads, true).await?;
        if let Verdict::Blocked { why, .. } = verdict {
            note_once(
                run,
                name,
                &format!("merged, and no review of it is here: {why}"),
            )?;
            return Ok(Found::Unread);
        }
        if step.state == StepState::Review {
            to(run, name, &Op::Agreed, Some(heads))?;
        }
        // Before the merge is on record: after that nothing looks at the step again.
        outcomes::add(&dir, &told_as, &rest_asked(run, name)?)?;
        let recorded = attempts::record_merge(forge, pace, run, name).await?;
        Ok(match recorded {
            Ok(lines) => Found::Read(lines),
            Err(why) => {
                note_once(run, name, &format!("its merge is left to a landing: {why}"))?;
                if step.state == StepState::Agreed {
                    Found::Other
                } else {
                    Found::Agreed
                }
            }
        })
    })?;
    match found {
        Found::Other => return Ok(false),
        Found::Agreed => {}
        Found::Read(lines) => outcomes::add(&dir, &told_as, &lines)?,
        Found::Unread => {
            if step.state == StepState::Agreed {
                to(run, name, &Op::Review, None)?;
            }
            settle_later(run, name, pace)?;
        }
    }
    // A result, also one that asks nothing, has the next checkpoint write the state.
    if !outcomes::waits(&dir)? {
        outcomes::keep(&dir, &told_as, &[])?;
    }
    Ok(true)
}

/// What the review of `step` says of `heads`, and a check that it left to CI there: what an
/// agreement asks. `carried` is as [`reviewing::gate`] has it.
///
/// # Errors
/// What can't be read.
pub(super) async fn judged(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    heads: &[String],
    carried: bool,
) -> Result<Verdict, String> {
    let verdict = reviewing::gate(forge, run, step, &step.mr, heads, carried).await?;
    if !matches!(verdict, Verdict::Reviewed(_)) || !reviewing::by_evidence(run, step)? {
        return Ok(verdict);
    }
    let at = Step {
        head: heads.to_vec(),
        ..step.clone()
    };
    let lost = left_lost(forge, run, &at, When::Agreed).await?;
    Ok(lost.map_or(verdict, |why| Verdict::Blocked {
        head: heads.join(","),
        why,
    }))
}

/// Move the step `name` by `op`, at `heads` where they are given. An agreement takes along
/// what its owner left of the issue, as any other does.
fn to(run: &Run, name: &str, op: &Op, heads: Option<Vec<String>>) -> Result<(), String> {
    let _lock = StateLock::take(run, name)?;
    let (mut table, mut lists) = (run.table()?, run.lists()?);
    if let Some(heads) = heads {
        table.get_mut(name)?.head = heads;
        keep_rest(run, name, &mut table)?;
    }
    apply(&mut table, &mut lists, name, op)?;
    run.save_recorded(&table, name)?;
    run.save_lists(&lists)
}
