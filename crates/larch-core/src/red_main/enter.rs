//! What a session does before its own work: read the default branch, and claim
//! its repair when it is red and nobody else has.

use super::{
    FailureKey, MainState, RedRun,
    checks::{BranchState, CHECKS, Failed, NAMED, Passed, Verdict, ended, name_of},
    claim::{
        Answer, CLAIM_STALE_AFTER_MINUTES, Change, Claim, ClaimWrite, Decision, Incident, Me,
        Proof, Reading, Repair, Seen, StoredClaim, decide, short_hash,
    },
    failure_keys, filing, main_state,
};
use crate::{
    WorkflowRun,
    implement_epic::{
        ci::Check,
        forge::{Failure, FailureKind, RunFuture},
    },
};
use std::collections::{BTreeMap, BTreeSet};

/// How often the record is read again after somebody else changed it first.
pub(super) const TRIES: usize = 5;

/// One run of the default branch that a merge started.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PushRun {
    /// Its `workflow_name` is the workflow's key in a claim, which no other
    /// workflow has.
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

/// What failed in one attempt of a run.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FailedJobs {
    pub jobs: Vec<FailedJob>,
    /// Another job shows no end, and its failure may be seen later.
    pub is_partial: bool,
}

/// The attempts whose failures this machine has reported: `None` for a whole one, and the
/// jobs dealt with for one of which another job may still fail.
pub type Reported = BTreeMap<Seen, Option<BTreeSet<String>>>;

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

/// What [`RepairForge::checks`] read.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Checked {
    pub state: BranchState,
    /// What couldn't be read, so that nobody knows whether it is red.
    pub unread: Option<String>,
    /// The names of all checks that the commits have and the branch didn't drop,
    /// whatever their results.
    pub names: BTreeSet<String>,
    /// The jobs to run again, by their ids: the forge itself failed them, and that
    /// is the newest result of their checks.
    pub broken: Vec<String>,
}

/// How far back [`RepairForge::checks`] reads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reach {
    /// As far as it takes to see what is red.
    Newest,
    /// To the last commit that is ever looked at: a claim waits for a check.
    Whole,
}

/// What [`enter`] asks of the forge, all about one repository.
pub trait RepairForge: Send + Sync {
    /// `owner/name`.
    fn repository(&self) -> &str;
    /// The runs that a merge into the default branch started, of every workflow
    /// that is still there: those of each newest first.
    fn runs(&self) -> RunFuture<'_, Vec<PushRun>>;
    /// The default branch by the checks of its newest commits that aren't among
    /// [`Self::runs`].
    fn checks(&self, reach: Reach) -> RunFuture<'_, Checked>;
    /// The log of one check, `None` when it has none that can be read.
    fn check_log<'a>(&'a self, check: &'a Check) -> RunFuture<'a, Option<String>>;
    /// The jobs that failed in one attempt of a run.
    fn failed_jobs(&self, seen: Seen) -> RunFuture<'_, FailedJobs>;
    /// The log of `jobs` as [`failure_keys`] reads it, `None` when it is gone.
    fn log<'a>(&'a self, seen: Seen, jobs: &'a [String]) -> RunFuture<'a, Option<String>>;
    /// Run the failed jobs of a run again if `seen` is still its newest attempt.
    fn retry(&self, seen: Seen) -> RunFuture<'_, Retry>;
    /// Run one of [`Checked::broken`] again.
    fn retry_job<'a>(&'a self, _job: &'a str) -> RunFuture<'a, Retry> {
        Box::pin(std::future::ready(Ok(Retry::Refused)))
    }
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
    /// No merge has started a workflow, and no commit has a check.
    NoRuns,
    /// This session repairs, before anything else.
    Mine,
    /// This session's repair is ready, and a person has to approve it first.
    Waiting,
    /// This session's repair is merged, and its run isn't finished.
    Verifying,
    /// Somebody else repairs. All other work goes on.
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
            Self::Waiting => "waiting",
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
    /// The commit whose checks decided it, or are red beside that run.
    pub commit: Option<String>,
    /// Every commit with a red check, the newest first.
    pub red_commits: Vec<String>,
    /// Every red run.
    pub reds: Vec<u64>,
    /// What couldn't be read: whether it is red isn't known.
    pub unread: Option<String>,
    /// The record as it is now, `None` when there is none.
    pub claim: Option<Claim>,
    /// Why an issue isn't up to date. The answer holds all the same, and the
    /// next call tries again.
    pub problem: Option<String>,
}

