//! CI on one commit, the landing, its recording, and the post-merge check
//! (section 6, CI, locks, landing and post-merge).

use super::{
    CiWaitArgs, LandArgs, LandRecordArgs, Outcome, PostMergeArgs, Run, Verb,
    authorizing::{Authorized, authorize},
    binding::{Pace, with_forge},
    deciding_alone,
    evidence_gate::{self, When},
    gating::{How, gated_wait, gated_wait_after},
    holding,
    land_check::{check_one, ci_line},
    landing_left::{Queued, taken_out},
    locks::{self, Taken, lock_dir, started, take, try_lock, unlock},
    one_owner,
    owed_checks::{self, Ends, Keep, Progress, Settled},
    read_file,
    recording::{CheckedResult, StateLock},
    reviewing, round_inputs,
    scripted::{GitWorkspace, MergeInFailure, Workspace, await_head, merge_target_in},
    steps::{question_reads, step_status},
    unfinished, write_atomic,
};
use larch_core::hex_lower;
use larch_core::implement_epic::{
    ci::{self, CiVerdict, Decision},
    ci_absence::Evidence,
    elsewhere::{self, Elsewhere, Standing, merged_at},
    forge::{
        Approvals, Authorization, Branch, ChangeRequest, ChangeState, DefaultCi, Failure,
        FailureKind, ForgeKind, Gate, LiftMerge, LiftReport, LiftRequest, MergeResult,
        Mergeability, QueueRed, RebaseWait, Recovery, RepoSettings, Review, ReviewKind, RunForge,
        RunFuture, StillAuthorized, UpdateResult,
    },
    handback::{
        recording::{approval_line, digest},
        unfinished::LandingEffects,
    },
    holder,
    identity::{StackResult, stack_change, step_prs},
    landing::{
        AfterRebase, BringUp, Checked, KeptSquash, MergeCall, Outcome as Landing, SENT_SECONDS,
        SETTLE_POLL_SECONDS, SentAs, SentMerge, Settle, Ticket, after_rebase, ahead, bring_up,
        check_given, kept_commit_merged, kept_commit_methods, kept_commit_project,
        kept_commit_squash, kept_commit_squash_step, landing_project, leave_queue, lift_log_note,
        lock_line, lock_name, lock_pid, may_lift, merge_methods, printed_lift_lines, settle,
        settle_merge, ticket_holder, ticket_line, tickets_name, wants_approvals,
    },
    last_line,
    lift::{self, left, lift_settings},
    note_entries::OWNER_ASKED,
    ops::{Effect, Op, apply, write_heads},
    owed_check, protocol,
    requests::{Cause, Due},
    reviewed::Verdict,
    scheduler,
    settings::{MergeMethod, Settings, limits},
    table::{StateTable, Step, StepKind, StepState, one_line, project_of},
    timeline::{self, Holder, LandingNote, RequestKey, Stop, Waiter},
    utc_now, utc_seconds, waiting,
};
use sha2::{Digest as _, Sha256};
use std::io::Write as _;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
};

/// A step's merge sent whose outcome no landing has learned yet.
pub(super) const MERGE_SENT: &str = "merge-sent.tsv";

/// Re-read a change until the forge has settled its mergeability, within
/// the merge-status wait (GitHub reports `unknown` briefly after a push).
///
/// # Errors
/// A forge read that failed.
pub async fn settled_mergeability(
    forge: &dyn RunForge,
    pace: &Pace,
    pr: &str,
) -> Result<ChangeRequest, String> {
    let start = pace.now();
    loop {
        let change = forge
            .read_change(pr)
            .await
            .map_err(|error| error.to_string())?;
        let waited = u64::try_from(pace.now() - start).unwrap_or(0);
        if change.mergeable != Mergeability::Pending || waited >= limits::MERGE_STATUS_SECONDS {
            return Ok(change);
        }
        pace.sleep(limits::LOCK_POLL_SECONDS).await;
    }
}

/// Settle a change's merge status under protocol 2: read it, read its
/// approvals while one is owed and none is known to be left, and ask for a
/// recheck each poll the rule says, until the rule settles it.
///
/// # Errors
/// A forge read that failed.
pub async fn settle_change(
    forge: &dyn RunForge,
    pace: &Pace,
    pr: &str,
    marked_ready: bool,
) -> Result<(ChangeRequest, Settle), String> {
    let start = pace.now();
    let mut approvals: Option<Approvals> = None;
    loop {
        let change = forge
            .read_change(pr)
            .await
            .map_err(|error| error.to_string())?;
        if wants_approvals(&change, approvals.as_ref()) {
            approvals = Some(
                forge
                    .approvals_state(pr)
                    .await
                    .map_err(|error| error.to_string())?,
            );
        }
        let waited = u64::try_from(pace.now() - start).unwrap_or(0);
        match settle(
            pr,
            forge.kind(),
            &change,
            approvals.as_ref(),
            marked_ready,
            waited,
        ) {
            Settle::Again { recheck } => {
                if recheck {
                    forge
                        .recheck_mergeability(pr)
                        .await
                        .map_err(|error| error.to_string())?;
                }
                pace.sleep(SETTLE_POLL_SECONDS).await;
            }
            settled => return Ok((change, settled)),
        }
    }
}

/// The result of waiting for CI on one commit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CiResult {
    pub verdict: CiVerdict,
    pub lines: Vec<String>,
    /// The optional checks, by id, a protocol-2 wait stopped waiting for.
    pub waived: BTreeSet<String>,
    /// What showed a protocol-2 wait no CI.
    pub absence: Option<Evidence>,
    /// The wait had reached its limit.
    pub waited_out: bool,
}

/// How a wait or a landing says that checks which should come did not (#9771).
pub(super) const CI_UNSTARTED: &str = "CI never started";

/// What ended a CI wait without a verdict.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CiStopKind {
    /// The PR's head is no longer the one waited on.
    MovedHead,
    Closed,
    /// A forge read failed.
    Read,
    /// The wait's limit passed.
    TimedOut,
    /// The input or a forge write was refused, or a write failed.
    Refused,
    /// Checks that should come never registered (GitHub, #9771).
    Unstarted,
    /// What the target requires can't be read (GitHub, #9771).
    Unread,
}

/// A CI wait that ended without a verdict; read as text, it is `why`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CiStop {
    pub kind: CiStopKind,
    pub why: String,
    /// The head, the target and the evidence of [`CiStopKind::Unstarted`].
    pub shown: String,
}

impl CiStop {
    pub(super) const fn new(kind: CiStopKind, why: String) -> Self {
        Self {
            kind,
            why,
            shown: String::new(),
        }
    }

    /// The reason a scripted step falls back for.
    pub(super) fn reason(&self) -> String {
        let kind = match self.kind {
            CiStopKind::MovedHead => "moved head",
            CiStopKind::Closed => "closed PR",
            CiStopKind::Read => "failed CI read",
            CiStopKind::TimedOut => "CI timeout",
            CiStopKind::Refused | CiStopKind::Unstarted => "failed CI wait",
            CiStopKind::Unread => "unread requirement",
        };
        format!("{kind}: {}", self.why)
    }
}

impl std::ops::Deref for CiStop {
    type Target = str;

    fn deref(&self) -> &str {
        &self.why
    }
}

impl std::fmt::Display for CiStop {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.why)
    }
}

impl From<CiStop> for String {
    fn from(stop: CiStop) -> Self {
        stop.why
    }
}

fn fetch_related(path: &str) -> bool {
    path == ".gitmodules"
        || path == ".lfsconfig"
        || path == ".gitattributes"
        || path.starts_with(".githooks/")
}

/// What the text of `verdict` on `checks` needs of the forge: the seconds of
/// each job in the branch `base`, and whether the change to it touches how
/// sources are fetched. Neither is asked for when no line can depend on it.
pub(super) async fn verdict_reads(
    forge: &dyn RunForge,
    project: &str,
    base: &str,
    head: &str,
    verdict: CiVerdict,
    checks: &[ci::Check],
) -> (BTreeMap<String, u64>, bool) {
    let durations = if verdict == CiVerdict::Green && ci::may_be_slow(checks) {
        let read = forge.base_durations(project, base).await;
        read.unwrap_or_default()
    } else {
        BTreeMap::new()
    };
    let fetch_changed =
        verdict == CiVerdict::Red && fetch_changed(forge, project, base, head, checks).await;
    (durations, fetch_changed)
}

/// Whether the failures of `checks` are all the infrastructure's, though the change
/// to `base` touches how sources are fetched, so that it may have made them.
pub(super) async fn fetch_changed(
    forge: &dyn RunForge,
    project: &str,
    base: &str,
    head: &str,
    checks: &[ci::Check],
) -> bool {
    let is_all_infra = ci::is_all_infra(checks);
    is_all_infra && {
        let diff = forge.diff(project, base, head).await.unwrap_or_default();
        diff.keys().any(|path| fetch_related(path))
    }
}

/// The source project and branch to ask whether the open `change` shows its
/// head late: none when it shows the full commit id `head`.
pub(super) fn late_branch<'c>(change: &'c ChangeRequest, head: &str) -> Option<(&'c str, &'c str)> {
    let other = change.state == ChangeState::Open
        && ci::full_sha(head).is_ok()
        && !change.head.eq_ignore_ascii_case(head);
    let project = change.source_project.as_deref().filter(|_| other)?;
    Some((project, change.branch.as_str()))
}

/// Whether the branch `tip` is at `head`.
pub(super) fn is_at(tip: Option<&Branch>, head: &str) -> bool {
    tip.is_some_and(|tip| tip.head.eq_ignore_ascii_case(head))
}

/// Whether the open `change` still shows an earlier head than its branch,
/// which is at `head`: a forge shows a push some time after it took it
/// (#10081).
async fn shown_late(
    forge: &dyn RunForge,
    change: &ChangeRequest,
    head: &str,
) -> Result<bool, Failure> {
    let Some((project, branch)) = late_branch(change, head) else {
        return Ok(false);
    };
    Ok(is_at(forge.branch(project, branch).await?.as_ref(), head))
}

/// Ask a forge read again after a failure (protocol 2's patient reads):
/// every failure but not-found, a move and an item elsewhere is asked again after the
/// poll, the pause cut to what is left before `limit_at`, up to 5 tries in all. Each failure
/// asked again is said on stderr and kept in `notes`. Writes never come here.
///
/// # Errors
/// The forge's error on not-found, on a move, on an item elsewhere, on the fifth
/// failure, or with no time left.
pub(super) async fn patient<'f, T>(
    pace: &Pace,
    limit_at: i64,
    what: &str,
    notes: &mut Vec<String>,
    read: impl FnMut() -> RunFuture<'f, T>,
) -> Result<T, String> {
    patiently(pace, limit_at, what, notes, read)
        .await
        .map_err(|error| error.to_string())
}

/// Whether asking again never helps after a failed read of this `kind`.
const fn is_settled(kind: FailureKind) -> bool {
    matches!(
        kind,
        FailureKind::NotFound
            | FailureKind::RelatedNotFound
            | FailureKind::Moved
            | FailureKind::Elsewhere
    )
}

/// [`patient`], with the forge's failure as it is.
///
/// # Errors
/// As [`patient`].
async fn patiently<'f, T>(
    pace: &Pace,
    limit_at: i64,
    what: &str,
    notes: &mut Vec<String>,
    mut read: impl FnMut() -> RunFuture<'f, T>,
) -> Result<T, Failure> {
    let mut tries = 0;
    loop {
        let error = match read().await {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        tries += 1;
        let pause = u64::try_from(limit_at - pace.now())
            .unwrap_or(0)
            .min(limits::CI_POLL_SECONDS);
        if is_settled(error.kind) || tries >= limits::CI_READ_TRIES || pause == 0 {
            return Err(error);
        }
        let line = format!(
            "GET {what} failed, asked again in {pause}s ({tries} of {}): {error}",
            limits::CI_READ_TRIES
        );
        eprintln!("{line}");
        notes.push(line);
        pace.sleep(pause).await;
    }
}

pub fn ci_wait_verb(args: &CiWaitArgs) -> Verb {
    Ok(Outcome::ok(ci_wait_at(args)??.lines))
}

/// `ci-wait` with its log lines: its result, or the stop that ended it.
///
/// # Errors
/// Refused arguments, and a log or a forge that can't be opened.
pub(super) fn ci_wait_at(args: &CiWaitArgs) -> Result<Result<CiResult, CiStop>, String> {
    let run = Run::open(&args.run)?;
    with_forge(&run.epic(), async |forge, pace| {
        ci_waited(&run, args, forge, pace).await
    })
}

/// [`ci_wait_at`] within an operation of `run` that has its forge open.
///
/// # Errors
/// As [`ci_wait_at`].
pub(super) async fn ci_waited(
    run: &Run,
    args: &CiWaitArgs,
    forge: &dyn RunForge,
    pace: &Pace,
) -> Result<Result<CiResult, CiStop>, String> {
    let protocol = run.protocol()?;
    let log = |phase: &str, text: &str| {
        args.step.as_ref().map_or(Ok(()), |step| {
            timeline::check(protocol, phase, text)?;
            run.log(step, &waiting::log_line(&utc_now(), phase, text))
        })
    };
    let wait = timeline::Wait {
        pr: args.pr.clone(),
        head: args.head.clone(),
    };
    log("wait", &wait.to_string())?;
    let (pr, head) = (args.pr.as_str(), args.head.as_str());
    let result = if args.ended {
        let how = How {
            start: args.start,
            ended: true,
        };
        gated_wait_after(forge, pace, (pr, head), how, None, &mut Vec::new()).await
    } else {
        gated_wait(forge, pace, pr, head, args.start, &mut Vec::new()).await
    };
    let mut result = match result {
        Ok(result) => result,
        Err(stop) => return Ok(Err(stop)),
    };
    let text = pipeline_text(&result, &args.head);
    // First, so that the `pipeline` line says that the wait ended.
    let waived = (!result.waived.is_empty()).then(|| timeline::Waived {
        head: args.head.clone(),
        jobs: result.waived.clone(),
    });
    let waived = waived.map(|note| ("note", note.to_string()));
    if let Some(text) = text {
        for (phase, text) in waived.into_iter().chain([("pipeline", text)]) {
            // The wait is over: a line that can't be logged never loses its answer.
            if let Err(why) = log(phase, &text) {
                result.lines.push(format!("unlogged {phase} {text}: {why}"));
            }
        }
    }
    Ok(Ok(result))
}

/// The `pipeline` log text of a CI wait on `head`: its first line, then the
/// head. `None` for a conflict, which ran no pipeline.
fn pipeline_text(result: &CiResult, head: &str) -> Option<String> {
    match result.verdict {
        CiVerdict::Conflict => None,
        CiVerdict::None => Some(format!("none - - - {head}")),
        CiVerdict::Green | CiVerdict::Red | CiVerdict::Manual => {
            Some(format!("{} {head}", result.lines.first()?))
        }
    }
}

#[cfg(test)]
thread_local! {
    static TEST_PID: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    static TEST_STOP: std::cell::RefCell<Option<std::sync::Arc<std::sync::Mutex<Option<&'static str>>>>> =
        const { std::cell::RefCell::new(None) };
    static TEST_POLL_MILLIS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static TEST_ENDLESS_QUEUE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Land this thread's steps as process `pid`, so one test runs several
/// landings of one project.
#[cfg(test)]
pub fn set_test_pid(pid: Option<u32>) {
    TEST_PID.with(|slot| slot.set(pid));
}

/// Stop this thread's waiting landings by the signal `stop` names, once set.
#[cfg(test)]
pub fn set_test_stop(stop: Option<std::sync::Arc<std::sync::Mutex<Option<&'static str>>>>) {
    TEST_STOP.with(|slot| *slot.borrow_mut() = stop);
}

/// Make each of this thread's lock polls also take `millis` of real time.
#[cfg(test)]
pub fn set_test_poll_millis(millis: u64) {
    TEST_POLL_MILLIS.with(|slot| slot.set(millis));
}

/// Take the real time of one lock poll. A fake clock takes none, so a landing that
/// waits for another thread would look for the lock thousands of times without it.
#[cfg(test)]
fn rest_in_test() {
    let mut millis = TEST_POLL_MILLIS.with(std::cell::Cell::get);
    if TEST_ENDLESS_QUEUE.with(std::cell::Cell::get) {
        millis = millis.max(1);
    }
    if millis > 0 {
        std::thread::sleep(std::time::Duration::from_millis(millis));
    }
}

/// Let this thread's landings wait for a lock without a limit: a fake clock
/// runs past it before another thread of the test has let the lock go.
#[cfg(test)]
pub fn set_test_endless_queue(endless: bool) {
    TEST_ENDLESS_QUEUE.with(|slot| slot.set(endless));
}

/// How long a landing waits for its project's lock.
#[cfg(not(test))]
const fn queue_seconds() -> u64 {
    limits::LANDING_QUEUE_SECONDS
}

#[cfg(test)]
fn queue_seconds() -> u64 {
    if TEST_ENDLESS_QUEUE.with(std::cell::Cell::get) {
        u64::MAX
    } else {
        limits::LANDING_QUEUE_SECONDS
    }
}

/// The landing's process: its pid names its locks and its ticket.
fn own_pid() -> u32 {
    #[cfg(test)]
    if let Some(pid) = TEST_PID.with(std::cell::Cell::get) {
        return pid;
    }
    std::process::id()
}

/// What stops a protocol-2 landing: `HUP`, `INT` or `TERM`.
enum Stops {
    #[cfg_attr(test, allow(dead_code))] // tests catch no signal
    Signals {
        hangup: tokio::signal::unix::Signal,
        interrupt: tokio::signal::unix::Signal,
        terminate: tokio::signal::unix::Signal,
        owner: larch_adapters::runtime::ShutdownOwner,
    },
    #[cfg(test)]
    Test(std::sync::Arc<std::sync::Mutex<Option<&'static str>>>),
    Never,
}

impl Stops {
    /// Catch the stop signals from here on; none when they cannot be caught.
    /// Tests catch none and read the stop `set_test_stop` gives instead.
    fn catch() -> Self {
        #[cfg(test)]
        {
            TEST_STOP
                .with(|slot| slot.borrow().clone())
                .map_or(Self::Never, Self::Test)
        }
        #[cfg(not(test))]
        {
            use tokio::signal::unix::{SignalKind, signal};
            match (
                signal(SignalKind::hangup()),
                signal(SignalKind::interrupt()),
                signal(SignalKind::terminate()),
            ) {
                (Ok(hangup), Ok(interrupt), Ok(terminate)) => Self::Signals {
                    hangup,
                    interrupt,
                    terminate,
                    owner: larch_adapters::runtime::ShutdownOwner::claim(),
                },
                _ => Self::Never,
            }
        }
    }

    /// The signal that stops the landing, when it comes. A test's stop is
    /// read whenever the landing's task runs.
    async fn next(&mut self) -> &'static str {
        match self {
            Self::Signals {
                hangup,
                interrupt,
                terminate,
                owner,
            } => {
                let signal = tokio::select! {
                    _ = hangup.recv() => "HUP",
                    _ = interrupt.recv() => "INT",
                    _ = terminate.recv() => "TERM",
                };
                owner.answered();
                signal
            }
            #[cfg(test)]
            Self::Test(stop) => {
                std::future::poll_fn(|_| {
                    stop.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .map_or(Poll::Pending, Poll::Ready)
                })
                .await
            }
            Self::Never => std::future::pending().await,
        }
    }

    /// The signal that has come, asked without waiting.
    fn arrived(&mut self) -> Option<&'static str> {
        let next = std::pin::pin!(tokio::task::unconstrained(self.next()));
        match next.poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(signal) => Some(signal),
            Poll::Pending => None,
        }
    }

    /// Sleep one lock poll, of `seconds`; the signal that came meanwhile, if
    /// one did.
    async fn pause(&mut self, pace: &Pace, seconds: u64) -> Option<&'static str> {
        #[cfg(test)]
        {
            rest_in_test();
            if let Self::Test(stop) = self {
                pace.sleep(seconds).await;
                return *stop
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        }
        tokio::select! {
            () = pace.sleep(seconds) => None,
            signal = self.next() => Some(signal),
        }
    }
}

