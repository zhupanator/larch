//! What a session does before its own work: read the default branch, and claim
//! its repair when it is red and nobody else has.

use super::{
    FailureKey, MainState, RedRun,
    claim::{
        Answer, CLAIM_STALE_AFTER_MINUTES, Change, Claim, ClaimWrite, Decision, Incident, Me,
        Reading, Repair, Seen, StoredClaim, decide,
    },
    failure_keys, filing, main_state,
};
use crate::{
    WorkflowRun,
    implement_epic::forge::{Failure, FailureKind, RunFuture},
};
use std::collections::BTreeSet;

/// How often the record is read again after somebody else changed it first.
pub(super) const TRIES: usize = 5;

/// One push run of the default branch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PushRun {
    pub run: WorkflowRun,
    /// Young enough for its failure to be reported once the branch is green.
    pub is_recent: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FailedJob {
    pub name: String,
    /// The failure was GitHub's own, not the commit's.
    pub is_infra: bool,
}

/// What GitHub says about a repair's pull request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ChangeNow {
    Open { head: String },
    Merged { head: String, commit: String },
    Closed,
}

/// What became of the wish to run a run's failed jobs again.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Retry {
    Started,
    /// Somebody else did it since the run was read.
    Already,
    /// GitHub won't do it for this login or this run.
    Refused,
}

/// An issue that begins with [`MARKER`](super::issue::MARKER) and whose author may write to the
/// repository.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KnownIssue {
    pub number: u64,
    pub open: bool,
    pub body: String,
}

/// What [`enter`] asks of the forge, all about one repository.
pub trait RepairForge: Send + Sync {
    /// `owner/name`.
    fn repository(&self) -> &str;
    /// The push runs of the default branch, newest first.
    fn runs(&self) -> RunFuture<'_, Vec<PushRun>>;
    /// The jobs that failed in one attempt of a run.
    fn failed_jobs(&self, seen: Seen) -> RunFuture<'_, Vec<FailedJob>>;
    /// The log of `jobs` as [`failure_keys`] reads it, `None` when it is gone.
    fn log<'a>(&'a self, seen: Seen, jobs: &'a [String]) -> RunFuture<'a, Option<String>>;
    /// Run the failed jobs of a run again if `seen` is still its newest attempt.
    fn retry(&self, seen: Seen) -> RunFuture<'_, Retry>;
    fn change(&self, number: u64) -> RunFuture<'_, ChangeNow>;
    /// Whether `commit` has `contained` in its history.
    fn contains<'a>(&'a self, commit: &'a str, contained: &'a str) -> RunFuture<'a, bool>;
    fn read_claim(&self) -> RunFuture<'_, Option<StoredClaim>>;
    /// Replace the record of commit `before`; `known` is any commit.
    fn write_claim<'a>(
        &'a self,
        before: Option<&'a str>,
        after: Option<&'a str>,
        known: &'a str,
    ) -> RunFuture<'a, ClaimWrite>;
    /// The open issues, and the closed ones that changed lately.
    fn issues(&self) -> RunFuture<'_, Vec<KnownIssue>>;
    /// Those filed last, without a delay after they were.
    fn newest_issues(&self) -> RunFuture<'_, Vec<KnownIssue>>;
    /// One issue, `None` when it is gone or no [`KnownIssue`].
    fn issue(&self, number: u64) -> RunFuture<'_, Option<KnownIssue>>;
    fn create_issue<'a>(&'a self, title: &'a str, body: &'a str) -> RunFuture<'a, u64>;
    /// Add `more` to the end of the body, and change the title if one is given.
    fn add_to_issue<'a>(
        &'a self,
        number: u64,
        title: Option<&'a str>,
        more: &'a str,
    ) -> RunFuture<'a, ()>;
    /// Close the issue, if it is open, with a comment.
    fn close_issue<'a>(&'a self, number: u64, is_done: bool, comment: &'a str)
    -> RunFuture<'a, ()>;
}

