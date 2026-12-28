//! `review-first` past its preparation (#9799): it runs the panel in a job of
//! its own and gives what each assignment came to.
//!
//! The round's files say how far it is, so a job that was cut off is made
//! again and calls only who still owes an answer. Three things are looked at
//! before any call: a job of the step that still runs, a call under way, and a
//! call whose process ended without a word, whose CLI may have run. The last
//! is held as `uncertain` until the owner counts it as a failed attempt.

use super::{Outcome, ReviewFirstArgs, Run, Verb, brief};
use crate::{
    bgjob_commands::{jobs_left_under, start_output},
    implement_epic_commands::{
        CloneArgs, ReviewPanelArgs, all_file_names, bindings,
        clone::clone_verb,
        outstanding::{self, Outstanding},
        posting::{UNCONFIRMED_EXIT, owes},
        read_optional_file,
        review_cli::panel::{Took, left, review_panel_holding, standing},
        round_files::{self, RoundLock, write_durable},
        round_inputs,
        work::usage_rows,
    },
};
use larch_core::{
    HeldFile,
    implement_epic::{
        checks::Files,
        cost::cli::{LOST, UsageRow},
        inputs::{self, Inputs},
        panel_pins::{Cli, Role},
        preparation::{sorting_due, untriaged},
        step_panel::ORDINARY,
        timeline::parse_timeline,
        utc_now, waiting,
    },
};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

/// Exit status of a round held by a call whose outcome nobody knows.
const UNCERTAIN_EXIT: u8 = 7;

/// Exit status of a refusal no call was spent on, a clone's among them.
const REFUSED_EXIT: u8 = 1;

/// Exit status of `review-panel` for a round with an answer missing.
const UNANSWERED_EXIT: u8 = 2;

/// The budget of the job, as the instructions give a reviewer call's.
const BUDGET_SECONDS: u32 = 7500;

/// How long a job waits for a call another command has under way.
const UNDER_WAY: Duration = Duration::from_mins(30);

/// The dispatcher's lock in the step's directory: one job of it at a time.
const LOCK: &str = ".review-first.lock";

/// The job whose lines were given last.
const TOLD: &str = ".review-first-told";

/// Starts a job of the step's directory by its name and its command's words.
type Start<'a> = &'a dyn Fn(&Path, &str, &[String]) -> Result<String, String>;

/// What `review-first` does outside its files, as a test replaces it.
pub struct Effects<'a> {
    /// Start the job `name` with the command's words: its `STARTED` line.
    pub start: Start<'a>,
    /// The names of the step's jobs that may still run.
    pub live: &'a dyn Fn(&Path) -> Result<Vec<String>, String>,
    pub clone: &'a dyn Fn(&CloneArgs) -> Verb,
    /// Run the panel, calling none of the reviewers named.
    pub panel: &'a dyn Fn(&ReviewPanelArgs, &[String]) -> Verb,
}

/// The command's own effects.
pub const EFFECTS: Effects<'static> = Effects {
    start: &start_job,
    live: &live_jobs,
    clone: &clone_verb,
    panel: &review_panel_holding,
};

/// Effects that start nothing and see no job: a test's of the preparation.
#[cfg(test)]
pub const NO_JOB: Effects<'static> = Effects {
    start: &|_, _, _| Ok("BGJOB_STATUS=STARTED".to_owned()),
    live: &|_| Ok(Vec::new()),
    clone: &|_| Err("no clone in this test".to_owned()),
    panel: &|_, _| Err("no panel in this test".to_owned()),
};

fn start_job(dir: &Path, name: &str, command: &[String]) -> Result<String, String> {
    let dir = dir.display().to_string();
    let budget = BUDGET_SECONDS.to_string();
    let words = [
        "--step",
        name,
        "--tmpdir",
        &dir,
        "--clone-path",
        &dir,
        "--budget-s",
        &budget,
        "--",
    ];
    let words: Vec<OsString> = words
        .into_iter()
        .map(OsString::from)
        .chain(command.iter().map(OsString::from))
        .collect();
    start_output(&words)
}

fn live_jobs(dir: &Path) -> Result<Vec<String>, String> {
    let (jobs, unread) = jobs_left_under(dir, &bindings::bgjob_registry_root());
    // One that can't be seen may be a paid call: nothing starts beside it.
    unread.map_or_else(
        || Ok(jobs.into_iter().map(|(name, _)| name).collect()),
        |why| Err(format!("the step's jobs can't be read: {why}")),
    )
}