/// A stop signal while a landing holds its project's lock (#9774). It drops
/// the landing at its next wait, except while a lift or a recovery may have
/// changed an approval setting: the landing then ends itself once the
/// settings are restored or their record is kept.
struct Halt {
    /// This landing's own look at the signals, beside `land_locked`'s wait.
    stops: Mutex<Stops>,
    seen: Mutex<Option<&'static str>>,
    shielded: AtomicBool,
}

impl Halt {
    const fn new(stops: Stops) -> Self {
        Self {
            stops: Mutex::new(stops),
            seen: Mutex::new(None),
            shielded: AtomicBool::new(false),
        }
    }

    fn shield(&self, on: bool) {
        self.shielded.store(on, Ordering::SeqCst);
    }

    /// `Err` once a stop signal has come, asked without waiting.
    fn check(&self) -> Result<(), String> {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        if seen.is_none() {
            *seen = self
                .stops
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .arrived();
        }
        seen.map_or(Ok(()), |signal| Err(format!("stopped by {signal}")))
    }
}

/// A lock request under protocol 2: who asks, for which lock, and how.
struct Request<'a> {
    step: &'a str,
    epic: &'a str,
    run_dir: &'a Path,
    project: &'a str,
    lock: &'a Path,
    /// The queue's directory beside the lock.
    tickets: &'a Path,
    line: &'a str,
    pid: u32,
    waiter: Waiter,
}

/// A ticket this landing put in its project's queue, removed when dropped:
/// on the take, and on any end while waiting.
struct Placed {
    path: std::path::PathBuf,
}

impl Drop for Placed {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Put `ticket` in the queue `dir`, whole: written to a file of this
/// landing's own, then renamed into place.
fn place(dir: &Path, ticket: Ticket, line: &str) -> Result<Placed, String> {
    let name = ticket.name();
    let temporary = dir.join(format!(".{name}.new-{}", uuid::Uuid::new_v4().simple()));
    fs::write(&temporary, line).map_err(|error| format!("{}: {error}", temporary.display()))?;
    let path = dir.join(&name);
    if let Err(error) = fs::rename(&temporary, &path) {
        let _ = fs::remove_file(&temporary);
        return Err(format!(
            "the landing queue can't be written: {}: {error}",
            path.display()
        ));
    }
    Ok(Placed { path })
}

/// The tickets in the queue `dir`. A queue that can't be listed is asked
/// again, up to 5 tries, and never read as empty.
fn queue(dir: &Path) -> Result<Vec<Ticket>, String> {
    let mut last = String::new();
    for _ in 0..5 {
        let listed = fs::create_dir_all(dir).and_then(|()| fs::read_dir(dir));
        match listed {
            Ok(entries) => {
                return Ok(entries
                    .filter_map(Result::ok)
                    .filter_map(|entry| Ticket::parse(&entry.file_name().to_string_lossy()))
                    .collect());
            }
            Err(error) => last = error.to_string(),
        }
    }
    Err(format!(
        "the landing queue {} can't be listed after 5 tries: {last}",
        dir.display()
    ))
}

/// The ticket asked at `seconds` by `pid`. A clock that can't be read
/// names no ticket.
fn ticket_at(seconds: i64, pid: u32) -> Result<Ticket, String> {
    let asked = u64::try_from(seconds)
        .map_err(|_| format!("the clock can't be read ({seconds}): no ticket is named"))?;
    Ok(Ticket { asked, pid })
}

/// How a wait in the queue ended.
enum Waited {
    Taken,
    Stopped(&'static str),
    /// The wait's limit ran out.
    TimedOut,
}

/// The line of the ticket `request` waits with.
fn own_ticket(request: &Request<'_>) -> String {
    let run_dir = request.run_dir.display().to_string();
    let line = ticket_line(request.pid, request.step, request.epic, &run_dir);
    started(request.pid, &line)
}

/// A ticket's line, and whether its landing may still wait. A ticket that
/// can't be read is judged by the pid in its name.
fn waiting_ticket(dir: &Path, ticket: Ticket) -> (String, bool) {
    let text = fs::read_to_string(dir.join(ticket.name())).unwrap_or_default();
    let held = if holder::pid(&text) == Some(ticket.pid) {
        locks::held(&text)
    } else {
        locks::held(&format!("{}\n", ticket.pid))
    };
    (text, held)
}

/// Hold the machine-wide lock of one repository under protocol 2, in the
/// order the landings asked for it: `asks` before the first try, a ticket in
/// the queue while it must wait, the `waits` note when it starts and a
/// `still waits` note every 5 minutes, and `takes` or `gives up` at the end.
/// A `wait` line always means CI. Returns whether it holds the lock: `false`
/// after [`limits::LANDING_QUEUE_SECONDS`] without it, its ticket removed.
async fn acquire(
    pace: &Pace,
    run: &Run,
    request: &Request<'_>,
    stops: &mut Stops,
) -> Result<bool, String> {
    let asked = pace.now();
    let key = RequestKey {
        project: request.project.to_owned(),
        waiter: request.waiter,
        asked: utc_seconds(asked),
        pid: request.pid,
    };
    let note = |note: LandingNote| {
        run.log(
            request.step,
            &timeline::line(&utc_now(), "note", &note.to_string()),
        )
    };
    note(LandingNote::Asks(key.clone()))?;
    let waited = wait_in_turn(pace, request, asked, stops, &note).await;
    let seconds = u64::try_from(pace.now() - asked).unwrap_or(0);
    // An error after the take lets the lock go: `unlock` removes it only
    // while it holds this landing's own line.
    match waited {
        Ok(Waited::Taken) => note(LandingNote::Takes { key, seconds })
            .map(|()| true)
            .inspect_err(|_| unlock(request.lock, request.line)),
        Ok(Waited::TimedOut) => note(LandingNote::GivesUp {
            key,
            seconds,
            stop: Stop::Timeout,
        })
        .map(|()| false),
        Ok(Waited::Stopped(signal)) => {
            note(LandingNote::GivesUp {
                key,
                seconds,
                stop: Stop::Signal(signal.to_owned()),
            })?;
            Err(format!("stopped by {signal}"))
        }
        Err(why) => {
            unlock(request.lock, request.line);
            let _ = note(LandingNote::GivesUp {
                key,
                seconds,
                stop: Stop::Exit(1),
            });
            Err(why)
        }
    }
}

/// Try once to take the lock for the ticket `own`, with no ticket ahead of
/// it. Reading the queue and the take itself both spend the wait, so the
/// limit is looked at right before the take and after it: `None` once
/// nothing is `left`, the lock let go.
fn take_turn(
    request: &Request<'_>,
    own: Ticket,
    left: &impl Fn() -> u64,
) -> Result<Option<Taken>, String> {
    if left() == 0 {
        return Ok(None);
    }
    let taken = take(request.lock, request.line)?;
    if taken == Taken::No {
        return Ok(Some(taken));
    }
    // A ticket that came before this one while the queue was read and the
    // lock taken keeps its turn: the lock is let go again.
    let dir = request.tickets;
    let overtaken = ahead(&queue(dir)?, own)
        .iter()
        .any(|ticket| waiting_ticket(dir, *ticket).1);
    let late = left() == 0;
    if overtaken || late {
        unlock(request.lock, request.line);
    }
    Ok(if late {
        None
    } else if overtaken {
        Some(Taken::No)
    } else {
        Some(taken)
    })
}

async fn wait_in_turn(
    pace: &Pace,
    request: &Request<'_>,
    asked: i64,
    stops: &mut Stops,
    note: &(dyn Fn(LandingNote) -> Result<(), String> + Sync),
) -> Result<Waited, String> {
    let project = request.project;
    let dir = request.tickets;
    let ticket_text = own_ticket(request);
    let mut own = ticket_at(asked, request.pid)?;
    let mut placed: Option<Placed> = None;
    let mut noted = asked;
    let mut waits_noted = false;
    let left = || {
        let waited = u64::try_from(pace.now() - asked).unwrap_or(0);
        queue_seconds().saturating_sub(waited)
    };
    loop {
        // At the top of every pass, the one that asks for a new ticket too.
        if left() == 0 {
            return Ok(Waited::TimedOut);
        }
        let tickets = queue(dir)?;
        if placed.is_some() && !tickets.contains(&own) {
            note(LandingNote::TicketGone {
                project: project.to_owned(),
            })?;
            own = ticket_at(pace.now(), request.pid)?;
            placed = Some(place(dir, own, &ticket_text)?);
            continue;
        }
        let mut behind = None;
        for other in ahead(&tickets, own) {
            let path = dir.join(other.name());
            let (text, held) = waiting_ticket(dir, other);
            let holder = ticket_holder(&text).and_then(Holder::parse);
            if held {
                behind = behind.or(Some(holder));
            } else if fs::read_to_string(&path).unwrap_or_default() == text
                && fs::remove_file(&path).is_ok()
                && let Some(holder) = holder
            {
                note(LandingNote::PassesOver {
                    project: project.to_owned(),
                    holder,
                    pid: other.pid,
                })?;
            }
        }
        if behind.is_none() {
            let Some(taken) = take_turn(request, own, &left)? else {
                return Ok(Waited::TimedOut);
            };
            if taken != Taken::No {
                if let Taken::Over(dead) = taken
                    && let (Some(holder), Some(pid)) =
                        (Holder::of_lock_line(&dead), lock_pid(&dead))
                {
                    note(LandingNote::TakesOver {
                        project: project.to_owned(),
                        holder,
                        pid,
                    })?;
                }
                return Ok(Waited::Taken);
            }
        }
        if placed.is_none() {
            placed = Some(place(dir, own, &ticket_text)?);
        }
        let holder = Holder::of_lock_line(&fs::read_to_string(request.lock).unwrap_or_default());
        let note_due =
            pace.now() - noted >= i64::try_from(limits::LOCK_NOTE_SECONDS).unwrap_or(300);
        let behind = behind.flatten();
        let wait = match holder {
            Some(holder) if !waits_noted => Some(LandingNote::Waits {
                project: project.to_owned(),
                holder,
                behind,
            }),
            Some(holder) if note_due => Some(LandingNote::StillWaits {
                project: project.to_owned(),
                holder,
                behind,
                seconds: u64::try_from(pace.now() - asked).unwrap_or(0),
            }),
            _ => None,
        };
        if let Some(wait) = wait {
            noted = pace.now();
            waits_noted = true;
            note(wait)?;
        }
        let poll = limits::LOCK_POLL_SECONDS.min(left());
        if let Some(signal) = stops.pause(pace, poll).await {
            return Ok(Waited::Stopped(signal));
        }
    }
}

/// One landing's context.
struct Lander<'a> {
    forge: &'a dyn RunForge,
    pace: &'a Pace,
    run: &'a Run,
    workspace: &'a dyn Workspace,
    step: Step,
    /// The step's row as the landing first read it.
    row: &'a Step,
    settings: Settings,
    red: Vec<String>,
    /// Whether an owed approval may be lifted (#9204): protocol 2, and an
    /// `issue` or `reformat` step.
    lifts: bool,
    /// What was read before the project's lock.
    pre: Before,
    /// The `approvals` lines of the lifts made, printed before the heads.
    approvals: Vec<String>,
    /// What a hold could no longer stop, printed before the heads.
    late: Vec<String>,
    /// The hold that the wait for the merge queue saw last.
    seen: Option<String>,
    /// The head that each PR handled before ended at.
    ended: BTreeMap<String, String>,
    /// The PRs that are merged.
    merged: BTreeSet<String>,
    halt: &'a Halt,
}

/// What a landing reads of its PRs before the project's lock.
#[derive(Default)]
struct Before {
    /// Each PR's authorization and the head it was read at: the first lift
    /// pass at that head uses it.
    lifts: BTreeMap<String, (String, Authorized)>,
    /// Each PR's target, read before the `reviewed` gate judged it.
    targets: BTreeMap<String, String>,
}

/// Whether the step read as `row` is `now` what the landing judged.
fn unmoved(now: &Step, row: &Step) -> bool {
    (now.kind == row.kind && now.issue == row.issue)
        && (now.state == row.state && now.mr == row.mr && now.head == row.head)
}

/// Why the landing of the step read as `row` may not go on: the operator cancelled
/// its session (#10628), or by the table as it is now the step changed, or a step it
/// waits for is no longer free, or something holds it ([`holding`]).
fn held(run: &Run, row: &Step) -> Result<Option<String>, String> {
    if super::ledger::is_cancelled(run)? {
        return Ok(Some(super::ledger::CANCELLATION.to_owned()));
    }
    let table = run.table()?;
    let same = |now: &&Step| unmoved(now, row);
    let Some(now) = table.get(&row.name).filter(same) else {
        return Ok(Some("the step changed".to_owned()));
    };
    may_not_merge(run, &table, now)
}

/// Why no PR of `step` of `table` may merge now: the operator cancelled the session, a
/// step that it waits for is no longer free, or something holds it.
pub(super) fn may_not_merge(
    run: &Run,
    table: &StateTable,
    step: &Step,
) -> Result<Option<String>, String> {
    if super::ledger::is_cancelled(run)? {
        return Ok(Some(super::ledger::CANCELLATION.to_owned()));
    }
    match scheduler::unmet(table, step) {
        None => holding::holds(run, table, step),
        unmet => Ok(unmet),
    }
}

/// Where a step lands by its review's evidence, whether its PRs' targets still
/// hold what the review read them on: a target can be reset without a change of
/// its name or of a head. `step` has the PRs that this landing was given, which its
/// row can lack. `Some` ends the pass before the merge of `pr`.
async fn target_stands(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    pr: &str,
) -> Result<Option<Next>, String> {
    if !reviewing::by_evidence(run, step)? {
        return Ok(None);
    }
    Ok(
        match evidence_gate::target_lost(forge, run, step, pr).await {
            Ok(lost) => lost.map(|(head, why)| {
                Next::Done(Some(Landing::Blocked(format!("{NO_REVIEW}{head}: {why}"))))
            }),
            Err(why) => Some(unread_again(pr, &why)),
        },
    )
}

/// Whether `change` is still the one a merge was decided for: open, marked
/// ready, at `head`, into `target`, by a merge queue or not.
fn unchanged(change: &ChangeRequest, head: &str, target: Option<&str>, queue: bool) -> bool {
    change.state == ChangeState::Open
        && !change.draft
        && change.head == head
        && Some(change.base.as_str()) == target
        && change.queue == queue
}

/// The pass's end for an approval `pr` still owes: `review-required <PR>
/// <why>`.
fn required(attempt: &Attempt, why: String) -> Next {
    Next::Done(Some(Landing::ReviewRequired {
        pr: attempt.pr.clone(),
        why,
    }))
}

/// Whether what authorizes a lift now is still `authorization`, else why not.
fn still_by(now: Authorized, authorization: &Authorization) -> Result<(), String> {
    match now {
        Authorized::Yes(now) if now == *authorization => Ok(()),
        Authorized::Yes(now) => Err(format!(
            "now authorized by {} {} instead",
            now.kind.as_str(),
            now.reference
        )),
        Authorized::No(why) | Authorized::Unread(why) => Err(why),
        Authorized::NotCarried(record) => Err(format!("not carried: {record}")),
    }
}

/// The pass's end when `pr`, its base or its CI can't be read just before a
/// merge: nothing shows that the head is still fresh.
fn unread_again(pr: &str, why: &str) -> Next {
    Next::Done(Some(Landing::Blocked(format!("{pr}{UNREAD_AGAIN}{why}"))))
}

/// The end of the pass by what [`held`] says of the step right before the merge of `pr`.
fn held_back(run: &Run, row: &Step, pr: &str) -> Option<Next> {
    match held(run, row) {
        Ok(why) => why.map(|why| Next::Done(Some(Landing::Blocked(why)))),
        Err(why) => Some(unread_again(pr, &why)),
    }
}

/// The last look right before a lift sends the merge of `pr`: `stopped` gets what ends the
/// pass.
fn may_send(run: &Run, row: &Step, pr: &str, stopped: &Mutex<Option<Next>>) -> Result<(), String> {
    let Some(next) = held_back(run, row, pr) else {
        return Ok(());
    };
    *stopped.lock().unwrap_or_else(PoisonError::into_inner) = Some(next);
    Err("something holds the step".to_owned())
}

/// The end of a landing whose merge call failed for certain.
fn merge_call_failed(failure: &Failure) -> Landing {
    Landing::Blocked(if failure.kind == FailureKind::Moved {
        failure.to_string()
    } else {
        format!("the merge call failed: {failure}")
    })
}

/// Whether the reason `why` of a blocked landing passes by itself: the forge has the PR
/// in its queue, or didn't tell what it was asked.
pub(super) fn passes(why: &str) -> bool {
    let why = why.strip_prefix(NO_RESULT).unwrap_or(why);
    let rest = why.split_once(' ').map_or("", |(_, rest)| rest);
    rest.starts_with(QUEUED.trim_start())
        || rest.starts_with(PR_UNREAD.trim_start())
        || rest.starts_with(UNREAD_AGAIN.trim_start())
        || (rest.split_once(' ')).is_some_and(|(_, rest)| rest.starts_with(CHANGE_UNREAD))
}

/// Whether `line` of a landing says what a hold could no longer stop.
pub(super) fn is_too_late(line: &str) -> bool {
    line.starts_with(TOO_LATE)
}

/// How the reason begins of a landing that left no result.
pub(super) const NO_RESULT: &str = "its landing has no result: ";
pub(super) const PR_UNREAD: &str = " can't be read: ";
const QUEUED: &str = " is queued at ";
/// Why a landing takes a PR out of the merge queue that it stops watching.
const UNWATCHED: &str = "its landing ends";
/// How a line begins that says what a hold could no longer stop.
pub(super) const TOO_LATE: &str = "too-late ";
/// What such a line says of a PR that isn't known to be out of the merge queue.
pub(super) const MAY_BE_QUEUED: &str = "but it may still be in the forge's merge queue: ";
/// What it says of one that merged before it could be taken out, and of one that the
/// landing saw merge.
pub(super) const HAD_MERGED: &str = "but it had merged";
const CAME_FIRST: &str = "but its merge came first";

/// Whether the line `about` a PR says that it merged: that is final. One that can't be read
/// stops nothing.
pub(super) fn merge_is_told(run: &Run, about: &str) -> bool {
    [HAD_MERGED, CAME_FIRST]
        .iter()
        .any(|end| deciding_alone::is_told(run, |it| it.starts_with(about) && it.ends_with(end)))
}

/// Whether the hand-back says of `pr` that it may still be in the merge queue.
///
/// # Errors
/// The hand-back can't be read.
pub(super) fn may_be_queued_is_told(run: &Run, pr: &str) -> Result<bool, String> {
    let about = format!("{TOO_LATE}{pr}: ");
    deciding_alone::tells(run, |it| {
        it.starts_with(&about) && it.contains(MAY_BE_QUEUED)
    })
}
const CHANGE_UNREAD: &str = "its change can't be read: ";
const UNREAD_AGAIN: &str = " can't be read again before its merge: ";
const REVIEW_UNREAD: &str = "its review unread: ";
/// What begins the reason of a landing that the `reviewed` gate blocked, before
/// the head and why.
const NO_REVIEW: &str = "no review of ";

/// Whether a landing's `last` line says that a read which failed ended it,
/// with nothing sent and no approval lifted.
pub(super) fn ended_unread(last: &str) -> bool {
    match Landing::parse(last) {
        Some(Landing::Blocked(why)) => why.starts_with(REVIEW_UNREAD) || why.contains(UNREAD_AGAIN),
        _ => false,
    }
}

/// One PR's landing state.
struct Attempt {
    pr: String,
    expected: String,
    agreed: String,
    merge_commit: Option<String>,
    /// Whether this landing, or an earlier one it checks, sent a merge of it.
    sent: bool,
    /// The target the `reviewed` gate last passed.
    target: Option<String>,
    /// The head's CI verdict, green or none, as this landing last waited for
    /// it.
    settled: Option<(String, CiVerdict)>,
    /// The optional checks that wait stopped waiting for, by id.
    waived: BTreeSet<String>,
    /// What showed that wait no CI, good for its head and target.
    absence: Option<Evidence>,
    /// The first read found the base stale: bringing it in is no advance.
    stale_start: Option<bool>,
    /// The advances of the target brought in.
    advances: u32,
    /// The methods the forge refused a lift's merge by.
    refused: Vec<MergeMethod>,
}

/// What a lift is sent on: the PR, its head and target, the optional checks
/// its CI wait left out, and what showed that wait no CI.
type LiftFacts<'a> = (
    &'a str,
    &'a str,
    Option<&'a str>,
    &'a BTreeSet<String>,
    Option<&'a Evidence>,
);

