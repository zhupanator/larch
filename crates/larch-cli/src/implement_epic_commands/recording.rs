//! `record` under protocol 2 (#9173): the owner's hand-back recorded once,
//! whole, or with a clear remainder.
//!
//! Under the step's record lock, a hand-back recorded whole and not written
//! since is a replay and changes nothing. Otherwise the moves of
//! [`recording::moves`] are walked in order, those of the forge and the log
//! made, those of the state only tried. Then all of the state is read
//! afresh, moved and saved at once, under the run's state lock, so a
//! `record` of another step made meanwhile is kept, and nothing sees the step
//! half recorded. Before any of it the step's `recording.json` keeps what is
//! begun, until the receipt: a run after a crash goes on from it, and until
//! then [`super::unfinished`] holds the step (#9790). A
//! forge failure stops the walk with the moves made kept, the deadline off,
//! an `unrecorded` file and exit 3; a run again makes only the moves left. A
//! refusal keeps the moves made and the deadline, and exits 1. Moves to
//! `review` and `merged` call no forge, but a `merged` hand-back is held to it
//! before the first move ([`shown_merged`], #9788). The move to `agreed` first runs the
//! `reviewed` gate (#9191), which reads the forge only where a head is not
//! one a review or check read, or where the continuation carried round files
//! in (those it fetches from the step's PRs first, as `round-fetch` does): a
//! `blocked` gate refuses the move and leaves the step in `review`, and a
//! forge read that fails stops the walk as any forge failure does.

