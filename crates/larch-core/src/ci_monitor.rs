//! Pure CI status classification and monitor transitions.

use crate::{CheckBucket, CheckRun, GitHubRepositoryRef, PullRequestMergeState};
use std::collections::BTreeSet;

pub const CI_POLL_INTERVAL_SECONDS: u64 = 10;
pub const CI_MAX_ITERATIONS: u64 = 50;
pub const CI_MAX_REBASES: u64 = 20;
pub const CI_MAX_FIX_ATTEMPTS: u64 = 10;
pub const CI_STATUS_FAILURE_LIMIT: u8 = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CiStatusKind {
    Pass,
    Fail,
    Pending,
    Merged,
    Error,
    NoChecks,
}

impl CiStatusKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Pending => "pending",
            Self::Merged => "merged",
            Self::Error => "error",
            Self::NoChecks => "NO_CHECKS",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "pass" => Self::Pass,
            "fail" => Self::Fail,
            "pending" => Self::Pending,
            "merged" => Self::Merged,
            "error" => Self::Error,
            "NO_CHECKS" => Self::NoChecks,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CiStatus {
    pub kind: CiStatusKind,
    pub behind_count: usize,
    pub failed_run_id: Option<String>,
    /// The failed checks so far, also while others go on.
    pub failed: Vec<FailedCheck>,
    pub unfinished: Vec<String>,
    pub unchecked: Vec<String>,
    /// What keeps a head from being merged though each check it shows is green.
    pub open_checks: Option<String>,
    pub conflicted: bool,
    pub checks_empty: bool,
    pub checks_observed: bool,
}

impl CiStatus {
    #[must_use]
    pub const fn pending() -> Self {
        Self {
            kind: CiStatusKind::Pending,
            behind_count: 0,
            failed_run_id: None,
            failed: Vec::new(),
            unfinished: Vec::new(),
            unchecked: Vec::new(),
            open_checks: None,
            conflicted: false,
            checks_empty: false,
            checks_observed: false,
        }
    }