/// Round `round` of the step that `args` names, once it is prepared.
pub(super) struct Prepared<'a> {
    pub run: &'a Run,
    pub args: &'a ReviewFirstArgs,
    pub root: &'a str,
    pub dir: &'a Path,
    pub round: u32,
    pub prs: String,
    pub paths: Vec<String>,
}

/// The number of the job `name` of round `round`.
fn job_number(name: &str, round: u32) -> Option<u32> {
    name.strip_prefix(&format!("first-{round}-"))?.parse().ok()
}

/// The newest job of round `round` that ever started, by its files.
fn newest_job(dir: &Path, round: u32) -> Result<Option<u32>, String> {
    let jobs = dir.join("bgjob");
    let names = match all_file_names(&jobs) {
        Ok(names) => names,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", jobs.display())),
    };
    Ok(names
        .iter()
        .filter_map(|name| job_number(name.split('.').next()?, round))
        .max())
}

/// The one action that goes on from a job under way.
fn wait_line(run: &Run, step: &str, job: &str) -> String {
    let run = run.dir.display();
    format!(
        "wait {job}\twait --run {run} --step {step} --job {job}\tuntil BGJOB_STATUS=DONE, then review-first --run {run} --step {step}"
    )
}

/// The job of any round of the step that still runs, as its `wait` line.
///
/// # Errors
/// The step's jobs can't be read.
pub(super) fn under_way(
    run: &Run,
    step: &str,
    dir: &Path,
    effects: &Effects<'_>,
) -> Result<Option<String>, String> {
    let live = (effects.live)(dir)?;
    Ok(live
        .iter()
        .find(|name| name.starts_with("first-"))
        .map(|name| wait_line(run, step, name)))
}

/// A review call of the round whose process ended with no word of its outcome.
struct Uncertain {
    reviewer: String,
    row: UsageRow,
}

/// The calls of round `round` that no answer or end of their own settles, of
/// the reviewers who still owe an answer.
fn uncertain(dir: &Path, files: &Files, round: u32, took: &Took) -> Result<Vec<Uncertain>, String> {
    let named = round.to_string();
    let rows = usage_rows(dir)?;
    Ok(rows
        .into_iter()
        .filter(|row| row.status == LOST && row.role == Role::Review && row.round == named)
        .map(|row| Uncertain {
            reviewer: row.reviewer.as_str().to_owned(),
            row,
        })
        .filter(|one| {
            took.missing.contains(&one.reviewer)
                && !inputs::ended(files, round).any(|call| {
                    call.by == one.reviewer
                        && call.attempt == one.row.attempt
                        && call.start == one.row.start
                })
        })
        .collect())
}

fn uncertain_line(prepared: &Prepared<'_>, one: &Uncertain) -> String {
    let (reviewer, row) = (&one.reviewer, &one.row);
    format!(
        "uncertain {reviewer} attempt {} of {}: its process ended with no word, so its CLI may have run and been paid for: count it as a failed attempt with `review-first --run {} --step {} --spent {reviewer}`, which goes on with what is left",
        row.attempt,
        row.start,
        prepared.run.dir.display(),
        prepared.args.step
    )
}

/// Count each `--spent` reviewer's uncertain call as a failed attempt, in the
/// round's own evidence, so that every reader counts it once.
///
/// # Errors
/// A reviewer with no uncertain call, and a file not written.
fn spend(prepared: &Prepared<'_>, held: &[Uncertain], files: &Files) -> Result<(), String> {
    let round = prepared.round;
    let record = files
        .get(&Inputs::file(round))
        .ok_or_else(|| format!("round {round} has no {}", Inputs::file(round)))?;
    for name in &prepared.args.spent {
        let mut calls = held.iter().filter(|one| one.reviewer == *name).peekable();
        if calls.peek().is_none() {
            return Err(format!(
                "{name} has no uncertain call in round {round}: leave its --spent out"
            ));
        }
        for one in calls {
            let row = &one.row;
            let attempt = (row.attempt.parse())
                .map_err(|_| format!("attempt `{}` of {name} is no number", row.attempt))?;
            let (file, text) = inputs::ended_call(
                record,
                (round, name),
                (name, attempt),
                (&row.start, &row.end),
                "failed",
            );
            write_durable(prepared.dir, &file, text.as_bytes(), None)?;
        }
    }
    Ok(())
}

fn clones_file(round: u32) -> String {
    format!(".review-first-clones-{round}")
}