/// What the session does now.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Entry {
    /// Main is green, or nothing is known against it.
    Green,
    /// The repository has no push run of the workflow.
    NoRuns,
    /// This session repairs, before anything else.
    Mine,
    /// This session's repair is merged, and its run isn't finished.
    Verifying,
    /// Somebody else repairs. Work goes on, and merges wait.
    Claimed,
    /// The failed jobs run once more, because GitHub itself failed.
    Retrying,
    /// Main is red, and this login may not claim the repair.
    Refused,
    /// No run has a result yet.
    Unknown,
}

impl Entry {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Green => "green",
            Self::NoRuns => "none",
            Self::Mine => "mine",
            Self::Verifying => "verifying",
            Self::Claimed => "claimed",
            Self::Retrying => "retrying",
            Self::Refused => "refused",
            Self::Unknown => "unknown",
        }
    }
}

/// The answer with what the session needs for its next step.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entered {
    pub entry: Entry,
    /// The run that decided it.
    pub run: Option<u64>,
    /// The record as it is now, `None` when there is none.
    pub claim: Option<Claim>,
    /// Why an issue isn't up to date. The answer holds all the same, and the
    /// next call tries again.
    pub problem: Option<String>,
}

impl Entered {
    const fn new(entry: Entry, run: Option<u64>, claim: Option<Claim>) -> Self {
        Self {
            entry,
            run,
            claim,
            problem: None,
        }
    }

    /// The branch of the repair that this session makes. No other repair has
    /// this name.
    #[must_use]
    pub fn branch(&self) -> Option<String> {
        let claim = self.claim.as_ref()?;
        let first = claim.incidents.first()?;
        Some(format!(
            "larch/red-main-{}-{}",
            &first.id[..12],
            claim.generation
        ))
    }

    /// The pull request of a repair that is ready.
    #[must_use]
    pub fn change(&self) -> Option<&Change> {
        match &self.claim.as_ref()?.repair {
            Repair::Waiting { change, .. } | Repair::Submitted { change } => Some(change),
            Repair::Working | Repair::Verifying { .. } => None,
        }
    }
}

/// Main as [`enter`] uses it.
enum Read {
    NoRuns,
    Unknown,
    Green {
        run: WorkflowRun,
        retried: bool,
        failed_before: Vec<WorkflowRun>,
    },
    /// `keys` is `None` while GitHub's own failure is tried again.
    Red {
        red: RedRun,
        keys: Option<BTreeSet<FailureKey>>,
    },
}

/// Whether the session with this owner's token has surely ended.
pub type IsGone<'a> = &'a (dyn Fn(&str) -> bool + Sync);

/// Read the default branch and decide what the session does.
///
/// `reported` holds the attempts whose failures this machine has dealt with. `is_gone` tells of
/// an owner's token whether this machine proves that its session has ended.
///
/// # Errors
/// When GitHub can't be asked. Then nothing is known, and the session goes on.
pub async fn enter(
    forge: &dyn RepairForge,
    me: &Me<'_>,
    is_gone: IsGone<'_>,
    reported: &mut BTreeSet<Seen>,
) -> Result<Entered, Failure> {
    for _ in 0..TRIES {
        // The record comes first, so that it isn't newer than the runs.
        let stored = forge.read_claim().await?;
        let runs = forge.runs().await?;
        if let Some(entered) = enter_once(forge, me, is_gone, reported, stored, &runs).await? {
            return Ok(entered);
        }
    }
    Err(Failure::new(
        FailureKind::Conflict,
        "other sessions kept changing the claim on main's repair",
    ))
}

