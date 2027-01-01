//! What of an epic's run counts to the machine's total of child issues at work
//! (#10674), by the run's own records: no step has to remember that it counts.

use super::{
    Run,
    bindings::larch_state_dir,
    recovering::{earlier_dirs, loop_of, may_act},
    session_requests::{ANY_PROJECT, Evidence, RED, red_dir, red_project, requests_of},
};
use crate::{issue_places::jobs_at_work, red_main_commands::session_process};
use larch_core::{
    implement_epic::{
        requests::{Request, Seen},
        table::{StateTable, Step, StepState},
    },
    issue_places::{Asker, Work},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[cfg(test)]
thread_local! {
    static TEST_PLACES: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Let the runs of this thread share the places in `dir`. Without this each run has
/// some of its own, so no test reads or writes the machine's.
#[cfg(test)]
pub fn set_test_places(dir: Option<PathBuf>) {
    TEST_PLACES.set(dir);
}

/// The directory of the places of all runs of this user on this machine, whatever
/// their `TMPDIR`.
///
/// # Errors
/// Neither an absolute `XDG_STATE_HOME` nor `HOME` gives one.
pub(super) fn places_dir(run: &Run) -> Result<PathBuf, String> {
    if cfg!(test) {
        #[cfg(test)]
        if let Some(dir) = TEST_PLACES.with_borrow(Clone::clone) {
            return Ok(dir);
        }
        return Ok(run.dir.join("places"));
    }
    Ok(larch_state_dir()?.join("issue-places"))
}

/// The run as it asks for places. A later session of its loop takes its work over
/// under the same name.
pub(super) fn asker(run: &Run) -> Asker {
    let of = loop_of(run).unwrap_or_else(|| run.dir.clone());
    Asker {
        of: of.display().to_string(),
        process: session_process().ok(),
    }
}

/// The work on `step`.
pub(super) fn work_of(run: &Run, step: &Step) -> Work {
    Work {
        name: step.name.clone(),
        jobs: vec![run.dir.join("steps").join(&step.name)],
        run: Some(run.dir.clone()),
        begun: step.state != StepState::Todo,
        left: false,
    }
}

/// The work that a request to an agent, or a job, shows in `run`: on its steps, on
/// those of `left`, which an earlier session may still work on (`true` where that is
/// known of this step), and on the red default branches of `repaired`. What can't be
/// read counts for a step whose work began, and not for one that only waits for its
/// start.
///
/// # Errors
/// The runs of the loop can't be read.
pub(super) fn at_work(
    run: &Run,
    table: &StateTable,
    left: &BTreeMap<String, bool>,
    repaired: &[String],
) -> Result<Vec<Work>, String> {
    let mut all = Vec::new();
    for step in &table.steps {
        let mut work = work_of(run, step);
        let requests = requests_of(&work.jobs[0]);
        // A step can be dropped before its start.
        work.begun &=
            step.state != StepState::Dropped || !requests.as_ref().is_ok_and(Vec::is_empty);
        let is_open = requests.map(|requests| requests.iter().any(Request::is_open));
        let mut works = is_open.unwrap_or(work.begun);
        let left = left.get(&step.name);
        work.left = left.is_some();
        works |= left.is_some_and(|is_known| *is_known || work.begun);
        // One that was dropped may have a job still.
        if step.state != StepState::Done {
            // Jobs outlive the run that started them.
            work.jobs.extend(earlier_dirs(run, &step.name)?);
            let mut jobs = work.jobs.iter().filter_map(|dir| jobs_at_work(dir));
            works |= jobs.any(|(is_seen, _)| is_seen || work.begun);
        }
        if works {
            all.push(work);
        }
    }
    let dir = red_dir(run);
    let open = requests_of(&dir).map_or_else(
        |_| vec![ANY_PROJECT.to_owned()],
        |requests| {
            let open = requests.iter().filter(|request| request.is_open());
            open.map(red_project).collect()
        },
    );
    let projects: BTreeSet<String> = open.into_iter().chain(repaired.iter().cloned()).collect();
    all.extend(projects.into_iter().map(|project| Work {
        left: repaired.contains(&project),
        name: format!("{RED}:{project}"),
        jobs: vec![dir.clone()],
        run: Some(run.dir.clone()),
        begun: true,
    }));
    Ok(all)
}

/// The proof that no agent works on `name` of the run in `dir` any more.
///
/// # Errors
/// What may still act, or why that can't be told.
pub fn agents_gone(dir: &Path, name: &str) -> Result<(), String> {
    let run = Run::open(dir)?;
    let red = name
        .strip_prefix(RED)
        .and_then(|name| name.strip_prefix(':'));
    let left = match red {
        Some(project) => repairs_left(&run, project)?,
        None => may_act(&run, name)?,
    };
    if left.is_empty() {
        Ok(())
    } else {
        Err(left.join("; "))
    }
}

/// The agents that may still repair the red default branch of `project`.
fn repairs_left(run: &Run, project: &str) -> Result<Vec<String>, String> {
    let evidence = Evidence::read(run)?;
    let may_act = |request: &Request| {
        request.is_open()
            && request.given.is_some()
            && red_project(request) == project
            && !matches!(evidence.seen(request), Seen::Ended(_))
    };
    let requests = requests_of(&red_dir(run))?;
    let asked = requests.iter().filter(|request| may_act(request));
    let agents = evidence.red_agents().into_iter();
    let agents = agents.filter(|(of, _)| of == project);
    let before = evidence.repaired_before().keys();
    let before = before.filter(|of| *of == project);
    Ok(asked
        .map(Request::name)
        .chain(agents.map(|(_, agent)| agent))
        .chain(before.map(|_| "an agent of an earlier session".to_owned()))
        .collect())
}