/// The clones recorded for round `round` that are still there.
fn clones(dir: &Path, round: u32) -> Result<BTreeMap<String, PathBuf>, String> {
    let text = read_optional_file(&dir.join(clones_file(round)))?;
    Ok(text
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(reviewer, path)| (reviewer.to_owned(), PathBuf::from(path)))
        .filter(|(_, path)| fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()))
        .collect())
}

/// `reviewer`'s clone: the recorded one, else a new one, made at most twice
/// and recorded once it is whole.
fn clone_of(
    prepared: &Prepared<'_>,
    reviewer: &str,
    clone: &dyn Fn(&CloneArgs) -> Verb,
) -> Result<PathBuf, String> {
    let mut had = clones(prepared.dir, prepared.round)?;
    if let Some(path) = had.get(reviewer) {
        return Ok(path.clone());
    }
    let args = CloneArgs {
        run: prepared.run.dir.clone(),
        step: prepared.args.step.clone(),
        prs: Some(prepared.prs.clone()),
        branch: None,
    };
    let made = clone(&args).or_else(|_| clone(&args))?;
    let path = made
        .lines
        .first()
        .and_then(|line| line.strip_prefix("cloned\t")?.split('\t').next())
        .map(PathBuf::from)
        .ok_or("the clone printed no `cloned` line")?;
    had.insert(reviewer.to_owned(), path.clone());
    let rows: Vec<String> = had
        .iter()
        .map(|(name, path)| format!("{name}\t{}\n", path.display()))
        .collect();
    let text = rows.concat();
    let file = clones_file(prepared.round);
    write_durable(prepared.dir, &file, text.as_bytes(), None)?;
    Ok(path)
}

/// Settle the usage of the calls that ended, once none of the round is under
/// way: another command's call may still answer.
///
/// # Errors
/// A call still under way after [`UNDER_WAY`].
fn settled(dir: &Path, round: u32) -> Result<(), String> {
    let until = Instant::now()
        + if cfg!(test) {
            Duration::ZERO
        } else {
            UNDER_WAY
        };
    let named = round.to_string();
    loop {
        let Outstanding { running, .. } = outstanding::settle(dir);
        let Some(call) = running.iter().find(|call| call.row.round == named) else {
            return Ok(());
        };
        if Instant::now() >= until {
            return Err(format!(
                "a call of {} for round {round} is still under way, started {}: run review-first again once it ended",
                call.reviewer, call.row.start
            ));
        }
        thread::sleep(Duration::from_secs(2));
    }
}

/// What every assignment of round `round` came to, once each reviewer answered
/// or is out, every answer is on the PR and the new findings are sorted. The
/// step's log gets its `review` line, once.
///
/// # Errors
/// The round's files or the log can't be read or written.
fn report(run: &Run, step: &str, dir: &Path, round: u32) -> Result<Option<Outcome>, String> {
    let took = standing(dir, step, round)?;
    let mut files = round_inputs::trusted(dir)?;
    inputs::drop_strays(step, &mut files);
    let owed = took
        .ran
        .iter()
        .any(|name| owes(dir, &answer_file(round, name)));
    // An earlier larch's record names no panel: nobody was asked yet.
    let nobody = took.ran.is_empty() && took.failed.is_empty();
    if nobody
        || !took.missing.is_empty()
        || owed
        || (!took.ran.is_empty() && sorting_due(&files, round))
    {
        return Ok(None);
    }
    let rows = usage_rows(dir)?;
    let clones = clones(dir, round)?;
    let mut lines = vec![format!("round {round}")];
    for name in took.ran.iter().chain(&took.failed) {
        let named = round.to_string();
        let attempts = rows
            .iter()
            .filter(|row| {
                row.role == Role::Review && row.round == named && row.reviewer.as_str() == name
            })
            .count();
        let clone = clones
            .get(name)
            .map_or_else(|| "-".to_owned(), |path| path.display().to_string());
        let (word, file) = if took.ran.contains(name) {
            ("answered", answer_file(round, name))
        } else {
            ("failed", "-".to_owned())
        };
        lines.push(format!(
            "outcome {name}\t{word}\t{file}\tcalls {attempts}\t{clone}"
        ));
    }
    lines.extend(left(&files, round)?);
    let (end, code) = took.end(round);
    lines.push(end);
    log_review(run, step, dir, (round, &took, &files))?;
    Ok(Some(Outcome::with_code(lines, code)))
}

fn answer_file(round: u32, reviewer: &str) -> String {
    format!("findings-{round}-{reviewer}.md")
}