/// [`enter`] once, `None` when somebody else changed the record first.
async fn enter_once(
    forge: &dyn RepairForge,
    me: &Me<'_>,
    is_gone: IsGone<'_>,
    reported: &mut BTreeSet<Seen>,
    stored: Option<StoredClaim>,
    runs: &[PushRun],
) -> Result<Option<Entered>, Failure> {
    let Some(read) = read_main(forge, runs, stored.is_some()).await? else {
        return Ok(None);
    };
    let before = parsed(stored.as_ref())?;
    let owner = before.as_ref().and_then(|claim| claim.owner.as_ref());
    let me = &Me {
        owner_gone: owner.is_some_and(|owner| is_gone(&owner.token)),
        ..*me
    };
    let (run, reading, waits) = match &read {
        Read::NoRuns => return Ok(Some(Entered::new(Entry::NoRuns, None, before))),
        Read::Unknown => return Ok(Some(Entered::new(Entry::Unknown, None, before))),
        Read::Green { run, retried, .. } => {
            let seen = Seen {
                run: run.database_id,
                attempt: run.attempt,
            };
            let retried = *retried;
            (run, Reading::Green { seen, retried }, false)
        }
        Read::Red { red, keys } => {
            static NONE: BTreeSet<FailureKey> = BTreeSet::new();
            let reading = Reading::Red {
                red,
                keys: keys.as_ref().unwrap_or(&NONE),
            };
            (&red.run, reading, keys.is_none())
        }
    };
    let id = Some(run.database_id);
    let claim = settle(forge, before.clone().unwrap_or_default(), me).await?;
    if waits && claim.incidents.is_empty() {
        return Ok(Some(Entered::new(Entry::Retrying, id, before)));
    }
    let mut contained = BTreeSet::new();
    for commit in claim.merge_commits() {
        if commit == run.head_sha || contains(forge, &run.head_sha, commit).await? {
            contained.insert(commit);
        }
    }
    let Decision {
        answer,
        record,
        resolved,
        unproven,
    } = decide(&claim, reading, &contained, me);
    let mut next = record.unwrap_or_else(|| claim.clone());
    let proof = Some(run.database_id);
    for mut incident in resolved {
        cover(forge, &read, &mut incident).await?;
        next.end(incident, proof);
    }
    for incident in unproven {
        next.end(incident, None);
    }
    let next = Some(next).filter(|next| !next.is_empty());
    if next != before {
        let commit = stored.as_ref().map(|stored| stored.commit.as_str());
        match write(forge, commit, next.as_ref(), &run.head_sha).await? {
            ClaimWrite::Written | ClaimWrite::Gone => {}
            ClaimWrite::Lost => return Ok(None),
            ClaimWrite::Refused(_) => {
                let entry = match reading {
                    Reading::Green { .. } => Entry::Green,
                    Reading::Red { .. } => Entry::Refused,
                };
                return Ok(Some(Entered::new(entry, id, before)));
            }
        }
    }
    let entry = match answer {
        Answer::Green => Entry::Green,
        Answer::Mine => Entry::Mine,
        Answer::Verifying => Entry::Verifying,
        Answer::Claimed => Entry::Claimed,
    };
    let mut entered = Entered::new(entry, id, next);
    // From here on the answer stands. An error leaves the rest to the next call.
    if let Some(claim) = &entered.claim {
        match filing::update(forge, claim, me.token, &run.head_sha).await {
            // The owner has changed since.
            Ok(now)
                if entry != Entry::Green
                    && now.as_ref().is_none_or(|now| now.owner != claim.owner) =>
            {
                return Ok(None);
            }
            Ok(now) => entered.claim = now,
            Err(error) => entered.problem = Some(error.detail),
        }
    }
    // The owner of a claim may still prove a repair. What a record without an
    // owner keeps must not hold up the reports about everything else.
    let is_owned = entered
        .claim
        .as_ref()
        .is_some_and(|own| own.owner.is_some());
    if entry == Entry::Green && !is_owned && entered.problem.is_none() {
        entered.problem = report(forge, &read, runs, reported).await;
    }
    Ok(Some(entered))
}

/// Let a repaired `incident` cover the failed runs that came between the last
/// one seen and the first that has its repair. That one and all later ones stay
/// to be reported, also where the branch was set back in between.
///
/// One case is accepted: a run with the repair fails, the branch is set back,
/// and a session sees a red run there before it is restored. A closed issue
/// speaks for everything up to its last run, so that failure isn't reported.
async fn cover(
    forge: &dyn RepairForge,
    read: &Read,
    incident: &mut Incident,
) -> Result<(), Failure> {
    let Read::Green { failed_before, .. } = read else {
        return Ok(());
    };
    for run in failed_before.iter().rev() {
        let seen = Seen {
            run: run.database_id,
            attempt: run.attempt,
        };
        if seen <= incident.seen {
            continue;
        }
        let mut has_repair = true;
        for commit in &incident.merge_commits {
            has_repair &= *commit == run.head_sha || contains(forge, &run.head_sha, commit).await?;
        }
        if has_repair {
            break;
        }
        incident.seen = seen;
    }
    Ok(())
}

