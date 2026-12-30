//! Keeps the issues about a red default branch in step with the claim, and
//! reports what turned green without a repair.

use super::{
    claim::{Claim, ClaimWrite, Ended, Failure as Broken, Incident, Seen, short_hash},
    enter::{KnownIssue, RepairForge, TRIES, keys_of, only_infra, parsed, write},
    issue::{self, Kind},
};
use crate::{WorkflowRun, implement_epic::forge::Failure};
use std::collections::BTreeSet;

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
        for ended in &next.ended {
            end(forge, ended).await?;
        }
        next.ended.clear();
        // The owner alone files an issue for what is to be repaired.
        if is_mine(&next) {
            name_issues(forge, &mut next.incidents).await?;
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

/// Those of `issues` with the marker of `incident`, the first one first.
fn own(issues: Vec<KnownIssue>, incident: &Incident) -> Vec<KnownIssue> {
    let marker = issue::marker(&incident.id);
    let mut own: Vec<_> = issues
        .into_iter()
        .filter(|own| own.body.contains(&marker))
        .collect();
    own.sort_by_key(|own| own.number);
    own.dedup_by_key(|own| own.number);
    own
}

/// The issue of `incident` among `issues`: the first with its marker.
///
/// Two sessions can file it at the same moment, and one of them can end before
/// it looks again, so the later ones are closed whenever they are seen.
async fn one_of(
    forge: &dyn RepairForge,
    issues: Vec<KnownIssue>,
    incident: &Incident,
) -> Result<Option<KnownIssue>, Failure> {
    let mut own = own(issues, incident).into_iter();
    let Some(first) = own.next() else {
        return Ok(None);
    };
    for later in own.filter(|own| own.open) {
        let comment = format!("Another session filed #{} for this.", first.number);
        forge.close_issue(later.number, false, &comment).await?;
    }
    Ok(Some(first))
}

/// Give each incident an issue that names all its failures.
async fn name_issues(forge: &dyn RepairForge, incidents: &mut [Incident]) -> Result<(), Failure> {
    for incident in incidents {
        let marker = issue::marker(&incident.id);
        let recorded = match incident.issue {
            Some(number) => forge.issue(number).await?,
            None => None,
        };
        // A number whose issue isn't larch's any more is as good as none.
        let Some(own) = recorded.filter(|own| own.body.contains(&marker)) else {
            let known = one_of(forge, forge.issues().await?, incident).await?;
            incident.issue = Some(match known {
                Some(own) => own.number,
                None => file(forge, Kind::Emergency, incident).await?,
            });
            continue;
        };
        if !own.open {
            continue;
        }
        let named = issue::failures(&own.body);
        let is_missing = |failure: &&Broken| !named.iter().any(|named| named.names(failure));
        let missing = incident.failures.iter().filter(is_missing);
        let more: String = missing.map(issue::failure_line).collect();
        if !more.is_empty() {
            let more = format!("\n**Failed too**\n\n{more}");
            forge.add_to_issue(own.number, None, &more).await?;
        }
    }
    Ok(())
}

/// File the issue of `incident`, or find the one that somebody else filed.
async fn file(forge: &dyn RepairForge, kind: Kind, incident: &Incident) -> Result<u64, Failure> {
    if let Some(own) = one_of(forge, forge.newest_issues().await?, incident).await? {
        return Ok(own.number);
    }
    let title = issue::title(kind, incident);
    let body = issue::body(kind, incident, forge.repository());
    let number = forge.create_issue(&title, &body).await?;
    let first = one_of(forge, forge.newest_issues().await?, incident).await?;
    Ok(first.map_or(number, |first| first.number))
}

/// Let the issue of an incident say that it is over.
async fn end(forge: &dyn RepairForge, ended: &Ended) -> Result<(), Failure> {
    let Ended { incident, proof } = ended;
    // The record may lack its number, or there are two of it.
    let mut known = forge.issues().await?;
    if let Some(number) = incident.issue {
        known.extend(forge.issue(number).await?);
    }
    let Some(own) = one_of(forge, known, incident).await? else {
        // A proven repair needs no new issue. But a failure must not vanish.
        if proof.is_none() {
            file(forge, Kind::Unrepaired, incident).await?;
        }
        return Ok(());
    };
    // The newest red run is named, so that no later reading takes an older one
    // for a new failure.
    let is_seen = issue::runs(&own.body).contains(&incident.seen);
    let seen = if is_seen {
        String::new()
    } else {
        issue::run_line(incident.seen, forge.repository())
    };
    let Some(green) = proof else {
        let opening = issue::opening(Kind::Unrepaired);
        if own.open && !own.body.contains(opening.trim_end()) {
            let title = issue::title(Kind::Unrepaired, incident);
            let more = format!("\n{opening}\n{seen}");
            forge.add_to_issue(own.number, Some(&title), &more).await?;
        }
        return Ok(());
    };
    if !seen.is_empty() {
        forge.add_to_issue(own.number, None, &seen).await?;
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
    let comment = format!("{how}. Green: https://github.com/{repository}/actions/runs/{green}");
    forge.close_issue(own.number, true, &comment).await
}

/// Report the failures of `runs`, oldest first, which are green or behind a
/// green one. `reported` holds the attempts that are dealt with. The failures
/// of a `claim` are its owner's matter.
pub(super) async fn report(
    forge: &dyn RepairForge,
    runs: &[&WorkflowRun],
    claim: Option<&Claim>,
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
            let mut failures: Vec<_> = keys.iter().map(Broken::from).collect();
            let claimed = claim
                .iter()
                .flat_map(|claim| &claim.incidents)
                .flat_map(|incident| &incident.failures);
            failures.retain(|failure| !claimed.clone().any(|own| own.names(failure)));
            if known.is_none() {
                known = Some(forge.issues().await?);
            }
            let known = known.get_or_insert_default();
            report_one(forge, known, &run.head_sha, seen, failures).await?;
            reported.insert(seen);
        }
    }
    Ok(())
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
    let tokens: Vec<_> = failures.iter().map(Broken::token).collect();
    let incident = Incident {
        // The same from every machine, so each finds what another one filed.
        id: short_hash(&format!(
            "{} {} {}",
            seen.run,
            seen.attempt,
            tokens.join(" ")
        )),
        issue: None,
        failures,
        seen,
        first_red: commit.to_owned(),
        last_green: None,
        began: seen.run,
        in_repair: false,
        merge_commits: Vec::new(),
    };
    let number = file(forge, Kind::Unrepaired, &incident).await?;
    known.push(KnownIssue {
        number,
        open: true,
        body: issue::body(Kind::Unrepaired, &incident, forge.repository()),
    });
    Ok(())
}
