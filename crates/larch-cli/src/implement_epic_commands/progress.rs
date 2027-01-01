//! Where an epic of protocol 3 stands, as a run keeps it between its start and
//! its checkpoints (#9548), and which machine answers for the epic.
//!
//! Every function does nothing under protocol 2, which keeps no phase.

use super::{ImplementEpicCommand, Run, bindings, ledger, steps};
use crate::implement_commands::write_atomic;
use larch_core::implement_epic::{
    blocks::DurableState,
    closing, continuation, is_token,
    phases::{Position, Progress, Responsible, in_review},
    protocol, utc_now,
    waiting::log_line,
};
use std::{fs, io::ErrorKind, path::Path};

/// The run's copy of the epic's progress, in the state block's own lines.
const PROGRESS: &str = "progress";

/// Marks a run of an epic with no state yet.
const FIRST_CHECKPOINT: &str = "first-checkpoint";

/// The name larch made up for this machine, in `dir`, larch's state directory:
/// made when there is none yet. It never tells the host's own name, since an
/// epic may be public.
fn machine_in(dir: &Path) -> Result<String, String> {
    let path = dir.join("machine");
    let failed = |error: std::io::Error| format!("{}: {error}", path.display());
    if let Err(error) = fs::symlink_metadata(&path) {
        if error.kind() != ErrorKind::NotFound {
            return Err(failed(error));
        }
        let made = dir.join(format!("machine.{}", std::process::id()));
        let [a, b, c, d] = std::array::from_fn(|_| ledger::suffix());
        write_atomic(&made, &format!("m-{a:04x}{b:04x}{c:04x}{d:04x}\n"))?;
        // Two starts at once agree on the first one's name.
        let linked = fs::hard_link(&made, &path);
        let _ = fs::remove_file(&made);
        match linked {
            Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(failed(error)),
            _ => {}
        }
    }
    let text = fs::read_to_string(&path).map_err(failed)?;
    let id = text.trim();
    if id.starts_with("m-") && is_token(id) {
        Ok(id.to_owned())
    } else {
        Err(format!(
            "{} holds no name of this machine: put back the one that the epic's state has after `Run:`",
            path.display()
        ))
    }
}

fn machine() -> Result<String, String> {
    let dir = bindings::state_dir()?;
    fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    machine_in(&dir)
}

/// Refuse to go on with an epic that another machine answers for.
///
/// # Errors
/// That refusal, or this machine's name can't be read.
pub(super) fn admit(state: Option<&DurableState>) -> Result<(), String> {
    let Some(progress) = state.and_then(|state| state.progress.as_ref()) else {
        return Ok(());
    };
    let recorded = &progress.responsible;
    recorded.answers(&Responsible {
        run: recorded.run.clone(),
        machine: machine()?,
    })
}

/// Keep in the new `run`, the session's `key`, where the epic stands: as its
/// state says, or at the start of an epic with none, whose run gets this
/// session's key as its identity.
///
/// # Errors
/// Fails on a file error.
pub(super) fn begin(run: &Run, key: &str, state: Option<&DurableState>) -> Result<(), String> {
    if !protocol::keeps_phases(run.protocol()?) {
        return Ok(());
    }
    let progress = if let Some(progress) = state.and_then(|state| state.progress.clone()) {
        progress
    } else {
        run.write(FIRST_CHECKPOINT, "\n")?;
        Progress {
            review: 1,
            position: Position::START,
            outstanding: Vec::new(),
            responsible: Responsible {
                run: key.to_owned(),
                machine: machine()?,
            },
        }
    };
    run.write(PROGRESS, &progress.render())
}

/// Where the run's epic stands: `None` under protocol 2.
///
/// # Errors
/// Refuses a file that is missing or damaged.
pub(super) fn of_run(run: &Run) -> Result<Option<Progress>, String> {
    if !protocol::keeps_phases(run.protocol()?) {
        return Ok(None);
    }
    Progress::parse(&run.read_kept(PROGRESS)?)
        .map(Some)
        .map_err(|why| format!("{}: {why}", run.dir.join(PROGRESS).display()))
}

/// Which final review the epic of `run` is in, from 1.
///
/// # Errors
/// As [`of_run`].
pub(super) fn review(run: &Run) -> Result<u32, String> {
    Ok(of_run(run)?.map_or(1, |it| it.review))
}

