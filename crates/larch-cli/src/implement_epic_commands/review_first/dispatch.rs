//! `review-first` past its preparation (#9799): it runs the panel in a job of
//! its own and gives what each assignment came to.
//!
//! The round's files say how far it is, so a job that was cut off is made
//! again and calls only who still owes an answer. Three things are looked at
//! before any call: a job of the step that still runs, a call under way, and a
//! call whose process ended without a word, whose CLI may have run. The last
//! is held as `uncertain`, a reviewer's or the judge's, until the owner counts
//! it as a failed attempt; one whose answer was saved is made whole instead.
//! With a call whose charge can't be recorded, nobody is called.

use super::{OWNED, Outcome, ReviewFirstArgs, Run, Verb, brief, no_panel};
use crate::{
    bgjob_commands::{entries_left_under, start_output},
    implement_epic_commands::{
        CloneArgs, ReviewPanelArgs, all_file_names,
        binding::with_forge,
        bindings,
        clone::clone_verb,
        locks,
        outstanding::{self, Outstanding},
        posting::{self, UNCONFIRMED_EXIT},
        read_optional_file,
        review_cli::panel::{Took, left, panel_asked, review_panel_holding, standing},
        round_files::{self, RoundLock, counting_files, write_durable},
        round_inputs,
        work::usage_rows,
    },
};
use larch_core::{
    HeldFile, entry_epic_verb,
    implement_epic::{
        calls::Calls,
        checks::Files,
        cost::cli::{LOST, UsageRow},
        forge::RunForge,
        inputs::{self, Inputs},
        panel_pins::{Cli, Role},
        panel_sessions::{Writer, writer_file},
        preparation::{finishing, sorting_due, untriaged},
        reviewed::reviewer_file,
        rounds,
        sorting::record::{self, Batch},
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

/// What `--spent` names the judge's call by.
const JUDGE: &str = Role::Sort.as_str();

/// Starts a job of the step's directory by its name and its command's words.
type Start<'a> = &'a dyn Fn(&Path, &str, &[String]) -> Result<String, String>;

/// What `review-first` does outside its files, as a test replaces it.
pub struct Effects<'a> {
    /// Start the job `name` with the command's words: its `STARTED` line.
    pub start: Start<'a>,
    /// The step's jobs that may still run.
    pub live: &'a dyn Fn(&Path) -> Result<Vec<LiveJob>, String>,
    pub clone: &'a dyn Fn(&CloneArgs) -> Verb,
    /// Run the panel, calling none of the reviewers named.
    pub panel: &'a dyn Fn(&ReviewPanelArgs, &[String]) -> Verb,
}

/// A job of the step that may still run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiveJob {
    pub name: String,
    /// The `implement-epic` verb it runs, when it is one of the long calls.
    pub verb: Option<String>,
}

impl LiveJob {
    /// Whether it is `review-first`'s own.
    fn first(&self) -> bool {
        self.name.starts_with("first-") || self.verb.as_deref() == Some("review-first")
    }