impl Entered {
    #[must_use]
    pub fn new(entry: Entry, run: Option<&WorkflowRun>, claim: Option<Claim>) -> Self {
        let is_checks = |run: &&WorkflowRun| run.workflow_name == CHECKS;
        // Without an end no check was good there.
        let has_end = |run: &&WorkflowRun| is_checks(run) && run.database_id > 0;
        let commit = run.filter(has_end).map(|run| run.head_sha.clone());
        Self {
            entry,
            run: run.filter(|run| !is_checks(run)).map(|run| run.database_id),
            commit,
            red_commits: Vec::new(),
            reds: Vec::new(),
            unread: None,
            claim,
            problem: None,
        }
    }

    /// With all that `read` found, whatever the answer is.
    fn with(mut self, read: &Read, unread: Option<String>) -> Self {
        if let Read::Red(reds) = read {
            for Red { found, .. } in reds {
                if found.run.workflow_name == CHECKS {
                    self.red_commits.push(found.run.head_sha.clone());
                } else {
                    self.reds.push(found.run.database_id);
                }
            }
        }
        if let Some(newest) = self.red_commits.first() {
            self.commit = Some(newest.clone());
        }
        self.unread = unread;
        self
    }

    /// The branch of the repair that this session makes.
    #[must_use]
    pub fn branch(&self) -> Option<String> {
        self.claim.as_ref()?.branch()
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
    Green(Box<Green>),
    /// Each workflow that is red. Those without `keys` come last.
    Red(Vec<Red>),
}

impl Read {
    /// The green run of a workflow that had `incident`.
    fn proof_of(&self, incident: &Incident) -> Option<u64> {
        let Self::Green(green) = self else {
            return None;
        };
        let mut all = std::iter::once(&**green).chain(&green.beside);
        let own = all.find(|own| incident.workflows.contains_key(&own.run.workflow_name));
        own.map(|own| own.run.database_id)
    }
}

struct Green {
    run: WorkflowRun,
    /// All commits whose results it takes.
    commits: Vec<String>,
    /// The incidents that nothing can prove, by their ids: a check of theirs is
    /// gone.
    lost: BTreeSet<String>,
    /// The commits whose results prove an incident, by its id, and when the
    /// first of those ended. Those of another incident say nothing of it.
    own: BTreeMap<String, (BTreeSet<String>, u64)>,
    retried: bool,
    /// The green runs of the other workflows.
    beside: Vec<Self>,
    /// Newest first.
    failed_before: Vec<WorkflowRun>,
}

impl Green {
    const fn seen(&self) -> Seen {
        Seen {
            run: self.run.database_id,
            attempt: self.run.attempt,
        }
    }
}

/// What main is read for.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Use {
    /// To repair it: GitHub's own failure is tried again.
    Repair,
    /// To see whether it is green. That changes nothing, and why it is red isn't read.
    Look,
}

struct Red {
    found: RedRun,
    /// `None` while GitHub's own failure is tried again.
    keys: Option<BTreeSet<FailureKey>>,
    /// A log couldn't be read now, so `keys` can name its job as a whole.
    is_unread: bool,
}