/// The name of the epic of `run` in the marks of its present review.
///
/// # Errors
/// As [`of_run`].
pub(super) fn epic_in_review(run: &Run) -> Result<String, String> {
    Ok(in_review(&run.epic(), review(run)?))
}

/// The epic of `run` begins its next review: first what is open of its steps lands.
///
/// # Errors
/// Fails on a file error.
pub(super) fn again(run: &Run) -> Result<(), String> {
    let Some(progress) = of_run(run)? else {
        return Err(format!("{} keeps no phase", run.dir.display()));
    };
    let position = Position::START;
    run.log(
        "-",
        &log_line(&utc_now(), "note", &closing::moved(position)),
    )?;
    let review = progress.review + 1;
    let progress = Progress {
        review,
        position,
        ..progress
    };
    run.write(PROGRESS, &progress.render())
}

/// Move the epic of `run` to `to`. The next checkpoint tells the epic. The log
/// gets a line, from which the summary has the time of each phase.
///
/// # Errors
/// Refuses a move that is not legal; fails on a file error.
pub(super) fn advance(run: &Run, to: Position) -> Result<(), String> {
    let Some(progress) = of_run(run)? else {
        return Err(format!("{} keeps no phase", run.dir.display()));
    };
    if progress.position == to {
        return Ok(());
    }
    progress.position.may_become(to)?;
    // The log first: a move that is told twice changes no figure.
    run.log("-", &log_line(&utc_now(), "note", &closing::moved(to)))?;
    let position = to;
    run.write(
        PROGRESS,
        &Progress {
            position,
            ..progress
        }
        .render(),
    )
}

/// Refuse a checkpoint that would contradict what the epic holds: another
/// protocol, run or machine, or a move that is not legal.
///
/// # Errors
/// That refusal.
pub(super) fn check_write(
    run: &Run,
    own: &DurableState,
    written: Option<&DurableState>,
) -> Result<(), String> {
    bindings::runs().agreed(&[
        (
            "the epic's state block",
            written.map(|state| state.table.protocol),
        ),
        (&run.dir.display().to_string(), Some(run.protocol()?)),
    ])?;
    let Some(progress) = &own.progress else {
        return Ok(());
    };
    progress.check()?;
    admit(Some(own))?;
    progress.follows(written.and_then(|state| state.progress.as_ref()))
}

/// Refuse to start a step before the first checkpoint made the epic hold its
/// protocol.
///
/// # Errors
/// That refusal.
pub(super) fn check_start(run: &Run) -> Result<(), String> {
    if protocol::needs_first_checkpoint(run.protocol()?)
        && run.exists(FIRST_CHECKPOINT)
        && !run.exists("checkpointed")
    {
        return Err(
            "the epic does not hold its protocol yet: run `checkpoint` before the first step starts"
                .to_owned(),
        );
    }
    Ok(())
}

/// [`check_start`] before a command that begins the work on a step, or outside
/// steps, and would write elsewhere before the step starts.
///
/// # Errors
/// As [`check_start`].
pub(super) fn admit_work(command: &ImplementEpicCommand) -> Result<(), String> {
    use ImplementEpicCommand as C;
    let run = match command {
        C::Brief(args) => &args.run,
        C::Chore(args) | C::ReformatDo(args) => &args.run,
        _ => return Ok(()),
    };
    // A path that is no run directory is left to the verb to refuse.
    Run::open(run).map_or(Ok(()), |run| check_start(&run))
}

/// Refuse the continuation `text` when its phase contradicts the run's.
///
/// # Errors
/// That refusal.
pub(super) fn check_continuation(run: &Run, text: &str) -> Result<(), String> {
    of_run(run)?.map_or(Ok(()), |progress| {
        continuation::check_phase(text, progress.position)
    })
}

/// Note `whose` continuation `text`, which the session goes on from, as an
/// anomaly when its phase contradicts the state, and say so. The state wins.
///
/// # Errors
/// Fails on a file error.
pub(super) fn note_contradiction(
    run: &Run,
    text: &str,
    whose: &str,
) -> Result<Option<String>, String> {
    let Some(progress) = of_run(run)? else {
        return Ok(None);
    };
    let Err(why) = continuation::check_phase(text, progress.position) else {
        return Ok(None);
    };
    let number = steps::log_anomaly(
        run,
        &format!("the continuation contradicts the state: {why}"),
        whose,
        &format!("went on from the state: {}", progress.position),
        "-",
    )?;
    Ok(Some(format!(
        "anomaly A{number} {why}: the state wins, {}",
        progress.position
    )))
}