/// Report what failed lately on a main that is green again, and return why that
/// wasn't possible.
async fn report(
    forge: &dyn RepairForge,
    read: &Read,
    runs: &[PushRun],
    reported: &mut BTreeSet<Seen>,
) -> Option<String> {
    // What GitHub doesn't list any more needs no memory.
    reported.retain(|seen| runs.iter().any(|own| own.run.database_id == seen.run));
    let Read::Green {
        run, failed_before, ..
    } = read
    else {
        return None;
    };
    let is_recent = |failed: &&WorkflowRun| {
        runs.iter()
            .any(|own| own.is_recent && own.run.database_id == failed.database_id)
    };
    let again = (run.attempt > 1).then_some(run);
    // The oldest first, before it is too old to be reported.
    let failed = again.into_iter().chain(failed_before).filter(is_recent);
    let failed: Vec<_> = failed.rev().collect();
    let done = filing::report(forge, &failed, reported).await;
    done.err().map(|error| error.detail)
}

/// Replace the record of commit `before` by `claim`, or remove it.
pub(super) async fn write(
    forge: &dyn RepairForge,
    before: Option<&str>,
    claim: Option<&Claim>,
    known: &str,
) -> Result<ClaimWrite, Failure> {
    let text = claim
        .map(Claim::render)
        .transpose()
        .map_err(|error| Failure::new(FailureKind::Other, error.to_string()))?;
    forge.write_claim(before, text.as_deref(), known).await
}

pub(super) fn parsed(stored: Option<&StoredClaim>) -> Result<Option<Claim>, Failure> {
    let parse = |stored: &StoredClaim| {
        Claim::parse(&stored.text).ok_or_else(|| {
            Failure::new(
                FailureKind::Other,
                "this larch can't read the claim on main's repair",
            )
        })
    };
    stored.map(parse).transpose()
}

/// [`RepairForge::contains`], for a commit that GitHub may have dropped.
async fn contains(forge: &dyn RepairForge, commit: &str, other: &str) -> Result<bool, Failure> {
    match forge.contains(commit, other).await {
        Err(error) if error.kind == FailureKind::NotFound => Ok(false),
        answer => answer,
    }
}

/// The newest attempt of `run` before `end` with failed jobs, and these jobs.
async fn failed_before(
    forge: &dyn RepairForge,
    run: &WorkflowRun,
    end: u32,
) -> Result<Option<(Seen, Vec<FailedJob>)>, Failure> {
    for attempt in (1..end).rev() {
        let seen = Seen {
            run: run.database_id,
            attempt,
        };
        let jobs = forge.failed_jobs(seen).await?;
        if !jobs.is_empty() {
            return Ok(Some((seen, jobs)));
        }
    }
    Ok(None)
}

/// Whether nothing but GitHub's own failures came before the newest attempt of
/// `run`.
async fn is_retried(forge: &dyn RepairForge, run: &WorkflowRun) -> Result<bool, Failure> {
    let mut end = run.attempt;
    while let Some((seen, jobs)) = failed_before(forge, run, end).await? {
        if !only_infra(&jobs) {
            return Ok(false);
        }
        end = seen.attempt;
    }
    Ok(end < run.attempt)
}

pub(super) fn only_infra(jobs: &[FailedJob]) -> bool {
    !jobs.is_empty() && jobs.iter().all(|job| job.is_infra)
}