enum Next {
    Again,
    /// The base was brought in and its CI settled: no try is used up.
    BroughtIn,
    /// The PR merged at another head than this landing's: judge that one.
    Elsewhere,
    Done(Option<Landing>),
}

impl Lander<'_> {
    fn log(&self, phase: &str, text: &str) -> Result<(), String> {
        self.run
            .log(&self.step.name, &waiting::log_line(&utc_now(), phase, text))
    }

    /// The `merged` line, `<PR> <merge commit>` under both protocols.
    fn log_merged(&mut self, pr: &str, commit: &str) -> Result<(), String> {
        let merged = timeline::Merged {
            pr: pr.to_owned(),
            commit: commit.to_owned(),
        };
        self.log("merged", &merged.to_string())?;
        self.take_back(pr);
        // The last look before it was sent found no hold.
        let hold = self.run.table().and_then(|table| {
            let now = table.get(&self.row.name).unwrap_or(self.row);
            holding::holds(self.run, &table, now)
        });
        let hold = hold.unwrap_or_else(Some).or_else(|| self.seen.take());
        hold.map_or(Ok(()), |why| {
            self.too_late(&format!("{pr}: {why}, {CAME_FIRST}"))
        })
    }

    /// That `pr` may be in the queue holds no longer. What it was is on record: the hand-back's
    /// file stops no landing.
    fn take_back(&mut self, pr: &str) {
        let about = format!("{TOO_LATE}{pr}: ");
        self.forget(&about);
        if let Err(why) = deciding_alone::take_back(self.run, &about, MAY_BE_QUEUED) {
            let _ = self.log("note", &one_line(&why));
        }
    }

    fn forget(&mut self, about: &str) {
        (self.late).retain(|line| !(line.starts_with(about) && line.contains(MAY_BE_QUEUED)));
    }

    /// What a hold could no longer stop, in one line for each PR.
    fn take_late(&mut self) -> Vec<(String, String)> {
        let mut of_pr: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for line in std::mem::take(&mut self.late) {
            let (pr, what) = line.split_once(": ").unwrap_or((&line, ""));
            (of_pr.entry(format!("{pr}: ")).or_default()).push(what.to_owned());
        }
        (of_pr.into_iter())
            .map(|(pr, what)| (pr, what.join("; ")))
            .collect()
    }

    /// Say `what` a hold could no longer stop, once.
    fn too_late(&mut self, what: &str) -> Result<(), String> {
        let line = one_line(&format!("{TOO_LATE}{what}"));
        if self.late.contains(&line) {
            return Ok(());
        }
        // Of why a PR may be in the queue, the newest reason stands.
        if what.contains(MAY_BE_QUEUED)
            && let Some((pr, _)) = line.split_once(": ")
        {
            self.forget(&format!("{pr}: "));
        }
        self.late.push(line.clone());
        self.log("note", &line)
    }

    /// Wait for CI on the expected head; `Some` ends the pass. A head
    /// that moved meanwhile is judged by the next pass.
    async fn ci_settled(
        &mut self,
        attempt: &mut Attempt,
        allow_none: bool,
    ) -> Result<Option<Next>, String> {
        let wait = timeline::Wait {
            pr: attempt.pr.clone(),
            head: attempt.expected.clone(),
        };
        self.log("wait", &wait.to_string())?;
        // A landing always starts CI a configured head lacks.
        let (pr, head) = (attempt.pr.as_str(), attempt.expected.as_str());
        let prior = attempt.absence.as_ref();
        let notes = &mut Vec::new();
        let how = How {
            start: true,
            ended: false,
        };
        let result = gated_wait_after(self.forge, self.pace, (pr, head), how, prior, notes).await;
        let result = match result {
            Err(stop) if matches!(stop.kind, CiStopKind::MovedHead | CiStopKind::Closed) => {
                return Ok(Some(Next::Again));
            }
            Err(stop) if matches!(stop.kind, CiStopKind::Unstarted | CiStopKind::Unread) => {
                if stop.kind == CiStopKind::Unstarted {
                    self.red.push(format!("{UNSTARTED}{pr} {}", stop.shown));
                }
                return Ok(Some(Next::Done(Some(Landing::Blocked(stop.why)))));
            }
            result => result?,
        };
        attempt.waived.clone_from(&result.waived);
        attempt.absence.clone_from(&result.absence);
        let end = match result.verdict {
            CiVerdict::Green | CiVerdict::None
                if allow_none || result.verdict == CiVerdict::Green =>
            {
                attempt.settled = Some((attempt.expected.clone(), result.verdict));
                return Ok(None);
            }
            CiVerdict::None => Landing::ReviewRequired {
                pr: attempt.pr.clone(),
                why: "no CI and the repo does not merge without checks".to_owned(),
            },
            CiVerdict::Conflict => {
                conflict(attempt, "the forge reports a conflict during the CI wait")
            }
            verdict => {
                let first = result.lines.first().cloned().unwrap_or_default();
                let mut words = first.split(' ').skip(1);
                let status = if verdict == CiVerdict::Manual {
                    "manual"
                } else {
                    words.next().unwrap_or("failed")
                };
                let url = first.split(' ').nth(2).unwrap_or("-").to_owned();
                self.red.extend(result.lines.into_iter().skip(1));
                Landing::Red {
                    pr: attempt.pr.clone(),
                    status: status.to_owned(),
                    url,
                }
            }
        };
        Ok(Some(Next::Done(Some(end))))
    }

    /// Whether the CI this landing waited for is still settled the same way
    /// at the expected head, read once. No CI stands only while the project,
    /// its settings read again too, merges without checks.
    async fn ci_stands(&self, attempt: &Attempt) -> Result<bool, String> {
        let Some((head, verdict)) = &attempt.settled else {
            return Ok(false);
        };
        let gate = self
            .forge
            .gating_ci(&attempt.pr, &attempt.expected)
            .await
            .map_err(|error| error.to_string())?;
        let project = project_of(&attempt.pr).unwrap_or_default();
        let repo = self
            .forge
            .settings(project)
            .await
            .map_err(|error| error.to_string())?;
        let (checks, unshown, present) = match &gate {
            Gate::Ours {
                checks, unshown, ..
            } => (
                ci::waive(checks, &attempt.waived, false),
                unshown,
                ci::given(checks),
            ),
            Gate::Absent(unshown) => (Vec::new(), unshown, BTreeSet::new()),
            Gate::NotYet | Gate::NoHead => return Ok(false),
        };
        let now = if checks.is_empty() {
            CiVerdict::None
        } else {
            match ci::decide(&checks, &BTreeMap::new(), 0, false) {
                Decision::Final(now) => now,
                _ => return Ok(false),
            }
        };
        let target = attempt.target.as_deref().unwrap_or_default();
        let shown = self.forge.kind() != ForgeKind::GitHub
            || attempt.absence.as_ref().is_some_and(|evidence| {
                evidence.is_of(&attempt.expected, target) && evidence.saw(unshown, &present)
            });
        let allowed = now != CiVerdict::None || (repo.merge_without_checks && shown);
        Ok(*head == attempt.expected && now == *verdict && allowed)
    }

    /// Read again, just before a merge or an enqueue, what it was decided on:
    /// the head's CI, then the PR, then the table. `None` sends
    /// it. A target that advanced is brought in where the forge insists on it;
    /// whatever else changed is the next pass's to judge. A PR in a merge
    /// queue's care needs no fresh base.
    async fn still(&mut self, attempt: &mut Attempt, queue: bool) -> Result<Option<Next>, String> {
        let mut waited = false;
        let change = loop {
            match self.ci_stands(attempt).await {
                Ok(true) => {}
                Ok(false) => {
                    attempt.settled = None;
                    return Ok(Some(Next::Again));
                }
                Err(why) => return Ok(Some(unread_again(&attempt.pr, &why))),
            }
            let change = match self.forge.read_change(&attempt.pr).await {
                Ok(change) => change,
                Err(why) => return Ok(Some(unread_again(&attempt.pr, &why.to_string()))),
            };
            if !unchanged(&change, &attempt.expected, attempt.target.as_deref(), queue) {
                return Ok(Some(Next::Again));
            }
            if waited || (change.mergeable != Mergeability::Pending && !change.checking) {
                break change;
            }
            // The forge computes the status again, as after the target
            // advanced: wait for it, then read everything once more.
            waited = true;
            if let Err(why) = settled_mergeability(self.forge, self.pace, &attempt.pr).await {
                return Ok(Some(unread_again(&attempt.pr, &why)));
            }
        };
        match change.mergeable {
            Mergeability::Clean | Mergeability::Behind if queue => {}
            Mergeability::Clean if !change.behind => {}
            Mergeability::Clean | Mergeability::Behind => {
                return self.bring_up(attempt).await.map(Some);
            }
            _ => return Ok(Some(Next::Again)),
        }
        if let Some(end) = self.regate_reformat().await {
            return Ok(Some(Next::Done(Some(end))));
        }
        if let Some(next) = target_stands(self.forge, self.run, &self.step, &attempt.pr).await? {
            return Ok(Some(next));
        }
        Ok(held(self.run, self.row)?.map(|why| Next::Done(Some(Landing::Blocked(why)))))
    }

    async fn bring_base_in(&mut self, attempt: &mut Attempt) -> Result<Next, String> {
        let may_rebase = !self.step.keeps_commits() && self.forge.kind() == ForgeKind::GitLab;
        let mut timeouts = 0;
        loop {
            let result = self
                .forge
                .update_branch(&attempt.pr, &attempt.expected, may_rebase)
                .await
                .map_err(|error| error.to_string())?;
            match result {
                UpdateResult::Updated(head) => {
                    return self.adopt(attempt, head).await;
                }
                UpdateResult::Timeout if timeouts == 0 => timeouts += 1,
                UpdateResult::Timeout => {
                    return Ok(Next::Done(Some(conflict(
                        attempt,
                        "the update timed out twice",
                    ))));
                }
                UpdateResult::Conflict => {
                    return Ok(Next::Done(Some(conflict(
                        attempt,
                        "the base does not merge cleanly",
                    ))));
                }
                // The PR's record may lag behind its branch (#9747). Once it
                // shows the branch's head, the next try judges that head as
                // one this landing did not make.
                UpdateResult::HeadMoved(at) => {
                    let why = match await_head(self.forge, self.pace, &attempt.pr, &at).await {
                        Ok(shown) if shown == at => return Ok(Next::Again),
                        Ok(shown) => format!(
                            "{} shows {shown} though its branch is at {at}: ask again",
                            attempt.pr
                        ),
                        Err(error) => format!("{}: {error}", attempt.pr),
                    };
                    return Ok(Next::Done(Some(Landing::Blocked(why))));
                }
                UpdateResult::Refused(why) => {
                    return Ok(Next::Done(Some(Landing::Blocked(format!(
                        "{}: {why}",
                        attempt.pr
                    )))));
                }
                // The fallback is the guarded merge-in: from the source project,
                // at a head it knows, never a default branch, judged by rule 11.
                UpdateResult::Unavailable => {
                    return self.merge_target(attempt).await;
                }
            }
        }
    }

    async fn adopt(&mut self, attempt: &mut Attempt, head: String) -> Result<Next, String> {
        if let Some(end) = self.judge_open(attempt, &head).await {
            return Ok(Next::Done(Some(end)));
        }
        attempt.expected = head;
        if let Some(next) = self.ci_settled(attempt, true).await? {
            return Ok(next);
        }
        Ok(Next::BroughtIn)
    }

    async fn try_merge(&mut self, attempt: &mut Attempt, queue: bool) -> Result<Next, String> {
        let project = project_of(&attempt.pr).unwrap_or_default().to_owned();
        let repo = self
            .forge
            .settings(&project)
            .await
            .map_err(|error| error.to_string())?;
        if queue {
            if let Some(next) = self.still(attempt, true).await? {
                return Ok(next);
            }
            self.sending(attempt, SentAs::Queue)?;
            let (pr, head) = (&attempt.pr, &attempt.expected);
            let answer = self.forge.enqueue(pr, head).await;
            return match settle_merge(self.forge, pr, head, MergeCall::Queue, answer).await {
                Ok(MergeResult::Queued) => self.await_queue(attempt).await,
                other => self.merged(attempt, other),
            };
        }
        let order: Vec<MergeMethod> = if self.forge.kind() == ForgeKind::GitLab {
            repo.methods.clone()
        } else {
            self.settings.merge_method.clone()
        };
        let kept = self.step.keeps_commits();
        if kept {
            return self.merge_kept(attempt, &order, &repo).await;
        }
        let methods = merge_methods(&order, &repo.methods, kept)
            .map_err(|why| why.trim_start_matches("blocked ").to_owned());
        let methods = match methods {
            Ok(methods) => methods,
            Err(why) => return Ok(Next::Done(Some(Landing::Blocked(why)))),
        };
        for method in methods {
            if let Some(next) = self.still(attempt, false).await? {
                return Ok(next);
            }
            let result = self.send(attempt, method, None).await?;
            if matches!(result, Ok(MergeResult::MethodNotAllowed)) {
                self.sent_known()?;
                continue;
            }
            return self.merged(attempt, result);
        }
        Ok(Next::Done(Some(Landing::Blocked(NO_METHOD.to_owned()))))
    }

    /// Wait for the merge queue's merge, within the CI wait's limit.
    /// A hold takes the PR out of the queue again, where the forge does that.
    async fn await_queue(&mut self, attempt: &mut Attempt) -> Result<Next, String> {
        // The queue took it: on record until its merge or its removal is known, so that a
        // hold finds it also when this landing is cut off.
        self.sending(attempt, SentAs::Queued)?;
        let start = self.pace.now();
        let mut unread = 0;
        loop {
            let hold = held(self.run, self.row);
            let is_out = match &hold {
                Ok(None) => false,
                Ok(Some(why)) | Err(why) => {
                    self.seen = Some(why.clone());
                    self.leaves_queue(&attempt.pr, why).await?
                }
            };
            let change = match self.forge.read_change(&attempt.pr).await {
                Ok(change) => change,
                // Nobody else would take it out of the queue at a hold.
                Err(failure) if failure.kind == FailureKind::Moved => {
                    return Err(failure.to_string());
                }
                Err(_) if unread + 1 < limits::LANDING_TRIES => {
                    unread += 1;
                    self.pace.sleep(limits::CI_POLL_SECONDS).await;
                    continue;
                }
                Err(failure) => {
                    self.leaves_queue(&attempt.pr, UNWATCHED).await?;
                    let why = format!("{}{PR_UNREAD}{failure}", attempt.pr);
                    return Ok(Next::Done(Some(Landing::Blocked(why))));
                }
            };
            unread = 0;
            match (change.state, &change.mergeable) {
                (ChangeState::Merged, _) if change.head != attempt.expected => {
                    return Ok(Next::Elsewhere);
                }
                // One that names no full commit id yet is read again.
                (ChangeState::Merged, _) => {
                    if let Some(commit) =
                        change.merge_commit.filter(|sha| timeline::is_full_sha(sha))
                    {
                        self.log_merged(&attempt.pr, &commit)?;
                        attempt.merge_commit = Some(commit);
                        self.sent_known()?;
                        return Ok(Next::Done(None));
                    }
                    if self.queue_waited(start) {
                        return self.unrevised(attempt, true);
                    }
                }
                (ChangeState::Closed, _) => {
                    self.sent_known()?;
                    return Ok(Next::Done(Some(Landing::Blocked(format!(
                        "{} is closed",
                        attempt.pr
                    )))));
                }
                (ChangeState::Open, Mergeability::Conflict) => {
                    self.leaves_queue(&attempt.pr, UNWATCHED).await?;
                    return Ok(Next::Done(Some(conflict(
                        attempt,
                        "the queue found a conflict",
                    ))));
                }
                (ChangeState::Open, _) => {}
            }
            if is_out && change.state == ChangeState::Open {
                return Ok(Next::Done(hold?.map(Landing::Blocked)));
            }
            // One that can't be read now is asked again at the next look.
            if self.forge.queued(&attempt.pr).await == Ok(false)
                && let Ok(Some(red)) = self.forge.queue_red(&attempt.pr).await
            {
                self.sent_known()?;
                return Ok(self.queue_failed(&attempt.pr, red));
            }
            if self.queue_waited(start) {
                self.leaves_queue(&attempt.pr, UNWATCHED).await?;
                return Ok(Next::Done(Some(Landing::Red {
                    pr: attempt.pr.clone(),
                    status: "timeout".to_owned(),
                    url: change.url,
                })));
            }
            self.pace.sleep(limits::CI_POLL_SECONDS).await;
        }
    }

    /// Take `pr` out of the merge queue for `why`. Whether it is out: a forge that
    /// doesn't do it is named, and asked again at the next look.
    async fn leaves_queue(&mut self, pr: &str, why: &str) -> Result<bool, String> {
        let Err(failure) = leave_queue(self.forge, pr).await else {
            if self
                .pending(pr)?
                .is_some_and(|sent| sent.how == SentAs::Queued)
            {
                self.sent_known()?;
            }
            self.take_back(pr);
            return Ok(true);
        };
        self.may_be_queued(pr, why, &failure)?;
        Ok(false)
    }

    /// The end of a landing whose PR the queue took out for its `red` checks, each on a
    /// line of its own.
    fn queue_failed(&mut self, pr: &str, red: QueueRed) -> Next {
        let lines = ci::render_timed(
            CiVerdict::Red,
            &red.checks,
            &[],
            &BTreeMap::new(),
            &red.url,
            false,
            None,
        );
        let failed = lines.into_iter().filter(|line| line.starts_with("failed "));
        self.red.extend(failed);
        Next::Done(Some(Landing::Red {
            pr: pr.to_owned(),
            status: "failed".to_owned(),
            url: if red.url.is_empty() {
                "-".to_owned()
            } else {
                red.url
            },
        }))
    }

    /// At the end of a landing that didn't merge all of its PRs: where something
    /// holds the step, say which merge had been sent, and take each other PR out of the
    /// queue, whoever put it there. What fails here is said, and changes no end.
    async fn let_go(&mut self) {
        let (Ok(Some(why)) | Err(why)) = held(self.run, self.row) else {
            return;
        };
        for pr in self.step.mr.clone() {
            if self.merged.contains(&pr) {
                continue;
            }
            // What fails for one PR leaves no other one in the queue.
            if let Err(failure) = self.let_one_go(&pr, &why).await {
                let what = format!("{pr}: {why}, but its merge isn't known to be stopped");
                let _ = self.too_late(&format!("{what}: {failure}"));
            }
        }
    }

    async fn let_one_go(&mut self, pr: &str, why: &str) -> Result<(), String> {
        let about = format!("{TOO_LATE}{pr}: ");
        if merge_is_told(self.run, &about) {
            return Ok(());
        }
        let sent = self.pending(pr);
        let is_sent = !matches!(&sent, Ok(None));
        let how = sent.as_ref().ok().and_then(Option::as_ref);
        let was_taken = how.is_some_and(|sent| sent.how == SentAs::Queued);
        match taken_out(self.forge, pr, is_sent).await {
            Err(failure) if failure.kind == FailureKind::Moved => return Err(failure.to_string()),
            Err(failure) => self.may_be_queued(pr, why, &failure)?,
            Ok(Queued::Merged(was_in)) => {
                self.take_back(pr);
                // One that merged long before is no news.
                if was_in || is_sent {
                    self.too_late(&format!("{pr}: {why}, {HAD_MERGED}"))?;
                }
                return Ok(());
            }
            Ok(Queued::TakenOut) if was_taken => return self.sent_known(),
            Ok(Queued::TakenOut | Queued::Out) => self.take_back(pr),
        }
        sent?;
        if is_sent {
            self.too_late(&format!("{pr}: {why}, but a merge of it had been sent"))?;
        }
        Ok(())
    }

    fn may_be_queued(&mut self, pr: &str, why: &str, failure: &Failure) -> Result<(), String> {
        self.too_late(&format!("{pr}: {why}, {MAY_BE_QUEUED}{failure}"))
    }

    /// Take back what an earlier landing or look said of `pr` and the queue, once it is out.
    async fn look_back(&mut self, pr: &str) {
        // What an earlier landing sent is settled by its record.
        if matches!(self.pending(pr), Ok(None))
            && may_be_queued_is_told(self.run, pr) == Ok(true)
            && self.forge.queued(pr).await == Ok(false)
        {
            self.take_back(pr);
        }
    }

    /// Why a landing broke off with PRs that it didn't merge, once [`Self::let_go`] did its
    /// part: no output says then what a hold could not stop, so the operator is told here.
    async fn broke_off(&mut self, why: String) -> String {
        self.let_go().await;
        let mut why = why;
        // In place of what an earlier landing or look said of each.
        for (pr, what) in self.take_late() {
            if let Err(failure) = deciding_alone::tell_of(self.run, &pr, Some(&what)) {
                why = format!("{why}; {pr}{what}, which isn't told: {failure}");
            }
        }
        why
    }

    /// Whether a queue wait begun at `start` has used up the CI wait's limit.
    fn queue_waited(&self, start: i64) -> bool {
        u64::try_from(self.pace.now() - start).unwrap_or(0) >= limits::CI_LIMIT_SECONDS
    }

    /// The end for a PR that reads merged while the forge shows no full
    /// commit id for it: the outcome is still unknown. A merge this step sent
    /// is kept, so the next landing checks it again.
    fn unrevised(&mut self, attempt: &mut Attempt, queue: bool) -> Result<Next, String> {
        if attempt.sent && !self.sent_file()?.exists() {
            let how = if queue { SentAs::Queued } else { SentAs::Merge };
            self.sending(attempt, how)?;
        }
        let why = "it is merged, but no full commit id is shown".to_owned();
        self.merged(attempt, Ok(MergeResult::Unknown(why)))
    }

    /// The file of the merge this step sent and has no known outcome of.
    fn sent_file(&self) -> Result<std::path::PathBuf, String> {
        Ok(self.run.step_dir(&self.step.name)?.join(MERGE_SENT))
    }

    /// Keep a merge about to be sent, so a landing that dies or gets no clear
    /// answer leaves the next one something to check.
    fn sending(&self, attempt: &mut Attempt, how: SentAs) -> Result<(), String> {
        attempt.sent = true;
        let path = self.sent_file()?;
        let sent = SentMerge {
            pr: attempt.pr.clone(),
            head: attempt.expected.clone(),
            agreed: attempt.agreed.clone(),
            how,
            at: self.pace.now(),
        };
        // Whole, or as it was: what is cut off here may be in the queue already.
        write_atomic(&path, &sent.line())
    }

    fn sent_known(&mut self) -> Result<(), String> {
        let path = self.sent_file()?;
        let sent = larch_core::implement_epic::read_optional(&path)?;
        super::ledger::remove_file(&path)?;
        if let Some(sent) = sent.and_then(|text| SentMerge::parse(&text)) {
            self.take_back(&sent.pr);
        }
        Ok(())
    }

    /// The merge an earlier landing sent for `pr` and never learned the
    /// outcome of.
    fn pending(&self, pr: &str) -> Result<Option<SentMerge>, String> {
        let path = self.sent_file()?;
        let Some(text) = larch_core::implement_epic::read_optional(&path)? else {
            return Ok(None);
        };
        let sent = SentMerge::parse(&text)
            .ok_or_else(|| format!("{}: not a sent merge", path.display()))?;
        Ok((sent.pr == pr).then_some(sent))
    }

    /// Check a [`Self::pending`] merge of this PR. `None` when nothing stands
    /// in the way of a new try.
    async fn recheck_sent(&mut self, attempt: &mut Attempt) -> Result<Option<Next>, String> {
        let Some(sent) = self.pending(&attempt.pr)? else {
            return Ok(None);
        };
        attempt.sent = true;
        let open = Ok(MergeResult::Unknown(
            "sent by an earlier landing".to_owned(),
        ));
        let call = if sent.how.is_to_queue() {
            MergeCall::Queue
        } else {
            MergeCall::Merge
        };
        let mut result = settle_merge(self.forge, &sent.pr, &sent.head, call, open)
            .await
            .map_err(|error| error.to_string())?;
        // The review agreed to the head sent, or still agrees to the head it
        // was sent for: `land-record` takes an adopted head for the agreed one.
        let agreed = [&sent.head, &sent.agreed].contains(&&attempt.agreed);
        if sent.how == SentAs::Queued
            && matches!(result, MergeResult::Unknown(_))
            && let Some(red) = self.is_out(&sent.pr).await
        {
            self.sent_known()?;
            // What failed there is of the head that was sent. Where the review agreed to
            // another one since, that one is tried.
            let Some(red) = red.filter(|_| agreed) else {
                return Ok(None);
            };
            attempt.expected.clone_from(&sent.head);
            return Ok(Some(self.queue_failed(&sent.pr, red)));
        }
        let mut untaken = false;
        if matches!(result, MergeResult::Unknown(_)) && self.pace.now() - sent.at >= SENT_SECONDS {
            match self.untaken(&sent).await {
                Ok(shown) => untaken = shown,
                Err(failure) => {
                    result = MergeResult::Moved {
                        answer: Box::new(result),
                        failure,
                    };
                }
            }
        }
        let end = |why: String| Ok(Some(Next::Done(Some(Landing::Blocked(why)))));
        match result {
            MergeResult::Queued if agreed => {
                attempt.expected.clone_from(&sent.head);
                Ok(Some(self.await_queue(attempt).await?))
            }
            MergeResult::Queued => end(format!(
                "{}{QUEUED}{}, not at {}",
                sent.pr, sent.head, attempt.agreed
            )),
            MergeResult::Merged { .. } if agreed => {
                attempt.expected.clone_from(&sent.head);
                Ok(Some(self.merged(attempt, Ok(result))?))
            }
            MergeResult::Merged { .. } => Ok(Some(Next::Elsewhere)),
            MergeResult::MergedElsewhere(at) if at != attempt.agreed => Ok(Some(Next::Elsewhere)),
            MergeResult::Moved { .. } | MergeResult::Unknown(_) if !untaken => {
                Ok(Some(self.merged(attempt, Ok(result))?))
            }
            _ => {
                self.sent_known()?;
                Ok(None)
            }
        }
    }

    /// Whether `pr`, which the queue had taken, is open and out of it again, with what
    /// failed there. `None` also when that can't be read.
    async fn is_out(&self, pr: &str) -> Option<Option<QueueRed>> {
        let is_queued = self.forge.queued(pr).await.ok()?;
        let change = self.forge.read_change(pr).await.ok()?;
        if is_queued || change.state != ChangeState::Open {
            return None;
        }
        self.forge.queue_red(pr).await.ok()
    }

    /// Whether a read shows that a merge sent long ago was never taken: the
    /// PR open at the head sent, with no conflict, no merge under way, and,
    /// for one sent to a queue, not queued. A failed read shows nothing.
    ///
    /// # Errors
    /// The failure of a repository that moved.
    async fn untaken(&self, sent: &SentMerge) -> Result<bool, Failure> {
        let change = match self.forge.read_change(&sent.pr).await {
            Ok(change) => change,
            Err(failure) if failure.kind == FailureKind::Moved => return Err(failure),
            Err(_) => return Ok(false),
        };
        let untouched = change.state == ChangeState::Open
            && change.head == sent.head
            && change.mergeable != Mergeability::Conflict
            && !change.checking;
        if !untouched || !sent.how.is_to_queue() {
            return Ok(untouched);
        }
        match self.forge.queued(&sent.pr).await {
            Err(failure) if failure.kind == FailureKind::Moved => Err(failure),
            queued => Ok(queued == Ok(false)),
        }
    }

    /// A PR this landing sent a merge for, or meant to, merged at another
    /// head: taken for landed when that head makes the reviewed change or the
    /// operator settled it. Else the landing ends, and the sent merge is kept.
    async fn elsewhere(&mut self, attempt: &mut Attempt) -> Result<Option<Landing>, String> {
        let change = self
            .forge
            .read_change(&attempt.pr)
            .await
            .map_err(|error| error.to_string())?;
        if change.state != ChangeState::Merged {
            return Ok(Some(Landing::Blocked(format!(
                "merge outcome unknown {}",
                attempt.pr
            ))));
        }
        if !self.sent_file()?.exists() {
            self.sending(attempt, SentAs::Merge)?;
        }
        if let Some(end) = self.judge_merged(attempt, &change).await {
            return Ok(Some(end));
        }
        let Some(commit) = attempt.merge_commit.clone() else {
            return Ok(match self.unrevised(attempt, false)? {
                Next::Done(end) => end,
                _ => None,
            });
        };
        self.sent_known()?;
        self.log_merged(&attempt.pr, &commit)?;
        Ok(None)
    }

    /// Take the head and commit `change` merged at for the attempt's, and
    /// judge that head. `None` when it makes the reviewed change, or the
    /// operator settled what becomes of another one (#9788).
    async fn judge_merged(&self, attempt: &mut Attempt, change: &ChangeRequest) -> Option<Landing> {
        let (pr, head) = (attempt.pr.clone(), change.head.clone());
        attempt.merge_commit = change
            .merge_commit
            .clone()
            .filter(|sha| timeline::is_full_sha(sha));
        let settled = elsewhere::settled(&self.row.note, &pr, &head);
        let end = if settled || head == attempt.agreed {
            None
        } else {
            self.unexpected(attempt, change).await
        };
        attempt.expected.clone_from(&head);
        let why = match end? {
            Landing::Conflict { .. } => merged_at(&pr, &head, &attempt.agreed),
            Landing::Blocked(why) => elsewhere::uncompared(&pr, &head, &attempt.agreed, &why),
            end => return Some(end),
        };
        Some(Landing::Blocked(why))
    }

    /// Act on a settled merge answer.
    fn merged(
        &mut self,
        attempt: &mut Attempt,
        result: Result<MergeResult, Failure>,
    ) -> Result<Next, String> {
        if !matches!(
            result,
            Ok(MergeResult::Unknown(_)
                | MergeResult::MergedElsewhere(_)
                | MergeResult::Moved { .. })
        ) {
            self.sent_known()?;
        }
        let result = match result {
            // Not taken, and nothing else is asked under the old name.
            Err(failure) if failure.kind == FailureKind::Moved => {
                return Ok(Next::Done(Some(Landing::Blocked(failure.to_string()))));
            }
            result => result.map_err(|error| error.to_string())?,
        };
        let end = match result {
            MergeResult::Moved { answer, failure } => {
                // One with an unknown outcome stays kept as sent, so that the
                // next landing settles it under the new name.
                self.merged(attempt, Ok(*answer))?;
                Landing::Blocked(failure.to_string())
            }
            MergeResult::Merged {
                commit,
                squash_commit,
            } => {
                self.log_merged(&attempt.pr, &commit)?;
                attempt.merge_commit = Some(commit);
                // A step that keeps its commits, merged squashed anyway, is
                // not landed (rule 11).
                let kept = self.step.keeps_commits();
                match kept_commit_merged(&attempt.pr, squash_commit.as_deref()) {
                    Err(line) if kept => Landing::Blocked(line),
                    _ => return Ok(Next::Done(None)),
                }
            }
            MergeResult::HeadMoved | MergeResult::MethodNotAllowed | MergeResult::Queued => {
                return Ok(Next::Again);
            }
            MergeResult::Refused(why) => {
                self.log("note", &format!("merge refused {}: {why}", attempt.pr))?;
                return Ok(Next::Again);
            }
            MergeResult::MergedElsewhere(_) => return Ok(Next::Elsewhere),
            MergeResult::Unknown(why) => {
                self.log(
                    "note",
                    &format!("merge outcome unknown {}: {why}", attempt.pr),
                )?;
                Landing::Blocked(format!("merge outcome unknown {}", attempt.pr))
            }
            MergeResult::ReviewRequired(review) => Landing::ReviewRequired {
                pr: attempt.pr.clone(),
                why: review.why,
            },
            MergeResult::Conflict(why) => conflict(attempt, &why),
            MergeResult::QueueRed(url) => Landing::Red {
                pr: attempt.pr.clone(),
                status: "failed".to_owned(),
                url,
            },
        };
        Ok(Next::Done(Some(end)))
    }

    /// Send one merge at the attempt's head and settle its answer.
    async fn send(
        &self,
        attempt: &mut Attempt,
        method: MergeMethod,
        squash: Option<bool>,
    ) -> Result<Result<MergeResult, Failure>, String> {
        self.sending(attempt, SentAs::Merge)?;
        let (pr, head) = (&attempt.pr, &attempt.expected);
        let answer = self.forge.merge(pr, head, method, squash).await;
        Ok(settle_merge(self.forge, pr, head, MergeCall::Merge, answer).await)
    }

    /// Read a change; on GitLab, settle its merge status
    /// first (rule 11), an approval still owed at the end of the wait standing
    /// as owed. `Err` ends the landing: a change still not ready after it was
    /// marked ready.
    async fn read_settled(
        &self,
        pr: &str,
        marked_ready: bool,
    ) -> Result<Result<ChangeRequest, Landing>, String> {
        if self.forge.kind() != ForgeKind::GitLab {
            return self
                .forge
                .read_change(pr)
                .await
                .map(Ok)
                .map_err(|error| error.to_string());
        }
        let (mut change, settled) = settle_change(self.forge, self.pace, pr, marked_ready).await?;
        match settled {
            Settle::Approval(review) => change.mergeable = Mergeability::ReviewRequired(review),
            Settle::NotReady(why) => return Ok(Err(Landing::Blocked(why))),
            Settle::Settled | Settle::Again { .. } => {}
        }
        Ok(Ok(change))
    }

    /// Judge a head that moved on its complete tree (rule 11): taken when it
    /// makes the reviewed change, or, in a stack, the reviewed change of an
    /// upper PR merged into it. `Some` ends the landing.
    async fn judge(&self, attempt: &Attempt, head: &str) -> Option<Landing> {
        let step = step_prs(&self.step.mr, &self.step.head);
        match stack_change(self.forge, &step, &attempt.pr, &attempt.agreed, head).await {
            Ok(StackResult::Same | StackResult::Stacked(_)) => None,
            Ok(StackResult::Differs) => Some(conflict(
                attempt,
                &format!("{head} doesn't make the reviewed change"),
            )),
            Err(error) => Some(Landing::Blocked(format!(
                "{} {head}: {CHANGE_UNREAD}{error}",
                attempt.pr
            ))),
        }
    }

    /// Judge a head that an open PR moved to. Where a step lands by its review's
    /// evidence, that decides once more: it names what nothing accounts for, and
    /// the proof of a head that makes the same change goes on record. `Some` ends
    /// the landing.
    async fn judge_open(&self, attempt: &Attempt, head: &str) -> Option<Landing> {
        match reviewing::by_evidence(self.run, &self.step) {
            Ok(false) => self.judge(attempt, head).await,
            Ok(true) => {
                let step = self.at_heads(Some((&attempt.pr, head)));
                reviewed_gate(self.forge, self.run, &step).await
            }
            Err(why) => Some(Landing::Blocked(why)),
        }
    }

    /// The step with each PR handled before at the head it ended at, and the PR
    /// `now` at its head.
    fn at_heads(&self, now: Option<(&str, &str)>) -> Step {
        let mut step = self.step.clone();
        for (pr, at) in self.step.mr.iter().zip(&mut step.head) {
            let now = now.filter(|(of, _)| of == pr).map(|(_, head)| head);
            if let Some(head) = now.or_else(|| self.ended.get(pr).map(String::as_str)) {
                head.clone_into(at);
            }
        }
        step
    }

    /// Put on record what landed, where a step lands by its review's evidence:
    /// the heads that merged, whoever merged them and whenever. `Some` when that
    /// can't be proven, and then the landing is no success.
    async fn keep_landed(&self) -> Result<Option<Landing>, String> {
        let step = self.at_heads(None);
        proven_landed(self.forge, self.run, &step)
            .await
            .map(|why| why.map(Landing::Blocked))
    }

    /// Bring a protocol-2 change's base up (rule 11) where the forge insists
    /// on it: GitHub's update as today; on GitLab the typed rebase, falling
    /// back to merging the target in, and the merge-in at once for kept
    /// commits. A landing brings in what it found stale at its start and
    /// [`limits::BASE_ADVANCES`] more advances of the target.
    async fn bring_up(&mut self, attempt: &mut Attempt) -> Result<Next, String> {
        if attempt.stale_start != Some(true) && attempt.advances >= limits::BASE_ADVANCES {
            return Ok(Next::Done(Some(Landing::Blocked(format!(
                "base keeps moving {}",
                attempt.pr
            )))));
        }
        match bring_up(self.forge.kind(), self.step.keeps_commits()) {
            BringUp::UpdateBranch => self.bring_base_in(attempt).await,
            BringUp::MergeIn => self.merge_target(attempt).await,
            BringUp::Rebase => {
                let mut timeouts = 0;
                loop {
                    let result = self
                        .forge
                        .rebase(&attempt.pr, &attempt.expected, RebaseWait::PROTOCOL_2)
                        .await
                        .map_err(|error| error.to_string())?;
                    match after_rebase(&result) {
                        AfterRebase::Adopt(head) => {
                            return self.adopt(attempt, head).await;
                        }
                        AfterRebase::MergeIn => {
                            return self.merge_target(attempt).await;
                        }
                        AfterRebase::Timeout(_) if timeouts == 0 => timeouts += 1,
                        AfterRebase::Timeout(why) => {
                            return Ok(Next::Done(Some(conflict(
                                attempt,
                                &format!("the rebase timed out twice: {why}"),
                            ))));
                        }
                    }
                }
            }
        }
    }

    /// Merge the target into the change's branch, from its source project,
    /// and adopt the merged-in head as rule 11 judges it.
    async fn merge_target(&mut self, attempt: &mut Attempt) -> Result<Next, String> {
        let heads = [attempt.agreed.clone(), attempt.expected.clone()];
        match merge_target_in(self.forge, self.workspace, self.pace, &attempt.pr, &heads).await {
            Ok(head) => self.adopt(attempt, head).await,
            Err(MergeInFailure::Conflict { paths, .. }) => {
                Ok(Next::Done(Some(conflict(attempt, &paths.join(" ")))))
            }
            Err(MergeInFailure::Refused(why) | MergeInFailure::Timeout(why)) => {
                Ok(Next::Done(Some(Landing::Blocked(why))))
            }
            Err(MergeInFailure::Failed(why)) => Err(why),
        }
    }

    /// Merge a protocol-2 change that keeps its commits (rule 11): on GitLab
    /// the project's own method, the change's squash turned off at the
    /// reviewed head and read again, and `squash=false`; GitHub's merge
    /// commit alone.
    async fn merge_kept(
        &mut self,
        attempt: &mut Attempt,
        order: &[MergeMethod],
        repo: &RepoSettings,
    ) -> Result<Next, String> {
        let kind = self.forge.kind();
        if kind == ForgeKind::GitLab {
            if let Err(line) = kept_commit_project(&attempt.pr, repo.squash) {
                return Ok(Next::Done(Some(Landing::Blocked(line))));
            }
            if let Some(end) = self.kept_squash_off(attempt).await? {
                return Ok(Next::Done(Some(end)));
            }
        }
        let methods = match kept_commit_methods(kind, order, &repo.methods) {
            Ok(methods) => methods,
            Err(why) => {
                return Ok(Next::Done(Some(Landing::Blocked(
                    why.trim_start_matches("blocked ").to_owned(),
                ))));
            }
        };
        for method in methods {
            if let Some(next) = self.still(attempt, false).await? {
                return Ok(next);
            }
            let result = self.send(attempt, method, kept_commit_squash(kind)).await?;
            if matches!(result, Ok(MergeResult::MethodNotAllowed)) {
                self.sent_known()?;
                continue;
            }
            return self.merged(attempt, result);
        }
        Ok(Next::Done(Some(Landing::Blocked(NO_METHOD.to_owned()))))
    }

    /// Turn a kept-commits MR's own squash off and read it again (rule 11).
    /// `Some` ends the landing: GitLab would squash it anyway.
    async fn kept_squash_off(&self, attempt: &Attempt) -> Result<Option<Landing>, String> {
        let mut turned_off = false;
        loop {
            let change = self
                .forge
                .read_change(&attempt.pr)
                .await
                .map_err(|error| error.to_string())?;
            match kept_commit_squash_step(&attempt.pr, &change, turned_off) {
                KeptSquash::Merge => return Ok(None),
                KeptSquash::TurnOff => {
                    self.forge
                        .set_squash(&attempt.pr, false)
                        .await
                        .map_err(|error| error.to_string())?;
                    turned_off = true;
                }
                KeptSquash::Refuse(line) => return Ok(Some(Landing::Blocked(line))),
            }
        }
    }

    /// An approval the PR owes (#9204). Under protocol 2 an `issue` or
    /// `reformat` step lifts it when authorized: the authorization read
    /// (before the project's lock on the first pass at a head), `land
    /// --check` on the PR, the authorization read again, and then the target
    /// brought in where it advanced, else the forge's privileged call at once. With no authorization the PR is
    /// `review-required` as before, and the log says why. Anything but an
    /// owed approval, and any other step or protocol, is `review-required`.
    async fn lift(&mut self, attempt: &mut Attempt, review: Review) -> Result<Next, String> {
        if !self.lifts || review.kind != ReviewKind::Approval {
            return Ok(required(attempt, review.why));
        }
        let first = match self.pre.lifts.remove(&attempt.pr) {
            Some((head, read)) if head == attempt.expected => read,
            _ => {
                authorize(
                    self.forge,
                    self.run,
                    &self.step,
                    &attempt.pr,
                    &attempt.expected,
                )
                .await
            }
        };
        match first {
            Authorized::Yes(_) => {}
            Authorized::No(why) | Authorized::Unread(why) => {
                self.log("note", &format!("lift none {}: {why}", attempt.pr))?;
                return Ok(required(attempt, review.why));
            }
            Authorized::NotCarried(record) => {
                self.log(
                    "note",
                    &format!("lift none {}: not carried: {record}", attempt.pr),
                )?;
                return Ok(required(attempt, format!("lift not carried: {record}")));
            }
        }
        let line = check_one(
            self.forge,
            self.pace,
            self.run,
            &self.step,
            (&attempt.pr, &attempt.agreed),
            &attempt.waived,
            attempt.absence.as_ref(),
        )
        .await?;
        let stale = match Checked::parse(&line) {
            Checked::Approval => false,
            Checked::BringUp => true,
            Checked::Again => return Ok(Next::Again),
            Checked::ReviewRequired(why) => return Ok(required(attempt, why)),
            Checked::Pipeline => {
                let project = project_of(&attempt.pr).unwrap_or_default().to_owned();
                if let Some(next) = self.project_ci(attempt, &project).await? {
                    return Ok(next);
                }
                return Ok(Next::Again);
            }
            Checked::Conflict => {
                return Ok(Next::Done(Some(conflict(
                    attempt,
                    "the forge reports a conflict",
                ))));
            }
            Checked::Blocked(why) => return Ok(Next::Done(Some(Landing::Blocked(why)))),
        };
        let again = authorize(
            self.forge,
            self.run,
            &self.step,
            &attempt.pr,
            &attempt.expected,
        )
        .await;
        let authorization = match again {
            Authorized::Yes(authorization) => authorization,
            Authorized::No(why) | Authorized::Unread(why) => {
                self.log("note", &format!("lift withdrawn {}: {why}", attempt.pr))?;
                return Ok(required(attempt, format!("lift withdrawn: {why}")));
            }
            Authorized::NotCarried(record) => {
                return Ok(required(attempt, format!("lift not carried: {record}")));
            }
        };
        if stale {
            self.forge
                .read_change(&attempt.pr)
                .await
                .map_err(|error| error.to_string())?;
            return self.bring_up(attempt).await;
        }
        self.privileged(attempt, &authorization).await
    }

    /// Whether a lift's CI, its PR and the step's dependencies still stand as
    /// they were judged, read now: `Some` ends the pass, `Again` for CI that
    /// is no longer settled, a PR that changed or is now behind its target, and
    /// one that no longer owes just an approval.
    async fn lift_stands(
        forge: &dyn RunForge,
        run: &Run,
        (step, row): (&Step, &Step),
        (pr, head, target, waived, absence): LiftFacts<'_>,
    ) -> Result<Option<Next>, String> {
        let stands: Result<bool, String> = async {
            let project = project_of(pr).unwrap_or_default();
            let read = |error: Failure| error.to_string();
            let repo = forge.settings(project).await.map_err(read)?;
            let absence =
                absence.filter(|evidence| evidence.is_of(head, target.unwrap_or_default()));
            if ci_line(forge, &repo, (pr, head, pr), waived, absence)
                .await?
                .is_some()
            {
                return Ok(false);
            }
            let change = forge.read_change(pr).await.map_err(read)?;
            let approval = matches!(&change.mergeable, Mergeability::ReviewRequired(review)
                if review.kind == ReviewKind::Approval);
            Ok(!change.behind && unchanged(&change, head, target, false) && approval)
        }
        .await;
        match stands {
            Ok(true) => {}
            Ok(false) => return Ok(Some(Next::Again)),
            Err(why) => return Ok(Some(unread_again(pr, &why))),
        }
        if let Some(next) = target_stands(forge, run, step, pr).await? {
            return Ok(Some(next));
        }
        Ok(held_back(run, row, pr))
    }

    /// The forge's privileged call for `attempt` at its head (#9204), the PR,
    /// the step's dependencies and the authorization asked once more just
    /// before it. Only the first method not yet refused is checked and sent;
    /// where the forge refuses it, the next pass checks the next one. Each
    /// report line goes into the step's log; `restored`, `merged in the
    /// window` and `bypassed` are also printed. A lift that left something
    /// behind ends the landing `blocked left-lifted`, whatever else fails.
    async fn privileged(
        &mut self,
        attempt: &mut Attempt,
        authorization: &Authorization,
    ) -> Result<Next, String> {
        let (merge, more) = match self.lift_merge(attempt).await? {
            Ok(merge) => merge,
            Err(end) => return Ok(Next::Done(Some(end))),
        };
        let settings = lift_settings(super::bindings::env)?;
        let (forge, run, row) = (self.forge, self.run, self.row);
        let target = attempt.target.clone();
        let waived = attempt.waived.clone();
        let absence = attempt.absence.clone();
        let facts = (
            attempt.pr.as_str(),
            attempt.expected.as_str(),
            target.as_deref(),
            &waived,
            absence.as_ref(),
        );
        if let Some(next) = Self::lift_stands(forge, run, (&self.step, row), facts).await? {
            return Ok(next);
        }
        self.sending(attempt, SentAs::Merge)?;
        // What the last look under the approvals lock ended the pass with.
        let stopped = Mutex::new(None);
        let halt = self.halt;
        let report = {
            let step = &self.step;
            let (pr, head) = (attempt.pr.as_str(), attempt.expected.as_str());
            let (facts, stopped) = (
                (pr, head, target.as_deref(), &waived, absence.as_ref()),
                &stopped,
            );
            let still = move || -> std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<(), String>> + Send + '_>,
            > {
                Box::pin(async move {
                    if let Some(next) = Self::lift_stands(forge, run, (step, row), facts).await? {
                        let why = match &next {
                            Next::Done(Some(Landing::Blocked(why))) => why.clone(),
                            _ => "the PR or its target changed".to_owned(),
                        };
                        *stopped.lock().unwrap_or_else(PoisonError::into_inner) = Some(next);
                        return Err(why);
                    }
                    still_by(authorize(forge, run, step, pr, head).await, authorization)?;
                    halt.check()?;
                    // From here on the lift may change a setting.
                    halt.shield(true);
                    Ok(())
                })
            };
            let still: &StillAuthorized<'_> = &still;
            forge
                .merge_lifting_approval(LiftRequest {
                    change: pr,
                    own: &step.mr,
                    head,
                    authorization,
                    still_authorized: still,
                    may_send: &|| may_send(run, row, pr, stopped),
                    merge: &merge,
                    settings: &settings,
                })
                .await
        };
        // Before anything that can fail: what the lift left is reported.
        if let Ok(report) = &report
            && let Some(left) =
                left::end_left_lifted(self.forge, &self.step.name, &attempt.pr, report).await
        {
            let end = self.left_behind(Some(attempt), report, left);
            return Ok(Next::Done(Some(end)));
        }
        self.halt.shield(false);
        // A lift that fails sent no merge, or one refused for certain.
        let report = match report {
            Ok(report) => report,
            Err(error) => return self.merged(attempt, Err(error)),
        };
        self.lift_lines(&report.lines)?;
        let merged = match report.result.clone() {
            MergeResult::MethodNotAllowed => {
                self.sent_known()?;
                attempt.refused.push(merge.method);
                if more {
                    Next::Again
                } else {
                    Next::Done(Some(Landing::Blocked(NO_METHOD.to_owned())))
                }
            }
            result => self.merged(attempt, Ok(result))?,
        };
        if !matches!(merged, Next::Done(None)) {
            self.halt.check()?;
        }
        let stopped = stopped.into_inner().unwrap_or_else(PoisonError::into_inner);
        let end = self.after_lift(attempt, &report, stopped, merged)?;
        // A merge call that failed for certain, as for a missing right, owes
        // no approval.
        if let Some(failure) = &report.merge_failure {
            return Ok(Next::Done(Some(merge_call_failed(failure))));
        }
        Ok(end)
    }

    /// The end of a landing whose lift, or whose recovery of one, left
    /// something behind, already reported as `line`. A log or a file that
    /// can't be written, and an issue that couldn't be filed, are `approvals
    /// not recorded` lines beside it.
    fn left_behind(
        &mut self,
        attempt: Option<&mut Attempt>,
        report: &LiftReport,
        (line, unfiled): (String, Option<String>),
    ) -> Landing {
        let mut failed: Vec<String> = unfiled.into_iter().collect();
        failed.extend(self.keep_lines(&report.lines));
        if let Some(attempt) = attempt
            && attempt.sent
        {
            if let MergeResult::Merged { commit, .. } = &report.result {
                attempt.merge_commit = Some(commit.clone());
            }
            failed.extend(self.merged(attempt, Ok(report.result.clone())).err());
        }
        self.not_recorded(&failed);
        Landing::Blocked(line.strip_prefix("blocked ").unwrap_or(&line).to_owned())
    }

    /// Log a report's lines and keep those `land` prints, whatever a log
    /// write answers: why each line that couldn't be logged wasn't.
    fn keep_lines(&mut self, lines: &[String]) -> Vec<String> {
        self.approvals.extend(printed_lift_lines(lines));
        lines
            .iter()
            .filter_map(|line| self.log("note", &lift_log_note(line)).err())
            .collect()
    }

    fn not_recorded(&mut self, failed: &[String]) {
        self.approvals.extend(
            failed
                .iter()
                .map(|why| format!("approvals\tnot recorded {}", one_line(why))),
        );
    }

    /// Restore what earlier lifts left in the project of `pr` (#9774), before
    /// this landing changes or trusts anything there. `Some` ends the
    /// landing: a project not known to be clean is not landed in. A stop
    /// signal that came meanwhile ends it once the restore's lines are logged.
    async fn recover(&mut self, pr: &str) -> Result<Option<Landing>, String> {
        let settings = lift_settings(super::bindings::env)?;
        self.halt.shield(true);
        let recovery = self
            .forge
            .recover_approvals(pr, &settings)
            .await
            .unwrap_or_else(|failure| Recovery::Unknown {
                lines: Vec::new(),
                why: failure.to_string(),
            });
        let lines = match recovery {
            Recovery::Clear(lines) => lines,
            Recovery::Left { change, report } => {
                let left = left::end_left_lifted(self.forge, "unknown", &change, &report).await;
                return Ok(left.map(|left| self.left_behind(None, &report, left)));
            }
            Recovery::Unknown { lines, why } => {
                let failed = self.keep_lines(&lines);
                self.not_recorded(&failed);
                return Ok(Some(Landing::Blocked(format!(
                    "approvals not known to be restored: {why}"
                ))));
            }
        };
        self.halt.shield(false);
        self.lift_lines(&lines)?;
        self.halt.check()?;
        Ok(None)
    }

    /// Log a lift's or a restore's report lines, and keep those `land` prints.
    fn lift_lines(&mut self, lines: &[String]) -> Result<(), String> {
        for line in lines {
            self.log("note", &lift_log_note(line))?;
        }
        self.approvals.extend(printed_lift_lines(lines));
        Ok(())
    }

    /// What a lift's report makes of the pass: `stopped`, what the last look
    /// under the approvals lock ended it with; the next pass for a PR that
    /// changed; the same withdrawal as the second read's (rule 4.4) for an
    /// authorization the binding found gone; else `merged`, by its answer.
    fn after_lift(
        &self,
        attempt: &Attempt,
        report: &LiftReport,
        stopped: Option<Next>,
        merged: Next,
    ) -> Result<Next, String> {
        if let Some(next) = stopped {
            return Ok(next);
        }
        if report.again {
            return Ok(Next::Again);
        }
        let withdrawn = match &report.result {
            MergeResult::ReviewRequired(review) => {
                review.why.strip_prefix("no longer authorized: ")
            }
            _ => None,
        };
        let Some(why) = withdrawn else {
            return Ok(merged);
        };
        self.log("note", &format!("lift withdrawn {}: {why}", attempt.pr))?;
        Ok(required(attempt, format!("lift withdrawn: {why}")))
    }

    /// The landing's own merge choice for a lift: the first method it would
    /// try that no lift of this landing was refused, its squash flag, and
    /// whether another method is left after it. A step that keeps its commits
    /// has its MR's squash turned off first, as its merge does. `Err` ends
    /// the landing.
    async fn lift_merge(
        &self,
        attempt: &Attempt,
    ) -> Result<Result<(LiftMerge, bool), Landing>, String> {
        let project = project_of(&attempt.pr).unwrap_or_default().to_owned();
        let repo = self
            .forge
            .settings(&project)
            .await
            .map_err(|error| error.to_string())?;
        let kind = self.forge.kind();
        let order = if kind == ForgeKind::GitLab {
            repo.methods.clone()
        } else {
            self.settings.merge_method.clone()
        };
        let blocked = |why: String| Landing::Blocked(why.trim_start_matches("blocked ").to_owned());
        let next = |methods: Vec<MergeMethod>, squash| {
            let mut left = methods
                .into_iter()
                .filter(|method| !attempt.refused.contains(method));
            let method = left
                .next()
                .ok_or_else(|| Landing::Blocked(NO_METHOD.to_owned()))?;
            Ok((LiftMerge { method, squash }, left.next().is_some()))
        };
        if !self.step.keeps_commits() {
            return Ok(merge_methods(&order, &repo.methods, false)
                .map_err(blocked)
                .and_then(|methods| next(methods, None)));
        }
        if kind == ForgeKind::GitLab {
            if let Err(line) = kept_commit_project(&attempt.pr, repo.squash) {
                return Ok(Err(Landing::Blocked(line)));
            }
            if let Some(end) = self.kept_squash_off(attempt).await? {
                return Ok(Err(end));
            }
        }
        Ok(kept_commit_methods(kind, &order, &repo.methods)
            .map_err(blocked)
            .and_then(|methods| next(methods, kept_commit_squash(kind))))
    }

    /// Land one PR: up to `TRIES` attempts. A pass that brought the base in
    /// is none of them: `bring_up` bounds those.
    async fn land_one(&mut self, attempt: &mut Attempt) -> Result<Option<Landing>, String> {
        match self.recheck_sent(attempt).await? {
            Some(Next::Done(end)) => return Ok(end),
            Some(Next::Elsewhere) => return self.elsewhere(attempt).await,
            _ => {}
        }
        let mut tries = 0;
        while tries < limits::LANDING_TRIES {
            self.halt.check()?;
            match self.attempt(attempt).await? {
                Next::Again => tries += 1,
                Next::BroughtIn if attempt.stale_start == Some(true) => {
                    attempt.stale_start = Some(false);
                }
                Next::BroughtIn => attempt.advances += 1,
                Next::Elsewhere => return self.elsewhere(attempt).await,
                Next::Done(end) => return Ok(end),
            }
        }
        Ok(Some(Landing::Blocked(format!(
            "tries {}",
            limits::LANDING_TRIES
        ))))
    }

    /// Recover what an earlier landing in `project` left, and land each PR: how that ended,
    /// the PRs' `head` lines, and whether one merged now.
    async fn land_each(
        &mut self,
        project: &str,
    ) -> Result<(Option<Landing>, Vec<String>, bool), String> {
        let step = self.step.clone();
        // Only the project whose lock is held is recovered: a migrated step's
        // merged PRs may be another's.
        let pr = (step.mr.iter())
            .find(|pr| project_of(pr).unwrap_or_default() == project)
            .ok_or_else(|| format!("the step has no PR in {project}"))?;
        let mut done = self.recover(pr).await?;
        let (mut heads, mut merged_any) = (Vec::new(), false);
        for (pr, head) in step.mr.iter().zip(&step.head) {
            if done.is_some() {
                break;
            }
            self.halt.check()?;
            self.look_back(pr).await;
            let (end, line, now) = self.land_pr(pr, head).await?;
            merged_any |= now;
            heads.push(line);
            done = end;
        }
        if done.is_none() {
            done = self.keep_landed().await?;
        }
        if let Some(Landing::Conflict { pr, why }) = &done
            && protocol::logs_conflicts(self.run.protocol()?)
        {
            let note = LandingNote::Conflict {
                pr: pr.clone(),
                why: why.clone(),
            };
            self.log("note", &note.to_string())?;
        }
        Ok((done, heads, merged_any))
    }

    /// Land `pr` at `head`, and note it where it is merged: how that ended, its `head`
    /// line, and whether it merged now.
    async fn land_pr(
        &mut self,
        pr: &str,
        head: &str,
    ) -> Result<(Option<Landing>, String, bool), String> {
        let mut attempt = Attempt {
            pr: pr.to_owned(),
            expected: head.to_owned(),
            agreed: head.to_owned(),
            merge_commit: None,
            sent: false,
            target: self.pre.targets.remove(pr),
            settled: None,
            waived: BTreeSet::new(),
            absence: None,
            stale_start: None,
            advances: 0,
            refused: Vec::new(),
        };
        // A merge still to be checked is checked even when this read fails.
        let before = match self.forge.read_change(pr).await {
            Ok(change) => Some(change.state),
            Err(_) if self.pending(pr)?.is_some() => None,
            Err(error) => return Err(error.to_string()),
        };
        let end = self.land_one(&mut attempt).await?;
        self.ended.insert(pr.to_owned(), attempt.expected.clone());
        let commit = attempt.merge_commit.as_deref();
        if commit.is_some() {
            self.merged.insert(pr.to_owned());
        }
        let line = format!("head {pr} {} {}", attempt.expected, commit.unwrap_or("-"));
        let now = before != Some(ChangeState::Merged) && commit.is_some();
        Ok((end, line, now))
    }

    /// Adopt a head the landing didn't expect: as rule 11 judges it.
    /// `Some` ends the landing.
    async fn unexpected(&self, attempt: &mut Attempt, change: &ChangeRequest) -> Option<Landing> {
        let end = if change.state == ChangeState::Open {
            self.judge_open(attempt, &change.head).await
        } else {
            self.judge(attempt, &change.head).await
        };
        if end.is_some() {
            return end;
        }
        attempt.expected.clone_from(&change.head);
        None
    }

    /// Judge the head of a change that merged at another head than expected
    /// with no merge of this landing's or a known earlier one's: an earlier
    /// landing can have brought the base in, merged and died. The head is
    /// adopted as an unexpected one, or `Some` ends the landing.
    async fn merged_before(
        &self,
        attempt: &mut Attempt,
        change: &ChangeRequest,
    ) -> Option<Landing> {
        if change.state != ChangeState::Merged || attempt.sent || change.head == attempt.expected {
            return None;
        }
        self.judge_merged(attempt, change).await
    }

    /// A reformat's recheck is its only review, and stands only for the merge
    /// base it started from (#9789): its gate is asked again wherever the PR
    /// is read, since a target taken back changes neither its name nor what a
    /// new head seems to change. `Some` ends the landing.
    async fn regate_reformat(&self) -> Option<Landing> {
        if self.step.kind == StepKind::Reformat {
            reviewed_gate(self.forge, self.run, &self.step).await
        } else {
            None
        }
    }

    /// What each pass on an open PR checks first: the table, and
    /// the `reviewed` gate again for a target it hasn't passed, or
    /// for a reformat.
    async fn may_go_on(
        &self,
        attempt: &mut Attempt,
        change: &ChangeRequest,
    ) -> Result<Option<Landing>, String> {
        attempt.stale_start.get_or_insert(change.behind);
        if let Some(why) = held(self.run, self.row)? {
            return Ok(Some(Landing::Blocked(why)));
        }
        if attempt.target.as_ref() != Some(&change.base) {
            let step = if reviewing::by_evidence(self.run, &self.step)? {
                self.at_heads(Some((&attempt.pr, &attempt.expected)))
            } else {
                self.step.clone()
            };
            if let Some(end) = reviewed_gate(self.forge, self.run, &step).await {
                return Ok(Some(end));
            }
            attempt.target = Some(change.base.clone());
        } else if let Some(end) = self.regate_reformat().await {
            return Ok(Some(end));
        }
        Ok(None)
    }

    /// Wait for CI on the expected head, no CI allowed where `project` merges
    /// without checks; `Some` ends the pass.
    async fn project_ci(
        &mut self,
        attempt: &mut Attempt,
        project: &str,
    ) -> Result<Option<Next>, String> {
        let allow_none = self
            .forge
            .settings(project)
            .await
            .map_err(|error| error.to_string())?
            .merge_without_checks;
        self.ci_settled(attempt, allow_none).await
    }

    /// Wait for a head the PR shows late (#10081): it is not judged, and
    /// nothing merges on it. The wait for CI on the expected head ends once
    /// the PR shows that one. `Some` ends the pass.
    async fn await_head(
        &mut self,
        attempt: &mut Attempt,
        project: &str,
        change: &ChangeRequest,
    ) -> Result<Option<Next>, String> {
        let late = shown_late(self.forge, change, &attempt.expected)
            .await
            .map_err(|error| error.to_string())?;
        if !late {
            return Ok(None);
        }
        let next = self.project_ci(attempt, project).await?;
        Ok(Some(next.unwrap_or(Next::Again)))
    }

    async fn attempt(&mut self, attempt: &mut Attempt) -> Result<Next, String> {
        let mut change = match self.read_settled(&attempt.pr, false).await? {
            Ok(change) => change,
            Err(end) => return Ok(Next::Done(Some(end))),
        };
        if change.state != ChangeState::Open {
            self.take_back(&attempt.pr);
        }
        if let Some(end) = self.merged_before(attempt, &change).await {
            return Ok(Next::Done(Some(end)));
        }
        match change.state {
            ChangeState::Merged if attempt.sent && change.head != attempt.expected => {
                return Ok(Next::Elsewhere);
            }
            // No merge is landed until the forge names its revision.
            ChangeState::Merged => {
                attempt.merge_commit = change.merge_commit.filter(|sha| timeline::is_full_sha(sha));
                if attempt.merge_commit.is_none() {
                    return self.unrevised(attempt, false);
                }
                return Ok(Next::Done(None));
            }
            ChangeState::Closed => {
                return Ok(Next::Done(Some(Landing::Blocked(format!(
                    "{} is closed",
                    attempt.pr
                )))));
            }
            ChangeState::Open => {}
        }
        if let Some(end) = self.may_go_on(attempt, &change).await? {
            return Ok(Next::Done(Some(end)));
        }
        let project = project_of(&attempt.pr).unwrap_or_default().to_owned();
        if let Some(next) = self.await_head(attempt, &project, &change).await? {
            return Ok(next);
        }
        if change.head != attempt.expected
            && let Some(end) = self.unexpected(attempt, &change).await
        {
            return Ok(Next::Done(Some(end)));
        }
        if change.draft {
            if change.head != attempt.agreed && change.head != attempt.expected {
                return Ok(Next::Done(Some(conflict(
                    attempt,
                    "a draft at another head",
                ))));
            }
            self.forge
                .mark_ready(&attempt.pr)
                .await
                .map_err(|error| error.to_string())?;
            if self.forge.kind() == ForgeKind::GitLab {
                change = match self.read_settled(&attempt.pr, true).await? {
                    Ok(change) => change,
                    Err(end) => return Ok(Next::Done(Some(end))),
                };
            }
        }
        match change.mergeable {
            Mergeability::ReviewRequired(review) => self.lift(attempt, review).await,
            Mergeability::Conflict => Ok(Next::Done(Some(conflict(
                attempt,
                "the forge reports a conflict",
            )))),
            Mergeability::Behind if !change.queue => self.bring_up(attempt).await,
            Mergeability::Pending => {
                if let Some(next) = self.project_ci(attempt, &project).await? {
                    return Ok(next);
                }
                // CI is green and GitHub still blocks the merge: a ruleset,
                // code owner, or unresolved conversation wants a person.
                let after = settled_mergeability(self.forge, self.pace, &attempt.pr).await?;
                if self.forge.kind() == ForgeKind::GitHub
                    && after.mergeable == Mergeability::Pending
                {
                    return Ok(Next::Done(Some(Landing::ReviewRequired {
                        pr: attempt.pr.clone(),
                        why: "branch protection blocks the merge".to_owned(),
                    })));
                }
                Ok(Next::Again)
            }
            Mergeability::Clean | Mergeability::Behind => {
                // CI this landing saw go green at this head is not waited for
                // again: `still` reads it once more before the merge.
                let green = Some((attempt.expected.clone(), CiVerdict::Green));
                if attempt.settled != green
                    && let Some(next) = self.project_ci(attempt, &project).await?
                {
                    return Ok(next);
                }
                self.try_merge(attempt, change.queue).await
            }
        }
    }
}

