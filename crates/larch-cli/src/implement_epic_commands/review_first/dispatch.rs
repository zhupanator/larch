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

use super::{
    OWNED, Outcome, ReviewFirstArgs, Run, Verb, argument, brief, child_inputs::lock_file, no_panel,
    not_lacking,
};
use crate::{
    bgjob_commands::{entries_left_under, start_output},
    implement_epic_commands::{
        CloneArgs, ReviewPanelArgs, all_file_names,
        attempts::own_job,
        binding::with_forge,
        bindings,
        clone::clone_verb,
        outstanding::{self, Outstanding},
        posting::{self, UNCONFIRMED_EXIT},
        read_optional_file,
        review_cli::{
            lost::{self, Lost, cut_off, keep_saved, none_uncertain, settled, write_end},
            panel::{Took, left, log_review, panel_asked, review_panel_holding, standing},
            sorting::{self, JUDGE, UNCERTAIN_EXIT},
        },
        round_files::{counting_files, write_durable},
        round_inputs,
        work::usage_rows,
    },
};
use larch_adapters::remove_file_if_present;
use larch_core::{
    HeldFile, RegistryEntry, entry_epic_verb,
    implement_epic::{
        calls::Calls,
        checks::Files,
        forge::RunForge,
        inputs::{self, Inputs},
        panel_pins::{Cli, Role},
        preparation::{finishing, sorting_due, untriaged},
        reread::forget,
        reviewed::reviewer_file,
        rounds,
        sorting::record::{self, Batch},
    },
    shell_quote,
};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::{self, TryLockError},
    path::{Path, PathBuf, absolute},
    thread,
    time::{Duration, Instant},
};

/// Exit status of a refusal no call was spent on, a clone's among them.
const REFUSED_EXIT: u8 = 1;

/// Exit status of `review-panel` for a round with an answer missing.
const UNANSWERED_EXIT: u8 = 2;

/// The budget of the job, as the instructions give a reviewer call's.
const BUDGET_SECONDS: u32 = 7500;

/// The dispatcher's lock in the step's directory: one job of it at a time.
pub(super) const LOCK: &str = ".review-first.lock";
/// The lock of the one call that looks whether to start the review's job.
pub(super) const START_LOCK: &str = ".review-first-start.lock";
/// How long a call waits for it: the holder may clone a project and ask its forge, and
/// an owner's tool call ends after 170 s.
pub(super) const START_WAIT: Duration = Duration::from_secs(120);
const START_POLL: Duration = Duration::from_millis(50);

/// The review's job that was started last.
pub(in crate::implement_epic_commands) const STARTED: &str = ".review-first-started";
/// The job whose lines were given last.
const TOLD: &str = ".review-first-told";
/// The word that tells a `review-first` that it is in the review's job.
pub(super) const IN_JOB: &str = "--in-job";

/// Starts a job of the step's directory by its name, its command's words and its
/// longest time in seconds.
type Start<'a> = &'a dyn Fn(&Path, &str, &[String], u32) -> Result<String, String>;

/// What `review-first` does outside its files, as a test replaces it.
pub struct Effects<'a> {
    /// Start the job `name` with the command's words: its `STARTED` line.
    pub start: Start<'a>,
    /// The step's jobs that may still run, without the one that the call is in and
    /// without a `review-first` that only starts the review's job: [`START_LOCK`]
    /// orders those.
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
    start: &start_step_job,
    live: &live_jobs,
    clone: &clone_verb,
    panel: &review_panel_holding,
};

/// Effects that start nothing and see no job: a test's of the preparation.
#[cfg(test)]
pub const NO_JOB: Effects<'static> = Effects {
    start: &|_, _, _, _| Ok("BGJOB_STATUS=STARTED".to_owned()),
    live: &|_| Ok(Vec::new()),
    clone: &|_| Err("no clone in this test".to_owned()),
    panel: &|_, _| Err("no panel in this test".to_owned()),
};