    /// Whether it is any other job that calls a reviewer or the judge,
    /// whatever its name.
    fn calls(&self) -> bool {
        let verb = self.verb.as_deref();
        matches!(verb, Some("review-panel" | "review-cli" | "sort-findings"))
    }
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

fn live_jobs(dir: &Path) -> Result<Vec<LiveJob>, String> {
    let (jobs, unread) = entries_left_under(dir, &bindings::bgjob_registry_root());
    let live = jobs.into_iter().map(|entry| LiveJob {
        verb: entry_epic_verb(&entry).map(str::to_owned),
        name: entry.step,
    });
    // One that can't be seen may be a paid call: nothing starts beside it.
    unread.map_or_else(
        || Ok(live.collect()),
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
        "wait {job}\twait --run {run} --step {step} --job {job}\tuntil BGJOB_STATUS=DONE, then {OWNED} review-first --run {run} --step {step}"
    )
}

/// Each job of the step that still runs its first review, of any round, or
/// calls a reviewer or the judge under another name, as its `wait` line.
///
/// # Errors
/// The step's jobs can't be read.
pub(super) fn under_way(
    run: &Run,
    step: &str,
    dir: &Path,
    effects: &Effects<'_>,
) -> Result<Vec<String>, String> {
    let live = (effects.live)(dir)?;
    Ok(live
        .iter()
        .filter(|job| job.first() || job.calls())
        .map(|job| wait_line(run, step, &job.name))
        .collect())
}

/// A call of the round whose process ended with no word of its outcome.
struct Lost {
    /// The reviewer, or [`JUDGE`].
    who: String,
    row: UsageRow,
}

impl Lost {
    /// The attempt's number.
    fn attempt(&self) -> Result<u8, String> {
        let attempt = &self.row.attempt;
        attempt
            .parse()
            .map_err(|_| format!("attempt `{attempt}` of {} is no number", self.who))
    }
}

/// The round's calls that no end of their own settles.
struct Unsettled {
    /// Those whose own answer is saved, each reviewer's newest.
    saved: Vec<Lost>,
    /// The other ones of the reviewers who still owe an answer, and the
    /// judge's: whether they were paid for is not known.
    uncertain: Vec<Lost>,
}

/// The calls of round `round` that no end of their own settles.
fn unsettled(dir: &Path, files: &Files, round: u32, took: &Took) -> Result<Unsettled, String> {
    let named = round.to_string();
    let rows = usage_rows(dir)?;
    let calls = Calls::ended(files, round).with_reviews(&rows, round);
    let mut left = Unsettled {
        saved: Vec::new(),
        uncertain: Vec::new(),
    };
    // The newest first: a CLI starts only where no answer is, so an answer
    // that no ended call gave is the newest lost one's.
    for row in rows.iter().rev() {
        if row.status != LOST || row.round != named {
            continue;
        }
        let name = row.reviewer.as_str();
        let mut lost = Lost {
            who: name.to_owned(),
            row: row.clone(),
        };
        if row.role == Role::Sort {
            JUDGE.clone_into(&mut lost.who);
            let file = record::call_file(round, (row.reviewer, lost.attempt()?));
            let due =
                inputs::asks_sorting(files, round) && !files.contains_key(&record::file(round));
            if due && !files.contains_key(&file) {
                left.uncertain.push(lost);
            }
        } else if row.role == Role::Review {
            let ended = inputs::ended(files, round).any(|call| {
                call.by == name && call.attempt == row.attempt && call.start == row.start
            });
            if ended {
                continue;
            }
            let answer = answer_file(round, name);
            let writer = read_optional_file(&dir.join(writer_file(&answer)))?;
            if files.contains_key(&answer)
                && calls.answer_started(name, name).is_none()
                && Writer::parse(&writer).is_some_and(|writer| writer.cli == name)
            {
                if left.saved.iter().all(|one| one.who != name) {
                    left.saved.push(lost);
                }
            } else if took.missing.contains(&lost.who) {
                left.uncertain.push(lost);
            }
        }
    }
    left.uncertain.reverse();
    Ok(left)
}

/// Record each of the `saved` calls as answered: its answer is there, and is
/// then posted with no CLI started.
fn keep_saved(dir: &Path, files: &Files, round: u32, saved: &[Lost]) -> Result<(), String> {
    for one in saved {
        write_end(dir, files, round, one, "ok")?;
    }
    Ok(())
}

/// Write how the lost review call `one` of round `round` ended, in the round's
/// own evidence, so that every reader counts it once.
fn write_end(
    dir: &Path,
    files: &Files,
    round: u32,
    one: &Lost,
    result: &str,
) -> Result<(), String> {
    let record = files
        .get(&Inputs::file(round))
        .ok_or_else(|| format!("round {round} has no {}", Inputs::file(round)))?;
    let (file, text) = inputs::ended_call(
        record,
        (round, &one.who),
        (&one.who, one.attempt()?),
        (&one.row.start, &one.row.end),
        result,
    );
    write_durable(dir, &file, text.as_bytes(), None)
}

/// Why nobody may be called for round `round`, as lines, the way on last: a
/// call's record that can't be read, or a call of the round whose charge could
/// not be recorded.
fn unrecorded(left: &Outstanding, round: u32) -> Option<Vec<String>> {
    let named = round.to_string();
    if !left.unread && left.unrecorded.iter().all(|call| call.row.round != named) {
        return None;
    }
    let mut lines: Vec<String> = (left.unsettled.iter())
        .map(|why| format!("unsettled {why}"))
        .collect();
    lines.push("again: nobody is called while an earlier call's charge is not recorded: once what the lines above say is put right, run the same review-first".to_owned());
    Some(lines)
}

fn uncertain_line(prepared: &Prepared<'_>, one: &Lost) -> String {
    let (reviewer, row) = (&one.who, &one.row);
    format!(
        "uncertain {reviewer} attempt {} of {}: its process ended with no word, so its CLI may have run and been paid for: count it as a failed attempt with `{OWNED} review-first --run {} --step {} --spent {reviewer}`, which goes on with what is left",
        row.attempt,
        row.start,
        prepared.run.dir.display(),
        prepared.args.step
    )
}

/// Count each `--spent` uncertain call as a failed attempt: a reviewer's in the
/// round's own evidence, the judge's in that call's own file.
///
/// # Errors
/// A name with no uncertain call, and a file not written.
fn spend(prepared: &Prepared<'_>, held: &[Lost], files: &Files) -> Result<(), String> {
    let (dir, round) = (prepared.dir, prepared.round);
    for name in &prepared.args.spent {
        let mut calls = held.iter().filter(|one| one.who == *name).peekable();
        if calls.peek().is_none() {
            return Err(format!(
                "{name} has no uncertain call in round {round}: leave its --spent out"
            ));
        }
        for one in calls {
            if one.row.role != Role::Sort {
                write_end(dir, files, round, one, "failed")?;
                continue;
            }
            let batch = Batch::of_round(files, round)?
                .ok_or_else(|| format!("round {round} has nothing to sort"))?;
            let why = Err("its process ended with no word".to_owned());
            let text = batch.call_text((&one.row.start, &one.row.end), &why);
            let file = batch.call_file((one.row.reviewer, one.attempt()?));
            // The first of a call's files stands, as where the judge ended.
            locks::create(&dir.join(&file), &text)
                .map_err(|why| format!("{file} could not be written: {why}"))?;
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
/// way: another command's call may still answer. What could not be settled.
///
/// # Errors
/// A call still under way after [`UNDER_WAY`].
fn settled(dir: &Path, round: u32) -> Result<Outstanding, String> {
    let until = Instant::now()
        + if cfg!(test) {
            Duration::ZERO
        } else {
            UNDER_WAY
        };
    let named = round.to_string();
    loop {
        let left = outstanding::settle(dir);
        let Some(call) = left.running.iter().find(|call| call.row.round == named) else {
            return Ok(left);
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

/// Whether a file of round `round` is not confirmed on the PR: an answer, an
/// addition to the round's record such as an ended call, a judge's call or the
/// sorting record. For all but an answer, the comment that counts must hold
/// the text that is here, whatever the record of its post says. One that is on
/// the PR no more is confirmed by the record that this very text was there.
///
/// # Errors
/// A record or the PR's comments that can't be read.
async fn unposted(
    forge: &dyn RunForge,
    (step, dir, files): (&str, &Path, &Files),
    round: u32,
) -> Result<bool, String> {
    let mut told = Vec::new();
    for (name, text) in files {
        if rounds::round_of_any(name) != Some(round) {
            continue;
        }
        if reviewer_file(name).is_some() {
            if posting::owed(dir, name)?.is_some() {
                return Ok(true);
            }
        } else if name.starts_with("sort-")
            || name.starts_with("inputs-") && inputs::fault(step, name, text, files).is_none()
        {
            match posting::confirmed(dir, name, text)? {
                Some(false) => return Ok(true),
                had => told.push((name, text, had.is_some())),
            }
        }
    }
    if told.is_empty() {
        return Ok(false);
    }
    let prs = inputs::of_round(files, round)?.map_or_else(Vec::new, |record| record.references());
    let first = prs
        .first()
        .ok_or_else(|| format!("round {round} has no {}", Inputs::file(round)))?;
    let there = counting_files(forge, step, first)
        .await
        .map_err(|why| format!("the PR's comments could not be read: {why}"))?;
    Ok(told.into_iter().any(|(name, text, had)| {
        !there
            .get(name)
            .map_or(had, |posted| rounds::is_post_of(posted, text))
    }))
}

/// What every assignment of round `round` came to, once each reviewer answered
/// or is out, the new findings are sorted and every file of it is on the PR.
/// The step's log gets its `review` line, once. While a call's charge can't be
/// recorded, the lines say so instead, and nothing is logged.
///
/// # Errors
/// A round for which nothing names a panel; and its files, the log or the PR
/// can't be read, or the log not written.
async fn report(
    forge: &dyn RunForge,
    run: &Run,
    (step, dir): (&str, &Path),
    round: u32,
) -> Result<Option<Outcome>, String> {
    let mut files = round_inputs::trusted(dir)?;
    inputs::drop_strays(step, &mut files);
    // The files that are there tell some of the reviewers, never all.
    if panel_asked(dir, &files, round)?.is_empty() {
        return Err(no_panel(step, round));
    }
    // First, as a row cut short leaves the usage unread until it is whole.
    if let Some(why) = unrecorded(&outstanding::settle(dir), round) {
        return Ok(Some(Outcome::with_code(why, REFUSED_EXIT)));
    }
    let took = standing(dir, step, round)?;
    if !took.missing.is_empty()
        || (!took.ran.is_empty() && sorting_due(&files, round))
        || unposted(forge, (step, dir, &files), round).await?
    {
        return Ok(None);
    }
    // Again, for a call that was under way at the first look.
    if let Some(why) = unrecorded(&outstanding::settle(dir), round) {
        return Ok(Some(Outcome::with_code(why, REFUSED_EXIT)));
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
    let panel = panel_asked(dir, files, round)?;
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

/// How far a review is whose answers no triage has read yet.
pub(super) enum Collected {
    /// Everything of its round is done, or a charge that the lines name holds
    /// it.
    Done(u32, Outcome),
    /// Something is still to do, or there is no such review: its round, when a
    /// file of it is not on the PR.
    Not { owing: Option<u32> },
}

/// How far the step's review is whose answers no triage has read yet, or
/// whose triage and list have no item.
///
/// # Errors
/// As [`report`].
pub(super) async fn collected(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
    dir: &Path,
) -> Result<Collected, String> {
    let mut files = round_inputs::trusted(dir)?;
    let names = all_file_names(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let Some(round) = untriaged(&files, &names)? else {
        if let Some(round) = finishing(&files, &names)?
            && let Some(done) = report(forge, run, (step, dir), round).await?
        {
            return Ok(Collected::Done(round, done));
        }
        return Ok(Collected::Not { owing: None });
    };
    if let Some(done) = report(forge, run, (step, dir), round).await? {
        return Ok(Collected::Done(round, done));
    }
    inputs::drop_strays(step, &mut files);
    let owing = unposted(forge, (step, dir, &files), round).await?;
    Ok(Collected::Not {
        owing: owing.then_some(round),
    })
}

/// Start the round's job, or say why none may start, with the way on.
///
/// # Errors
/// A `--spent` with no uncertain call, and a job that could not be started.
pub(super) fn launch(
    prepared: &Prepared<'_>,
    mut lines: Vec<String>,
    effects: &Effects<'_>,
) -> Verb {
    let (dir, round) = (prepared.dir, prepared.round);
    let step = &prepared.args.step;
    // A call another command has under way is the job's to wait for.
    if let Some(why) = unrecorded(&outstanding::settle(dir), round) {
        lines.extend(why);
        return Ok(Outcome::with_code(lines, REFUSED_EXIT));
    }
    let files = round_inputs::trusted(dir)?;
    let took = standing(dir, step, round)?;
    let held = unsettled(dir, &files, round, &took)?.uncertain;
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
    let left: Vec<&Lost> = held
        .iter()
        .filter(|one| !prepared.args.spent.contains(&one.who))
        .collect();
    let has = |who: &str| left.iter().any(|one| one.who == who);
    if !left.is_empty() && (has(JUDGE) || took.missing.iter().all(|name| has(name))) {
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

/// The panel's `--call` words for the `due` reviewers, or the line of the one
/// whose clone can't be made.
///
/// # Errors
/// A brief not written.
fn calls(
    prepared: &Prepared<'_>,
    due: &[&String],
    effects: &Effects<'_>,
) -> Result<Result<Vec<String>, String>, String> {
    let mut call = Vec::new();
    for name in due {
        let clone = match clone_of(prepared, name, effects.clone) {
            Ok(clone) => clone,
            Err(why) => return Ok(Err(format!("uncloned {name}: {why}"))),
        };
        let brief = brief(
            prepared.run,
            prepared.args,
            prepared.root,
            (name, prepared.round, &prepared.prs),
        )?;
        call.extend([
            (*name).clone(),
            brief.display().to_string(),
            clone.display().to_string(),
        ]);
    }
    Ok(Ok(call))
}

/// Run the panel to the end of its round, within its job.
///
/// # Errors
/// A call still under way after its wait, and files or a PR that can't be read.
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
        // First, as a row cut short leaves the usage unread until it is whole.
        if let Some(why) = unrecorded(&settled(dir, round)?, round) {
            lines.extend(why);
            return Ok(Outcome::with_code(lines, REFUSED_EXIT));
        }
        let files = round_inputs::trusted(dir)?;
        let took = standing(dir, step, round)?;
        keep_saved(
            dir,
            &files,
            round,
            &unsettled(dir, &files, round, &took)?.saved,
        )?;
        let done = with_forge(&prepared.run.epic(), async |forge, _| {
            report(forge, prepared.run, (step, dir), round).await
        })?;
        if let Some(done) = done {
            lines.extend(done.lines);
            return Ok(Outcome::with_code(lines, done.code));
        }
        let files = round_inputs::trusted(dir)?;
        let took = standing(dir, step, round)?;
        let held = unsettled(dir, &files, round, &took)?.uncertain;
        if held.iter().any(|one| one.who == JUDGE) {
            lines.extend(held.iter().map(|one| uncertain_line(prepared, one)));
            return Ok(Outcome::with_code(lines, UNCERTAIN_EXIT));
        }
        let waits: Vec<String> = held.iter().map(|one| one.who.clone()).collect();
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
        let call = match calls(prepared, &due, effects)? {
            Ok(call) => call,
            Err(uncloned) => {
                lines.push(uncloned);
                return Ok(Outcome::with_code(lines, REFUSED_EXIT));
            }
        };
        asked = due.into_iter().cloned().collect();
        // One that started since this job did may not have written its call down.
        let live = (effects.live)(dir)?;
        let others: Vec<&LiveJob> = live.iter().filter(|job| job.calls()).collect();
        if !others.is_empty() {
            lines.extend((others.iter()).map(|job| wait_line(prepared.run, step, &job.name)));
            return Ok(Outcome::with_code(lines, REFUSED_EXIT));
        }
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
        last = outcome.code.max(REFUSED_EXIT);
        // The report gives the findings and the last line again.
        lines.extend((outcome.lines.into_iter()).take_while(|line| !line.starts_with("## ")));
        // Stopped, refused, unconfirmed: the lines say what to put right.
        if !matches!(outcome.code, 0 | UNANSWERED_EXIT) || outcome.code == UNCONFIRMED_EXIT {
            return Ok(Outcome::with_code(lines, outcome.code));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::start_job;
    use larch_core::{ENV_BGJOB_OWNER_PID, ENV_CLAUDE_PID, ENV_LARCH_CLAUDE_PID};
    use std::{env, fs, os::unix::fs::PermissionsExt as _, path::Path, process::Command};

    /// Names the directory of [`the_start_of_the_job_needs_its_owner`]'s child.
    const CHILD: &str = "LARCH_TEST_REVIEW_FIRST_START";

    /// The job's own start, as the command makes it, in a process whose
    /// environment has none of the owner's variables, then the one that
    /// `owner.md`'s prefix sets. The daemon alone is a stand-in, which
    /// acknowledges its start and writes down the owner it was given.
    #[test]
    fn the_start_of_the_job_needs_its_owner() {
        if let Some(dir) = env::var_os(CHILD) {
            let command = ["/bin/echo".to_owned(), "x".to_owned()];
            let started = start_job(Path::new(&dir), "first-1-1", &command);
            if env::var_os(ENV_LARCH_CLAUDE_PID).is_none() {
                let why = started.expect_err("no owner");
                assert!(why.contains("missing session owner pid"), "{why}");
            } else {
                let line = started.expect("started");
                assert!(line.starts_with("BGJOB_STATUS=STARTED "), "{line}");
            }
            return;
        }
        let scratch = tempfile::tempdir().expect("scratch");
        let root = fs::canonicalize(scratch.path()).expect("root");
        for name in ["step", "registry"] {
            fs::create_dir(root.join(name)).expect(name);
        }
        let daemon = root.join("daemon");
        let owner = root.join("owner");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$LARCH_BGJOB_DAEMON_OWNER\" > '{}'\necho \"$$ $$\"\n",
            owner.display()
        );
        fs::write(&daemon, script).expect("daemon");
        fs::set_permissions(&daemon, fs::Permissions::from_mode(0o755)).expect("mode");
        let (_, module) = module_path!().split_once("::").expect("a crate's module");
        let pid = std::process::id().to_string();
        for given in [None, Some(&pid)] {
            let mut command = Command::new(env::current_exe().expect("test executable")); // lint-subprocess-via-runner: ok test-only child
            command
                .args([
                    &format!("{module}::the_start_of_the_job_needs_its_owner"),
                    "--exact",
                ])
                .env(CHILD, root.join("step"))
                .env("LARCH_TEST_BGJOB_DAEMON_EXECUTABLE", &daemon)
                .env(larch_core::ENV_BGJOB_REGISTRY_ROOT, root.join("registry"));
            for name in [ENV_BGJOB_OWNER_PID, ENV_LARCH_CLAUDE_PID, ENV_CLAUDE_PID] {
                command.env_remove(name);
            }
            if let Some(pid) = given {
                command.env(ENV_LARCH_CLAUDE_PID, pid);
            }
            let output = command.output().expect("the test");
            let said = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success(), "{said}");
            assert!(said.contains(" 1 passed"), "{said}");
            assert_eq!(owner.exists(), given.is_some());
        }
        let owner = fs::read_to_string(owner).expect("the owner");
        assert!(owner.contains(&format!("PID={pid}\n")), "{owner}");
    }
}