    #[must_use]
    pub const fn error() -> Self {
        Self {
            kind: CiStatusKind::Error,
            behind_count: 0,
            failed_run_id: None,
            failed: Vec::new(),
            unfinished: Vec::new(),
            unchecked: Vec::new(),
            open_checks: None,
            conflicted: false,
            checks_empty: false,
            checks_observed: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CiDecision {
    pub action: &'static str,
    pub bail_reason: Option<&'static str>,
}

impl CiDecision {
    #[must_use]
    pub const fn action(action: &'static str) -> Self {
        Self {
            action,
            bail_reason: None,
        }
    }

    #[must_use]
    pub const fn bail(reason: &'static str) -> Self {
        Self {
            action: "bail",
            bail_reason: Some(reason),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CiCounters {
    pub iteration: u64,
    pub rebase_count: u64,
    pub fix_attempts: u64,
}

#[must_use]
pub const fn decide(status: &CiStatus, counters: CiCounters) -> CiDecision {
    match status.kind {
        CiStatusKind::Merged => return CiDecision::action("already_merged"),
        CiStatusKind::Error => return CiDecision::bail("ci-status-error"),
        CiStatusKind::Pass if status.behind_count == 0 || !status.conflicted => {
            return CiDecision::action("merge");
        }
        _ => {}
    }
    if counters.iteration >= CI_MAX_ITERATIONS {
        return CiDecision::bail("ci-timeout");
    }
    if counters.rebase_count >= CI_MAX_REBASES {
        return CiDecision::bail("ci-too-many-rebases");
    }
    if counters.fix_attempts >= CI_MAX_FIX_ATTEMPTS {
        return CiDecision::bail("fix-attempts-exhausted");
    }
    match status.kind {
        CiStatusKind::Pending | CiStatusKind::NoChecks => CiDecision::action("wait"),
        CiStatusKind::Pass => CiDecision::action("rebase"),
        CiStatusKind::Fail if status.behind_count > 0 && status.failed_run_id.is_none() => {
            CiDecision::action("rebase_then_evaluate")
        }
        CiStatusKind::Fail => CiDecision::action("evaluate_failure"),
        CiStatusKind::Merged => CiDecision::action("already_merged"),
        CiStatusKind::Error => CiDecision::bail("ci-status-error"),
    }
}

/// One failed check. The ids are those of GitHub Actions, if the check is of it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FailedCheck {
    pub name: String,
    pub url: String,
    pub run_id: Option<u64>,
    pub job_id: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CheckObservation {
    /// `Fail` or `Pass` only when every check has ended.
    pub kind: CiStatusKind,
    pub failed: Vec<FailedCheck>,
    /// The checks without a result.
    pub unfinished: Vec<String>,
    /// The checks that were skipped or cancelled.
    pub unchecked: Vec<String>,
    /// The runs of GitHub Actions that the checks are of.
    pub runs: BTreeSet<u64>,
    pub empty: bool,
}

#[must_use]
pub fn classify_checks(
    repository: &GitHubRepositoryRef,
    checks: &[CheckRun],
    empty_checks_grace: u64,
) -> CheckObservation {
    let ids = |check: &CheckRun| action_ids(repository, check.details_url.as_deref()?);
    let names = |buckets: &[CheckBucket]| {
        let of = checks
            .iter()
            .filter(|check| buckets.contains(&check.bucket));
        of.map(|check| check.name.clone()).collect::<Vec<_>>()
    };
    let failed = checks
        .iter()
        .filter(|check| check.bucket == CheckBucket::Fail);
    let mut failed: Vec<FailedCheck> = failed
        .map(|check| FailedCheck {
            name: check.name.clone(),
            url: check.details_url.clone().unwrap_or_default(),
            run_id: ids(check).map(|(run, _)| run),
            job_id: ids(check).and_then(|(_, job)| job),
        })
        .collect();
    // A gate gets its id after the jobs that it waits for.
    failed.sort_by_key(|check| check.job_id.unwrap_or(u64::MAX));
    let unfinished = names(&[CheckBucket::Pending]);
    CheckObservation {
        kind: if checks.is_empty() && empty_checks_grace > 0 {
            CiStatusKind::NoChecks
        } else if checks.is_empty() || !unfinished.is_empty() {
            CiStatusKind::Pending
        } else if failed.is_empty() {
            CiStatusKind::Pass
        } else {
            CiStatusKind::Fail
        },
        failed,
        unfinished,
        unchecked: names(&[CheckBucket::Cancel, CheckBucket::Skipping]),
        runs: checks.iter().filter_map(ids).map(|(run, _)| run).collect(),
        empty: checks.is_empty(),
    }
}

/// The run and the job that `url` names, if it is an address of GitHub Actions in
/// `repository`.
#[must_use]
pub fn action_ids(repository: &GitHubRepositoryRef, url: &str) -> Option<(u64, Option<u64>)> {
    let path = url.strip_prefix("https://github.com/")?;
    let path = path.split(['?', '#']).next()?;
    let mut parts = path.split('/');
    let (owner, name) = (parts.next()?, parts.next()?);
    let own = owner.eq_ignore_ascii_case(repository.owner())
        && name.eq_ignore_ascii_case(repository.name());
    if !own || parts.next() != Some("actions") || parts.next() != Some("runs") {
        return None;
    }
    let run = parts.next()?.parse().ok()?;
    let job = parts.next().filter(|part| *part == "job");
    let job = job.and_then(|_| parts.next()?.parse().ok());
    Some((run, job))
}

pub fn run_id_from_url(url: &str) -> Option<String> {
    let tail = url.split("/actions/runs/").nth(1)?;
    let id: String = tail.chars().take_while(char::is_ascii_digit).collect();
    (!id.is_empty()).then_some(id)
}

#[must_use]
pub const fn conflicted(merge_state: PullRequestMergeState) -> bool {
    matches!(
        merge_state,
        PullRequestMergeState::Dirty | PullRequestMergeState::Unknown
    )
}

/// Track consecutive status failures with the legacy third-failure bail.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StatusFailureState {
    failures: u8,
}

impl StatusFailureState {
    /// Record one status observation, degrading transient errors to pending.
    ///
    /// # Errors
    /// Returns the legacy bail decision after three consecutive status errors.
    pub fn observe(&mut self, mut status: CiStatus) -> Result<CiStatus, CiDecision> {
        if status.kind != CiStatusKind::Error {
            self.failures = 0;
            return Ok(status);
        }
        self.failures = self.failures.saturating_add(1);
        if self.failures >= CI_STATUS_FAILURE_LIMIT {
            return Err(CiDecision::bail("ci-status-stale"));
        }
        status.kind = CiStatusKind::Pending;
        Ok(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[rustfmt::skip]
    fn status(kind: CiStatusKind, behind: usize, conflicted: bool) -> CiStatus { CiStatus { kind, behind_count: behind, failed_run_id: None, open_checks: None, failed: Vec::new(), unfinished: Vec::new(), unchecked: Vec::new(), conflicted, checks_empty: false, checks_observed: true } }

    #[test]
    #[rustfmt::skip]
    fn decision_matrix_preserves_pending_and_conflicted_transitions() {
        let counters = CiCounters { iteration: 0, rebase_count: 0, fix_attempts: 0 };
        for (kind, conflicted, expected) in [
            (CiStatusKind::Pending, false, "wait"),
            (CiStatusKind::Pass, true, "rebase"),
            (CiStatusKind::Pass, false, "merge"),
            (CiStatusKind::Fail, false, "rebase_then_evaluate"),
        ] {
            assert_eq!(decide(&status(kind, 2, conflicted), counters).action, expected);
        }
    }

    #[test]
    #[rustfmt::skip]
    fn limits_apply_after_an_immediately_mergeable_status() {
        let counters = CiCounters { iteration: CI_MAX_ITERATIONS, rebase_count: CI_MAX_REBASES, fix_attempts: CI_MAX_FIX_ATTEMPTS };
        assert_eq!(decide(&status(CiStatusKind::Pass, 0, false), counters).action, "merge");
        assert_eq!(decide(&status(CiStatusKind::Pending, 0, false), counters).bail_reason, Some("ci-timeout"));
    }

    #[rustfmt::skip]
    fn check(name: &str, url: &str, bucket: CheckBucket) -> CheckRun { CheckRun { name: name.to_owned(), status: String::new(), conclusion: None, details_url: Some(url.to_owned()), description: None, wall_clock_seconds: None, bucket } }

    fn repository(name: &str) -> GitHubRepositoryRef {
        GitHubRepositoryRef::new("o", name).unwrap()
    }

    #[test]
    fn only_an_address_of_the_repository_names_a_run() {
        for (url, ids) in [
            (
                "https://github.com/O/job/actions/runs/12/job/34?pr=5",
                Some((12, Some(34))),
            ),
            ("https://github.com/o/job/actions/runs/12", Some((12, None))),
            ("https://github.com/o/other/actions/runs/12/job/34", None),
            ("https://ci.example/o/job/actions/runs/12/job/34", None),
        ] {
            assert_eq!(action_ids(&repository("job"), url), ids, "{url}");
        }
    }

    #[test]
    fn a_red_counts_when_every_check_has_ended() {
        use CheckBucket::{Cancel, Fail, Pass, Pending, Skipping};
        let mut checks = vec![
            check(
                "gate",
                "https://github.com/o/r/actions/runs/123/job/9",
                Fail,
            ),
            check("other", "https://ci.example/actions/runs/1/job/7", Fail),
            check(
                "lint",
                "https://github.com/o/r/actions/runs/123/job/4",
                Fail,
            ),
            check(
                "slow",
                "https://github.com/o/r/actions/runs/7/job/5",
                Pending,
            ),
            check("later", "", Skipping),
            check("stopped", "", Cancel),
            check("good", "", Pass),
        ];
        let observed = classify_checks(&repository("r"), &checks, 0);
        assert_eq!(observed.kind, CiStatusKind::Pending);
        assert_eq!(observed.unfinished, ["slow"]);
        assert_eq!(observed.runs, BTreeSet::from([7, 123]));
        assert_eq!(observed.unchecked, ["later", "stopped"]);
        let failed = observed.failed.iter();
        let failed: Vec<_> = failed
            .map(|check| (&*check.name, check.run_id, check.job_id))
            .collect();
        assert_eq!(
            failed,
            [
                ("lint", Some(123), Some(4)),
                ("gate", Some(123), Some(9)),
                ("other", None, None),
            ]
        );
        checks[3].bucket = Pass;
        assert_eq!(
            classify_checks(&repository("r"), &checks, 0).kind,
            CiStatusKind::Fail
        );
        assert_eq!(
            classify_checks(&repository("r"), &checks[5..], 0).kind,
            CiStatusKind::Pass
        );
    }

    #[test]
    #[rustfmt::skip]
    fn third_consecutive_status_error_bails() {
        let mut failures=StatusFailureState::default(); for _ in 0..2 { assert_eq!(failures.observe(CiStatus::error()).unwrap().kind,CiStatusKind::Pending); }
        assert_eq!(failures.observe(CiStatus::error()).unwrap_err().bail_reason,Some("ci-status-stale"));
    }
}