/// The landing's end when the forge refused every merge method.
const NO_METHOD: &str = "no merge method was allowed";

fn conflict(attempt: &Attempt, why: &str) -> Landing {
    Landing::Conflict {
        pr: attempt.pr.clone(),
        why: why.to_owned(),
    }
}

/// Land a step (section 6, The landing's course). Returns the output lines.
///
/// # Errors
/// Fails on a forge or file error before any outcome.
#[cfg(test)]
pub async fn land(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    workspace: &dyn Workspace,
    name: &str,
) -> Result<Vec<String>, String> {
    land_given(forge, pace, run, workspace, name, None).await
}

/// The PRs and heads an owner gives a landing, or `None` for the table's.
pub type Given = Option<(Vec<String>, Vec<String>)>;

/// Land a step, under protocol 2 with the PRs and heads its owner gives
/// (`--prs`, `--heads`) when `given`: then the step may be `doing`, `review`
/// or `agreed`, and no table is written. A refused `given` is an error.
///
/// # Errors
/// Fails on refused arguments, or a forge or file error before any outcome.
pub async fn land_given(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    workspace: &dyn Workspace,
    name: &str,
    given: Given,
) -> Result<Vec<String>, String> {
    let table = run.table()?;
    let row = super::named_step(&table, name)?.clone();
    let mut step = row.clone();
    let given_any = given.is_some();
    if let Some((prs, heads)) = given {
        check_given(table.protocol, row.state, &row.mr, &prs, &heads)?;
        round_inputs::hold_own(forge, run, &row, &prs).await?;
        if let Some(why) = reviewing::replaced(&row, &prs, &heads) {
            return Err(why);
        }
        step.mr = prs;
        step.head = heads;
    } else if step.state != StepState::Agreed {
        return Err(format!("{name} is {}, not agreed", step.state));
    }
    // `blocked_by` is checked too: a blocker can move back (a revert)
    // after the scheduler's pass. `held` checks both again before each merge.
    if let Some(why) = scheduler::unmet(&table, &step) {
        return Ok(vec![Landing::Blocked(why).line(name)]);
    }
    // The project of the PRs not yet merged is locked (#9407): a step
    // migrated from version 58 may hold PRs of two projects. Refused here,
    // before anything is locked or logged.
    let project = open_project(forge, &step.mr).await?;
    let waiter = if given_any {
        Waiter::Owner
    } else if step.kind == StepKind::Reformat {
        Waiter::Reformat
    } else {
        Waiter::Driver
    };
    let dir = run.step_dir(name)?;
    let line = started(own_pid(), &lock_line(own_pid(), name, &run.epic()));
    let step_lock = dir.join("landing.lock");
    if !try_lock(&step_lock, &line)? {
        return Ok(vec![
            Landing::Blocked("a landing of this step runs".to_owned()).line(name),
        ]);
    }
    let mut pre = Before::default();
    // A target that can't be read now has the gate asked again later.
    for pr in &step.mr {
        if let Ok(change) = forge.read_change(pr).await {
            pre.targets.insert(pr.clone(), change.base);
        }
    }
    // Only heads the step's review read or agreed to land (#9191), checked
    // before the project's lock is asked for.
    let result = if let Some(blocked) = reviewed_gate(forge, run, &step).await {
        Ok(vec![blocked.line(name)])
    } else {
        // What authorizes a lift is read before the project's lock (#9204): a
        // PR with none starts no lift.
        if may_lift(step.kind) {
            for (pr, head) in step.mr.iter().zip(&step.head) {
                let read = authorize(forge, run, &step, pr, head).await;
                pre.lifts.insert(pr.clone(), (head.clone(), read));
            }
        }
        let request = (line.as_str(), waiter, project);
        land_locked(forge, pace, run, workspace, &row, step, request, pre).await
    };
    unlock(&step_lock, &line);
    result
}