impl Red {
    const fn tried_again(found: RedRun) -> Self {
        Self {
            found,
            keys: None,
            is_unread: false,
        }
    }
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
    reported: &mut Reported,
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

/// The record while no session has the claim, `None` else.
///
/// # Errors
/// When the forge can't be asked, or this larch can't read the record.
pub async fn unclaimed(forge: &dyn RepairForge) -> Result<Option<Claim>, Failure> {
    let claim = parsed(forge.read_claim().await?.as_ref())?;
    Ok(claim.filter(|claim| claim.owner.is_none()))
}

/// Whether all of the default branch is surely green, without a claim or any other
/// change.
///
/// # Errors
/// When the forge can't be asked, or the runs kept changing.
pub async fn is_green(forge: &dyn RepairForge) -> Result<bool, Failure> {
    for _ in 0..TRIES {
        let claim = parsed(forge.read_claim().await?.as_ref())?;
        let runs = forge.runs().await?;
        let read = read_main(forge, &runs, claim.as_ref(), Use::Look).await?;
        let Some((read, unread)) = read else {
            continue;
        };
        let Read::Green(green) = read else {
            return Ok(false);
        };
        // An older run says nothing about a failure that was seen since.
        let mut reds = claim
            .iter()
            .flat_map(|claim| &claim.incidents)
            .flat_map(|one| &one.workflows);
        let is_newer = reds.all(|(name, red)| {
            let mut greens = std::iter::once(&*green).chain(&green.beside);
            let own = greens.find(|own| own.run.workflow_name == *name);
            own.is_none_or(|own| own.seen() > *red)
        });
        return Ok(is_newer && unread.is_none());
    }
    Err(Failure::new(
        FailureKind::Conflict,
        "the runs of the default branch kept changing",
    ))
}

/// [`enter`] once, `None` when somebody else changed the record first.
async fn enter_once(
    forge: &dyn RepairForge,
    me: &Me<'_>,
    is_gone: IsGone<'_>,
    reported: &mut Reported,
    stored: Option<StoredClaim>,
    runs: &[PushRun],
) -> Result<Option<Entered>, Failure> {
    let before = parsed(stored.as_ref())?;
    let Some((read, unread)) = read_main(forge, runs, before.as_ref(), Use::Repair).await? else {
        return Ok(None);
    };
    let entered = |entry, run, claim| Entered::new(entry, run, claim).with(&read, unread.clone());
    let owner = before.as_ref().and_then(|claim| claim.owner.as_ref());
    let me = &Me {
        owner_gone: owner.is_some_and(|owner| is_gone(&owner.token)),
        ..*me
    };
    let (run, waits) = match &read {
        Read::NoRuns => return Ok(Some(entered(Entry::NoRuns, None, before))),
        Read::Unknown => return Ok(Some(entered(Entry::Unknown, None, before))),
        Read::Green(green) => (&green.run, false),
        Read::Red(reds) => (&reds[0].found.run, reds[0].keys.is_none()),
    };
    let by = Some(run);
    let claim = settle(forge, before.clone().unwrap_or_default(), me).await?;
    if waits && claim.incidents.is_empty() {
        return Ok(Some(entered(Entry::Retrying, by, before)));
    }
    let Decision {
        answer,
        record,
        resolved,
        unproven,
    } = decide_all(forge, &claim, &read, me).await?;
    let mut next = record.unwrap_or(claim);
    for mut incident in resolved {
        cover(forge, &read, &mut incident).await?;
        let proof = read.proof_of(&incident).unwrap_or(run.database_id);
        next.end(incident, Some(proof));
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
            ClaimWrite::Refused(why) => {
                let entry = match read {
                    Read::Red(_) => Entry::Refused,
                    _ => Entry::Green,
                };
                let mut entered = entered(entry, by, before);
                entered.problem = Some(why);
                return Ok(Some(entered));
            }
        }
    }
    let entry = match answer {
        Answer::Green => Entry::Green,
        Answer::Mine => Entry::Mine,
        Answer::Verifying => Entry::Verifying,
        Answer::Claimed => Entry::Claimed,
    };
    let mut entered = entered(entry, by, next);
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

/// [`decide`] by what each workflow says, one after the other.
async fn decide_all(
    forge: &dyn RepairForge,
    claim: &Claim,
    read: &Read,
    me: &Me<'_>,
) -> Result<Decision, Failure> {
    static NONE: BTreeSet<FailureKey> = BTreeSet::new();
    let reds = match read {
        Read::Red(reds) => reds.as_slice(),
        _ => &[],
    };
    if let Read::Green(green) = read {
        let mut proofs = BTreeMap::new();
        for green in std::iter::once(&**green).chain(&green.beside) {
            let mut by_commit = BTreeMap::new();
            for commit in &green.commits {
                by_commit.insert(commit, contained(forge, claim, commit).await?);
            }
            let in_all = |commits: &mut dyn Iterator<Item = &String>| {
                let mut commits = commits.peekable();
                let mut everywhere = claim.merge_commits();
                // No result contains nothing.
                everywhere.retain(|_| commits.peek().is_some());
                for own in commits.filter_map(|commit| by_commit.get(commit)) {
                    everywhere.retain(|one| own.contains(one));
                }
                everywhere.into_iter().map(str::to_owned).collect()
            };
            let own = green.own.iter().map(|(id, (commits, ended))| {
                let seen = Seen {
                    run: *ended,
                    ..green.seen()
                };
                (id.clone(), (seen, in_all(&mut commits.iter())))
            });
            let proof = Proof {
                seen: green.seen(),
                retried: green.retried,
                lost: green.lost.clone(),
                own: own.collect(),
                contained: in_all(&mut green.commits.iter()),
            };
            proofs.insert(green.run.workflow_name.clone(), proof);
        }
        return Ok(decide(claim, Reading::Green(&proofs), me));
    }
    let mut decision = Decision {
        answer: Answer::Claimed,
        record: None,
        resolved: Vec::new(),
        unproven: Vec::new(),
    };
    for (index, own) in reds.iter().enumerate() {
        let found = &own.found;
        let claim = decision.record.as_ref().unwrap_or(claim);
        let contained = contained(forge, claim, &found.run.head_sha).await?;
        // Each can add an incident.
        let incident = short_hash(&format!("{} {index}", me.incident));
        let me = &Me {
            incident: &incident,
            ..*me
        };
        let reading = Reading::Red {
            red: found,
            keys: own.keys.as_ref().unwrap_or(&NONE),
            is_unread: own.is_unread,
            contained: &contained,
        };
        let next = decide(claim, reading, me);
        decision = Decision {
            record: next.record.or(decision.record),
            ..next
        };
    }
    Ok(decision)
}

/// Those of the claim's merge commits that `head` contains.
async fn contained<'a>(
    forge: &dyn RepairForge,
    claim: &'a Claim,
    head: &str,
) -> Result<BTreeSet<&'a str>, Failure> {
    let mut contained = BTreeSet::new();
    for commit in claim.merge_commits() {
        if commit == head || contains(forge, head, commit).await? {
            contained.insert(commit);
        }
    }
    Ok(contained)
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
    let Read::Green(green) = read else {
        return Ok(());
    };
    for run in green.failed_before.iter().rev() {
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
    reported: &mut Reported,
) -> Option<String> {
    // What GitHub doesn't list any more needs no memory.
    let listed: BTreeSet<_> = runs.iter().map(|own| own.run.database_id).collect();
    reported.retain(|seen, _| listed.contains(&seen.run));
    let Read::Green(green) = read else {
        return None;
    };
    let is_recent = |failed: &&WorkflowRun| {
        runs.iter()
            .any(|own| own.is_recent && own.run.database_id == failed.database_id)
    };
    // The oldest first, before it is too old to be reported.
    let failed: Vec<_> = green.failed_before.iter().filter(is_recent).rev().collect();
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
        let jobs = forge.failed_jobs(seen).await?.jobs;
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

/// The names of `jobs`, without those that were GitHub's own when others
/// were not.
fn names_of(jobs: &[FailedJob]) -> Vec<String> {
    let all = only_infra(jobs);
    let own = jobs.iter().filter(|job| all || !job.is_infra);
    own.map(|job| job.name.clone()).collect()
}

/// The failures of `jobs`, by name as [`names_of`] has them.
pub(super) async fn keys_of(
    forge: &dyn RepairForge,
    seen: Seen,
    jobs: &[FailedJob],
) -> Result<BTreeSet<FailureKey>, Failure> {
    let names = names_of(jobs);
    let mut readable = names.clone();
    readable.retain(|name| is_readable(name));
    let log = if readable.is_empty() {
        None
    } else {
        forge.log(seen, &readable).await?
    };
    Ok(failure_keys(&names, &log.unwrap_or_default()))
}

/// The checks of the branch. To repair it, those jobs that the forge itself failed
/// are run again first.
async fn read_checks(
    forge: &dyn RepairForge,
    reach: Reach,
    purpose: Use,
    problems: &mut Vec<String>,
) -> Checked {
    let checked = forge.checks(reach).await;
    let mut checked = checked.unwrap_or_else(|error| Checked {
        state: BranchState::Open(Vec::new()),
        unread: Some(error.detail),
        ..Checked::default()
    });
    for job in checked.broken.iter().filter(|_| purpose == Use::Repair) {
        match forge.retry_job(job).await {
            // It runs now, so nothing is green by the others alone.
            Ok(Retry::Started | Retry::Already) => {
                checked.state = match checked.state {
                    BranchState::Known(Verdict { failed, passed, .. }) if failed.is_empty() => {
                        BranchState::Open(passed)
                    }
                    BranchState::Nothing => BranchState::Open(Vec::new()),
                    state => state,
                };
            }
            Ok(Retry::Refused) => {
                problems.push(format!(
                    "the job {job}, which the forge itself failed, can't be run again"
                ));
            }
            Err(failure) => {
                let why = failure.detail;
                problems.push(format!("the job {job} can't be run again: {why}"));
            }
        }
    }
    checked
}

/// Read main, and what of it can't be read. `None` when a run changed since
/// `runs` were read.
async fn read_main(
    forge: &dyn RepairForge,
    runs: &[PushRun],
    claim: Option<&Claim>,
    purpose: Use,
) -> Result<Option<(Read, Option<String>)>, Failure> {
    let incidents = claim.iter().flat_map(|claim| &claim.incidents);
    let named: BTreeSet<&str> = incidents
        .flat_map(|one| one.workflows.keys())
        .map(String::as_str)
        .collect();
    let (mut greens, mut reds) = (Vec::new(), Vec::new());
    // Something has no result, and a claim waits for that or nothing is green.
    let (mut is_unknown, mut is_open) = (false, false);
    let mut workflows: Vec<&str> = Vec::new();
    for own in runs {
        if !workflows.contains(&&*own.run.workflow_name) {
            workflows.push(&own.run.workflow_name);
        }
    }
    let (mut endless, mut problems) = (None, Vec::new());
    for workflow in workflows {
        let own = runs.iter().map(|own| &own.run);
        let own = own.filter(|run| run.workflow_name == workflow);
        let own = own.cloned().collect();
        let answer = read_workflow(forge, own, claim.is_some(), purpose, &mut problems).await;
        let answer = match answer {
            // What another workflow says of its own failures stands without it.
            Err(failure) if failure.kind == FailureKind::Contradicted => {
                endless.get_or_insert(failure);
                continue;
            }
            answer => answer?,
        };
        match answer {
            None => return Ok(None),
            Some(Read::NoRuns) => {}
            Some(Read::Unknown) => {
                is_open = true;
                is_unknown |= named.contains(workflow);
            }
            Some(Read::Green(green)) => greens.push(*green),
            Some(Read::Red(red)) => reds.extend(red),
        }
    }
    // Checks that can't be read say nothing, and nobody's work waits for them.
    let is_named = named.contains(CHECKS);
    let reach = if is_named {
        Reach::Whole
    } else {
        Reach::Newest
    };
    let checked = read_checks(forge, reach, purpose, &mut problems).await;
    let Checked {
        state,
        unread,
        names,
        ..
    } = checked;
    match state {
        BranchState::Known(verdict) if !verdict.failed.is_empty() => {
            // Each commit is a reading of its own: only those that have a repair
            // say anything about it.
            for failed in verdict.failed.chunk_by(|one, two| one.commit == two.commit) {
                reds.push(red_checks(forge, failed).await?);
            }
        }
        BranchState::Known(Verdict { passed, .. }) | BranchState::Open(passed) if is_named => {
            // With a part unread, one may be there that isn't among the names.
            let all = unread.is_none().then_some(&names);
            let proof = claim.and_then(|claim| proof(claim, &passed, all));
            is_unknown |= proof.is_none();
            greens.extend(proof);
        }
        BranchState::Known(Verdict { commit, ended, .. }) => {
            greens.push(green_checks(vec![commit], ended));
        }
        BranchState::Open(_) => is_open = true,
        BranchState::Nothing if is_named => {
            let all = unread.is_none().then_some(&names);
            let proof = claim.and_then(|claim| proof(claim, &[], all));
            is_unknown |= proof.is_none();
            greens.extend(proof);
        }
        BranchState::Nothing => {}
    }
    is_unknown |= is_open && greens.is_empty();
    match endless {
        // Nothing is green or unknown by the others alone.
        Some(failure) if reds.is_empty() => return Err(failure),
        Some(failure) => problems.push(failure.detail),
        None => {}
    }
    problems.extend(unread);
    let unread = (!problems.is_empty()).then(|| problems.join("; "));
    if !reds.is_empty() {
        reds.sort_by_key(|red| red.keys.is_none());
        return Ok(Some((Read::Red(reds), unread)));
    }
    if is_unknown {
        return Ok(Some((Read::Unknown, unread)));
    }
    let read = all_green(greens, &named).map_or(Read::NoRuns, |green| Read::Green(Box::new(green)));
    Ok(Some((read, unread)))
}

/// The checks of a commit as the one run that a claim keeps of a workflow.
fn checks_run(commit: &str, ended: u64, conclusion: &str) -> WorkflowRun {
    WorkflowRun {
        database_id: ended,
        status: "completed".to_owned(),
        conclusion: Some(conclusion.to_owned()),
        head_sha: commit.to_owned(),
        event: "push".to_owned(),
        workflow_name: CHECKS.to_owned(),
        attempt: 1,
    }
}

/// The newer good results of the checks that `claim` names, `None` while one of
/// them has none. What other checks say proves nothing about these. Nothing
/// proves the repair of one that is not among `names`, all that the branch has.
fn proof(claim: &Claim, passed: &[Passed], names: Option<&BTreeSet<String>>) -> Option<Green> {
    let mut all: Vec<&Passed> = Vec::new();
    let (mut lost, mut own) = (BTreeSet::new(), BTreeMap::new());
    let incidents = claim.incidents.iter();
    for incident in incidents.filter(|one| one.workflows.contains_key(CHECKS)) {
        let first = all.len();
        // One that is of a named workflow too has that workflow's own proof.
        for failure in incident.failures.iter().filter(|own| own.is_named(NAMED)) {
            let before = all.len();
            all.extend(passed.iter().filter(|own| failure.is_of(&own.name)));
            if all.len() > before {
                continue;
            }
            if names?.iter().any(|name| failure.is_of(name)) {
                return None;
            }
            lost.insert(incident.id.clone());
        }
        if let Some(ended) = all[first..].iter().map(|own| own.ended).min() {
            let commits = all[first..].iter().map(|own| own.commit.clone());
            own.insert(incident.id.clone(), (commits.collect(), ended));
        }
    }
    if all.is_empty() {
        all.extend(passed.first().filter(|_| !lost.is_empty()));
    }
    let Some(ended) = all.iter().map(|own| own.ended).min() else {
        // No check is left that could be good. The claim needs a commit to be
        // written at, and it has that one.
        let gone = (claim.incidents.iter()).find(|one| lost.contains(&one.id))?;
        let run = checks_run(&gone.first_red, 0, "success");
        return Some(Green {
            run,
            lost,
            ..green_checks(Vec::new(), 0)
        });
    };
    let commits: BTreeSet<_> = all.iter().map(|own| &own.commit).collect();
    // The newest first, as far as the forge's order tells.
    let order = passed.iter().map(|own| &own.commit);
    let mut ordered: Vec<String> = Vec::new();
    for commit in order.filter(|own| commits.contains(own)) {
        if !ordered.contains(commit) {
            ordered.push(commit.clone());
        }
    }
    Some(Green {
        lost,
        own,
        ..green_checks(ordered, ended)
    })
}

/// The checks as good at `commits`, the last of which the claim keeps.
fn green_checks(commits: Vec<String>, ended: u64) -> Green {
    let last = commits.last().map_or("", String::as_str);
    Green {
        run: checks_run(last, ended, "success"),
        commits,
        lost: BTreeSet::new(),
        own: BTreeMap::new(),
        retried: false,
        beside: Vec::new(),
        failed_before: Vec::new(),
    }
}

/// The checks that `failed` at one commit.
async fn red_checks(forge: &dyn RepairForge, failed: &[Failed]) -> Result<Red, Failure> {
    let (mut log, mut is_unread) = (String::new(), false);
    for Failed { check, .. } in failed {
        if is_readable(&check.name) {
            // Its name says enough.
            let text = forge.check_log(check).await.unwrap_or_else(|_| {
                is_unread = true;
                None
            });
            let text = text.unwrap_or_default();
            log.extend(
                text.lines()
                    .map(|line| format!("{}\t-\t{line}\n", name_of(check))),
            );
        }
    }
    let names: Vec<_> = failed.iter().map(|own| name_of(&own.check)).collect();
    let commit = failed.first().map_or("", |own| &own.commit);
    let last = failed.iter().map(|own| ended(&own.check)).max();
    Ok(Red {
        found: RedRun {
            run: checks_run(commit, last.unwrap_or(0), "failure"),
            first_red: commit.to_owned(),
            last_green: None,
        },
        keys: Some(failure_keys(&names, &log)),
        is_unread,
    })
}

/// What a job about secrets writes isn't even read.
fn is_readable(job: &str) -> bool {
    !job.to_ascii_lowercase().contains("secret")
}

/// The `greens` as one. The run that is shown as the proof is of a workflow that
/// `named` main red, if there is one.
fn all_green(mut greens: Vec<Green>, named: &BTreeSet<&str>) -> Option<Green> {
    greens.sort_by_key(|green| !named.contains(green.run.workflow_name.as_str()));
    let mut greens = greens.into_iter();
    let mut all = greens.next()?;
    all.beside = greens.collect();
    for green in &mut all.beside {
        all.failed_before.append(&mut green.failed_before);
    }
    let newest = |run: &WorkflowRun| std::cmp::Reverse(run.database_id);
    all.failed_before.sort_by_key(newest);
    Some(all)
}

/// [`MainState`] with what failed in a red run.
enum Settled {
    Red(RedRun, Seen, Vec<FailedJob>),
    /// Any state but red.
    Other(MainState),
}

/// The state by the `runs` of one workflow, without those that say nothing.
async fn settled(forge: &dyn RepairForge, mut runs: Vec<WorkflowRun>) -> Result<Settled, Failure> {
    let had_runs = !runs.is_empty();
    loop {
        let red = match main_state(&runs) {
            MainState::Red(red) => red,
            MainState::NoRuns if had_runs => return Ok(Settled::Other(MainState::Unknown)),
            other => return Ok(Settled::Other(other)),
        };
        if red.is_final() {
            let seen = Seen::from(&red);
            let jobs = forge.failed_jobs(seen).await?.jobs;
            return Ok(Settled::Red(red, seen, jobs));
        }
        if let Some((seen, jobs)) = failed_before(forge, &red.run, red.run.attempt).await? {
            return Ok(Settled::Red(red, seen, jobs));
        }
        // It was cancelled before it was tried again, so it says nothing.
        runs.retain(|run| run.database_id != red.run.database_id);
    }
}

/// Read main by the `runs` of one workflow, `None` when one changed since.
async fn read_workflow(
    forge: &dyn RepairForge,
    runs: Vec<WorkflowRun>,
    is_claimed: bool,
    purpose: Use,
    problems: &mut Vec<String>,
) -> Result<Option<Read>, Failure> {
    let (mut red, seen, jobs) = match settled(forge, runs).await? {
        Settled::Red(red, seen, jobs) => (red, seen, jobs),
        Settled::Other(MainState::Green {
            run,
            mut failed_before,
        }) => {
            if run.attempt > 1 {
                failed_before.insert(0, run.clone());
            }
            let green = Green {
                commits: vec![run.head_sha.clone()],
                lost: BTreeSet::new(),
                own: BTreeMap::new(),
                // It matters to a claim alone.
                retried: is_claimed && is_retried(forge, &run).await?,
                beside: Vec::new(),
                run,
                failed_before,
            };
            return Ok(Some(Read::Green(Box::new(green))));
        }
        Settled::Other(MainState::NoRuns) => return Ok(Some(Read::NoRuns)),
        Settled::Other(_) => return Ok(Some(Read::Unknown)),
    };
    if purpose == Use::Look || !red.run.status.eq_ignore_ascii_case("completed") {
        return Ok(Some(Read::Red(vec![Red::tried_again(red)])));
    }
    if red.run.attempt == 1 && only_infra(&jobs) {
        match forge.retry(seen).await? {
            Retry::Started => {
                // Nothing is decided before the new attempt ends.
                red.run.attempt += 1;
                "queued".clone_into(&mut red.run.status);
                red.run.conclusion = None;
                return Ok(Some(Read::Red(vec![Red::tried_again(red)])));
            }
            Retry::Already => return Ok(None),
            // Then somebody has to look at it.
            Retry::Refused => {}
        }
    }
    let (keys, is_unread) = match keys_of(forge, seen, &jobs).await {
        Ok(keys) => (keys, false),
        // That they failed is known, and their names say enough (#10537).
        Err(failure) => {
            let workflow = &red.run.workflow_name;
            let why = format!("the log of {workflow} can't be read: {}", failure.detail);
            problems.push(why);
            (failure_keys(&names_of(&jobs), ""), true)
        }
    };
    let red = Red {
        found: red,
        keys: Some(keys),
        is_unread,
    };
    Ok(Some(Read::Red(vec![red])))
}

/// The record with what GitHub says about the change that it waits for.
async fn settle(forge: &dyn RepairForge, mut claim: Claim, me: &Me<'_>) -> Result<Claim, Failure> {
    let (change, submitted, taken) = match &claim.repair {
        Repair::Waiting { change, taken } => (change.clone(), false, *taken),
        Repair::Submitted { change } => (change.clone(), true, false),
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
        // Its living owner works on it, and has it reviewed again.
        ChangeNow::Open { head } if (taken || submitted) && !left => {
            let change = Change { head, ..change };
            claim.repair = Repair::Waiting {
                change,
                taken: true,
            };
        }
        // It isn't the reviewed change any more, so a new one is made.
        ChangeNow::Open { .. } | ChangeNow::Merged { .. } | ChangeNow::Closed => {
            claim.start_over();
        }
    }
    Ok(claim)
}

#[cfg(test)]
pub(super) mod tests;