/// Write the round's `review` line into the step's log unless it is there.
fn log_review(
    run: &Run,
    step: &str,
    dir: &Path,
    (round, took, files): (u32, &Took, &Files),
) -> Result<(), String> {
    let panel = inputs::of_round(files, round)?.map_or_else(Vec::new, |record| record.panel);
    let opus = Cli::Opus.as_str();
    let mut ran = Vec::new();
    for name in &took.ran {
        if name == opus && !panel.contains(name) {
            let out = took
                .failed
                .iter()
                .filter(|name| ORDINARY.iter().any(|cli| cli.as_str() == name.as_str()));
            ran.extend(out.map(|name| format!("{opus} for {name}")));
        } else {
            ran.push(name.clone());
        }
    }
    let words = |names: &[String]| {
        if names.is_empty() {
            "-".to_owned()
        } else {
            names.join(",")
        }
    };
    let text = format!("{round} ran {} failed {}", words(&ran), words(&took.failed));
    let who = format!("review-first of {step}");
    let _lock = RoundLock::take(dir, &who, round_files::lock_seconds()?)?;
    let log = read_optional_file(&dir.join("log.md"))?;
    let (entries, _) = parse_timeline(&format!("### step\n{log}"));
    let lead = format!("{round} ran ");
    if entries
        .iter()
        .any(|entry| entry.phase == "review" && entry.text.starts_with(&lead))
    {
        return Ok(());
    }
    run.log(step, &waiting::log_line(&utc_now(), "review", &text))
}