/// The project whose lock a protocol-2 landing of `prs` takes:
/// [`landing_project`]. The PRs' states are read only when they span more
/// than one project.
///
/// # Errors
/// A forge read that fails, or [`landing_project`]'s refusal.
pub(super) async fn open_project(forge: &dyn RunForge, prs: &[String]) -> Result<String, String> {
    if let Ok(project) = landing_project(prs, &vec![false; prs.len()]) {
        return Ok(project);
    }
    let mut merged = Vec::with_capacity(prs.len());
    for pr in prs {
        let change = forge
            .read_change(pr)
            .await
            .map_err(|error| error.to_string())?;
        merged.push(change.state == ChangeState::Merged);
    }
    landing_project(prs, &merged)
}

/// The `reviewed` gate on the step's PRs and heads, with a fetch: `None`
/// when reviewed, else the landing's `blocked` outcome. A gate that cannot
/// read is `blocked its review unread: <why>`.
pub(super) async fn reviewed_gate(forge: &dyn RunForge, run: &Run, step: &Step) -> Option<Landing> {
    match reviewing::gate(forge, run, step, &step.mr, &step.head, true).await {
        Ok(Verdict::Reviewed(_)) => None,
        Ok(Verdict::Blocked { head, why }) => {
            Some(Landing::Blocked(format!("{NO_REVIEW}{head}: {why}")))
        }
        Err(why) => Some(Landing::Blocked(format!("{REVIEW_UNREAD}{why}"))),
    }
}