/// Start the job `name` of the step directory `dir` with the command's words,
/// for `budget` seconds at most: its `STARTED` line.
///
/// # Errors
/// The job could not be started.
pub(in crate::implement_epic_commands) fn start_step_job(
    dir: &Path,
    name: &str,
    command: &[String],
    budget: u32,
) -> Result<String, String> {
    let dir = dir.display().to_string();
    let budget = budget.to_string();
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
    // A call that waited for the job it runs in would wait for itself (#10646).
    let own = own_job(dir);
    // Two calls that waited for each other would both start nothing (#10654).
    let others = (jobs.into_iter()).filter(|entry| entry.step != own && !only_starts(entry));
    let live = others.map(|entry| LiveJob {
        verb: entry_epic_verb(&entry).map(str::to_owned),
        name: entry.step,
    });
    // One that can't be seen may be a paid call: nothing starts beside it.
    unread.map_or_else(
        || Ok(live.collect()),
        |why| Err(format!("the step's jobs can't be read: {why}")),
    )
}

/// Whether the job of `entry` is a `review-first` outside of the review's job.
fn only_starts(entry: &RegistryEntry) -> bool {
    let mut words = entry.child.command_signature.split(' ');
    entry_epic_verb(entry) == Some("review-first") && words.all(|word| word != IN_JOB)
}

