//! Pure CI status classification and monitor transitions.

use crate::{CheckBucket, CheckRun, GitHubRepositoryRef, PullRequestMergeState};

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
    /// The names of the checks that show a failure while others go on: for watching only.
    pub failing: Vec<String>,
    /// The names of the checks that go on.
    pub going: Vec<String>,
    /// What the merge's read of the head names: the failed checks, those without a result,
    /// and those skipped or cancelled.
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
            failing: Vec::new(),
            going: Vec::new(),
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
            failing: Vec::new(),
            going: Vec::new(),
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

/// What the list of the checks shows. It only tells when to read the head.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CheckObservation {
    pub failing: Vec<String>,
    pub going: Vec<String>,
    pub empty: bool,
}

#[must_use]
pub fn classify_checks(checks: &[CheckRun]) -> CheckObservation {
    let of = |bucket| {
        let of = checks.iter().filter(|check| check.bucket == bucket);
        of.map(|check| check.name.clone()).collect::<Vec<_>>()
    };
    CheckObservation {
        failing: of(CheckBucket::Fail),
        going: of(CheckBucket::Pending),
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
    fn status(kind: CiStatusKind, behind: usize, conflicted: bool) -> CiStatus { CiStatus { kind, behind_count: behind, failed_run_id: None, open_checks: None, failing: Vec::new(), going: Vec::new(), failed: Vec::new(), unfinished: Vec::new(), unchecked: Vec::new(), conflicted, checks_empty: false, checks_observed: true } }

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
    fn the_list_tells_whether_a_check_goes_on() {
        use CheckBucket::{Cancel, Fail, Pass, Pending};
        let checks = [
            ("lint", Fail),
            ("off", Cancel),
            ("docs", Pass),
            ("slow", Pending),
        ];
        let checks = checks.map(|(name, bucket)| check(name, "", bucket));
        let seen = classify_checks(&checks);
        assert!(seen.going == ["slow"] && !seen.empty && seen.failing == ["lint"]);
        assert_eq!(classify_checks(&checks[..3]).going, [""; 0]);
        assert!(classify_checks(&[]).empty);
    }

    #[test]
    #[rustfmt::skip]
    fn third_consecutive_status_error_bails() {
        let mut failures=StatusFailureState::default(); for _ in 0..2 { assert_eq!(failures.observe(CiStatus::error()).unwrap().kind,CiStatusKind::Pending); }
        assert_eq!(failures.observe(CiStatus::error()).unwrap_err().bail_reason,Some("ci-status-stale"));
    }
}
