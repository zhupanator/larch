//! Protocol 2's owner reply with no hand-back file, and the jobs an owner
//! left running (#9174).
//!
//! `record --reply` handles the result of the step's newest owner's Agent
//! call when it came with no hand-back recorded: a newer `handback.md` is
//! recorded as any hand-back; else a reply in the hand-back's form is written
//! as `handback.md` and recorded; else nothing is recorded, and the owner's
//! fixers decide between a successor now and the late-owner path.
//! `stop-jobs` stops the `bgjob` jobs left running in step directories, by
//! their registry entries alone.

use super::{
    Outcome, RecordArgs, Run, StepOnlyArgs, StopJobsArgs, Verb,
    advancing::beside::is_review,
    all_file_names, bindings, epic_driver, file_names, read_file, read_optional_file,
    recording::RECORDED,
    session_requests::{back, last_request, operation_of},
    steps,
    watching::mtime,
    write_atomic,
};
use crate::{
    bgjob_commands::{JobStop, UNREAD_JOB, stop_jobs_under_but},
    checks_run_commands::lasting::goes_on,
    programs::{handed_on, joined},
};
use larch_core::RegistryEntry;
use larch_core::implement_epic::{
    brief::{Role, description},
    handback::reply,
    is_token, protocol,
    requests::Back,
    table::one_line,
    utc_now, waiting,
};
use larch_core::{ENV_TEST_STOP_GRACE_S, epic_stop_grace};
use std::{
    cmp::Ordering,
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// Why `record` stops a job, in its note and its kill log.
pub(super) const HANDBACK_STOP_REASON: &str = "left running at the hand-back";
/// Why the end-of-session sweep (`stop-jobs` with no step) stops a job.
const SWEEP_STOP_REASON: &str = "left running when the session ended";
/// Why the jobs of a lost owner are stopped before its successor starts.
const LOST_STOP_REASON: &str = "left running by an owner whose conversation is lost";
/// Why `stop-jobs --step`, run when the session gives up on an owner, stops
/// a job.
const GIVE_UP_STOP_REASON: &str = "left running by an owner the session gave up on";
/// Why `record --reply` stops a job when the owner's reply is out of form
/// and no fixer may still run: no hand-back came.
const NO_HANDBACK_STOP_REASON: &str = "left running by an owner that returned with no hand-back";

/// `record`, with protocol 2's `--reply` and `--check`.
///
/// # Errors
/// Refuses `--reply` and `--check` under protocol 1, a reply out of form
/// under `--check`, and whatever `record` refuses.
pub fn record(args: &RecordArgs) -> Verb {
    let step_args = StepOnlyArgs {
        run: args.run.clone(),
        step: args.step.clone(),
    };
    let Some(reply_path) = &args.reply else {
        return steps::record(&step_args);
    };
    let run = Run::open(&args.run)?;
    let own_requests = protocol::keeps_owner(run.protocol()?);
    let step = args.step.as_str();
    let dir = run.step_dir(step)?;
    let text = read_file(reply_path)?;
    if args.check {
        let handback = reply::check(&run.table()?, &text, step)?;
        return Ok(Outcome::ok(vec![form_line(step, &handback)]));
    }
    // One that can't be read stops this before the reply takes the file's place.
    read_optional_file(&dir.join(RECORDED))?;
    let (owner, brief) = newest_owner(&dir, step)?;
    let file = dir.join("handback.md");
    let open = last_request(&dir)?.filter(|last| last.is_open() && last.given.is_some());
    let handed_back = match open.filter(|_| own_requests) {
        // Its owner has had other turns since its brief, each with a hand-back.
        Some(open) => {
            if mtime(reply_path) < open.given {
                return Err(format!(
                    "{} was written before {} was given, and is no answer to it: nothing was changed",
                    reply_path.display(),
                    open.name()
                ));
            }
            back(&run, &dir, &open)? != Back::Nothing
        }
        None => modified(&file).is_some_and(|written| written > brief),
    };
    if handed_back {
        return steps::record(&step_args);
    }
    match reply::check(&run.table()?, &text, step) {
        Ok(handback) => {
            write_atomic(&file, &text)?;
            let recorded = steps::record(&step_args)?;
            let mut lines = vec![form_line(step, &handback)];
            lines.extend(recorded.lines);
            Ok(Outcome::with_code(lines, recorded.code))
        }
        Err(why) => no_handback(&run, step, &dir, &owner, &one_line(&why)),
    }
}

fn form_line(
    step: &str,
    handback: &larch_core::implement_epic::handback::v2::OwnerHandbackV2,
) -> String {
    format!("form {step} {}", handback.owner.verdict.as_str())
}

/// When a file was last written, if it exists. A symlink is no such file.
pub(super) fn modified(file: &Path) -> Option<SystemTime> {
    let meta = fs::symlink_metadata(file).ok()?;
    meta.is_file().then(|| meta.modified().ok()).flatten()
}

/// The number of the owner whose brief a file's `name` says it is.
fn owner_number(name: &str) -> Option<u32> {
    match name.strip_prefix("brief-own")?.strip_suffix(".md")? {
        "" => Some(1),
        rest => rest.strip_prefix('-')?.parse().ok(),
    }
}

/// The newest owner brief in the step directory (`brief-own.md` is owner 1,
/// `brief-own-<n>.md` owner `n`): its owner's description and its time.
pub(super) fn newest_owner(dir: &Path, step: &str) -> Result<(String, SystemTime), String> {
    newest_owner_of(file_names(dir), dir, step)
}

/// [`newest_owner`] among the `names` read from the step directory.
///
/// # Errors
/// Names with no owner brief; a newest brief whose time can't be read.
pub(super) fn newest_owner_of(
    names: Vec<String>,
    dir: &Path,
    step: &str,
) -> Result<(String, SystemTime), String> {
    let (number, name) = names
        .into_iter()
        .filter_map(|name| Some((owner_number(&name)?, name)))
        .max()
        .ok_or_else(|| {
            format!(
                "{} holds no owner brief: no owner's reply to record",
                dir.display()
            )
        })?;
    let path = dir.join(&name);
    let time = modified(&path).ok_or_else(|| format!("{}: no time", path.display()))?;
    Ok((description(step, Role::Owner, number), time))
}

/// Whether the step's newest owner has written its hand-back, its last act.
pub(super) fn handed_back(dir: &Path, step: &str) -> bool {
    newest_owner(dir, step).is_ok_and(|(_, brief)| {
        modified(&dir.join("handback.md")).is_some_and(|written| written > brief)
    })
}

/// Whether a successor was briefed after the step's hand-back. A step
/// directory with no owner brief has none.
///
/// # Errors
/// A directory, a brief or a hand-back that can't tell.
pub(super) fn succeeded(dir: &Path, step: &str) -> Result<bool, String> {
    let names = all_file_names(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    if !names.iter().any(|name| owner_number(name).is_some()) {
        return Ok(false);
    }
    // From the listing that was read whole: a second one could miss the
    // successor's brief and take its predecessor's.
    let (owner, brief) = newest_owner_of(names, dir, step)?;
    let file = dir.join("handback.md");
    let written = modified(&file).ok_or_else(|| format!("{}: no time", file.display()))?;
    match brief.cmp(&written) {
        Ordering::Greater => Ok(true),
        Ordering::Less => Ok(false),
        Ordering::Equal => Err(format!(
            "{}: as old as the brief of {owner}",
            file.display()
        )),
    }
}

/// The rounds whose fixer the step's log says may still run.
///
/// # Errors
/// Names a log that is there but cannot be read.
pub(super) fn open_fixers(dir: &Path, step: &str) -> Result<Vec<u32>, String> {
    let log = read_optional_file(&dir.join("log.md"))?;
    Ok(reply::running_fixers(&log, step, |number| {
        dir.join(format!("fixer-{number}.md")).exists()
    }))
}

/// A `fixer <step> fix <n> may run` line for each of [`open_fixers`].
pub(super) fn fixer_lines(dir: &Path, step: &str) -> Result<Vec<String>, String> {
    Ok(open_fixers(dir, step)?
        .iter()
        .map(|number| format!("fixer {step} fix {number} may run"))
        .collect())
}

/// A reply out of form: the fixers that may still run, or else the owner's
/// jobs stopped, the deadline off, the anomaly, and a successor now, or none
/// while a job of the owner's may still run.
fn no_handback(run: &Run, step: &str, dir: &Path, owner: &str, why: &str) -> Verb {
    let mut lines = vec![format!("no-handback {step}: {why}")];
    let fixers = fixer_lines(dir, step)?;
    if !fixers.is_empty() {
        lines.extend(fixers);
        return Ok(Outcome::ok(lines));
    }
    let stopped = stop_owners_jobs(
        run,
        &[(step.to_owned(), dir.to_path_buf())],
        NO_HANDBACK_STOP_REASON,
    )?;
    let why = format!("returned with no hand-back: {why}");
    lines.extend(jobs_stopped(run, step, dir, owner, &why, stopped)?);
    Ok(Outcome::ok(lines))
}

/// The end of [`no_handback`] once the stop printed `lines`: with every job
/// ended, the successor; with one unanswered, no successor, since the job may
/// still work on the step.
pub(super) fn jobs_stopped(
    run: &Run,
    step: &str,
    dir: &Path,
    owner: &str,
    why: &str,
    mut lines: Vec<String>,
) -> Result<Vec<String>, String> {
    let unanswered = lines.iter().any(|line| line.starts_with("unanswered "));
    let _ = fs::remove_file(dir.join("deadline"));
    steps::log_anomaly(
        run,
        &format!("owner {owner} {why}"),
        &dir.display().to_string(),
        if unanswered {
            "record --reply took the deadline off and started no successor: a job of the owner's did not end"
        } else {
            "record --reply stopped the owner's jobs, took the deadline off and started a successor at once (why stale)"
        },
        "-",
    )?;
    lines.push(if unanswered {
        format!(
            "no-successor {step}: a job may still run; repeat stop-jobs --step {step} until it prints no unanswered line"
        )
    } else {
        format!("successor {step} why=stale")
    });
    Ok(lines)
}

/// Stop what a lost owner of `step` left running before a successor starts.
///
/// # Errors
/// As [`stop_step_jobs`].
pub(super) fn stop_for_successor(run: &Run, step: &str) -> Result<Vec<String>, String> {
    stop_owners_jobs(run, &step_dirs(run, step)?, LOST_STOP_REASON)
}

/// `stop-jobs`: the jobs left running in one step's directories, an earlier
/// session's too, or in every step directory of the run.
///
/// # Errors
/// Refuses protocol 1, an unsafe step name and a malformed grace override.
pub fn stop_jobs(args: &StopJobsArgs) -> Verb {
    let run = Run::open(&args.run)?;
    run.protocol()?;
    let reason = if args.step.is_some() {
        GIVE_UP_STOP_REASON
    } else {
        SWEEP_STOP_REASON
    };
    Ok(Outcome::ok(stop_step_jobs(
        &run,
        &match &args.step {
            Some(step) => step_dirs(&run, step)?,
            None => [swept(&run, None)?, jobs_of_drivers(&run, &run.session().1)?].concat(),
        },
        reason,
    )?))
}

/// The folder of each cycle of the epic's review, by its driver's key, whose job
/// the session `id` started. The folders are the loop's, and have one job at a
/// time.
///
/// # Errors
/// Names a job's record that can't be read.
pub(super) fn jobs_of_drivers(run: &Run, id: &str) -> Result<Vec<(String, PathBuf)>, String> {
    let mut own = Vec::new();
    for (key, dir) in epic_driver::dirs(run) {
        if operation_of(&dir)?.is_some_and(|it| it.key == id) {
            own.push((key, dir));
        }
    }
    Ok(own)
}

/// The step directories `stop-jobs` stops jobs under: `step`'s, or with no
/// step every step directory of the run, by name.
///
/// # Errors
/// Refuses an unsafe step name; names a `steps` directory that can't be read,
/// since it may have some (#10077).
pub(super) fn swept(run: &Run, step: Option<&str>) -> Result<Vec<(String, PathBuf)>, String> {
    let names = step.map_or_else(|| step_names(run), |step| Ok(vec![step.to_owned()]))?;
    let mut dirs = Vec::new();
    for name in names {
        let dir = run.step_dir(&name)?;
        dirs.push((name, dir));
    }
    Ok(dirs)
}

/// The name of each step directory of the run, sorted; none before its first.
fn step_names(run: &Run) -> Result<Vec<String>, String> {
    use std::io::ErrorKind::NotFound;
    let steps = run.dir.join("steps");
    let unread = |path: &Path, error| format!("{}: {error}", path.display());
    let mut names = match all_file_names(&steps) {
        Err(error) if error.kind() == NotFound => Vec::new(),
        names => names.map_err(|error| unread(&steps, error))?,
    };
    names.retain(|name| is_token(name));
    names.sort();
    let mut dirs = Vec::new();
    for name in names {
        let path = steps.join(&name);
        match fs::metadata(&path) {
            Ok(meta) if meta.is_dir() => dirs.push(name),
            Err(error) if error.kind() != NotFound => return Err(unread(&path, error)),
            _ => {}
        }
    }
    Ok(dirs)
}

/// The directories of `step` that one of its agents may have left a job in:
/// this run's, and that of each earlier run of the loop, whose owner may have
/// been held into this session.
///
/// # Errors
/// Refuses an unsafe step name; names a loop file that can't be read.
pub(super) fn step_dirs(run: &Run, step: &str) -> Result<Vec<(String, PathBuf)>, String> {
    let mut dirs = swept(run, Some(step))?;
    dirs.extend(
        super::recovering::earlier_dirs(run, step)?
            .into_iter()
            .map(|dir| (step.to_owned(), dir)),
    );
    Ok(dirs)
}

/// Stop the jobs left running in each step directory, side by side: print
/// `stopped <step> <job>` and log the note `stopped <job>: <reason>` for
/// each job stopped, and `unanswered <step> <job> <pid>` for each that
/// outlived its KILL or could not be checked. A registration that can't be read
/// may be a job of the step, so it is `unanswered <step> unread <path>: <why>`,
/// and a stop that failed is `unanswered <step> unread <why>`.
///
/// # Errors
/// Refuses a malformed grace override; names a log that could not be written.
pub(super) fn stop_step_jobs(
    run: &Run,
    steps: &[(String, PathBuf)],
    reason: &str,
) -> Result<Vec<String>, String> {
    stop_step_jobs_but(run, steps, reason, &|_| false)
}

/// [`stop_step_jobs`] of an owner that is gone, not of its step. Where one owner
/// keeps the step, its long check goes on, whose place in the line of the machine
/// would be lost (#9558), and so does the review, which isn't the owner's.
///
/// # Errors
/// As [`stop_step_jobs`], and an unknown protocol.
fn stop_owners_jobs(
    run: &Run,
    steps: &[(String, PathBuf)],
    reason: &str,
) -> Result<Vec<String>, String> {
    let keeps = protocol::keeps_owner(run.protocol()?);
    stop_step_jobs_but(run, steps, reason, &|job| {
        keeps && (goes_on(job) || is_review(&job.step))
    })
}

/// [`stop_step_jobs`], but for the jobs that `spares` names.
///
/// # Errors
/// As [`stop_step_jobs`].
pub(super) fn stop_step_jobs_but(
    run: &Run,
    steps: &[(String, PathBuf)],
    reason: &str,
    spares: &(dyn Fn(&RegistryEntry) -> bool + Sync),
) -> Result<Vec<String>, String> {
    let grace = epic_stop_grace(&bindings::env(ENV_TEST_STOP_GRACE_S).unwrap_or_default())?;
    let registry = bindings::bgjob_registry_root();
    stop_step_jobs_with(run, steps, reason, |dir| {
        let of = ("implement-epic", reason);
        Ok(stop_jobs_under_but(dir, &registry, Some(grace), of, spares))
    })
}

/// [`stop_step_jobs`] with `stop` stopping the jobs of one step directory,
/// so a test can play a job that outlives its KILL, and a stop that failed. That
/// one shows nothing of the step's jobs, so any may still run.
///
/// # Errors
/// Names a log that could not be written.
pub(super) fn stop_step_jobs_with(
    run: &Run,
    steps: &[(String, PathBuf)],
    reason: &str,
    stop: impl Fn(&Path) -> Result<Vec<(String, JobStop)>, String> + Sync,
) -> Result<Vec<String>, String> {
    let stop = &stop;
    // Every step's stop is started before any is waited on, so the whole
    // sweep waits one grace, however many steps it stops.
    let outcomes: Vec<Vec<(String, JobStop)>> = std::thread::scope(|scope| {
        let handles: Vec<_> = steps
            .iter()
            .map(|(_, dir)| {
                std::thread::Builder::new()
                    .spawn_scoped(scope, handed_on(move || stop(dir)))
                    .map_err(|error| format!("a step's stop did not start: {error}"))
            })
            .collect();
        let mut outcomes = Vec::new();
        for handle in handles {
            let outcome = handle.and_then(|handle| joined(handle.join(), "a step's stop")?);
            outcomes.push(
                outcome.unwrap_or_else(|why| vec![(UNREAD_JOB.to_owned(), JobStop::Unread(why))]),
            );
        }
        outcomes
    });
    let mut lines = Vec::new();
    for ((step, _), jobs) in steps.iter().zip(outcomes) {
        for (job, stop) in jobs {
            match stop {
                JobStop::Stopped => {
                    let note = format!("stopped {job}: {reason}");
                    run.log(step, &waiting::log_line(&utc_now(), "note", &note))?;
                    lines.push(format!("stopped {step} {job}"));
                }
                JobStop::Unanswered(pid) => lines.push(format!("unanswered {step} {job} {pid}")),
                JobStop::Unread(why) => lines.push(format!("unanswered {step} {job} {why}")),
                // Only for a job's own grace, and this stop names one.
                JobStop::NotAsked(why) => return Err(format!("{step} {job}: {why}")),
            }
        }
    }
    Ok(lines)
}
