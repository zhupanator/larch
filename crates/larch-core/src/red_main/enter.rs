//! What a session does before its own work: read the default branch, and claim
//! its repair when it is red and nobody else has.

use super::{
    FailureKey, MainState, RedRun,
    claim::{
        Answer, CLAIM_STALE_AFTER_MINUTES, Change, Claim, ClaimWrite, Decision, Failure as Broken,
        Incident, Me, Reading, Repair, Seen, StoredClaim, decide, short_hash,
    },
    failure_keys,
    issue::{self, Kind},
    main_state,
};
use crate::{
    WorkflowRun,
    implement_epic::forge::{Failure, FailureKind, RunFuture},
};
use std::collections::{BTreeMap, BTreeSet};

/// How often the record is read again after somebody else changed it first.
const TRIES: usize = 5;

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
    Merged { commit: String },
    Closed,
}

/// An issue with [`issue::MARKER`] whose author may write to the repository.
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
    /// Run the failed jobs of a run again.
    fn retry(&self, run: u64) -> RunFuture<'_, ()>;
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
}

impl Entered {
    const fn new(entry: Entry, run: Option<u64>, claim: Option<Claim>) -> Self {
        Self { entry, run, claim }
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
    let read = read_main(forge, runs).await?;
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
    let next = record.unwrap_or_else(|| claim.clone());
    let next = (next.owner.is_some() || !next.incidents.is_empty()).then_some(next);
    if next != before {
        let commit = stored.as_ref().map(|stored| stored.commit.as_str());
        let text = next.as_ref().map(rendered).transpose()?;
        match forge
            .write_claim(commit, text.as_deref(), &run.head_sha)
            .await?
        {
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
    for incident in &resolved {
        close(forge, incident, run.database_id).await?;
    }
    if !unproven.is_empty() {
        release(forge, &unproven).await?;
    }
    let entry = match answer {
        Answer::Green => Entry::Green,
        Answer::Mine => Entry::Mine,
        Answer::Verifying => Entry::Verifying,
        Answer::Claimed => Entry::Claimed,
    };
    if matches!(entry, Entry::Mine | Entry::Verifying) {
        return file_emergencies(forge, me, entry, run).await.map(Some);
    }
    if let Read::Green {
        run, failed_before, ..
    } = &read
        && entry == Entry::Green
    {
        let is_recent = |failed: &&WorkflowRun| {
            runs.iter()
                .any(|own| own.is_recent && own.run.database_id == failed.database_id)
        };
        let again = (run.attempt > 1).then_some(run);
        for failed in failed_before.iter().chain(again).filter(is_recent) {
            report(forge, failed, reported).await?;
        }
    }
    Ok(Some(Entered::new(entry, id, next)))
}

fn parsed(stored: Option<&StoredClaim>) -> Result<Option<Claim>, Failure> {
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

fn rendered(claim: &Claim) -> Result<String, Failure> {
    claim
        .render()
        .map_err(|error| Failure::new(FailureKind::Other, error.to_string()))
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

fn only_infra(jobs: &[FailedJob]) -> bool {
    !jobs.is_empty() && jobs.iter().all(|job| job.is_infra)
}

/// The failures of `jobs`, without those that were GitHub's own when others
/// were not.
async fn keys_of(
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
    let log = if names.is_empty() {
        None
    } else {
        forge.log(seen, &names).await?
    };
    Ok(failure_keys(&names, &log.unwrap_or_default()))
}

async fn read_main(forge: &dyn RepairForge, runs: &[PushRun]) -> Result<Read, Failure> {
    let mut runs: Vec<_> = runs.iter().map(|own| own.run.clone()).collect();
    loop {
        let red = match main_state(&runs) {
            MainState::NoRuns => return Ok(Read::NoRuns),
            MainState::Unknown => return Ok(Read::Unknown),
            MainState::Green {
                run,
                failed_before: earlier,
            } => {
                let failed = failed_before(forge, &run, run.attempt).await?;
                return Ok(Read::Green {
                    retried: failed.is_some_and(|(_, jobs)| only_infra(&jobs)),
                    run,
                    failed_before: earlier,
                });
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
            return Ok(Read::Red { red, keys: None });
        }
        if red.run.attempt == 1 && only_infra(&jobs) {
            match forge.retry(red.run.database_id).await {
                // Without the right to do so the failure stays as it is.
                Err(error) if error.kind == FailureKind::Denied => {}
                // Another session may have asked for it a moment ago.
                _ => return Ok(Read::Red { red, keys: None }),
            }
        }
        let keys = keys_of(forge, seen, &jobs).await?;
        return Ok(Read::Red {
            red,
            keys: Some(keys),
        });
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
        ChangeNow::Merged { commit } => {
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
        ChangeNow::Open { .. } | ChangeNow::Closed => {
            claim.repair = Repair::Working;
            claim.generation = claim.generation.saturating_add(1);
            for incident in &mut claim.incidents {
                incident.in_repair = false;
            }
        }
    }
    Ok(claim)
}

/// Give each incident of this session's claim an issue that names all its
/// failures. The owner alone does this, so there is one issue.
async fn file_emergencies(
    forge: &dyn RepairForge,
    me: &Me<'_>,
    entry: Entry,
    run: &WorkflowRun,
) -> Result<Entered, Failure> {
    let id = Some(run.database_id);
    let mut filed: BTreeMap<String, u64> = BTreeMap::new();
    for _ in 0..TRIES {
        let stored = forge.read_claim().await?;
        let claim = parsed(stored.as_ref())?;
        let is_mine = |claim: &Claim| {
            let owner = claim.owner.as_ref();
            owner.is_some_and(|owner| owner.token == me.token)
        };
        let (Some(stored), Some(mut claim)) = (stored, claim.clone().filter(is_mine)) else {
            return Ok(Entered::new(Entry::Claimed, id, claim));
        };
        let known = forge.issues().await?;
        let mut changed = false;
        for incident in &mut claim.incidents {
            let marker = issue::marker(&incident.id);
            let own = known.iter().find(|issue| issue.body.contains(&marker));
            let number = incident
                .issue
                .or_else(|| filed.get(&incident.id).copied())
                .or_else(|| own.map(|issue| issue.number));
            if let Some(number) = number {
                if let Some(own) = own.filter(|own| own.open) {
                    let named = issue::failures(&own.body);
                    let missing = |failure: &&Broken| {
                        !named.iter().any(|named| named.token() == failure.token())
                    };
                    let more: String = incident
                        .failures
                        .iter()
                        .filter(missing)
                        .map(issue::failure_line)
                        .collect();
                    if !more.is_empty() {
                        let more = format!("\n**Failed too**\n\n{more}");
                        forge.add_to_issue(own.number, None, &more).await?;
                    }
                }
                changed |= incident.issue != Some(number);
                incident.issue = Some(number);
                continue;
            }
            let title = issue::title(Kind::Emergency, incident);
            let body = issue::body(Kind::Emergency, incident, forge.repository());
            let number = forge.create_issue(&title, &body).await?;
            filed.insert(incident.id.clone(), number);
            incident.issue = Some(number);
            changed = true;
        }
        if !changed {
            return Ok(Entered::new(entry, id, Some(claim)));
        }
        let text = rendered(&claim)?;
        match forge
            .write_claim(Some(&stored.commit), Some(&text), &run.head_sha)
            .await?
        {
            ClaimWrite::Written => return Ok(Entered::new(entry, id, Some(claim))),
            ClaimWrite::Lost | ClaimWrite::Gone => {}
            ClaimWrite::Refused(detail) => return Err(Failure::new(FailureKind::Denied, detail)),
        }
    }
    Err(Failure::new(
        FailureKind::Conflict,
        "other sessions kept changing the claim on main's repair",
    ))
}

/// Close the issue of a repaired incident. Its body names the newest red run,
/// so that no later reading takes an older one for a new failure.
async fn close(forge: &dyn RepairForge, incident: &Incident, green: u64) -> Result<(), Failure> {
    let Some(number) = incident.issue else {
        return Ok(());
    };
    let seen = issue::run_line(incident.seen, forge.repository());
    forge.add_to_issue(number, None, &seen).await?;
    let how = if incident.merge_commits.is_empty() {
        "GitHub itself had failed, and the same run succeeded when it was tried again".to_owned()
    } else {
        format!("Repaired by {}", incident.merge_commits.join(", "))
    };
    let comment = format!(
        "{how}. Green: https://github.com/{}/actions/runs/{green}",
        forge.repository()
    );
    forge.close_issue(number, true, &comment).await
}

/// Leave the issues of incidents that nobody repairs any more open, and say so.
async fn release(forge: &dyn RepairForge, incidents: &[Incident]) -> Result<(), Failure> {
    let known = forge.issues().await?;
    for incident in incidents {
        let marker = issue::marker(&incident.id);
        let own = known.iter().find(|issue| issue.body.contains(&marker));
        let title = issue::title(Kind::Unrepaired, incident);
        let Some(number) = incident.issue.or_else(|| own.map(|issue| issue.number)) else {
            let body = issue::body(Kind::Unrepaired, incident, forge.repository());
            forge.create_issue(&title, &body).await?;
            continue;
        };
        let opening = issue::opening(Kind::Unrepaired);
        // Done before, by a session whose removal of the record was in doubt.
        if own.is_some_and(|own| own.body.contains(opening.trim_end())) {
            continue;
        }
        let seen = issue::run_line(incident.seen, forge.repository());
        let more = format!("\n{opening}\n{seen}");
        forge.add_to_issue(number, Some(&title), &more).await?;
    }
    Ok(())
}

/// File one ordinary issue for the failures of `run` that no issue knows, or
/// add the run to the issues that know them.
async fn report(
    forge: &dyn RepairForge,
    run: &WorkflowRun,
    reported: &mut BTreeSet<Seen>,
) -> Result<(), Failure> {
    let newest = Seen {
        run: run.database_id,
        attempt: run.attempt,
    };
    if reported.contains(&newest) {
        return Ok(());
    }
    let failed = failed_before(forge, run, run.attempt.saturating_add(1)).await?;
    let (seen, jobs) = failed.unwrap_or((newest, Vec::new()));
    let is_failure =
        |conclusion: &str| ["failure", "timed_out", "startup_failure"].contains(&conclusion);
    // Without a failed job it was cancelled, unless it never had a job.
    let is_cancelled = jobs.is_empty() && !run.conclusion.as_deref().is_some_and(is_failure);
    if is_cancelled || only_infra(&jobs) {
        reported.insert(newest);
        return Ok(());
    }
    let mut failures: Vec<Broken> = keys_of(forge, seen, &jobs)
        .await?
        .iter()
        .map(Broken::from)
        .collect();
    let line = issue::run_line(seen, forge.repository());
    for known in forge.issues().await? {
        let named = issue::failures(&known.body);
        let runs = issue::runs(&known.body);
        // A closed issue knows nothing about what failed after its last run.
        if !known.open && runs.iter().all(|own| own.run < seen.run) {
            continue;
        }
        let before = failures.len();
        failures.retain(|failure| !named.iter().any(|named| named.meets(failure)));
        if known.open && failures.len() < before && !runs.contains(&seen) {
            forge.add_to_issue(known.number, None, &line).await?;
        }
    }
    if !failures.is_empty() {
        file_unrepaired(forge, run, seen, failures).await?;
    }
    reported.insert(newest);
    Ok(())
}

async fn file_unrepaired(
    forge: &dyn RepairForge,
    run: &WorkflowRun,
    seen: Seen,
    failures: Vec<Broken>,
) -> Result<(), Failure> {
    let tokens: Vec<_> = failures.iter().map(Broken::token).collect();
    let incident = Incident {
        // The same from every machine, which finds the issue of a race.
        id: short_hash(&format!("{} {}", seen.run, tokens.join(" "))),
        issue: None,
        failures,
        seen,
        first_red: run.head_sha.clone(),
        last_green: None,
        began: seen.run,
        in_repair: false,
        merge_commits: Vec::new(),
    };
    let title = issue::title(Kind::Unrepaired, &incident);
    let body = issue::body(Kind::Unrepaired, &incident, forge.repository());
    let number = forge.create_issue(&title, &body).await?;
    let marker = issue::marker(&incident.id);
    let same = |issue: &KnownIssue| issue.open && issue.body.contains(&marker);
    let known = forge.issues().await?;
    let first = known
        .iter()
        .filter(|issue| same(issue))
        .map(|issue| issue.number)
        .min();
    if let Some(first) = first.filter(|first| *first < number) {
        let comment = format!("Another session filed #{first} for this at the same moment.");
        forge.close_issue(number, false, &comment).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