use super::{
    Outcome, Run, Verb,
    advancing::beside::is_review,
    answering::{Answers, answers, settle as settle_request},
    binding::with_forge,
    checkpoint::marked_by_run,
    evidence_gate::{self, When},
    fell_short::{self, By},
    finding::sorted::due_lines,
    locks::{started, try_lock, unlock},
    named_step, own_merge, own_text,
    recovering::refuse_hiding,
    remainders,
    replying::{HANDBACK_STOP_REASON, fixer_lines, step_dirs, stop_step_jobs_but, succeeded},
    reviewing, round_files, round_inputs,
    steps::{keep_next_phase, mark_handed_back, note_once, question_reads},
    unfinished::{self, Identity},
    write_atomic,
};
use crate::{checks_run_commands::lasting::goes_on, review_engine_commands::child_rounds::Child};
use larch_core::implement_epic::{
    elsewhere::{self, Standing},
    fell_short::CHECK_WRONG,
    forge::{ChangeState, RunForge},
    handback::{
        Verdict,
        recording::{self, Move, RecordLine},
        remainder::{self, LEFT_TSV},
        v2::{OwnerHandbackV2, parse_owner_v2, prepare},
    },
    holder,
    identity::step_prs,
    ops::{Effect, RunLists},
    protocol, read_optional_file,
    reviewed::Verdict as Gate,
    table::{StateTable, Step, StepKind, StepState, one_line},
    timeline::is_full_sha,
    utc_now,
};
use std::{
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// A step's record of hand-backs recorded whole, one line each, by `record`
/// and `skill-record`.
pub const RECORDED: &str = "recorded.tsv";
/// A step's mark of a `record` a forge failure stopped: its line.
pub const UNRECORDED: &str = "unrecorded";
/// A step's mark of the last hand-back `record` refused: its digest and time.
pub const REFUSED: &str = "refused";
/// A step's mark that the jobs its owner left may still run: made before a
/// hand-back is recorded, gone once they were stopped.
pub(super) const UNSTOPPED: &str = "jobs-unstopped";
const RECORD_LOCK: &str = "record.lock";
/// The run's lock around each read, change and save of its state (#9790) and
/// of its waiting list (#9773), by every command.
const STATE_LOCK: &str = "state.lock";
/// How long a `record` waits for another `record` of the same step, or of
/// any step for the run's state.
const RECORD_LOCK_SECONDS: u64 = 120;

/// A step's record lock, the run's state lock or the lock of the loop's
/// `settling`, let go when dropped.
pub(super) struct RecordLock {
    path: PathBuf,
    line: String,
}

impl RecordLock {
    /// Take the lock at `path` for `kind` (`record`, `state` or `settling`),
    /// waiting while a live process holds it.
    ///
    /// # Errors
    /// Names the lock and its holder when it can't be had.
    pub(super) fn take(path: PathBuf, kind: &str, step: &str) -> Result<Self, String> {
        let pid = std::process::id();
        let mark = uuid::Uuid::new_v4().simple();
        let line = started(pid, &format!("{pid} {kind} {step} {mark}"));
        let deadline = Instant::now() + Duration::from_secs(RECORD_LOCK_SECONDS);
        while !try_lock(&path, &line)? {
            if Instant::now() >= deadline {
                let holder = fs::read_to_string(&path).unwrap_or_default();
                return Err(format!(
                    "the {kind} lock {} is held by {}: nothing more was recorded",
                    path.display(),
                    holder::shown(&holder)
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(Self { path, line })
    }
}

impl Drop for RecordLock {
    fn drop(&mut self) {
        unlock(&self.path, &self.line);
    }
}

/// The run's state lock, held until dropped. What changes the waiting list
/// asks for it, so a command takes it once. A command that also needs the
/// loop's ledger lock takes that one first.
pub(super) struct StateLock {
    _lock: RecordLock,
}

impl StateLock {
    /// Take `run`'s state lock for `what`, a step or a command.
    ///
    /// # Errors
    /// Names the lock and its holder when it can't be had.
    pub(super) fn take(run: &Run, what: &str) -> Result<Self, String> {
        RecordLock::take(run.dir.join(STATE_LOCK), "state", what).map(|lock| Self { _lock: lock })
    }
}

/// A result checked against the step as it was read, `step`, and ready to
/// change it.
pub struct CheckedResult<'a> {
    pub step: &'a Step,
    pub output: &'a str,
    /// Keeps that the result was taken.
    pub accept: &'a (dyn Fn() -> Result<(), String> + Sync),
}

impl CheckedResult<'_> {
    /// Take `run`'s state lock and give the table under it, once the step is
    /// still of the kind, state, issue, PRs and heads it was checked with.
    ///
    /// # Errors
    /// A step that changed meanwhile, or a file that can't be read or written.
    pub(super) fn take(&self, run: &Run) -> Result<(StateLock, StateTable), String> {
        let name = &self.step.name;
        let lock = StateLock::take(run, name)?;
        let table = run.table()?;
        let same = |now: &Step| {
            let seen = self.step;
            (now.kind, now.state) == (seen.kind, seen.state)
                && (&now.issue, &now.mr, &now.head) == (&seen.issue, &seen.mr, &seen.head)
        };
        if !table.get(name).is_some_and(same) {
            return Err(format!(
                "step {name} changed while its result was checked: record it again"
            ));
        }
        named_step(&table, name)?;
        (self.accept)()?;
        Ok((lock, table))
    }
}

/// Why the walk stopped.
enum Stop {
    /// A refusal: exit 1, the deadline kept.
    Refused(String),
    /// A forge failure: exit 3, to run again.
    Failed(String),
}

impl Stop {
    fn why(self) -> String {
        let (Self::Refused(why) | Self::Failed(why)) = self;
        why
    }
}

/// `record --step <step>` under protocol 2.
///
/// # Errors
/// Refuses a hand-back that fails its checks, and a move the state refuses.
pub fn record(run: &Run, step: &str, dir: &Path) -> Verb {
    let mut beside = Vec::new();
    let recorded = record_beside(run, step, dir, &mut beside);
    if recorded.is_err() {
        // The refusal goes to stderr: what holds the step goes to stdout first.
        let mut stdout = std::io::stdout().lock();
        for line in &beside {
            let _ = writeln!(stdout, "{line}");
        }
    }
    recorded
}

/// [`record`], which leaves in `beside` the lines that stand beside a refusal:
/// the fixers that may still run, and the jobs stopped or not. When only the
/// stop after a record failed, they are that record's lines.
///
/// # Errors
/// As [`record`].
pub(super) fn record_beside(run: &Run, step: &str, dir: &Path, beside: &mut Vec<String>) -> Verb {
    let _lock = RecordLock::take(dir.join(RECORD_LOCK), "record", step)?;
    let (file, bytes, written) = read_handback(dir)?;
    let resolved =
        fs::canonicalize(&file).map_err(|error| format!("{}: {error}", file.display()))?;
    let digest = recording::digest(&bytes);
    let again = match std::str::from_utf8(&bytes).map(|text| answers(run, dir, text)) {
        Ok(Ok(Answers::Changed(why) | Answers::Late(why))) => {
            return Err(format!("{}: {why}", file.display()));
        }
        Ok(Ok(Answers::Again)) => true,
        // One out of form is refused below, as any other.
        _ => false,
    };
    // Read before anything is recorded or refused, so that one that can't be
    // read leaves the whole record to be made again.
    let fixers = fixer_lines(dir, step)?;
    let dirs = step_dirs(run, step)?;
    // The very hand-back written once more is still the one that was recorded,
    // also when something else of the step was recorded since.
    let receipt = if again {
        recording::records(&read_optional_file(&dir.join(RECORDED))?)
            .into_iter()
            .rfind(|line| line.digest == digest)
    } else {
        last_receipt(dir, &digest, written)?
    };
    if let Some(last) = receipt
        // Refused when another hand-back's recording is unfinished.
        && unfinished::resumed(run, step, dir, &digest)?.is_none()
    {
        // Left by a record that ended right after its receipt.
        if unfinished::read(dir)?.is_none() {
            unfinished::end(dir)?;
        }
        if !again && let Ok(text) = std::str::from_utf8(&bytes) {
            // It ended between its receipt and the request's own mark.
            settle_request(run, dir, text)?;
        }
        let mut lines = vec![replay_line(step, &resolved, &last)];
        // A session that stopped after the receipt has not filed these yet.
        lines.extend(due_lines(dir, step));
        if ![Verdict::Merged, Verdict::AlreadyDone]
            .iter()
            .any(|ended| last.verdict == ended.as_str())
        {
            lines.extend(fixers);
        }
        lines.extend(replay_remainder(run, step, dir, &bytes)?);
        // The record's stop failed or never came. A successor's jobs are its own.
        if dir.join(UNSTOPPED).exists() {
            let stopped = match succeeded(dir, step) {
                Ok(true) => Ok(Vec::new()),
                Ok(false) => stop_left(run, dir, &dirs, &bytes),
                Err(why) => Err(unowned(&why)),
            };
            return with_stopped(Outcome::ok(lines), stopped, beside);
        }
        return Ok(Outcome::ok(lines));
    }
    write_atomic(&dir.join(UNSTOPPED), "")?;
    let recorded = if let Err(why) = records_read(run, step, dir, &bytes) {
        // No refusal of the hand-back, which is recorded once they can be read.
        beside.extend(fixers);
        Err(why)
    } else {
        let anew = record_anew(
            run,
            step,
            dir,
            bytes.clone(),
            (&resolved, written),
            &digest,
            &fixers,
        );
        anew.map_err(|why| {
            beside.extend(fixers);
            // One that became unreadable meanwhile refuses no hand-back.
            if records_read(run, step, dir, &bytes).is_err() {
                return why;
            }
            match super::carrying::keep_refused(&file, &digest) {
                Ok(()) => why,
                Err(also) => format!("{why}; {also}"),
            }
        })
    };
    // The owner has handed back, refused or not: no job it left running may
    // outlive it.
    let stopped = stop_left(run, dir, &dirs, &bytes);
    match (recorded, stopped) {
        (Ok(outcome), stopped) => with_stopped(outcome, stopped, beside),
        (Err(why), Ok(lines)) => {
            beside.extend(lines);
            Err(why)
        }
        (Err(why), Err(also)) => Err(format!("{why}; {also}")),
    }
}

/// Whether what the record of the hand-back `bytes` writes back can be read.
///
/// # Errors
/// Names the file that can't.
fn records_read(run: &Run, step: &str, dir: &Path, bytes: &[u8]) -> Result<(), String> {
    run.read_table("state.tsv")?;
    run.lists()?;
    if left_in(bytes, step).is_some() {
        read_optional_file(&dir.join(LEFT_TSV))?;
    }
    Ok(())
}

/// A record's `outcome` with the lines of the stop after it. When that stop
/// failed, the outcome's lines go to `beside`: the session acts on them all the
/// same, since a replay does not give each of them again.
fn with_stopped(
    mut outcome: Outcome,
    stopped: Result<Vec<String>, String>,
    beside: &mut Vec<String>,
) -> Verb {
    match stopped {
        Ok(lines) => {
            outcome.lines.extend(lines);
            Ok(outcome)
        }
        Err(why) => {
            beside.extend(outcome.lines);
            Err(format!("the lines on stdout stand: {why}"))
        }
    }
}

/// Why a stop that failed leaves the owner's jobs, and what to do next.
fn unstopped(why: &str) -> String {
    format!("{why}: the owner's jobs may still run; make the same record again to stop them")
}

/// Why a replay stops no job when it can't tell whether a successor was
/// briefed, whose jobs they would be.
fn unowned(why: &str) -> String {
    format!("{why}: the jobs left may be a successor's, so none was stopped")
}

/// Stop the jobs left under `dirs`, then take [`UNSTOPPED`] off `dir`.
///
/// # Errors
/// As [`stop_step_jobs_but`], with what to do next; a mark that can't be removed.
fn stop_left(
    run: &Run,
    dir: &Path,
    dirs: &[(String, PathBuf)],
    handback: &[u8],
) -> Result<Vec<String>, String> {
    // The owner's turn alone is over: its long check goes on, and after a `more`
    // the review of its child too.
    let table = run.table().ok();
    let of_step = |step: &String| table.as_ref().and_then(|table| table.get(step));
    let ended = dirs
        .iter()
        .any(|(step, _)| of_step(step).is_some_and(|row| row.state.is_finished()));
    let keeps = protocol::keeps_owner(run.protocol()?) && !ended;
    let text = String::from_utf8_lossy(handback);
    let more = text.lines().any(|line| line.trim() == "verdict: more");
    let lines = stop_step_jobs_but(run, dirs, HANDBACK_STOP_REASON, &|job| {
        keeps && (goes_on(job) || (more && is_review(&job.step)))
    });
    let lines = lines.map_err(|why| unstopped(&why))?;
    larch_adapters::remove_file_if_present(&dir.join(UNSTOPPED))?;
    Ok(lines)
}

/// The hand-back in `text`, one that leaves work with the owner's account.
fn parse_accounted(
    run: &Run,
    step: &str,
    dir: &Path,
    text: &str,
) -> Result<OwnerHandbackV2, String> {
    let given = parse_owner_v2(text, step)?;
    answers(run, dir, text)?;
    if matches!(given.owner.verdict, Verdict::More | Verdict::Agreed) {
        super::one_owner::hold_to_account(run, dir)?;
    }
    Ok(given)
}

/// Give the hand-back of a step whose review has evidence the counts that the
/// evidence has (#9558): an owner's own never reach the state. What the review left
/// isn't judged here: the gate refuses an agreement without it.
///
/// # Errors
/// Refuses a count of an agreement that the evidence contradicts.
fn hold_to_evidence(
    run: &Run,
    row: &Step,
    dir: &Path,
    handback: &mut OwnerHandbackV2,
) -> Result<(), String> {
    if !reviewing::by_evidence(run, row)? {
        return Ok(());
    }
    // Protocol 3 has neither.
    (handback.owner.capped, handback.decided_alone) = (0, 0);
    // The landing counts its red ends, and the records know every count.
    handback.owner.red_after = 0;
    handback.unknown.clear();
    let review = Child::load(dir, &remainders::place(run, &row.name, 1));
    // The gate says what is wrong with a review whose records can't be read.
    let known = review.map_or_else(|_| Vec::new(), |child| child.hand_back());
    if handback.owner.verdict != Verdict::Agreed || known.is_empty() {
        let of = |name: &str| {
            let own = known.iter().find(|(key, _)| *key == name);
            own.and_then(|(_, value)| value.parse::<u32>().ok())
        };
        let owner = &mut handback.owner;
        owner.rounds = of("rounds").unwrap_or(0);
        // Without a round of review there is nothing to count.
        let begun = owner.rounds > 0;
        // With one the step is in review, whether the owner gave a count or not.
        owner.blocking = of("blocking").filter(|_| begun);
        owner.other = of("other").filter(|_| begun);
        handback.contested = of("contested").unwrap_or(0);
        handback.reviewers = (known.into_iter())
            .find(|(key, _)| begun && *key == "reviewers")
            .map(|(_, value)| value);
        return Ok(());
    }
    for (key, known) in known {
        let number = || known.parse::<u32>().map_err(|error| error.to_string());
        let owner = &mut handback.owner;
        let agrees = match key {
            "reviewers" => {
                handback.reviewers = Some(known.clone());
                true
            }
            "contested" => {
                let given = std::mem::replace(&mut handback.contested, number()?);
                given == 0 || given == number()?
            }
            "rounds" => owner.rounds == number()?,
            "blocking" => *owner.blocking.get_or_insert(number()?) == number()?,
            _ => *owner.other.get_or_insert(number()?) == number()?,
        };
        if !agrees {
            return Err(format!(
                "`{key}` isn't what the review's evidence has, which is `{known}`"
            ));
        }
    }
    Ok(())
}

/// Whether a recording cut off had saved the state of `step`, so that each forge
/// step before that was made: what it had read is put back into `handback`.
fn saved_before(run: &Run, step: &str, handback: &mut OwnerHandbackV2) -> Result<bool, String> {
    let mut saved = false;
    if let Some(kept) = unfinished::own(run, step)?
        && let Some(row) = run.table_on_disk()?.get(step)
    {
        saved = kept.saved(row);
        if saved {
            kept.restore(handback);
        }
    }
    Ok(saved)
}

/// The moves of `handback` of `step`. None for an `already-done` by the step's own merged
/// PR: it is taken, and the next pass settles the step by that merge.
fn moves_of(
    run: &Run,
    step: &Step,
    handback: &OwnerHandbackV2,
    protocol: u8,
) -> Result<Vec<Move>, String> {
    if let (Verdict::AlreadyDone, Some(pr)) = (handback.owner.verdict, &handback.owner.done_by)
        && own_merge::is_done_by(run, step, pr)?
    {
        return Ok(Vec::new());
    }
    Ok(recording::moves(handback, protocol))
}

/// A hand-back that is no replay: checked, its moves made, and recorded.
fn record_anew(
    run: &Run,
    step: &str,
    dir: &Path,
    bytes: Vec<u8>,
    (resolved, written): (&Path, jiff::Timestamp),
    digest: &str,
    fixers: &[String],
) -> Verb {
    let file = dir.join("handback.md");
    let text =
        String::from_utf8(bytes).map_err(|_| format!("{}: not UTF-8 text", file.display()))?;
    unfinished::adopt(run, step)?;
    let going_on = unfinished::resumed(run, step, dir, digest)?.is_some();
    let given = parse_accounted(run, step, dir, &text)?;
    // With a recording begun, the state as it was before it.
    let table = run.table()?;
    let mut handback = prepare(&table, &given)?;
    let row = table.get(step).ok_or_else(|| format!("no step `{step}`"))?;
    hold_to_evidence(run, row, dir, &mut handback)?;
    recording::refuse_unreviewed(row, &handback)?;
    if handback.owner.verdict == Verdict::AlreadyDone && protocol::keeps_owner(table.protocol) {
        super::one_owner::hold_to_rest(dir, &handback.left)?;
    }
    let done = row.state == StepState::Done;
    if matches!(
        handback.owner.verdict,
        Verdict::Merged | Verdict::AlreadyDone
    ) {
        refuse_hiding(run, step, text.as_bytes())?;
    }
    let saved = saved_before(run, step, &mut handback)?;
    let merged = given.owner.verdict == Verdict::Merged;
    let claimed = !merged && recording::merged_elsewhere(&handback).is_some();
    let shown = (merged || claimed) && !saved;
    let unread = if shown && merged {
        held_to_forge(run, row, dir, &mut handback)?
    } else {
        if shown {
            with_forge(&run.epic(), async |forge, _| {
                claim_judged(forge, row, &mut handback).await;
                Ok(())
            })?;
        }
        None
    };
    let identity = Identity {
        digest,
        text: &text,
        shown: shown && unread.is_none(),
    };
    let moves = moves_of(run, row, &handback, table.protocol)?;
    // What the forge shows now may not be what a recording begun kept.
    if !going_on || shown {
        unfinished::begin(run, dir, &handback, &moves, &identity)?;
    }
    let mut walk = Walk {
        run,
        dir,
        handback,
        moves,
        done,
        effect: None,
        commit: None,
        fixers,
        lines: Vec::new(),
        text: &text,
    };
    let receipt = |verdict: Verdict| RecordLine {
        digest: digest.to_owned(),
        path: resolved.display().to_string(),
        verdict: verdict.as_str().to_owned(),
        when: jiff::Timestamp::now(),
        written: Some(written),
    };
    if saved {
        return walk.finish(receipt);
    }
    let moves = walk.moves.clone();
    if let Some(failure) = unread {
        return walk.unrecorded(&[], &moves, &failure);
    }
    // The move to `agreed` reads the forge only when the step's files leave
    // its gate open.
    let forge = moves.iter().any(Move::calls_forge)
        || (moves.contains(&Move::Agreed) && gate_reads_forge(run, &table, &walk.handback));
    let stopped = if !done && forge {
        with_forge(&run.epic(), async |forge, _| {
            Ok(walk.all(Some(forge), &moves).await)
        })?
    } else {
        larch_adapters::runtime::LarchRuntime::current_thread()
            .map_err(|error| error.to_string())?
            .block_on(walk.all(None, &moves))
    };
    match stopped {
        Ok(()) => walk.finish(receipt),
        Err((Stop::Refused(why), at)) => {
            let _lock = walk.state_lock()?;
            walk.keep_made(at)?;
            unfinished::end(dir)?;
            Err(why)
        }
        Err((Stop::Failed(failure), at)) => {
            let lock = walk.state_lock()?;
            walk.keep_made(at)?;
            unfinished::begin(run, dir, &walk.handback, &moves, &identity)?;
            drop(lock);
            walk.unrecorded(&moves[..at], &moves[at..], &failure)
        }
    }
}

/// [`shown_merged`] before the first move: gives the read that failed, which
/// leaves nothing recorded. A refusal ends a recording that an earlier run's
/// failed read began, so a corrected hand-back is recorded afresh.
///
/// # Errors
/// The refusal, or a file that can't be removed.
fn held_to_forge(
    run: &Run,
    row: &Step,
    dir: &Path,
    handback: &mut OwnerHandbackV2,
) -> Result<Option<String>, String> {
    let held = with_forge(&run.epic(), async |forge, _| {
        Ok(shown_merged(forge, run, row, dir, handback).await)
    })?;
    match held {
        Ok(()) => Ok(None),
        Err(Stop::Failed(failure)) => Ok(Some(failure)),
        Err(Stop::Refused(why)) => {
            let _lock = StateLock::take(run, &row.name)?;
            unfinished::end(dir)?;
            larch_adapters::remove_file_if_present(&dir.join(UNRECORDED))?;
            Err(why)
        }
    }
}

/// Hold a `merged` hand-back to the forge (#9788): its PRs are the step's
/// complete set, each of them merged as a commit the forge names. A head that
/// merged in place of the agreed one is taken for it when it makes the same
/// change. Any other keeps the step agreed, as a landing that ended on it
/// does, with the commit that merged.
///
/// # Errors
/// Refuses a PR of the step left out, one nothing shows to be the step's, or
/// one that is not merged. A read that fails, or a merge with no full commit
/// id yet, is to be made again.
async fn shown_merged(
    forge: &dyn RunForge,
    run: &Run,
    row: &Step,
    dir: &Path,
    handback: &mut OwnerHandbackV2,
) -> Result<(), Stop> {
    let name = &row.name;
    let (prs, heads) = (handback.owner.mr.clone(), handback.owner.head.clone());
    let files = round_inputs::verified(forge, run, name, dir, &prs)
        .await
        .map_err(Stop::Failed)?;
    let (changes, _) = reviewing::current(forge, &prs)
        .await
        .map_err(Stop::Failed)?;
    for change in &changes {
        if let Some(why) = round_inputs::foreign(forge, run, name, dir, &files, change)
            .await
            .map_err(Stop::Failed)?
        {
            return Err(Stop::Refused(why));
        }
    }
    let complete = round_inputs::complete(forge, run, name, dir, &files)
        .await
        .map_err(Stop::Failed)?;
    if let Some(left) = complete.iter().find(|pr| !prs.contains(*pr)) {
        return Err(Stop::Refused(format!(
            "the hand-back of {name} leaves out {left}, which the step's records name: it is not shown merged"
        )));
    }
    for change in &changes {
        if change.state != ChangeState::Merged {
            return Err(Stop::Refused(format!("{} is not merged", change.reference)));
        }
    }
    let mut commits = Vec::new();
    for change in &changes {
        let commit = change.merge_commit.clone();
        commits.push(commit.filter(|sha| is_full_sha(sha)).ok_or_else(|| {
            Stop::Failed(format!(
                "the forge names no full merge commit of {} yet",
                change.reference
            ))
        })?);
    }
    handback.owner.merged = commits;
    if recording::merged_elsewhere(handback).is_some() {
        // What the forge shows below stands in its place.
        handback.owner.landing = None;
    }
    let step = step_prs(&prs, &heads);
    for (index, (change, agreed)) in changes.iter().zip(&heads).enumerate() {
        let (pr, head) = (&prs[index], &change.head);
        let merge = (pr.as_str(), agreed.as_str(), head.as_str());
        if let Some(why) = elsewhere::unresolved(forge, &step, &row.note, merge).await {
            handback.owner.verdict = Verdict::Agreed;
            handback.owner.landing = Some(format!("blocked {why}"));
            break;
        }
        // A settled one is no reviewed change: the agreed head stays.
        if !elsewhere::settled(&row.note, pr, head) {
            handback.owner.head[index].clone_from(head);
        }
    }
    Ok(())
}

/// Hold an `agreed` hand-back's landing that ended on a merge at another head
/// to the forge (#9788): only what the forge shows is noted, and asked about.
/// A claim it does not bear out is dropped, and one that can't be judged is
/// kept as not compared, for the next landing.
async fn claim_judged(forge: &dyn RunForge, row: &Step, handback: &mut OwnerHandbackV2) {
    let Some(claim) = recording::merged_elsewhere(handback) else {
        return;
    };
    let owner = &mut handback.owner;
    let landing = owner.landing.take();
    let Some(index) = owner.mr.iter().position(|pr| *pr == claim.pr) else {
        return;
    };
    let (pr, Some(agreed)) = (&claim.pr, owner.head.get(index)) else {
        return;
    };
    let change = match forge.read_change(pr).await {
        Ok(change) => change,
        Err(error) => {
            owner.landing = match claim.standing {
                Standing::Uncompared => landing,
                _ => Some(format!(
                    "blocked {}",
                    elsewhere::uncompared(pr, &claim.head, agreed, &one_line(&error.to_string()))
                )),
            };
            return;
        }
    };
    if change.state != ChangeState::Merged {
        return;
    }
    let step = step_prs(&owner.mr, &owner.head);
    let merge = (pr.as_str(), agreed.as_str(), change.head.as_str());
    if let Some(why) = elsewhere::unresolved(forge, &step, &row.note, merge).await {
        owner.landing = Some(format!("blocked {why}"));
        let commit = change.merge_commit.filter(|sha| is_full_sha(sha));
        owner.merged = vec!["-".to_owned(); owner.mr.len()];
        if let Some(commit) = commit {
            owner.merged[index] = commit;
        }
    }
}

/// The `left` of a `merged`, `review-required` or `agreed` hand-back.
fn landed_left(handback: &OwnerHandbackV2) -> Option<&str> {
    matches!(
        handback.owner.verdict,
        Verdict::Merged | Verdict::ReviewRequired | Verdict::Agreed
    )
    .then_some(handback.left.rest())
    .flatten()
}

/// What the hand-back of `bytes` leaves, as [`landed_left`] says.
fn left_in(bytes: &[u8], step: &str) -> Option<String> {
    let handback = parse_owner_v2(std::str::from_utf8(bytes).ok()?, step).ok()?;
    landed_left(&handback).map(str::to_owned)
}

/// On a replay, the `remainder add` line again while nothing holds the rest
/// of the step's issue, recording first the next free name when another
/// issue's step has taken the recorded one.
fn replay_remainder(
    run: &Run,
    step: &str,
    dir: &Path,
    bytes: &[u8],
) -> Result<Vec<String>, String> {
    let Some(left) = left_in(bytes, step) else {
        return Ok(Vec::new());
    };
    match read_optional_file(&dir.join(LEFT_TSV)) {
        Ok(tsv) => replay_left(run, step, dir, &left, &tsv),
        // Who holds the rest is not known, and it must not be forgotten.
        Err(why) => Ok(vec![format!(
            "remainder {step}: unread {why}: repair that file and record again, or see that a step holds what is left: {}",
            left.split_whitespace().collect::<Vec<_>>().join(" ")
        )]),
    }
}

/// [`replay_remainder`] for what is `left`, with `tsv`, the step's `left.tsv`.
pub(super) fn replay_left(
    run: &Run,
    step: &str,
    dir: &Path,
    left: &str,
    tsv: &str,
) -> Result<Vec<String>, String> {
    let Some((line, new)) = remainder::replay(&run.table()?, step, left, tsv)? else {
        return Ok(Vec::new());
    };
    let new = [new];
    if remainder::recorded(tsv, left).as_deref() != Some(&new[..]) {
        write_atomic(&dir.join(LEFT_TSV), &remainder::keep(tsv, left, &new))?;
    }
    Ok(vec![line])
}

/// The `handback.md` in a step directory: its path, its bytes and when it was last
/// written. The time is read first, so that bytes written meanwhile are never taken
/// for those of a time that larch recorded.
pub(super) fn read_handback(dir: &Path) -> Result<(PathBuf, Vec<u8>, jiff::Timestamp), String> {
    let file = dir.join("handback.md");
    let written = modified(&file)?;
    let bytes = fs::read(&file).map_err(|error| format!("{}: {error}", file.display()))?;
    Ok((file, bytes, written))
}

/// The last receipt in the step directory `dir`, when it is that of the
/// hand-back of `digest`, last written at `written`, and not written since.
///
/// # Errors
/// Names a file that can't be read: whether the hand-back was recorded is then
/// unknown.
fn last_receipt(
    dir: &Path,
    digest: &str,
    written: jiff::Timestamp,
) -> Result<Option<RecordLine>, String> {
    let recorded = read_optional_file(&dir.join(RECORDED))?;
    Ok(recording::last_record(&recorded).filter(|last| last.replays(digest, written)))
}

/// Whether the hand-back in `dir` was recorded whole and not written since, by
/// the receipts in the step directories `receipts`, each some run's of the step.
///
/// # Errors
/// Names a file that can't be read.
pub(super) fn is_recorded(dir: &Path, receipts: &[PathBuf]) -> Result<bool, String> {
    let (_, bytes, written) = read_handback(dir)?;
    let digest = recording::digest(&bytes);
    let begun = unfinished::read(dir)?.is_some_and(|kept| kept.digest == digest);
    let mut recorded = false;
    for dir in receipts {
        recorded |= last_receipt(dir, &digest, written)?.is_some();
    }
    Ok(!begun && recorded)
}

/// The line for a hand-back at `resolved` recorded whole as `last` and not
/// written since.
pub(super) fn replay_line(step: &str, resolved: &Path, last: &RecordLine) -> String {
    format!(
        "replay {step}: {} was recorded whole at {} (next {}) and not written since: nothing changed, no line for the session again",
        resolved.display(),
        recording::utc_nanos(last.when),
        last.verdict
    )
}

/// When a file was last written.
pub(super) fn modified(file: &Path) -> Result<jiff::Timestamp, String> {
    fs::metadata(file)
        .and_then(|meta| meta.modified())
        .map_err(|error| error.to_string())
        .and_then(|time| jiff::Timestamp::try_from(time).map_err(|error| error.to_string()))
        .map_err(|error| format!("{}: {error}", file.display()))
}

/// One recording's state as its moves are made.
struct Walk<'a> {
    run: &'a Run,
    dir: &'a Path,
    handback: OwnerHandbackV2,
    moves: Vec<Move>,
    /// The step was `done` before this run: its forge steps were made.
    done: bool,
    /// What the closing move of an `already-done` asks of its issue.
    effect: Option<Effect>,
    /// The merge commit of the PR an `already-done` names.
    commit: Option<String>,
    /// The lines of the fixers that may still run.
    fixers: &'a [String],
    /// The forge's lines for the session: the issue's status, a kept issue.
    lines: Vec<String>,
    /// The hand-back as it was written.
    text: &'a str,
}

impl Walk<'_> {
    /// Make every move in order; on a stop, say why and at which move.
    async fn all(
        &mut self,
        forge: Option<&dyn RunForge>,
        moves: &[Move],
    ) -> Result<(), (Stop, usize)> {
        for (at, next) in moves.iter().enumerate() {
            self.make(forge, at, next)
                .await
                .map_err(|stop| (stop, at))?;
        }
        Ok(())
    }

    async fn make(
        &mut self,
        forge: Option<&dyn RunForge>,
        at: usize,
        next: &Move,
    ) -> Result<(), Stop> {
        let step = self.handback.owner.step.clone();
        if self.done
            && matches!(
                next,
                Move::ReadMerged(_) | Move::LogWhy(_) | Move::Note | Move::Status
            )
        {
            return Ok(());
        }
        match next {
            // Made with the save of the state.
            Move::Approval => Ok(()),
            Move::Agreed => {
                if let Some(line) = self.gate(forge, at).await? {
                    return Err(Stop::Refused(line));
                }
                self.tried(at + 1).map(drop)
            }
            Move::LogWhy(why) => {
                self.closing_effect(at)?;
                self.ended_by(forge, By::Words(why)).await?;
                note_once(self.run, &step, &format!("done with no PR: {why}"))
                    .map_err(Stop::Refused)
            }
            Move::ReadMerged(pr) => {
                self.closing_effect(at)?;
                let change = forge_of(forge)?
                    .read_change(pr)
                    .await
                    .map_err(|error| Stop::Failed(error.to_string()))?;
                if change.state != ChangeState::Merged {
                    return Err(Stop::Refused(format!("{pr} is not merged")));
                }
                self.ended_by(forge, By::Change(&change)).await?;
                self.commit = Some(change.merge_commit.unwrap_or_else(|| "-".to_owned()));
                Ok(())
            }
            Move::Note => {
                let Some((issue, _)) = self.effect.as_ref().and_then(|effect| effect.child.clone())
                else {
                    return Ok(());
                };
                let of_text = self.run.table().and_then(|table| {
                    own_text::is_over(self.run, super::named_step(&table, &step)?)
                });
                let of_text = of_text.map_err(Stop::Failed)?;
                let text = match (&self.handback.done_why, &self.handback.owner.done_by) {
                    (Some(why), _) if why == CHECK_WRONG => format!(
                        "Step {step} changed nothing: its owner holds that the last check of the epic's repairs is wrong. The next check judges this with the evidence of both. (/implement-epic)"
                    ),
                    (Some(why), _) if of_text => format!(
                        "Step {step} is over with no PR or review of its own: {why}. The next check of the epic's repairs reads what is there. (/implement-epic)"
                    ),
                    (Some(why), _) => format!(
                        "Step {step} is done with no PR or review of its own: its Done-when holds with no change to make. {why} (/implement-epic)"
                    ),
                    (None, pr) => format!(
                        "Done already by {} (merge commit {}); step `{step}` of the epic records it.",
                        pr.as_deref().unwrap_or("-"),
                        self.commit.as_deref().unwrap_or("-")
                    ),
                };
                note_on(forge_of(forge)?, &issue, &step, &text).await
            }
            Move::Status => {
                let Some(effect) = self.effect.clone() else {
                    return Ok(());
                };
                if let Some((issue, status)) = effect.child {
                    forge_of(forge)?
                        .set_status(&issue, status)
                        .await
                        .map_err(|error| Stop::Failed(error.to_string()))?;
                    self.lines
                        .push(format!("status {issue} {}", status.as_str()));
                }
                self.lines.extend(effect.kept);
                Ok(())
            }
            _ => self.tried(at + 1).map(drop),
        }
    }

    /// Refuse the end of a repair child that its own finding's last check contradicts.
    async fn ended_by(&self, forge: Option<&dyn RunForge>, by: By<'_>) -> Result<(), Stop> {
        let table = self.run.table().map_err(Stop::Failed)?;
        let step = named_step(&table, &self.handback.owner.step).map_err(Stop::Refused)?;
        let why = fell_short::refusal(forge_of(forge)?, self.run, step, by).await;
        (why.map_err(Stop::Failed)?).map_or(Ok(()), |why| Err(Stop::Refused(why)))
    }

    /// The state as it is now, with the first `count` moves made in it and
    /// nothing saved. A state that can't be read refuses no hand-back.
    fn tried(&self, count: usize) -> Result<(StateTable, RunLists), Stop> {
        let mut table = self.run.table().map_err(Stop::Failed)?;
        let mut lists = self.run.lists().map_err(Stop::Failed)?;
        for next in &self.moves[..count] {
            recording::make(&mut table, &mut lists, &self.handback, next).map_err(Stop::Refused)?;
        }
        Ok((table, lists))
    }

    /// Save the moves made before the one at `at`, which stopped the walk:
    /// never an agreement, which holds only with the whole recording. The
    /// caller holds the state lock until its recording is ended or begun
    /// afresh.
    fn keep_made(&self, at: usize) -> Result<(), String> {
        let made = self.moves[..at]
            .iter()
            .position(|next| *next == Move::Agreed)
            .unwrap_or(at);
        let (table, lists) = self.tried(made).map_err(Stop::why)?;
        self.run.save_recorded(&table, &self.handback.owner.step)?;
        self.run.save_lists(&lists)
    }

    /// The `reviewed` gate before the move to `agreed`, on the step's PRs
    /// and heads as the fields left them: the `blocked` line, or `None` to
    /// make the move. A step already past `review` is left to the move. A
    /// step holding carried round files has them fetched from its PRs first.
    async fn gate(&self, forge: Option<&dyn RunForge>, at: usize) -> Result<Option<String>, Stop> {
        let step = &self.handback.owner.step;
        let (table, _) = self.tried(at)?;
        let Some(row) = table.get(step).filter(|row| row.state == StepState::Review) else {
            return Ok(None);
        };
        let unread = |why: String| Stop::Failed(format!("its review unread: {why}"));
        if reviewing::by_evidence(self.run, row).map_err(unread)? {
            let named = evidence_gate::name_again(forge_of(forge)?, self.run, row).await;
            named.map_err(unread)?;
        }
        let (table, _) = self.tried(at)?;
        let row = table
            .get(step)
            .ok_or_else(|| unread(format!("no step `{step}`")))?;
        let carried = carries(self.run, row, &row.mr);
        let local = if carried {
            None
        } else {
            reviewing::local(self.run, row, &row.mr, &row.head).map_err(unread)?
        };
        let mut verdict = match local {
            Some(verdict) => verdict,
            None => reviewing::gate(forge_of(forge)?, self.run, row, &row.mr, &row.head, carried)
                .await
                .map_err(unread)?,
        };
        if matches!(verdict, Gate::Reviewed(_))
            && reviewing::by_evidence(self.run, row).map_err(unread)?
        {
            let left = evidence_gate::left_lost(forge_of(forge)?, self.run, row, When::Agreed);
            if let Some(why) = left.await.map_err(unread)? {
                verdict = Gate::Blocked {
                    head: row.head.join(","),
                    why,
                };
            }
        }
        if let Gate::Blocked { head, why } = &verdict {
            reviewing::owe_block(self.run, row, head, why).map_err(Stop::Failed)?;
            return Ok(Some(verdict.line(step)));
        }
        Ok(None)
    }

    /// The run's state lock, held while its state is read, changed and saved.
    fn state_lock(&self) -> Result<StateLock, String> {
        StateLock::take(self.run, &self.handback.owner.step)
    }

    /// Under the state lock, read the state as it is now, make every move,
    /// add what adds to it, and save it whole: what another `record` saved
    /// meanwhile is kept. The approval row comes first, so an agreement that
    /// waits for it is never without it, and so do the steps that hold the
    /// rest of the issue, which a run again links to and no others. Gives the
    /// session's lines; nothing is saved on a refusal.
    fn save(&self, lock: &StateLock) -> Result<Vec<String>, Stop> {
        let name = &self.handback.owner.step;
        let refused = Stop::Refused;
        let (mut table, mut lists) = self.tried(self.moves.len())?;
        let mut lines =
            recording::finish(&mut table, &mut lists, &self.handback).map_err(refused)?;
        if let Some(text) = landed_left(&self.handback) {
            let path = self.dir.join(LEFT_TSV);
            // The state may be saved already: a failed read ends no recording.
            let tsv = read_optional_file(&path).map_err(Stop::Failed)?;
            let kept = unfinished::own(self.run, name).map_err(Stop::Failed)?;
            let chosen = kept.as_ref().map_or(&[][..], |kept| &kept.rest);
            let (line, chosen) = if chosen.is_empty() {
                remainder::link(&mut table, name, text, &tsv).map_err(refused)?
            } else {
                // The state may be saved with this link: a refusal ends nothing.
                let line =
                    remainder::link_again(&mut table, name, text, chosen).map_err(Stop::Failed)?;
                (line, chosen.to_vec())
            };
            if let Some(kept) = kept {
                unfinished::choose(self.dir, kept, &chosen).map_err(Stop::Failed)?;
            }
            lines.push(line);
            let steps = remainder::names(&chosen);
            write_atomic(&path, &remainder::keep(&tsv, text, &steps)).map_err(Stop::Failed)?;
        }
        if self.moves.contains(&Move::Approval) {
            let row = recording::approval(&self.handback, &utc_now());
            // A step owed the approval again is held once more.
            super::waitlist::add_row_locked(
                self.run,
                lock,
                row.kind,
                &row.reference,
                &row.holds,
                &row.why,
            )
            .map_err(Stop::Failed)?;
        }
        // A merge of another change asks what a landing that ended on it asks.
        let differs = recording::merged_elsewhere(&self.handback).filter(|merge| {
            let note = table.get(name).map_or("", |row| row.note.as_str());
            merge.standing == Standing::Differs && elsewhere::all(note).any(|kept| kept == *merge)
        });
        if differs.is_some() {
            question_reads(self.run).map_err(Stop::Failed)?;
        }
        self.run
            .save_recorded(&table, name)
            .and_then(|()| self.run.save_lists(&lists))
            .map_err(Stop::Failed)?;
        if let Some(merge) = differs {
            let question = unfinished::ask_in_recording(self.run, lock, name, &merge.question())
                .map_err(Stop::Failed)?;
            lines.insert(0, format!("question {name} {question}"));
        }
        Ok(lines)
    }

    /// Check the closing move of an `already-done` before any forge call,
    /// from the state as it is now with the moves before `at` made.
    fn closing_effect(&mut self, at: usize) -> Result<(), Stop> {
        let (table, lists) = self.tried(at)?;
        self.effect =
            Some(recording::closing_effect(&table, &lists, &self.handback).map_err(Stop::Refused)?);
        Ok(())
    }

    /// A forge failure stopped the walk: the deadline off, the `unrecorded`
    /// file, exit 3.
    fn unrecorded(&self, made: &[Move], left: &[Move], failure: &str) -> Verb {
        let _ = fs::remove_file(self.dir.join("deadline"));
        let names = |moves: &[Move]| {
            moves
                .iter()
                .map(Move::describe)
                .collect::<Vec<_>>()
                .join(", ")
        };
        let line = format!(
            "unrecorded {}: recorded {}, the deadline off; left {}, then what adds to the state and the session's lines ({failure}): run record again on this hand-back at the next checkpoint",
            self.handback.owner.step,
            names(made),
            names(left)
        );
        write_atomic(&self.dir.join(UNRECORDED), &format!("{line}\n"))?;
        Ok(Outcome::with_code(vec![line], 3))
    }

    /// Every forge step made: the state, the step's files, the session's
    /// lines, and last the receipt, which ends the recording. The state lock
    /// is held from first to last: a save by another command between the two
    /// would put back the row it read.
    fn finish(mut self, receipt: impl FnOnce(Verdict) -> RecordLine) -> Verb {
        let owner = self.handback.owner.clone();
        let lock = self.state_lock()?;
        let lines = match self.save(&lock) {
            Ok(saved) => saved,
            Err(Stop::Refused(why)) => {
                unfinished::end(self.dir)?;
                return Err(why);
            }
            Err(Stop::Failed(why)) => return Err(why),
        };
        mark_handed_back(self.run, self.dir)?;
        let _ = fs::remove_file(self.dir.join("deadline"));
        let _ = fs::remove_file(self.dir.join("fix-round"));
        keep_next_phase(self.dir, owner.verdict, self.handback.next.as_ref())?;
        if protocol::keeps_owner(self.run.protocol()?) {
            super::one_owner::keep_rest(self.dir, &self.handback.left)?;
        } else if let (Verdict::More, Some(left)) = (owner.verdict, self.handback.left.rest()) {
            note_once(
                self.run,
                &owner.step,
                &format!("left ignored on a more, its next carrying the work left: {left}"),
            )?;
        }
        keep_line(self.dir, &receipt(owner.verdict))?;
        settle_request(self.run, self.dir, self.text)?;
        unfinished::end(self.dir)?;
        drop(lock);
        larch_adapters::remove_file_if_present(&self.dir.join(UNRECORDED))?;
        self.lines
            .extend(due_lines(self.dir, &self.handback.owner.step));
        // A hand-back doesn't show that the step's fixer has stopped.
        if !matches!(owner.verdict, Verdict::Merged | Verdict::AlreadyDone) {
            self.lines.extend_from_slice(self.fixers);
        }
        self.lines.extend(lines);
        // The MRs that merged while a project's approval rules were down go
        // into the session's report (#9200).
        self.lines.extend(
            self.handback
                .approvals
                .iter()
                .filter_map(|line| larch_core::implement_epic::lift::left::window_line(line)),
        );
        Ok(Outcome::ok(self.lines))
    }
}

/// Add `record` to the `recorded.tsv` of the step directory `dir`.
///
/// # Errors
/// Names the file when it can't be written.
pub(super) fn keep_line(dir: &Path, record: &RecordLine) -> Result<(), String> {
    keep_line_in(&dir.join(RECORDED), record)
}

/// Add `record` to the file `path`.
pub(super) fn keep_line_in(path: &Path, record: &RecordLine) -> Result<(), String> {
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(record.render().as_bytes()))
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// Whether the `reviewed` gate before `agreed` must read the forge for the
/// hand-back's PRs and heads.
fn gate_reads_forge(run: &Run, table: &StateTable, handback: &OwnerHandbackV2) -> bool {
    let owner = &handback.owner;
    table.get(&owner.step).is_none_or(|row| {
        carries(run, row, &owner.mr)
            || !matches!(
                reviewing::local(run, row, &owner.mr, &owner.head),
                Ok(Some(_))
            )
    })
}

/// Whether `row`, judged as an issue step on `prs`, holds round or session files the
/// continuation carried in and no fetch replaced: they count for nothing
/// until fetched. Other carried files ask for no fetch.
fn carries(run: &Run, row: &Step, prs: &[String]) -> bool {
    reviewing::with_prs(row, prs).kind == StepKind::Issue
        && run
            .step_dir(&row.name)
            .is_ok_and(|dir| round_files::carries_counted(&dir))
}

fn forge_of(forge: Option<&dyn RunForge>) -> Result<&dyn RunForge, Stop> {
    forge.ok_or_else(|| Stop::Failed("no forge".to_owned()))
}

/// The marker of a step's done note, which a run again looks for.
fn done_marker(step: &str) -> String {
    format!("<!-- implement-epic:{step}:done -->")
}

/// Post `text` on `issue` under the step's done marker, unless a comment of
/// the run's account carries the marker already.
async fn note_on(forge: &dyn RunForge, issue: &str, step: &str, text: &str) -> Result<(), Stop> {
    let failed =
        |error: larch_core::implement_epic::forge::Failure| Stop::Failed(error.to_string());
    let marker = done_marker(step);
    let posted = marked_by_run(forge, issue, &marker).await.map_err(failed)?;
    if !posted {
        forge
            .post_comment(issue, &format!("{marker}\n{text}"))
            .await
            .map_err(failed)?;
    }
    Ok(())
}

/// Under protocol 2, one `unrecorded <step>` line for each step a forge
/// failure or a crash stopped `record` on, for the checkpoint to print. A
/// landing's is not for `record`: `next` names its command.
#[must_use]
pub fn unrecorded_lines(run: &Run, table: &StateTable) -> Vec<String> {
    table
        .steps
        .iter()
        .filter(|step| {
            let dir = run.dir.join("steps").join(&step.name);
            // One that can't be read is still to be looked at.
            dir.join(UNRECORDED).exists()
                || unfinished::own(run, &step.name)
                    .map_or(true, |kept| kept.is_some_and(|kept| kept.landing.is_none()))
        })
        .map(|step| format!("unrecorded {}", step.name))
        .collect()
}