/// Judge once more what merged, at the heads of `step`, so that the evidence kept
/// names them. `Some` says what isn't proven. A step of another protocol has no
/// such evidence, nor has a merge at a head that the operator settled.
///
/// # Errors
/// A protocol that can't be read.
pub(super) async fn proven_landed(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
) -> Result<Option<String>, String> {
    let mut heads = step.mr.iter().zip(&step.head);
    if !reviewing::by_evidence(run, step)?
        || heads.any(|(pr, head)| elsewhere::settled(&step.note, pr, head))
    {
        return Ok(None);
    }
    Ok(match reviewed_gate(forge, run, step).await {
        Some(Landing::Blocked(why)) => Some(why),
        _ => evidence_gate::left_lost(forge, run, step, When::Merged)
            .await
            .unwrap_or_else(Some),
    }
    .map(|why| format!("it merged, and what landed isn't proven: {why}")))
}

#[allow(clippy::too_many_arguments)] // the landing's context and its request
async fn land_locked(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    workspace: &dyn Workspace,
    row: &Step,
    step: Step,
    (line, waiter, project): (&str, Waiter, String),
    pre: Before,
) -> Result<Vec<String>, String> {
    let settings = Run::settings()?;
    let repo = forge
        .settings(&project)
        .await
        .map_err(|error| error.to_string())?;
    let host = repo
        .clone_url
        .split("://")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .unwrap_or("forge");
    let locks = lock_dir(&settings)?;
    let lock = locks.join(lock_name(host, &project));
    let tickets = locks.join(tickets_name(host, &project));
    let epic = run.epic();
    let name = step.name.clone();
    let request = Request {
        step: &name,
        epic: &epic,
        run_dir: &run.dir,
        project: &project,
        lock: &lock,
        tickets: &tickets,
        line,
        pid: own_pid(),
        waiter,
    };
    // Both from before the lock: no signal comes between two looks.
    let mut stops = Stops::catch();
    let halt = Halt::new(Stops::catch());
    if !acquire(pace, run, &request, &mut stops).await? {
        let why = format!("landing queue timeout {project}");
        return Ok(vec![Landing::Blocked(why).line(&name)]);
    }
    let held = (row, step, project.as_str(), (&mut stops, &halt));
    let result = land_held(forge, pace, run, workspace, held, settings, pre).await;
    unlock(&lock, line);
    result
}

#[allow(clippy::too_many_arguments)] // the landing's context and its request
async fn land_held(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    workspace: &dyn Workspace,
    (row, step, project, (stops, halt)): (&Step, Step, &str, (&mut Stops, &Halt)),
    settings: Settings,
    pre: Before,
) -> Result<Vec<String>, String> {
    let name = step.name.clone();
    // Protocol 2 checks what the step waits for again under the lock: a
    // blocker can be added, or taken back, while the landing waited. Under a hold it still
    // settles what was sent before, and no pass on an open PR goes on.
    let early = held(run, row).map(|why| why.filter(|why| !holding::is_held(why)));
    let mut lander = Lander {
        forge,
        pace,
        run,
        workspace,
        lifts: may_lift(step.kind),
        step,
        row,
        settings,
        red: Vec::new(),
        pre,
        approvals: Vec::new(),
        late: Vec::new(),
        seen: None,
        ended: BTreeMap::new(),
        merged: BTreeSet::new(),
        halt,
    };
    // A stop signal after the take ends the landing, and the lock is let go, but not before
    // a lift under way has restored its settings. Every error ends in one place.
    let ended = if let Some(why) = early.transpose() {
        why.map(|why| (Some(Landing::Blocked(why)), Vec::new(), false))
    } else {
        let mut landing = std::pin::pin!(lander.land_each(project));
        tokio::select! {
            // A signal that is there counts before what the landing would do next.
            biased;
            signal = stops.next() => {
                if halt.shielded.load(Ordering::SeqCst) {
                    landing.await
                } else {
                    Err(format!("stopped by {signal}"))
                }
            }
            result = &mut landing => result,
        }
    };
    let (outcome, heads, merged_any) = match ended {
        Ok(ended) => ended,
        Err(why) => return Err(lander.broke_off(why).await),
    };
    if outcome.is_some() {
        lander.let_go().await;
    }
    let last = outcome.unwrap_or(if merged_any {
        Landing::Merged
    } else {
        Landing::AlreadyMerged
    });
    // Told here too: an attempt that can't be saved has no result.
    let late = lander.take_late();
    for (pr, what) in &late {
        let _ = deciding_alone::tell_of(run, pr, Some(what));
    }
    let mut lines = lander.red;
    lines.extend(lander.approvals);
    lines.extend(late.into_iter().map(|(pr, what)| pr + &what));
    lines.extend(heads);
    lines.push(last.line(&name));
    Ok(lines)
}

pub fn land_verb(args: &LandArgs) -> Verb {
    let run = Run::open(&args.run)?;
    if args.check {
        run.protocol()?;
        return with_forge(&run.epic(), async |forge, pace| {
            let lines = super::land_check::land_check(
                forge,
                pace,
                &run,
                &args.step,
                &args.prs,
                &args.heads,
            )
            .await?;
            Ok(Outcome::ok(lines))
        });
    }
    let given = (!args.prs.is_empty() || !args.heads.is_empty())
        .then(|| (args.prs.clone(), args.heads.clone()));
    with_forge(&run.epic(), async |forge, pace| {
        let lines =
            super::attempts::land(forge, pace, &run, &GitWorkspace, &args.step, given).await?;
        Ok(Outcome::ok(lines))
    })
}

/// Put `pr` on the waiting list as an approval row holding `name`. A
/// listed row gains the step, so a step owed the approval again is held once
/// more.
fn hold_for_approval(
    run: &Run,
    lock: &StateLock,
    name: &str,
    pr: &str,
    why: &str,
) -> Result<(), String> {
    let kind = larch_core::implement_epic::table::WaitingKind::Approval;
    let holds = [name.to_owned()];
    super::waitlist::add_row_locked(run, lock, kind, pr, &holds, why).map(drop)
}