/// Hold the step in `dir` from the look for a job at work to the start of one, so that
/// of calls made together one starts the review and the others find its job. A holder
/// that dies frees it.
///
/// # Errors
/// Another call holds it for all of `wait`, or it can't be taken.
pub(in crate::implement_epic_commands) fn starting(
    dir: &Path,
    wait: Duration,
) -> Result<HeldFile, String> {
    let since = Instant::now();
    let mut file = lock_file(dir, START_LOCK)?;
    loop {
        let (again, error) = match HeldFile::try_lock(file) {
            Ok(held) => return Ok(held),
            Err(failed) => failed,
        };
        let path = dir.join(START_LOCK);
        match error {
            TryLockError::WouldBlock if since.elapsed() < wait => thread::sleep(START_POLL),
            TryLockError::WouldBlock => {
                return Err(format!(
                    "another review-first of this step has held {} for {} s, and nothing was started here: run the same review-first again once that one has ended",
                    path.display(),
                    wait.as_secs()
                ));
            }
            TryLockError::Error(error) => return Err(format!("{}: {error}", path.display())),
        }
        file = again;
    }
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

/// The newest job of round `round` that [`start`] put on record and that left files,
/// and the number of the next. An owner's own job may have such a name too, even that
/// of an ended one, and only takes its number (#10646).
pub(super) fn newest_job(dir: &Path, round: u32) -> Result<(Option<u32>, u32), String> {
    let files = job_files(dir)?;
    let names = files.iter().filter_map(|name| name.split('.').next());
    let taken: Vec<u32> = names.filter_map(|name| job_number(name, round)).collect();
    let own = job_number(&own_job(dir), round);
    let record = read_optional_file(&dir.join(STARTED))?;
    let newest = job_number(record.trim_end(), round)
        .filter(|number| taken.contains(number) && Some(*number) != own);
    let next = taken.iter().max().map_or(1, |number| number + 1);
    Ok((newest, next))
}

/// The names of the files that the jobs of the step directory `dir` left.
///
/// # Errors
/// Names a directory that can't be read.
pub(in crate::implement_epic_commands) fn job_files(dir: &Path) -> Result<Vec<String>, String> {
    let jobs = dir.join("bgjob");
    match all_file_names(&jobs) {
        Ok(names) => Ok(names),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(format!("{}: {error}", jobs.display())),
    }
}

/// The one action that goes on from a job under way.
pub(super) fn wait_line(run: &Run, step: &str, job: &str) -> String {
    let run = argument(&run.dir);
    format!(
        "wait {job}\twait --run {run} --step {step} --job {job}\tuntil it no longer says running, then {OWNED} review-first --run {run} --step {step}"
    )
}

/// Have the lines `waits` go on with what `args` gives, from any folder: nothing else
/// has it yet.
///
/// # Errors
/// A path that can't be made whole.
pub(super) fn go_on_with(args: &ReviewFirstArgs, waits: &mut [String]) -> Result<(), String> {
    let context: Vec<PathBuf> = args.context_file.iter().cloned().collect();
    let paths = [
        ("--clone", &args.clone),
        ("--pr-text", &args.pr_text),
        ("--context-file", &context),
    ];
    let mut given = String::new();
    let mut add = |name: &str, value: &str| {
        given.extend([" ", name, " ", &shell_quote(value)]);
    };
    for (name, paths) in paths {
        for path in paths {
            let whole = absolute(path).map_err(|error| format!("{}: {error}", path.display()))?;
            add(name, &whole.display().to_string());
        }
    }
    for (name, words) in [("--target", &args.target), ("--add", &args.add)] {
        for word in words {
            add(name, word);
        }
    }
    if !args.prs.is_empty() {
        add("--prs", &args.prs.join(","));
    }
    for line in waits {
        line.push_str(&given);
    }
    Ok(())
}

/// Start a job of the review, its name on record first, so that no end of one is lost:
/// its `STARTED` line. A look that starts none ([`Effects::start`] gives no line) leaves
/// the record as it was.
///
/// # Errors
/// It could not be started or put on record.
pub(super) fn start(
    dir: &Path,
    effects: &Effects<'_>,
    (job, words, budget): (&str, &[String], u32),
) -> Result<String, String> {
    let before = read_optional_file(&dir.join(STARTED))?;
    write_durable(dir, STARTED, format!("{job}\n").as_bytes(), None)?;
    let line = (effects.start)(dir, job, words, budget)?;
    if line.is_empty() {
        if before.is_empty() {
            remove_file_if_present(&dir.join(STARTED))?;
        } else {
            write_durable(dir, STARTED, before.as_bytes(), None)?;
        }
    }
    Ok(line.trim_end().to_owned())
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
    let rows = usage_rows(dir)?;
    let calls = Calls::ended(files, round).with_reviews(&rows, round);
    let known = (files, &calls);
    let cut = cut_off((&rows, &[]), known, (Role::Review, round), &[]);
    let saved = lost::saved(dir, known, round, &cut)?;
    let mut uncertain: Vec<Lost> = (cut.iter())
        .flat_map(|one| one.fits.iter().map(|who| one.of(who)))
        .filter(|one| took.missing.contains(&one.who) && saved.iter().all(|had| had.who != one.who))
        .collect();
    if inputs::asks_sorting(files, round) && !files.contains_key(&record::file(round)) {
        for row in &rows {
            if sorting::lost(files, round, row)? {
                uncertain.push(Lost {
                    who: JUDGE.to_owned(),
                    row: row.clone(),
                });
            }
        }
    }
    Ok(Unsettled { saved, uncertain })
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
    one.line(&format!(
        "with `{OWNED} review-first --run {} --step {} --spent {}`",
        argument(&prepared.run.dir),
        prepared.args.step,
        one.who
    ))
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
            return Err(none_uncertain(name, round));
        }
        for one in calls {
            if one.row.role != Role::Sort {
                write_end(dir, files, round, one, "failed")?;
                continue;
            }
            let batch = Batch::of_round(files, round)?
                .ok_or_else(|| format!("round {round} has nothing to sort"))?;
            sorting::count_failed(dir, &batch, &one.row)?;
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
/// A round for which nothing names a panel, or whose panel has not one of the
/// reviewers `added`, nothing then settled or logged; and its files, the log or
/// the PR can't be read, or the log not written.
async fn report(
    forge: &dyn RunForge,
    run: &Run,
    (step, dir): (&str, &Path),
    (round, added): (u32, &[Cli]),
) -> Result<Option<Outcome>, String> {
    let mut files = round_inputs::trusted(dir)?;
    inputs::drop_strays(step, &mut files);
    // The files that are there tell some of the reviewers, never all.
    let panel = panel_asked(dir, &files, round)?;
    if panel.is_empty() {
        return Err(no_panel(step, round));
    }
    not_lacking(step, &files, (round, &panel), added)?;
    // Before the usage is read, which a row cut short prevents until it is
    // whole.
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
    log_review(run, step, round)?;
    Ok(Some(Outcome::with_code(lines, code)))
}

fn answer_file(round: u32, reviewer: &str) -> String {
    format!("findings-{round}-{reviewer}.md")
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
/// whose triage and list have no item. The call asks for the reviewers `added`.
///
/// # Errors
/// As [`report`].
pub(super) async fn collected(
    forge: &dyn RunForge,
    run: &Run,
    (step, dir): (&str, &Path),
    added: &[Cli],
) -> Result<Collected, String> {
    let mut files = round_inputs::trusted(dir)?;
    let names = all_file_names(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let Some(round) = untriaged(&files, &names)? else {
        if let Some(round) = finishing(&files, &names)?
            && let Some(done) = report(forge, run, (step, dir), (round, added)).await?
        {
            return Ok(Collected::Done(round, done));
        }
        return Ok(Collected::Not { owing: None });
    };
    if let Some(done) = report(forge, run, (step, dir), (round, added)).await? {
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
    let _starting = starting(dir, START_WAIT)?;
    // Another call may have started the job while this one prepared the round.
    let waits = under_way(prepared.run, step, dir, effects)?;
    if !waits.is_empty() {
        lines.extend(waits);
        return Ok(Outcome::ok(lines));
    }
    // A call another command has under way is the job's to wait for.
    if let Some(why) = unrecorded(&outstanding::settle(dir), round) {
        lines.extend(why);
        return Ok(Outcome::with_code(lines, REFUSED_EXIT));
    }
    let files = round_inputs::trusted(dir)?;
    let took = standing(dir, step, round)?;
    let held = unsettled(dir, &files, round, &took)?.uncertain;
    spend(prepared, &held, &files)?;
    let (newest, next) = newest_job(dir, round)?;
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
    let job = format!("first-{round}-{next}");
    lines.push(start(
        dir,
        effects,
        (&job, &command(prepared), BUDGET_SECONDS),
    )?);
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
    words.push(IN_JOB.to_owned());
    words
}

/// The lines and the exit status of the ended job `job`, once: `None` when
/// they were given before.
pub(super) fn tell(dir: &Path, job: &str) -> Result<Option<Outcome>, String> {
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
    forget();
    let mut asked: Vec<String> = Vec::new();
    let mut last = UNANSWERED_EXIT;
    loop {
        // First, as a row cut short leaves the usage unread until it is whole.
        if let Some(why) = unrecorded(&settled(dir, round, "review-first")?, round) {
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
            report(forge, prepared.run, (step, dir), (round, &[])).await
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
                spent: Vec::new(),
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
    use super::{BUDGET_SECONDS, start_step_job};
    use larch_core::{ENV_BGJOB_OWNER_PID, ENV_CLAUDE_PID, ENV_LARCH_CLAUDE_PID};
    use std::{env, fs, path::Path, process::Command};

    /// Names the directory of [`the_start_of_the_job_needs_its_owner`]'s child.
    const CHILD: &str = "LARCH_TEST_REVIEW_FIRST_START";

    /// The job's own start, as the command makes it, in a process whose
    /// environment has none of the owner's variables, then the one that
    /// `owner.md`'s prefix sets. The daemon alone is a stand-in, which
    /// acknowledges its start and writes down the owner it was given.
    #[test]
    fn the_start_of_the_job_needs_its_owner() {
        let _starts = larch_unit_test_starts::starting_programs_here_or_in_child(CHILD);
        if let Some(dir) = env::var_os(CHILD) {
            let command = ["/bin/echo".to_owned(), "x".to_owned()];
            let started = start_step_job(Path::new(&dir), "first-1-1", &command, BUDGET_SECONDS);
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
        larch_test_support::write_program(&daemon, &script);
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
            let both = [output.stdout, output.stderr].concat();
            let said = String::from_utf8_lossy(&both);
            assert!(output.status.success(), "{said}");
            assert!(said.contains(" 1 passed"), "{said}");
            assert_eq!(owner.exists(), given.is_some());
        }
        let owner = fs::read_to_string(owner).expect("the owner");
        assert!(owner.contains(&format!("PID={pid}\n")), "{owner}");
    }
}