/// The failures of `jobs`, without those that were GitHub's own when others
/// were not.
pub(super) async fn keys_of(
    forge: &dyn RepairForge,
    seen: Seen,
    jobs: &[FailedJob],
) -> Result<BTreeSet<FailureKey>, Failure> {
    let all = only_infra(jobs);
    let names: Vec<String> = jobs
        .iter()
        .filter(|job| all || !job.is_infra)
        .map(|job| job.name.clone())
        .collect();
    // What a job about secrets writes isn't even read.
    let mut readable = names.clone();
    readable.retain(|name| !name.to_ascii_lowercase().contains("secret"));
    let log = if readable.is_empty() {
        None
    } else {
        forge.log(seen, &readable).await?
    };
    Ok(failure_keys(&names, &log.unwrap_or_default()))
}

/// Read main, `None` when a run changed since `runs` were read.
async fn read_main(
    forge: &dyn RepairForge,
    runs: &[PushRun],
    is_claimed: bool,
) -> Result<Option<Read>, Failure> {
    let mut runs: Vec<_> = runs.iter().map(|own| own.run.clone()).collect();
    loop {
        let mut red = match main_state(&runs) {
            MainState::NoRuns => return Ok(Some(Read::NoRuns)),
            MainState::Unknown => return Ok(Some(Read::Unknown)),
            MainState::Green {
                run,
                failed_before: earlier,
            } => {
                return Ok(Some(Read::Green {
                    // It matters to a claim alone.
                    retried: is_claimed && is_retried(forge, &run).await?,
                    run,
                    failed_before: earlier,
                }));
            }
            MainState::Red(red) => red,
        };
        let (seen, jobs) = if red.is_final() {
            let seen = Seen::from(&red);
            (seen, forge.failed_jobs(seen).await?)
        } else if let Some(failed) = failed_before(forge, &red.run, red.run.attempt).await? {
            failed
        } else {
            // It was cancelled before it was tried again, so it says nothing.
            runs.retain(|run| run.database_id != red.run.database_id);
            continue;
        };
        if !red.run.status.eq_ignore_ascii_case("completed") {
            return Ok(Some(Read::Red { red, keys: None }));
        }
        if red.run.attempt == 1 && only_infra(&jobs) {
            match forge.retry(seen).await? {
                Retry::Started => {
                    // Nothing is decided before the new attempt ends.
                    red.run.attempt += 1;
                    "queued".clone_into(&mut red.run.status);
                    red.run.conclusion = None;
                    return Ok(Some(Read::Red { red, keys: None }));
                }
                Retry::Already => return Ok(None),
                // Then somebody has to look at it.
                Retry::Refused => {}
            }
        }
        let keys = keys_of(forge, seen, &jobs).await?;
        return Ok(Some(Read::Red {
            red,
            keys: Some(keys),
        }));
    }
}

/// The record with what GitHub says about the change that it waits for.
async fn settle(forge: &dyn RepairForge, mut claim: Claim, me: &Me<'_>) -> Result<Claim, Failure> {
    let (change, submitted) = match &claim.repair {
        Repair::Waiting { change, .. } => (change.clone(), false),
        Repair::Submitted { change } => (change.clone(), true),
        Repair::Working | Repair::Verifying { .. } => return Ok(claim),
    };
    let left = claim.owner.as_ref().is_none_or(|owner| {
        owner.token != me.token
            && (me.owner_gone || me.now.abs_diff(owner.seen) >= CLAIM_STALE_AFTER_MINUTES * 60)
    });
    match forge.change(change.number).await? {
        ChangeNow::Merged { head, commit } if head == change.head => {
            claim.repair = Repair::Verifying {
                merge_commit: commit,
            };
        }
        ChangeNow::Open { head } if head == change.head => {
            // Whoever takes it over asks GitHub again before the merge.
            if submitted && left {
                claim.repair = Repair::Waiting {
                    change,
                    taken: false,
                };
            }
        }
        // It isn't the reviewed change any more, so a new one is made.
        ChangeNow::Open { .. } | ChangeNow::Merged { .. } | ChangeNow::Closed => {
            claim.repair = Repair::Working;
            claim.generation = claim.generation.saturating_add(1);
            for incident in &mut claim.incidents {
                incident.in_repair = false;
            }
        }
    }
    Ok(claim)
}

#[cfg(test)]
pub(super) mod tests;