/// The outcome of a review whose answers no triage has read yet; `None` while
/// something of it is still to do, or when there is none.
///
/// # Errors
/// As [`report`].
pub(super) fn collected(run: &Run, step: &str, dir: &Path) -> Result<Option<Outcome>, String> {
    let files = round_inputs::trusted(dir)?;
    let names = all_file_names(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    untriaged(&files, &names)?.map_or(Ok(None), |round| report(run, step, dir, round))
}

/// Start the round's job, or say why none may start, with the way on.
///
/// # Errors
/// A `--spent` with no uncertain call, a call still under way, and a job that
/// could not be started.
pub(super) fn launch(
    prepared: &Prepared<'_>,
    mut lines: Vec<String>,
    effects: &Effects<'_>,
) -> Verb {
    let (dir, round) = (prepared.dir, prepared.round);
    let step = &prepared.args.step;
    settled(dir, round)?;
    let files = round_inputs::trusted(dir)?;
    let took = standing(dir, step, round)?;
    let held = uncertain(dir, &files, round, &took)?;
    spend(prepared, &held, &files)?;
    let newest = newest_job(dir, round)?;
    if prepared.args.spent.is_empty()
        && let Some(number) = newest
        && let Some(told) = tell(dir, &format!("first-{round}-{number}"))?
    {
        lines.extend(told.lines);
        lines.push("again: run the same review-first once what the lines above say is put right: it goes on from there and makes no ended call twice".to_owned());
        return Ok(Outcome::with_code(lines, told.code));
    }
    let left: Vec<&Uncertain> = held
        .iter()
        .filter(|one| !prepared.args.spent.contains(&one.reviewer))
        .collect();
    if !left.is_empty()
        && (took.missing.iter()).all(|name| left.iter().any(|one| one.reviewer == *name))
    {
        lines.extend(left.into_iter().map(|one| uncertain_line(prepared, one)));
        return Ok(Outcome::with_code(lines, UNCERTAIN_EXIT));
    }
    let job = format!("first-{round}-{}", newest.map_or(1, |number| number + 1));
    lines.push(
        (effects.start)(dir, &job, &command(prepared))?
            .trim_end()
            .to_owned(),
    );
    lines.push(wait_line(prepared.run, step, &job));
    Ok(Outcome::ok(lines))
}

/// The words of the job: this command, told that it is in its job.
fn command(prepared: &Prepared<'_>) -> Vec<String> {
    let mut words = vec![
        format!("{}/scripts/larch.sh", prepared.root),
        "implement-epic".to_owned(),
        "review-first".to_owned(),
        "--run".to_owned(),
        prepared.run.dir.display().to_string(),
        "--step".to_owned(),
        prepared.args.step.clone(),
        "--prs".to_owned(),
        prepared.prs.clone(),
    ];
    if let Some(file) = &prepared.args.context_file {
        words.extend(["--context-file".to_owned(), file.display().to_string()]);
    }
    words.push("--in-job".to_owned());
    words
}

/// The lines and the exit status of the ended job `job`, once: `None` when
/// they were given before.
fn tell(dir: &Path, job: &str) -> Result<Option<Outcome>, String> {
    if read_optional_file(&dir.join(TOLD))?.trim_end() == job {
        return Ok(None);
    }
    let of = |end: &str| read_optional_file(&dir.join("bgjob").join(format!("{job}.{end}")));
    let result = of("result.env")?;
    let rc = result
        .lines()
        .find_map(|line| line.strip_prefix("BGJOB_RC="))
        .unwrap_or("-")
        .to_owned();
    let mut lines = vec![format!("ended {job} {rc}")];
    lines.extend(of("stdout.log")?.lines().map(str::to_owned));
    lines.extend(of("stderr.log")?.lines().map(str::to_owned));
    write_durable(dir, TOLD, format!("{job}\n").as_bytes(), None)?;
    // A job that was cut off has only this to say: the next call goes on.
    let code = rc.parse().ok().filter(|code| *code != 0);
    Ok(Some(Outcome::with_code(
        lines,
        code.unwrap_or(REFUSED_EXIT),
    )))
}

/// Run the panel to the end of its round, within its job.
///
/// # Errors
/// Another job of the step that runs the panel, a call still under way, and
/// files that can't be read.
pub(super) fn conduct(
    prepared: &Prepared<'_>,
    mut lines: Vec<String>,
    effects: &Effects<'_>,
) -> Verb {
    let (dir, round) = (prepared.dir, prepared.round);
    let step = &prepared.args.step;
    let path = dir.join(LOCK);
    let failed = |error: std::io::Error| format!("{}: {error}", path.display());
    let file = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(failed)?;
    // A job started beside a live one waits here, then finds its answers.
    let _held = HeldFile::lock(file).map_err(failed)?;
    let mut asked: Vec<String> = Vec::new();
    let mut last = UNANSWERED_EXIT;
    loop {
        settled(dir, round)?;
        if let Some(done) = report(prepared.run, step, dir, round)? {
            lines.extend(done.lines);
            return Ok(Outcome::with_code(lines, done.code));
        }
        let files = round_inputs::trusted(dir)?;
        let took = standing(dir, step, round)?;
        let held = uncertain(dir, &files, round, &took)?;
        let waits: Vec<String> = held.iter().map(|one| one.reviewer.clone()).collect();
        let due: Vec<&String> = (took.ran.iter().chain(&took.missing))
            .filter(|name| !waits.contains(name))
            .collect();
        // Every reviewer of this pass was in the one before: nothing is new.
        if due.is_empty() || due.iter().all(|name| asked.contains(name)) {
            lines.extend(held.iter().map(|one| uncertain_line(prepared, one)));
            let (end, code) = took.end(round);
            // Every answer is there and its sorting or its post is not: the
            // panel's own lines say why.
            if code != 0 {
                lines.push(end);
            }
            let code = if held.is_empty() {
                last
            } else {
                UNCERTAIN_EXIT
            };
            return Ok(Outcome::with_code(lines, code));
        }
        let mut call = Vec::new();
        for name in &due {
            let clone = match clone_of(prepared, name, effects.clone) {
                Ok(clone) => clone,
                Err(why) => {
                    lines.push(format!("uncloned {name}: {why}"));
                    return Ok(Outcome::with_code(lines, REFUSED_EXIT));
                }
            };
            let brief = brief(
                prepared.run,
                prepared.args,
                prepared.root,
                (name, round, &prepared.prs),
            )?;
            call.extend([
                (*name).clone(),
                brief.display().to_string(),
                clone.display().to_string(),
            ]);
        }
        asked = due.into_iter().cloned().collect();
        let outcome = (effects.panel)(
            &ReviewPanelArgs {
                run: prepared.run.dir.clone(),
                step: step.clone(),
                role: Role::Review.as_str().to_owned(),
                round,
                prs: prepared.prs.clone(),
                call,
                findings: None,
                answers: None,
                before: None,
                paths: (!prepared.paths.is_empty()).then(|| prepared.paths.join(",")),
            },
            &waits,
        )?;
        for line in outcome
            .lines
            .iter()
            .filter(|line| line.contains(" replaces "))
        {
            let now = utc_now();
            prepared
                .run
                .log(step, &waiting::log_line(&now, "note", line))?;
        }
        last = outcome.code.max(REFUSED_EXIT);
        // The report gives the findings and the last line again.
        lines.extend((outcome.lines.into_iter()).take_while(|line| !line.starts_with("## ")));
        // Stopped, refused, unconfirmed: the lines say what to put right.
        if !matches!(outcome.code, 0 | UNANSWERED_EXIT) || outcome.code == UNCONFIRMED_EXIT {
            return Ok(Outcome::with_code(lines, outcome.code));
        }
    }
}
