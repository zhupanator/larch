//! What may end a repair child without a change of its own, where a check found its
//! finding still open after the last repair (#10649).
//!
//! A PR that had landed before that check is what the check found insufficient. So it
//! ends no such child. An owner that holds that the check is wrong says so with its
//! evidence, and the next check judges the condition with both sides' words.

use super::{
    Run,
    binding::with_forge,
    epic_check::{FROZEN, had_landed},
    epic_resolution::ledger,
    epic_snapshot::{folder, with_records},
    own_text, read_optional_file,
    recovering::earlier_dirs,
};
use larch_core::{
    implement_epic::{
        already_done,
        fell_short::{CHECK_WRONG, EVIDENCE, FellShort},
        forge::{ChangeRequest, ChangeState, RunForge},
        going_on::check_place,
        grand_review::{Finding, Reference, named, operation},
        handback::{Verdict, v2::parse_owner_v2},
        landed::merged_prs,
        repair_children::repaired_by,
        resolution::Operation,
        table::{Step, StepState},
    },
    review_engine::evidence::unit_name,
};

/// What is to have ended a step without a change of its own.
#[derive(Clone, Copy)]
pub(super) enum By<'a> {
    /// This PR, which merged.
    Change(&'a ChangeRequest),
    /// Nothing that had to change, for this reason.
    Words(&'a str),
}

/// All that `of_found` and `of_operation` give for what `step` repairs: the findings by
/// the review's records, and the operations by the resolution's ledger.
pub(super) fn of_repaired<T>(
    run: &Run,
    step: &Step,
    of_found: impl Fn(&Finding) -> Vec<T>,
    of_operation: impl Fn(&Operation, &str) -> Vec<T>,
) -> Result<Vec<T>, String> {
    let (remedied, found): (Vec<Reference>, Vec<Reference>) =
        (repaired_by(step).into_iter()).partition(Reference::is_remedied);
    let mut all: Vec<T> = if found.is_empty() {
        Vec::new()
    } else {
        with_records(run, |records| {
            let read = records.read()?;
            let found = found.iter().filter_map(|it| named(&read.findings, it));
            Ok(found.flat_map(&of_found).collect())
        })?
    };
    if !remedied.is_empty() {
        let state = ledger(run)?.state()?;
        for one in state.series.iter().flatten().flat_map(|it| &it.operations) {
            let own = remedied.iter().filter(|it| it.round == one.number);
            all.extend(own.flat_map(|it| of_operation(one, &it.project)));
        }
    }
    Ok(all)
}

/// What the last check said that found open what `step` repairs.
pub(super) fn last_said(run: &Run, step: &Step) -> Result<Vec<FellShort>, String> {
    let of_found = |it: &Finding| {
        let told = it.told.as_ref();
        told.map_or_default(|it| it.fell_short.clone())
    };
    let mut all = of_repaired(run, step, of_found, Operation::fell_short)?;
    let last = all.iter().map(FellShort::order).max();
    all.retain(|it| Some(it.order()) == last);
    Ok(all)
}

/// [`last_said`], where what `step` repairs is all on record: its silence then says that
/// no check found that open.
///
/// # Errors
/// As [`last_said`], and a repaired finding that this machine has no record of.
pub(super) fn surely_said(run: &Run, step: &Step) -> Result<Vec<FellShort>, String> {
    let known = of_repaired(run, step, |_| vec![()], |_, _| vec![()])?;
    if known.len() < repaired_by(step).len() {
        return Err(format!(
            "this machine lacks the review's records of what {} repairs, so nobody can tell what the last check of it found",
            step.name
        ));
    }
    last_said(run, step)
}

/// Why `step` isn't done `by` that, in words for its owner. `None` where it may be.
///
/// # Errors
/// A record, a branch or a commit that can't be read: nobody knows.
pub(super) async fn refusal(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    by: By<'_>,
) -> Result<Option<String>, String> {
    // Made again, it only finishes what failed.
    if step.state == StepState::Done {
        return Ok(None);
    }
    let said = last_said(run, step)?;
    let Some(last) = said.first() else {
        return Ok(None);
    };
    let file = run.step_dir(&step.name)?.join(EVIDENCE);
    let found = match by {
        By::Words(CHECK_WRONG) => {
            if !read_optional_file(&file)?.trim().is_empty() {
                return Ok(None);
            }
            format!("{CHECK_WRONG}: {} has no evidence", file.display())
        }
        // It was about a text on the forge, which the next check reads there (#10685).
        By::Words(_) if own_text::is_over(run, step)? => return Ok(None),
        By::Words(_) => "no PR is named".to_owned(),
        By::Change(change) => {
            let place = last.operation.map_or_else(
                || check_place(&run.epic(), last.cycle),
                |number| operation(&run.epic(), number),
            );
            let frozen = folder(run).join(unit_name(&place.unit)).join(FROZEN);
            match had_landed(forge, run, &frozen, change).await? {
                Some(false) => return Ok(None),
                Some(true) => format!("{} had landed before that check", change.reference),
                None => format!("that check read no branch of {}", change.reference),
            }
        }
    };
    Ok(Some(format!(
        "{found}: the {} found this still open, and the issue or its private file says why. Repair what it names. Where that check is wrong, write your evidence to {} and hand back `done_by: {CHECK_WRONG}`",
        last.check(),
        file.display()
    )))
}

/// Tell the owner of `step` in its own turn why its hand-back `text` will be refused.
/// What can't be read now is left to the record, which looks again.
///
/// # Errors
/// As [`refusal`] says.
pub(super) fn tell_owner(run: &Run, step: &Step, text: &str) -> Result<(), String> {
    let Ok(handback) = parse_owner_v2(text, &step.name) else {
        return Ok(());
    };
    if handback.owner.verdict != Verdict::AlreadyDone || repaired_by(step).is_empty() {
        return Ok(());
    }
    let why = with_forge(&run.epic(), async |forge, _| {
        let change = match &handback.owner.done_by {
            Some(pr) => Some(forge.read_change(pr).await.map_err(|it| it.to_string())?),
            None => None,
        };
        let by = match &change {
            Some(change) if change.state != ChangeState::Merged => return Ok(None),
            Some(change) => By::Change(change),
            None => By::Words(handback.done_why.as_deref().unwrap_or_default()),
        };
        refusal(forge, run, step, by).await
    });
    why.ok().flatten().map_or(Ok(()), Err)
}

/// The evidence of the owner of `step`, which changed nothing since it holds that the
/// last check is wrong.
///
/// # Errors
/// A file or the loop's runs can't be read.
pub(super) fn disputed(run: &Run, step: &Step) -> Result<Option<String>, String> {
    if merged_prs(step).next().is_some() || already_done::of(&step.note).is_some() {
        return Ok(None);
    }
    let mut dirs = earlier_dirs(run, &step.name)?;
    dirs.push(run.dir.join("steps").join(&step.name));
    for dir in dirs.iter().rev() {
        let text = read_optional_file(&dir.join(EVIDENCE))?;
        if !text.trim().is_empty() {
            return Ok(Some(text));
        }
    }
    Ok(None)
}
