//! Keeps the issues about a red default branch in step with the claim, and
//! reports what turned green without a repair.

use super::{
    MAX_FAILURE_KEYS, MainState, SCAN_JOB, alert_keys,
    checks::CHECKS,
    claim::{Claim, ClaimWrite, Ended, Failure as Broken, Incident, Seen, short_hash},
    enter::{KnownIssue, RepairForge, TRIES, keys_of, only_infra, parsed, write},
    issue::{self, Kind},
    main_state,
};
use crate::{WorkflowRun, implement_epic::forge::Failure};
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

/// The most attempts that one call reports. The next call goes on.
const REPORTS: usize = 3;
/// The most attempts whose jobs one call reads for that.
const LOOKS: usize = 10;

/// Bring the issues of `claim` up to date, and return the record that is there
/// afterwards. `token` is that of the session, and `known` any commit.
///
/// Each step can be done twice, so a crash or another session does no harm.
pub(super) async fn update(
    forge: &dyn RepairForge,
    claim: &Claim,
    token: &str,
    known: &str,
) -> Result<Option<Claim>, Failure> {
    let is_mine = |claim: &Claim| claim.is_owned_by(token);
    if claim.ended.is_empty() && !is_mine(claim) {
        return Ok(Some(claim.clone()));
    }
    let mut now = Some(claim.clone());
    for _ in 0..TRIES {
        let stored = forge.read_claim().await?;
        now = parsed(stored.as_ref())?;
        let (Some(stored), Some(before)) = (stored, now.clone()) else {
            return Ok(None);
        };
        let mut next = before.clone();
        let mut all = None;
        for ended in &next.ended {
            end(forge, &mut all, ended).await?;
        }
        next.ended.clear();
        // The owner alone files an issue for what is to be repaired.
        if is_mine(&next) {
            name_issues(forge, &mut all, &mut next.incidents).await?;
        }
        if next == before {
            return Ok(now);
        }
        let next = Some(next).filter(|next| !next.is_empty());
        match write(forge, Some(&stored.commit), next.as_ref(), known).await? {
            ClaimWrite::Written | ClaimWrite::Gone => return Ok(next),
            ClaimWrite::Lost | ClaimWrite::Refused(_) => {}
        }
    }
    Ok(now)
}

/// `issues` without twins, the first of which stays.
///
/// Two sessions can file one issue at the same moment, and one of them can end
/// before it looks again. So the later ones are closed whenever they are seen.
async fn without_twins(
    forge: &dyn RepairForge,
    mut issues: Vec<KnownIssue>,
) -> Result<Vec<KnownIssue>, Failure> {
    issues.sort_by_key(|own| own.number);
    issues.dedup_by_key(|own| own.number);
    let mut unique = BTreeMap::new();
    for own in issues {
        let marker = own.body.lines().next().unwrap_or_default().to_owned();
        match unique.entry(marker) {
            Entry::Vacant(place) => {
                place.insert(own);
            }
            Entry::Occupied(first) if own.open => {
                let comment = format!("Another session filed #{} for this.", first.get().number);
                forge.close_issue(own.number, false, &comment).await?;
            }
            Entry::Occupied(_) => {}
        }
    }
    Ok(unique.into_values().collect())
}

/// The issue of `incident` among `all`, which are read when they weren't yet.
async fn find(
    forge: &dyn RepairForge,
    all: &mut Option<Vec<KnownIssue>>,
    incident: &Incident,
) -> Result<Option<KnownIssue>, Failure> {
    if all.is_none() {
        *all = Some(without_twins(forge, forge.issues().await?).await?);
    }
    let mut all = all.iter().flatten();
    Ok(all.find(|own| is_of(own, incident)).cloned())
}

fn is_of(own: &KnownIssue, incident: &Incident) -> bool {
    own.body.starts_with(&issue::marker(&incident.id))
}

/// The text that names the failures of `incident` that its issue doesn't name.
fn missing_lines(own: &KnownIssue, incident: &Incident) -> String {
    let named = issue::failures(&own.body);
    let is_missing = |failure: &&Broken| !named.iter().any(|named| named.names(failure));
    let missing = incident.failures.iter().filter(is_missing);
    let lines: String = missing.map(issue::failure_line).collect();
    if lines.is_empty() {
        lines
    } else {
        format!("\n**Failed too**\n\n{lines}\n")
    }
}

