//! A step that goes on without its owner (#9828): where its operation stands,
//! by the records in its directory.

use super::{
    Run, file_names, read_optional_file,
    recording::{RECORDED, UNRECORDED},
    replying::newest_owner_of,
    steps::HANDBACK_RECORDED,
};
use larch_core::implement_epic::{
    advance::{ADVANCE_FILE, Advance, Standing, TRANSFER_FILE, Transfer, standing},
    brief::{NextPhase, Phase},
    handback::recording::RecordLine,
    table::{StateTable, Step, StepKind, StepState, one_line},
};
use std::{collections::BTreeMap, path::Path};

/// The record `name` of the step, `None` without one.
fn kept<T>(
    dir: &Path,
    name: &str,
    parse: impl Fn(&str) -> Result<T, String>,
) -> Result<Option<T>, String> {
    let text = read_optional_file(&dir.join(name))?;
    if text.is_empty() {
        return Ok(None);
    }
    parse(&text)
        .map(Some)
        .map_err(|why| format!("{name}: {why}"))
}

/// The transfer that the step's recorded hand-back leaves to be gone on with:
/// its newest owner's, of the PRs and heads the state has. `None` for an
/// ordinary hand-back, a push since, or an owner briefed since.
fn due(dir: &Path, step: &Step) -> Result<Option<Transfer>, String> {
    if !matches!(step.state, StepState::Doing | StepState::Review)
        || !dir.join(HANDBACK_RECORDED).exists()
        || dir.join(UNRECORDED).exists()
    {
        return Ok(None);
    }
    let phase = kept(dir, "next-phase", NextPhase::parse_file)?;
    if phase.is_none_or(|next| next.phase != Phase::FirstReview) {
        return Ok(None);
    }
    let Some(transfer) = kept(dir, TRANSFER_FILE, Transfer::parse)? else {
        return Ok(None);
    };
    let (owner, _) = newest_owner_of(file_names(dir), dir, &step.name)?;
    let of = transfer.is_of(&step.name, &owner, &step.mr, &step.head);
    Ok(of.then_some(transfer))
}

/// Where the operation of `step` stands; `live` says a live process has it.
///
/// # Errors
/// Names a record that is damaged, which never reads as nothing outstanding.
fn stands(dir: &Path, step: &Step, live: bool) -> Result<Option<Standing>, String> {
    let had = kept(dir, ADVANCE_FILE, Advance::parse)?;
    let end = had.as_ref().and_then(|had| had.end.as_ref());
    let receipts = read_optional_file(&dir.join(RECORDED))?;
    let recorded = end.is_some_and(|end| {
        let mut lines = receipts.lines().filter_map(RecordLine::parse);
        lines.any(|line| line.digest == end.digest)
    });
    Ok(standing(
        due(dir, step)?.as_ref(),
        had.as_ref(),
        live,
        recorded,
    ))
}

/// Each issue step that goes on without an owner, and an `uncertain` line for
/// each whose records can't tell: that step is held.
pub(super) fn operations(
    run: &Run,
    table: &StateTable,
    scripted: &[String],
) -> (BTreeMap<String, Standing>, Vec<(String, String)>) {
    let mut found = BTreeMap::new();
    let mut unsure = Vec::new();
    for step in &table.steps {
        if table.protocol != 2 || step.kind != StepKind::Issue || step.state.is_finished() {
            continue;
        }
        let name = &step.name;
        match stands(
            &run.dir.join("steps").join(name),
            step,
            scripted.contains(name),
        ) {
            Ok(Some(standing)) => {
                found.insert(name.clone(), standing);
            }
            Ok(None) => {}
            Err(why) => {
                let line = format!(
                    "uncertain {name} its operation can't be told: {}",
                    one_line(&why)
                );
                unsure.push((name.clone(), line));
            }
        }
    }
    (found, unsure)
}