/// The `head` lines of a landing's output whose head differs from the
/// step's agreed head for that PR but makes the same change
/// as the landing judged it (`stack_change`): each as `(pr, head)`.
async fn same_change_heads(
    forge: &dyn RunForge,
    step: &Step,
    output: &str,
) -> Result<Vec<(String, String)>, String> {
    // A merge at another head was judged by the landing or the operator: its
    // agreed head stays.
    let elsewhere = match Landing::parse(last_line(output)) {
        Some(Landing::Blocked(why)) => Elsewhere::blocked(&why, output),
        _ => None,
    };
    let mut heads = Vec::new();
    for line in output.lines().filter_map(|line| line.strip_prefix("head ")) {
        let words: Vec<&str> = line.split(' ').collect();
        let (Some(pr), Some(head)) = (words.first(), words.get(1)) else {
            continue;
        };
        if elsewhere.as_ref().is_some_and(|merge| merge.pr == *pr)
            || elsewhere::settled(&step.note, pr, head)
        {
            continue;
        }
        let index = step.mr.iter().position(|item| item == pr);
        let agreed = index.and_then(|index| step.head.get(index));
        if let (Some(agreed), Some(_)) = (agreed, project_of(pr)) {
            // Equal heads need no comparison, whose base may be gone.
            if agreed.eq_ignore_ascii_case(head) {
                continue;
            }
            if stack_change(forge, &step_prs(&step.mr, &step.head), pr, agreed, head)
                .await
                .map_err(|error| format!("{pr} {head} can't be compared: {error}"))?
                != StackResult::Differs
            {
                heads.push(((*pr).to_owned(), (*head).to_owned()));
            }
        }
    }
    Ok(heads)
}

/// What recording a landing's output does besides the step's row (#9787),
/// all of it read from the forge before the first effect. A repair round's
/// findings are at the heads the landing tested.
///
/// # Errors
/// Fails on a forge error.
pub async fn landing_effects(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    output: &str,
    attempt: &str,
) -> Result<LandingEffects, String> {
    run.protocol()?;
    let heads = same_change_heads(forge, step, output).await?;
    let mut tested = step.clone();
    write_heads(&mut tested, &heads)?;
    let landing = Landing::parse(last_line(output)).ok_or("the output ends in no landing line")?;
    let findings = match &landing {
        Landing::Conflict { .. } | Landing::Red { .. } => {
            Some(landing_findings_v2(forge, &tested.head, &landing, output).await?)
        }
        _ => None,
    };
    let asked = unstarted(output)
        .is_some_and(|digest| lift::note_parts(&step.note).any(|part| part == asked_note(&digest)));
    Ok(LandingEffects {
        attempt: attempt.to_owned(),
        heads,
        findings,
        asked,
        ..LandingEffects::default()
    })
}

/// The digest of the evidence a landing blocked by `CI never started <PR>`
/// printed (#9771). Its names are the PR's own, and the note that keeps it
/// holds instructions.
pub(super) fn unstarted(output: &str) -> Option<String> {
    let missing = matches!(
        Landing::parse(last_line(output)),
        Some(Landing::Blocked(why)) if why.starts_with(CI_UNSTARTED)
    );
    unstarted_line(output)
        .filter(|_| missing)
        .map(|shown| hex_lower(&Sha256::digest(shown)))
}

/// What the line of a landing begins with that says what CI waited for in vain.
const UNSTARTED: &str = "unstarted ";

/// The line that names the PR, its head, its target and the evidence.
fn unstarted_line(output: &str) -> Option<&str> {
    output.lines().find(|line| line.starts_with(UNSTARTED))
}

/// What the operator is asked about CI that never started for `why`, once an
/// owner was.
pub(super) fn unchanged_since_asked(why: &str) -> String {
    format!("{why}: nothing changed since an owner was asked to correct it")
}

/// Whether `why` is [`unchanged_since_asked`]'s.
pub(super) fn is_unchanged(why: &str) -> bool {
    why.ends_with(": nothing changed since an owner was asked to correct it")
}

fn asked_note(digest: &str) -> String {
    format!("{OWNER_ASKED}{digest}")
}

/// A lift that bypassed the review rules says so in the step's note (#9199),
/// and one that was restored too (#9200).
pub(super) fn note_lifts(step: &mut Step, output: &str) {
    for added in output
        .lines()
        .filter_map(|line| lift::bypassed_note(line).or_else(|| left::restored_note(line)))
    {
        step.note = lift::with_note(&step.note, &added);
    }
}

/// Keep in the step's note what the landing says of its lifts and of a merge
/// at another head, which it gives while that is not settled (#9788).
fn note_landing(step: &mut Step, landing: &Landing, output: &str) -> Option<Elsewhere> {
    note_lifts(step, output);
    match landing {
        Landing::Blocked(why) => {
            let merge = Elsewhere::blocked(why, output)?;
            step.note = merge.noted(&step.note);
            Some(merge)
        }
        Landing::Merged | Landing::AlreadyMerged => {
            step.note = elsewhere::landed(&step.note);
            for (project, commit) in landed_commits(output) {
                step.note = owed_check::owe(&step.note, project, commit);
            }
            None
        }
        _ => None,
    }
}

/// Where the landing moves the step, its reds and note changed to match.
fn landing_op(
    step: &mut Step,
    landing: &Landing,
    effects: &LandingEffects,
    unstarted: Option<&str>,
    protocol: u8,
) -> Option<Op> {
    match &landing {
        Landing::Merged | Landing::AlreadyMerged => Some(Op::Merged),
        Landing::ReviewRequired { .. } => None,
        Landing::Conflict { .. } | Landing::Red { .. } => {
            if matches!(landing, Landing::Red { .. }) && !effects.counted {
                step.red_after += 1;
            }
            if step.kind == StepKind::Reformat {
                step.kind = StepKind::Issue;
                let why = "conflict or red at landing";
                step.note = larch_core::implement_epic::reformat::failed_note(&step.note, why);
            }
            Some(Op::Review)
        }
        Landing::Blocked(why)
            if step.kind == StepKind::Issue
                && why.starts_with(NO_REVIEW)
                && protocol::lands_by_evidence(protocol) =>
        {
            Some(Op::Review)
        }
        // A review owner once for each head, target and evidence, whose
        // digest the note keeps, then the operator (#9771).
        Landing::Blocked(_) => unstarted.filter(|_| !effects.asked).map(|digest| {
            step.note = lift::with_note(&step.note, &asked_note(digest));
            Op::Review
        }),
    }
}

/// Record a landing's output (section 6, The landing's course): the heads it
/// tested, then what its last line asks for.
///
/// The step changes under one hold of the run's state lock, once it is still as checked and
/// `accept` kept that the result was taken. `recording.json` has the whole
/// intended change before the first effect, and holds the step until the receipt in
/// `landings.tsv`; a run again with those `effects` makes the ones left (#9787).
///
/// # Errors
/// Refuses a landing output without a last line, and a step that changed since it was checked.
pub async fn record_landing_checked(
    forge: &dyn RunForge,
    run: &Run,
    checked: CheckedResult<'_>,
    mut effects: LandingEffects,
) -> Result<Vec<String>, String> {
    let last = last_line(checked.output);
    let landing = Landing::parse(last).ok_or_else(|| format!("`{last}` is no landing line"))?;
    let (name, output) = (checked.step.name.as_str(), checked.output);
    let protocol = run.protocol()?;
    // The approval row is written after the heads.
    if matches!(landing, Landing::ReviewRequired { .. })
        || matches!(&landing, Landing::Blocked(why) if Elsewhere::blocked(why, "").is_some())
    {
        question_reads(run)?;
    }
    let (lock, mut table) = checked.take(run)?;
    let mut lists = run.lists()?;
    let step = table.get_mut(name)?;
    let start = step.clone();
    write_heads(step, &effects.heads)?;
    let elsewhere = note_landing(step, &landing, output);
    let unstarted = unstarted(output);
    let op = landing_op(step, &landing, &effects, unstarted.as_deref(), protocol);
    let effect = match &op {
        Some(op) => apply(&mut table, &mut lists, name, op)?,
        None => Effect::default(),
    };
    let end = table.get(name).ok_or("no such step")?.clone();
    let state = end.state;
    let tested = end.head.first().cloned();
    let verdict = last.split(' ').next().unwrap_or_default();
    let rows = vec![start, end];
    unfinished::begin_landing(run, output, verdict, rows.clone(), &effects)?;
    if let Landing::ReviewRequired { pr, why } = &landing {
        hold_for_approval(run, &lock, name, pr, why)?;
    }
    run.save_recorded(&table, name)?;
    if op.is_some() {
        run.save_lists(&lists)?;
    }
    if let Some(text) = effects.findings.clone() {
        let mut own = vec![digest(text.as_bytes())];
        own.extend(effects.stale.clone());
        let round = super::round_files::reserve_kept(run, name, effects.round, &own, |round| {
            effects.round = Some(round);
            unfinished::begin_landing(run, output, verdict, rows, &effects)
        })?;
        write_round_findings(run, name, round, &text)?;
        effects.round = Some(round);
        if protocol::keeps_owner(protocol) {
            let dir = run.step_dir(name)?;
            evidence_gate::keep_red(&dir, round, output, &text)?;
            if let Landing::Conflict { pr, .. } = &landing {
                evidence_gate::keep_conflict(forge, &dir, round, pr).await?;
            }
            owe_repair(run, name, round, &landing, tested)?;
        }
    }
    if let Landing::Blocked(why) = &landing
        && let Some((head, why)) =
            (why.strip_prefix(NO_REVIEW)).and_then(|rest| rest.split_once(": "))
        && op.is_some()
    {
        let own = table.get(name).ok_or("no such step")?;
        reviewing::owe_block(run, own, head, why)?;
    }
    if let Some(digest) = unstarted.as_deref().filter(|_| op.is_some())
        && protocol::keeps_owner(protocol)
    {
        owe_unstarted(run, name, output, digest)?;
    }
    let question = match &landing {
        Landing::Blocked(why) if unstarted.is_some() && effects.asked => {
            Some(unchanged_since_asked(why))
        }
        // Asked in the same words again, a listed question stays one.
        _ => elsewhere
            .filter(|merge| merge.standing == Standing::Differs)
            .map(|merge| merge.question()),
    }
    .map(|text| unfinished::ask_in_recording(run, &lock, name, &text))
    .transpose()?;
    unfinished::end_landing(&run.step_dir(name)?, &effects.attempt, output, verdict)?;
    let mut lines = Vec::new();
    // The MRs that merged while a project's approval rules were down go
    // into the session's report (#9200).
    lines.extend(output.lines().filter_map(left::window_line));
    let late = output.lines().filter(|line| is_too_late(line));
    lines.extend(late.map(str::to_owned));
    if let Landing::Blocked(why) = &landing {
        lines.push(format!("blocked {name} {why}"));
        lines.extend(question.map(|question| format!("question {name} {question}")));
    }
    drop(lock);
    if op.is_some() {
        lines.push(format!("step {name} {state}"));
        lines.extend(step_status(forge, effect).await);
    }
    lines.extend(asked_lines(
        name,
        &landing,
        output,
        effects.round,
        op.is_some(),
    ));
    Ok(lines)
}

/// What a landing just recorded asks of the session, `moved` when the step
/// went to another state.
fn asked_lines(
    name: &str,
    landing: &Landing,
    output: &str,
    round: Option<u32>,
    moved: bool,
) -> Vec<String> {
    let mut lines = Vec::new();
    match landing {
        Landing::Merged | Landing::AlreadyMerged => lines.extend(landed_lines(output)),
        Landing::ReviewRequired { pr, why } => lines.extend(approval_line(pr, why)),
        Landing::Conflict { .. } | Landing::Red { .. } => {
            let conflict = matches!(landing, Landing::Conflict { .. });
            let why = if conflict { "conflict" } else { "red" };
            let round = round.unwrap_or_default();
            lines.push(format!("findings {name} findings-{round}.md"));
            lines.push(format!("owner {name} why={why}"));
        }
        Landing::Blocked(_) if moved => lines.push(format!("owner {name} why=other")),
        Landing::Blocked(_) => {}
    }
    lines
}

/// The project and commit of each PR a landing merged.
pub(super) fn landed_commits(output: &str) -> impl Iterator<Item = (&str, &str)> {
    let heads = output.lines().filter_map(|line| line.strip_prefix("head "));
    heads.filter_map(|line| match line.split(' ').collect::<Vec<_>>()[..] {
        [pr, _, commit] if commit != "-" => Some((project_of(pr).unwrap_or(pr), commit)),
        _ => None,
    })
}

/// The `landed <project> <commit>` line of each PR a landing merged.
pub(super) fn landed_lines(output: &str) -> Vec<String> {
    landed_commits(output)
        .map(|(project, commit)| format!("landed {project} {commit}"))
        .collect()
}

/// [`record_landing_checked`] on the step as it is.
#[cfg(test)]
pub async fn record_landing(
    forge: &dyn RunForge,
    run: &Run,
    name: &str,
    output: &str,
) -> Result<Vec<String>, String> {
    let table = run.table()?;
    let step = table.get(name).ok_or("no such step")?;
    let checked = CheckedResult {
        step,
        output,
        accept: &|| Ok(()),
    };
    let effects = landing_effects(forge, run, step, output, "test").await?;
    record_landing_checked(forge, run, checked, effects).await
}

/// Protocol 2's findings for a conflict or red after agreement (#9195): the
/// round's record lines, then the conflict (rule 4) or one item for each
/// failed job (rule 8). `merge-target` writes the conflict's `target:` and
/// `paths:` lines once it has merged.
///
/// # Errors
/// Fails on a forge error reading a conflicted change.
pub async fn landing_findings_v2(
    forge: &dyn RunForge,
    heads: &[String],
    landing: &Landing,
    output: &str,
) -> Result<String, String> {
    use larch_core::implement_epic::conflict_round::{Record, conflict_findings, red_findings};
    if let Landing::Conflict { pr, why } = landing {
        let change = forge
            .read_change(pr)
            .await
            .map_err(|error| error.to_string())?;
        let record = Record {
            heads: heads.to_vec(),
            ..Record::default()
        };
        return Ok(conflict_findings(
            &record,
            &change.base,
            &change.branch,
            why,
        ));
    }
    // A red with no `failed` line (the queue's red, the CI limit's timeout)
    // is one finding in the failed job's form, so `checks after` takes it
    // and the landing gate lets the owner dispute it.
    Ok(red_findings(heads, output).unwrap_or_else(|| {
        let red = output
            .lines()
            .rev()
            .find(|line| line.starts_with("red "))
            .unwrap_or_else(|| last_line(output));
        format!(
            "{}## 1. blocking: the job pipeline failed\n{red}\n",
            Record {
                heads: heads.to_vec(),
                ..Record::default()
            }
            .render(),
        )
    }))
}

/// The step's owner owes the repair of `round`, of the landing tested at `head`.
fn owe_repair(
    run: &Run,
    name: &str,
    round: u32,
    landing: &Landing,
    head: Option<String>,
) -> Result<(), String> {
    let conflict = matches!(landing, Landing::Conflict { .. });
    let dir = run.step_dir(name)?;
    let findings = dir.join(format!("findings-{round}.md"));
    let cause = if conflict {
        Cause::Conflict
    } else {
        Cause::Red
    };
    let due = Due {
        head,
        ..Due::new(cause, vec![findings.display().to_string()])
    };
    one_owner::owe(&dir, &due)
}

/// As a landing does, when another wait for the CI of `pr` ended in `stop`, if that is that
/// it never started.
///
/// # Errors
/// Names a file that can't be written.
pub(super) fn owe_stopped(run: &Run, name: &str, pr: &str, stop: &CiStop) -> Result<(), String> {
    let output = format!("{UNSTARTED}{pr} {}\nblocked {}", stop.shown, stop.why);
    unstarted(&output).map_or(Ok(()), |digest| owe_unstarted(run, name, &output, &digest))
}

/// The step's owner owes what brings the CI that the landing of `output` waited for in
/// vain. Its evidence, of `digest`, is the PR's own text, so a file has it.
fn owe_unstarted(run: &Run, name: &str, output: &str, digest: &str) -> Result<(), String> {
    let shown = unstarted_line(output).unwrap_or_default();
    let ended = last_line(output);
    let dir = run.step_dir(name)?;
    let own = format!("{}{}", evidence_gate::CI_NEVER_CAME, &digest[..12]);
    let file = dir.join(format!("{own}.md"));
    let text = format!(
        "# Why {name} can't land\n\nChecks that should run at the head never came. Correct the cause where the PR can: a commit pushed again, or the workflow's own file. The step's review asks for the job `{CI_UNSTARTED}`: answer it with the commit that corrects it, or leave it there and say why. Where nothing in the PR corrects it, hand back `escalate: stuck {CI_UNSTARTED} <PR>: <cause>`. At the same head the next landing ends the same way.\n\n```text\n{ended}\n{shown}\n```\n"
    );
    super::write_atomic(&file, &text)?;
    let mut words = shown.split(' ').skip(1);
    let (pr, head) = (words.next(), words.next());
    let head = head.filter(|head| timeline::is_full_sha(head));
    if let (Some(pr), Some(head)) = (pr, head) {
        evidence_gate::keep_unstarted(&dir, &own, pr, head)?;
    }
    let due = Due {
        head: head.map(str::to_owned),
        ..Due::new(Cause::Repair, vec![file.display().to_string()])
    };
    one_owner::owe(&dir, &due)
}

/// Write a landing's findings as those of `round`, and mark it as the round a
/// fixer starts at.
fn write_round_findings(run: &Run, name: &str, round: u32, text: &str) -> Result<(), String> {
    let dir = run.step_dir(name)?;
    super::write_atomic(&dir.join(format!("findings-{round}.md")), text)?;
    super::write_atomic(&dir.join("fix-round"), &format!("{round}\n"))
}

pub fn land_record(args: &LandRecordArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let output = read_file(&args.file)?;
    with_forge(&run.epic(), async |forge, pace| {
        super::attempts::record_landing(forge, pace, &run, &args.step, &output)
            .await
            .map(Outcome::ok)
    })
}

/// The status of a commit without CI on a branch that runs none.
const NO_PUSH_CI: &str = "no-push-ci";

/// Whether a wait of `project`'s default branch with no pipeline goes on.
/// Only GitHub's required checks keep it going: on GitLab the setting is the
/// merge request's pipeline, and the default branch may run none.
async fn awaits_checks(
    forge: &dyn RunForge,
    pace: &Pace,
    limit_at: i64,
    notes: &mut Vec<String>,
    project: &str,
) -> Result<bool, Failure> {
    if forge.kind() != ForgeKind::GitHub {
        return Ok(false);
    }
    patiently(pace, limit_at, "required checks", notes, || {
        forge.requires_checks(project)
    })
    .await
}

/// How old a commit is once its CI must have begun, how far back the last ones
/// are looked for, in how many pages of commits, and how many are looked at.
const CI_BEGUN_SECONDS: i64 = 3_600;
const LAST_COMMITS_SECONDS: i64 = 90 * 24 * 3_600;
const LAST_COMMITS_PAGES: usize = 10;
const LAST_COMMITS: usize = 10;
/// How long ago a workflow may last have run for a push where none does now.
const LAST_PUSH_SECONDS: i64 = 30 * 24 * 3_600;