/// Give each incident an issue that names all its failures.
async fn name_issues(
    forge: &dyn RepairForge,
    all: &mut Option<Vec<KnownIssue>>,
    incidents: &mut [Incident],
) -> Result<(), Failure> {
    for incident in incidents {
        let recorded = match incident.issue {
            Some(number) => forge.issue(number).await?,
            None => None,
        };
        // A number whose issue isn't larch's any more is as good as none.
        let Some(own) = recorded.filter(|own| is_of(own, incident)) else {
            incident.issue = Some(match find(forge, all, incident).await? {
                Some(own) => own.number,
                None => file(forge, Kind::Emergency, incident).await?,
            });
            continue;
        };
        let more = missing_lines(&own, incident);
        // What has no room in the body would be a new comment each time.
        let has_room = own.body.len() + more.len() <= issue::MAX_BODY;
        if own.open && has_room && !more.is_empty() {
            forge.add_to_issue(own.number, None, &more).await?;
        }
    }
    Ok(())
}

/// File the issue of `incident`, or find the one that somebody else filed.
async fn file(forge: &dyn RepairForge, kind: Kind, incident: &Incident) -> Result<u64, Failure> {
    let first = async || {
        let newest = without_twins(forge, forge.newest_issues().await?).await?;
        let own = newest.into_iter().find(|own| is_of(own, incident));
        Ok::<_, Failure>(own.map(|own| own.number))
    };
    if let Some(number) = first().await? {
        return Ok(number);
    }
    let title = issue::title(kind, incident);
    let body = issue::body(kind, incident, forge.repository());
    let number = forge.create_issue(&title, &body).await?;
    Ok(first().await?.unwrap_or(number))
}

/// Let the issue of an incident say that it is over.
async fn end(
    forge: &dyn RepairForge,
    all: &mut Option<Vec<KnownIssue>>,
    ended: &Ended,
) -> Result<(), Failure> {
    let Ended { incident, proof } = ended;
    // The record may lack its number, and the list may be cut.
    let mut own = find(forge, all, incident).await?;
    if let (None, Some(number)) = (&own, incident.issue) {
        let recorded = forge.issue(number).await?;
        own = recorded.filter(|own| is_of(own, incident));
    }
    let Some(own) = own else {
        // A proven repair needs no new issue. But a failure must not vanish.
        if proof.is_none() {
            file(forge, Kind::Unrepaired, incident).await?;
        }
        return Ok(());
    };
    // What failed after somebody closed it is reported attempt by attempt.
    if !own.open && proof.is_none() {
        return Ok(());
    }
    let mut more = missing_lines(&own, incident);
    if !issue::runs(&own.body).contains(&incident.seen) {
        more.push_str(&issue::seen_line(incident, forge.repository()));
    }
    let Some(green) = proof else {
        let opening = issue::opening(Kind::Unrepaired);
        if !own.body.contains(opening.trim_end()) {
            let title = issue::title(Kind::Unrepaired, incident);
            let more = format!("\n{opening}{more}");
            forge.add_to_issue(own.number, Some(&title), &more).await?;
        }
        return Ok(());
    };
    if !more.is_empty() {
        forge.add_to_issue(own.number, None, &more).await?;
    }
    if !own.open {
        return Ok(());
    }
    let how = if incident.merge_commits.is_empty() {
        "GitHub itself had failed, and the same run succeeded when it was tried again".to_owned()
    } else {
        format!("Repaired by {}", incident.merge_commits.join(", "))
    };
    let repository = forge.repository();
    let green = if incident.workflows.contains_key(CHECKS.name) {
        CHECKS.name.to_owned()
    } else {
        format!("https://github.com/{repository}/actions/runs/{green}")
    };
    let comment = format!("{how}. Green: {green}");
    forge.close_issue(own.number, true, &comment).await
}

/// Report the failures of `runs`, oldest first, which are green or behind a
/// green one. `reported` holds the attempts that are dealt with.
pub(super) async fn report(
    forge: &dyn RepairForge,
    runs: &[&WorkflowRun],
    reported: &mut BTreeSet<Seen>,
) -> Result<(), Failure> {
    let mut known = None;
    let (mut looks, mut left) = (LOOKS, REPORTS);
    for run in runs {
        for attempt in 1..=run.attempt {
            let seen = Seen {
                run: run.database_id,
                attempt,
            };
            let is_over = attempt < run.attempt || run.status.eq_ignore_ascii_case("completed");
            if !is_over || reported.contains(&seen) {
                continue;
            }
            if looks == 0 || left == 0 {
                return Ok(());
            }
            looks -= 1;
            let jobs = forge.failed_jobs(seen).await?;
            let is_failure = |conclusion: &str| {
                ["failure", "timed_out", "startup_failure"].contains(&conclusion)
            };
            // Without a failed job it was green or cancelled, unless it failed
            // before it had a job.
            let is_jobless =
                attempt == run.attempt && run.conclusion.as_deref().is_some_and(is_failure);
            if only_infra(&jobs) || (jobs.is_empty() && !is_jobless) {
                reported.insert(seen);
                continue;
            }
            left -= 1;
            let keys = keys_of(forge, seen, &jobs).await?;
            let failures = keys.iter().map(Broken::from).collect();
            if known.is_none() {
                known = Some(without_twins(forge, forge.issues().await?).await?);
            }
            let known = known.get_or_insert_default();
            report_one(forge, known, &run.head_sha, seen, failures).await?;
            reported.insert(seen);
        }
    }
    Ok(())
}

/// File one ordinary issue for the alerts of the newest of the `scans` that no
/// issue names. One that was closed lately counts too: each scan names an alert
/// again until somebody dismisses it. One that is still open long after is worth
/// a new issue.
pub(super) async fn report_alerts(
    forge: &dyn RepairForge,
    scans: &[WorkflowRun],
    reported: &mut BTreeSet<Seen>,
) -> Result<(), Failure> {
    let MainState::Red(red) = main_state(scans) else {
        return Ok(());
    };
    let seen = Seen::from(&red);
    if !red.is_final() || reported.contains(&seen) {
        return Ok(());
    }
    let mut jobs = forge.failed_jobs(seen).await?;
    jobs.retain(|job| job.name == SCAN_JOB && !job.is_infra);
    if !jobs.is_empty() {
        let log = forge.log(seen, &[SCAN_JOB.to_owned()]).await?;
        let keys = alert_keys(&log.unwrap_or_default());
        let mut failures: Vec<_> = keys.iter().map(Broken::from).collect();
        if !failures.is_empty() {
            for own in without_twins(forge, forge.issues().await?).await? {
                let named = issue::failures(&own.body);
                failures.retain(|failure| !named.iter().any(|named| named.names(failure)));
            }
        }
        // The next red scan names the others again.
        failures.truncate(MAX_FAILURE_KEYS);
        if !failures.is_empty() {
            let incident = incident(&red.first_red, seen, failures, "alerts");
            file(forge, Kind::Alerts, &incident).await?;
        }
    }
    reported.insert(seen);
    Ok(())
}

/// What nobody repairs, for its issue. By `of` and the failures every machine
/// gives it the same id, so each finds what another one filed.
fn incident(commit: &str, seen: Seen, failures: Vec<Broken>, of: &str) -> Incident {
    let tokens: Vec<_> = failures.iter().map(Broken::token).collect();
    Incident {
        id: short_hash(&format!("{of} {}", tokens.join(" "))),
        issue: None,
        failures,
        seen,
        first_red: commit.to_owned(),
        last_green: None,
        began: seen.run,
        in_repair: false,
        merge_commits: Vec::new(),
        workflows: BTreeMap::new(),
    }
}

/// File one ordinary issue for those of `failures` that no issue knows, and add
/// the run to the issues that know the others.
async fn report_one(
    forge: &dyn RepairForge,
    known: &mut Vec<KnownIssue>,
    commit: &str,
    seen: Seen,
    mut failures: Vec<Broken>,
) -> Result<(), Failure> {
    let line = issue::run_line(seen, forge.repository());
    for own in known.iter_mut() {
        let named = issue::failures(&own.body);
        let runs = issue::runs(&own.body);
        // A closed issue knows nothing about what failed after its last run.
        if !own.open && runs.iter().all(|own| *own < seen) {
            continue;
        }
        let before = failures.len();
        failures.retain(|failure| !named.iter().any(|named| named.names(failure)));
        if own.open && failures.len() < before && !runs.contains(&seen) {
            forge.add_to_issue(own.number, None, &line).await?;
            own.body.push_str(&line);
        }
    }
    if failures.is_empty() {
        return Ok(());
    }
    let of = format!("{} {}", seen.run, seen.attempt);
    let incident = incident(commit, seen, failures, &of);
    let number = file(forge, Kind::Unrepaired, &incident).await?;
    known.push(KnownIssue {
        number,
        open: true,
        body: issue::body(Kind::Unrepaired, &incident, forge.repository()),
    });
    Ok(())
}