/// Whether the commits that `commit` came after show that nothing runs on the
/// default branch, as where the required checks run on pull requests alone. A
/// branch too young to tell shows nothing, and one with a workflow for some
/// pushes shows that this one's may be late.
async fn runs_no_ci(
    forge: &dyn RunForge,
    (project, commit): (&str, &str),
    branch: &str,
    now: i64,
) -> Result<bool, Failure> {
    let since = now - LAST_COMMITS_SECONDS;
    let read = forge.first_parent_commits(project, commit, since, now, LAST_COMMITS_PAGES);
    let commits = read.await?;
    let before = commits.iter().rev().filter(|own| own.sha != commit);
    let mut quiet = 0;
    for own in before.take(LAST_COMMITS) {
        let read = forge.default_ci(project, &own.sha, branch, None).await?;
        if read.as_ref().is_some_and(shows_ci) {
            return Ok(false);
        }
        quiet += usize::from(own.time <= now - CI_BEGUN_SECONDS);
        if quiet == 3 {
            break;
        }
    }
    let since = now - LAST_PUSH_SECONDS;
    Ok(quiet > 1 && !forge.ran_on_push(project, branch, since).await?)
}

/// Why a `post-merge` wait stopped without a result.
pub(super) enum PostMergeStop {
    /// The forge did not show what was asked, past its patient tries.
    Unread(Failure),
    /// What is known of the wait can't be kept.
    Unkept(String),
}

impl From<Failure> for PostMergeStop {
    fn from(failure: Failure) -> Self {
        Self::Unread(failure)
    }
}

/// [`post_merge_wait`] of a commit nothing is known of yet, as its command
/// prints it.
#[cfg(test)]
pub async fn post_merge_v2(
    forge: &dyn RunForge,
    pace: &Pace,
    project: &str,
    commit: &str,
    emit: &mut (dyn FnMut(&str) + Send),
) -> Result<Outcome, String> {
    let at = (project, commit);
    let mut progress = Progress::default();
    let waited = post_merge_wait(forge, pace, at, &mut progress, &|_| Ok(()), emit).await?;
    Ok(waited.map_or_else(
        || Outcome::with_code(Vec::new(), 3),
        |settled| Outcome::ok(settled.lines),
    ))
}

/// Between two looks at what the forge refuses to show: a lost right, or an
/// item it does not show yet.
const REFUSED_POLL_SECONDS: u64 = 300;
/// The calls past the limit that may fail to read before the result is unknown.
const LATE_LOOKS: u32 = 3;

/// Protocol 2's wait for the default branch's own CI on a merge commit
/// (section 6, Post-merge, issue #9196). Every read is patient. A failed job is retried
/// only when the default-branch rule lets every failed job be, at most
/// [`limits::CI_INFRA_RETRIES`] times per label, the forge's listed retries
/// counted. Each `retried` line goes to `emit` at once. A retry the forge
/// holds back because the run is still going is said on stderr and asked
/// again at the next poll, no retry spent; any other refusal is said on
/// stderr and the red stands. At the limit the wait says
/// why on stderr and gives `None`.
///
/// `progress` is what earlier waits for the commit left, and `keep` saves it as
/// this one goes on (#9792). The limit is the first wait's. A wait that begins
/// past it looks once and retries nothing: what is not settled then stays
/// unknown, as does what the forge still refuses to show. Before the limit a
/// refusal is asked again. A read that fails otherwise leaves the check owed;
/// of the calls past the limit, the [`LATE_LOOKS`]th ends it as unknown. Answers that
/// contradict each other past the patient tries end it as unknown at once (#10716).
///
/// # Errors
/// A read that fails past its patient tries before the limit, and a failed
/// `keep`.
pub(super) async fn post_merge_wait(
    forge: &dyn RunForge,
    pace: &Pace,
    at: (&str, &str),
    progress: &mut Progress,
    keep: Keep<'_>,
    emit: &mut (dyn FnMut(&str) + Send),
) -> Result<Option<Settled>, String> {
    let start = *progress.since.get_or_insert_with(|| pace.now());
    keep(progress)?;
    let limit = i64::try_from(limits::POST_MERGE_SECONDS).unwrap_or(i64::MAX);
    loop {
        let now = pace.now();
        let late = now - start >= limit;
        let limit_at = if late {
            // Only the tries of a read that fails.
            let tries = u64::from(limits::CI_READ_TRIES) * limits::CI_POLL_SECONDS;
            now + i64::try_from(tries).unwrap_or(0)
        } else {
            start + limit
        };
        let last = late && progress.missed + 1 >= LATE_LOOKS;
        let times = (start, limit_at, late);
        let failure = match post_merge_look(forge, pace, at, times, progress, keep, emit).await {
            Ok(settled) => return Ok(settled),
            Err(PostMergeStop::Unkept(why)) => return Err(why),
            Err(PostMergeStop::Unread(failure)) => failure,
        };
        // Patient tries have shown that waiting settles nothing.
        if failure.kind == FailureKind::Contradicted {
            return Ok(Some(Settled::unknown(&failure.to_string())));
        }
        if last || (late && lasts(failure.kind)) {
            eprintln!("post-merge on {}: {failure}", at.1);
            return Ok(Some(Settled::unknown("the forge does not show it")));
        }
        if late {
            eprintln!("post-merge on {}: {failure}: ask again", at.1);
            progress.missed += 1;
            keep(progress)?;
            return Ok(None);
        }
        if !lasts(failure.kind) {
            return Err(failure.to_string());
        }
        eprintln!("post-merge on {}: {failure}: looks again", at.1);
        let left = u64::try_from(limit_at - pace.now()).unwrap_or(0);
        pace.sleep(REFUSED_POLL_SECONDS.min(left)).await;
    }
}

/// Whether a read refused past its patient tries stays refused.
const fn lasts(kind: FailureKind) -> bool {
    is_settled(kind) || matches!(kind, FailureKind::Denied)
}

/// [`post_merge_wait`] between its `start` and `limit_at`, or, when it is
/// `late`, one look.
async fn post_merge_look(
    forge: &dyn RunForge,
    pace: &Pace,
    (project, commit): (&str, &str),
    (start, limit_at, late): (i64, i64, bool),
    progress: &mut Progress,
    keep: Keep<'_>,
    emit: &mut (dyn FnMut(&str) + Send),
) -> Result<Option<Settled>, PostMergeStop> {
    let mut notes = Vec::new();
    let settings = patiently(pace, limit_at, "settings", &mut notes, || {
        forge.settings(project)
    })
    .await?;
    let branch = settings.default_branch.clone();
    let mut requires_checks = awaits_checks(forge, pace, limit_at, &mut notes, project).await?;
    let mut patience = super::gating::Patience::default();
    let mut looked_back = false;
    let (verdict, read, retries) = loop {
        // After a retry the wait follows the retried pipeline by its id (rule 2).
        let followed = progress.followed.clone();
        let mut read = patiently(pace, limit_at, "default-branch CI", &mut notes, || {
            forge.default_ci(project, commit, &branch, followed.as_deref())
        })
        .await?
        .unwrap_or_default();
        let there = shows_ci(&read);
        if there && !progress.seen {
            progress.seen = true;
            keep(progress).map_err(PostMergeStop::Unkept)?;
        }
        let mut say = |note: String| eprintln!("{note}");
        read.checks = patience.judged(pace.now(), &read.checks, &mut say);
        let retries = most_retries(&read.retries, &progress.own);
        // After a retry, by this check or as the forge lists it, a failed state may be
        // the one before it.
        let was_retried = !progress.own.is_empty() || retries.values().any(|count| *count > 0);
        let may_lag = read.status == "failed" && was_retried;
        if let Some(own) = read.own.take().filter(|_| !may_lag) {
            ci::reconcile(&mut read.checks, own);
        }
        let elapsed = u64::try_from(pace.now() - start).unwrap_or(0);
        let is_probed = elapsed >= limits::CI_NONE_PROBE_SECONDS;
        if requires_checks && !progress.seen && is_probed && !looked_back {
            let read_back = runs_no_ci(forge, (project, commit), &branch, pace.now()).await;
            // What fails for a while is asked again at the next poll.
            looked_back = !matches!(&read_back, Err(failure) if !lasts(failure.kind));
            if read_back == Ok(true) {
                eprintln!(
                    "post-merge on {commit}: nothing runs on {branch} of {project}, whose required checks run on pull requests alone"
                );
                requires_checks = false;
                NO_PUSH_CI.clone_into(&mut read.status);
            }
        }
        let look = judged_look(progress, &read, &retries, may_lag, elapsed, requires_checks);
        let unsettled = match look {
            ci::Look::Final(verdict) => break (verdict, read, retries),
            // The retries' time is over: the red stands.
            ci::Look::Retry(_) if late => break (CiVerdict::Red, read, retries),
            ci::Look::Superseded => {
                let url = read.superseded.first().map_or("", |check| &check.url);
                let settled = Settled::clear(vec![ci::superseded_line(url)]);
                let at = (project, commit);
                return with_tags(forge, pace, (limit_at, late), &mut notes, at, settled).await;
            }
            ci::Look::Wait(why) => why,
            ci::Look::Retry(jobs) => {
                let mine = (
                    &mut progress.own,
                    &mut progress.jobs,
                    &mut progress.followed,
                );
                let at = (project, commit, &read);
                let left = post_merge_retry(forge, at, jobs, mine, emit).await;
                keep(progress).map_err(PostMergeStop::Unkept)?;
                match left {
                    Some(unsettled) => unsettled,
                    None => break (CiVerdict::Red, read, retries),
                }
            }
        };
        if late {
            return Ok(Some(Settled::unknown(unsettled.unknown())));
        }
        if elapsed >= limits::POST_MERGE_SECONDS {
            eprintln!("{}", unsettled.message(commit));
            return Ok(None);
        }
        pace.sleep(limits::CI_POLL_SECONDS).await;
    };
    let at = (project, commit, branch.as_str());
    let judged = (verdict, &read, &retries);
    let settled = settled_by(forge, pace, (limit_at, late), &mut notes, at, judged).await?;
    let at = (project, commit);
    with_tags(forge, pace, (limit_at, late), &mut notes, at, settled).await
}

/// What the `verdict` on a landed commit's CI leaves, with the causes of a red one.
async fn settled_by(
    forge: &dyn RunForge,
    pace: &Pace,
    (limit_at, late): (i64, bool),
    notes: &mut Vec<String>,
    at: (&str, &str, &str),
    (verdict, read, retries): (CiVerdict, &DefaultCi, &BTreeMap<String, u32>),
) -> Result<Settled, PostMergeStop> {
    let (status, url) = status_and_url(verdict, read);
    let fetches: Vec<&ci::Check> = read
        .checks
        .iter()
        .filter(|check| verdict == CiVerdict::Red && ci::diagnosable(check, retries))
        .collect();
    let diagnosed = diagnosed(forge, pace, limit_at, notes, at, &fetches).await;
    let mut unread = false;
    let diagnosed = match diagnosed {
        // The red is known, and stays: the session looks for what caused it.
        Err(failure) if late || lasts(failure.kind) => {
            unread = true;
            fetches
                .iter()
                .map(|check| (check.job.clone(), format!("{failure}: undetermined")))
                .collect()
        }
        read => read?,
    };
    let lines = ci::post_merge_lines(verdict, status, url, &read.checks, &diagnosed);
    let ends = if verdict != CiVerdict::Red {
        Ends::Clear
    } else if !unread && ci::infrastructure_red(&read.checks, &diagnosed) {
        Ends::Infrastructure
    } else {
        Ends::Judged
    };
    Ok(Settled { lines, ends })
}

/// What one `read` of a default branch's CI says, by what this wait has seen
/// and retried. `may_lag` as [`ci::post_merge_look`] has it.
fn judged_look(
    progress: &Progress,
    read: &DefaultCi,
    retries: &BTreeMap<String, u32>,
    may_lag: bool,
    elapsed: u64,
    requires_checks: bool,
) -> ci::Look {
    // A retried job has ended once a newer push cancelled it, or a newer
    // run of the same commit replaced its run.
    let ended = |retried: &RetriedJob| {
        let run = retried.run.as_ref();
        run.is_some_and(|run| read.replaced.contains(run))
            || read.superseded.iter().any(|check| check.job == retried.job)
    };
    let latest: Vec<String> = progress
        .jobs
        .iter()
        .filter(|retried| retried.known && !ended(retried))
        .map(|retried| retried.job.clone())
        .collect();
    // The rerun of a job whose new id is not known has not shown yet.
    let stale = progress.jobs.iter().any(|retried| {
        !retried.known
            && !ended(retried)
            && read.checks.iter().any(|check| check.job == retried.job)
    });
    let mut look = ci::post_merge_look(
        &read.checks,
        retries,
        &latest,
        may_lag,
        elapsed,
        requires_checks,
    )
    .sparing(&read.checks, &read.no_rerun);
    if !read.superseded.is_empty() {
        look = look.beside_superseded(&read.checks);
    }
    if stale {
        look = ci::Look::Wait(ci::Unsettled::RetriedOpen);
    }
    if progress.seen && !shows_ci(read) {
        look = ci::Look::Wait(ci::Unsettled::Gone);
    }
    look
}

/// Whether the forge shows any CI of the commit.
fn shows_ci(read: &DefaultCi) -> bool {
    !(read.pipeline.is_empty()
        && read.checks.is_empty()
        && read.superseded.is_empty()
        && read.workflows.is_empty())
}

/// Each label's retries: the forge's `listed` ones or this wait's `own`,
/// whichever are more.
fn most_retries(
    listed: &BTreeMap<String, u32>,
    own: &BTreeMap<String, u32>,
) -> BTreeMap<String, u32> {
    let mut retries = listed.clone();
    for (label, count) in own {
        let listed = retries.entry(label.clone()).or_default();
        *listed = (*listed).max(*count);
    }
    retries
}

/// A `settled` post-merge, then one `tag` line per tag on the commit. Tags that
/// can't be read for good, or once it is `late`, take nothing from a known result.
async fn with_tags(
    forge: &dyn RunForge,
    pace: &Pace,
    (limit_at, late): (i64, bool),
    notes: &mut Vec<String>,
    (project, commit): (&str, &str),
    mut settled: Settled,
) -> Result<Option<Settled>, PostMergeStop> {
    let tags = patiently(pace, limit_at, "tags", notes, || {
        forge.commit_tags(project, commit)
    })
    .await;
    match tags {
        Err(failure) if late || lasts(failure.kind) => {
            eprintln!("post-merge on {commit}: its tags are not known: {failure}");
        }
        tags => {
            let tags = tags?.into_iter().map(|tag| format!("tag {tag}"));
            settled.lines.extend(tags);
        }
    }
    Ok(Some(settled))
}

/// A job a retry started: its id, or the retried job's where the new one is
/// not `known`, and the workflow run it belongs to (GitHub), kept since a
/// later attempt of the run no longer lists the job.
#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub(super) struct RetriedJob {
    label: String,
    job: String,
    known: bool,
    run: Option<String>,
}

impl RetriedJob {
    /// Whether the retry `next` replaces this one: it retried this very job,
    /// or this one's new job is of the same label and run, since the forge
    /// lists only a run's latest jobs. Two workflows can share a label, and a
    /// job whose new id is not known is waited for by its own.
    fn replaced_by(&self, next: &Self, old: &str) -> bool {
        self.job == old || (self.known && self.label == next.label && self.run == next.run)
    }
}

/// Post-merge's own retries, each label's count and each job's latest, and the
/// pipeline the wait follows after a retry.
type OwnRetries<'a> = (
    &'a mut BTreeMap<String, u32>,
    &'a mut Vec<RetriedJob>,
    &'a mut Option<String>,
);

/// Retry the failed `jobs` of one look at `read`, each `retried` line to
/// `emit`. A retry the forge holds back because the run is still going is
/// said on stderr and asked again at the next poll, no retry spent. `None`
/// when the forge refuses one otherwise, said on stderr: the red stands.
/// Else why the wait goes on.
pub(super) async fn post_merge_retry(
    forge: &dyn RunForge,
    (project, commit, read): (&str, &str, &DefaultCi),
    jobs: Vec<ci::Check>,
    (own, new_jobs, followed): OwnRetries<'_>,
    emit: &mut (dyn FnMut(&str) + Send),
) -> Option<ci::Unsettled> {
    // Every retry held back while the run is going leaves it running.
    let mut unsettled = ci::Unsettled::Running;
    for job in jobs {
        match forge.retry_job(project, &job.job).await {
            Ok(new_job) => {
                emit(&ci::retried_line(&job, new_job.as_deref().unwrap_or("-")));
                unsettled = ci::Unsettled::RetriedOpen;
                *own.entry(job.label()).or_default() += 1;
                if followed.is_none() && !read.pipeline.is_empty() {
                    *followed = Some(read.pipeline.clone());
                }
                let retried = RetriedJob {
                    label: job.label(),
                    known: new_job.is_some(),
                    run: read.runs.get(&job.job).cloned(),
                    job: new_job.unwrap_or_else(|| job.job.clone()),
                };
                new_jobs.retain(|earlier| !earlier.replaced_by(&retried, &job.job));
                new_jobs.push(retried);
            }
            Err(error) if error.kind == FailureKind::StillRunning => {
                eprintln!(
                    "post-merge on {commit}: {}",
                    ci::rerun_held_line(&job, &error)
                );
            }
            Err(error) => {
                eprintln!(
                    "post-merge on {commit}: retry of {} refused: {error}",
                    job.job
                );
                return None;
            }
        }
    }
    Some(unsettled)
}

/// The `pipeline` line's status and page: the pipeline's own (GitLab), else
/// the verdict's word and the page of a check that decided it (GitHub).
fn status_and_url(verdict: CiVerdict, read: &DefaultCi) -> (&str, &str) {
    let status = if read.status.is_empty() {
        match verdict {
            CiVerdict::Green => "success",
            CiVerdict::Red => "failed",
            CiVerdict::Manual => "manual",
            CiVerdict::None | CiVerdict::Conflict => "-",
        }
    } else {
        read.status.as_str()
    };
    let url = if read.url.is_empty() {
        ci::verdict_page(verdict, &read.checks)
    } else {
        read.url.as_str()
    };
    (status, url)
}

/// Rule 6's `diagnosed` lines of a red default branch, as `(job id, what)`:
/// for each failed repository fetch in `fetches`, what the landed change's
/// files and the job's checkout error say most likely caused it. The files
/// are read once, and only when there is a fetch to diagnose.
async fn diagnosed(
    forge: &dyn RunForge,
    pace: &Pace,
    limit_at: i64,
    notes: &mut Vec<String>,
    (project, commit, branch): (&str, &str, &str),
    fetches: &[&ci::Check],
) -> Result<Vec<(String, String)>, Failure> {
    if fetches.is_empty() {
        return Ok(Vec::new());
    }
    let files = patiently(pace, limit_at, "landed files", notes, || {
        forge.landed_files(project, commit, branch)
    })
    .await?;
    let gitlab = forge.kind() == ForgeKind::GitLab;
    let mut lines = Vec::new();
    for check in fetches {
        let error = patiently(pace, limit_at, "checkout error", notes, || {
            forge.checkout_error(project, &check.job)
        })
        .await?;
        lines.push((
            check.job.clone(),
            ci::diagnose(&files, error.as_deref(), gitlab),
        ));
    }
    Ok(lines)
}

pub fn post_merge_verb(args: &PostMergeArgs) -> Verb {
    let run = Run::open(&args.run)?;
    run.protocol()?;
    ci::full_sha(&args.commit)?;
    with_forge(&run.epic(), async |forge, pace| {
        owed_checks::check(forge, pace, &run, args, &mut |line| {
            let mut stdout = std::io::stdout().lock();
            let _ = writeln!(stdout, "{line}");
            let _ = stdout.flush();
        })
        .await
    })
}
