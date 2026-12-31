//! Pure CI status classification and monitor transitions.

use crate::{CheckBucket, CheckRun, PullRequestMergeState};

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

/// What a red CI says of its first failure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CiFailure {
    pub check: String,
    pub url: String,
    pub job_id: Option<u64>,
    /// Empty when GitHub didn't say it.
    pub commit: String,
    /// The failing test or lint, empty when the log couldn't be read.
    pub line: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CiStatus {
    pub kind: CiStatusKind,
    pub behind_count: usize,
    pub failed_run_id: Option<String>,
    pub failure: Option<CiFailure>,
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
            failure: None,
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
            failure: None,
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

/// The failed check that decides a red.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FailedCheck {
    pub name: String,
    pub url: String,
    pub run_id: Option<String>,
    pub job_id: Option<u64>,
    /// Other jobs of its run still go on.
    pub run_pending: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CheckObservation {
    pub kind: CiStatusKind,
    pub failed: Option<FailedCheck>,
    pub empty: bool,
}

#[must_use]
pub fn classify_checks(checks: &[CheckRun], empty_checks_grace: u64) -> CheckObservation {
    if checks.is_empty() {
        return CheckObservation {
            kind: if empty_checks_grace == 0 {
                CiStatusKind::Pending
            } else {
                CiStatusKind::NoChecks
            },
            failed: None,
            empty: true,
        };
    }
    let pending = |check: &&CheckRun| check.bucket == CheckBucket::Pending;
    // The last jobs of a cancelled run fail for the cancelled ones they need. That says
    // nothing while another run, or a job that runs again, is still under way.
    let settled = !checks.iter().any(|check| pending(&check));
    let cancelled = |run: Option<&str>| {
        run.is_some()
            && checks
                .iter()
                .any(|check| check.bucket == CheckBucket::Cancel && run_id(check) == run)
    };
    // The job that started first, so that no gate stands for the job it needs.
    if let Some(check) = checks
        .iter()
        .filter(|check| check.bucket == CheckBucket::Fail)
        .filter(|check| settled || !cancelled(run_id(check)))
        .min_by_key(|check| job_id(check).unwrap_or(u64::MAX))
    {
        let run = run_id(check);
        return CheckObservation {
            kind: CiStatusKind::Fail,
            failed: Some(FailedCheck {
                name: check.name.clone(),
                url: check.details_url.clone().unwrap_or_default(),
                run_id: run.map(str::to_owned),
                job_id: job_id(check),
                run_pending: run.is_some()
                    && checks
                        .iter()
                        .filter(pending)
                        .any(|other| run_id(other) == run),
            }),
            empty: false,
        };
    }
    CheckObservation {
        kind: if settled {
            CiStatusKind::Pass
        } else {
            CiStatusKind::Pending
        },
        failed: None,
        empty: false,
    }
}

/// The run of a check of GitHub Actions.
#[must_use]
pub fn run_id(check: &CheckRun) -> Option<&str> {
    digits_after(check, "/actions/runs/")
}

/// The job of a check of GitHub Actions.
#[must_use]
pub fn job_id(check: &CheckRun) -> Option<u64> {
    run_id(check)?;
    digits_after(check, "/job/")?.parse().ok()
}

fn digits_after<'a>(check: &'a CheckRun, marker: &str) -> Option<&'a str> {
    let (_, tail) = check.details_url.as_deref()?.split_once(marker)?;
    let end = tail
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(tail.len());
    (end > 0).then(|| &tail[..end])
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
    fn status(kind: CiStatusKind, behind: usize, conflicted: bool) -> CiStatus { CiStatus { kind, behind_count: behind, failed_run_id: None, failure: None, conflicted, checks_empty: false, checks_observed: true } }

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
    fn check(name: &str, run: u64, job: u64, bucket: CheckBucket) -> CheckRun { CheckRun { name: name.to_owned(), status: String::new(), conclusion: None, details_url: Some(format!("https://github.com/o/r/actions/runs/{run}/job/{job}")), description: None, wall_clock_seconds: None, bucket } }

    #[test]
    fn the_job_that_failed_first_is_named_while_others_of_its_run_go_on() {
        use CheckBucket::{Fail, Pending};
        let checks = [
            check("gate", 123, 9, Fail),
            check("slow", 123, 5, Pending),
            check("fast", 123, 4, Fail),
        ];
        let observed = classify_checks(&checks, 0);
        assert_eq!(observed.kind, CiStatusKind::Fail);
        assert_eq!(failed(&observed), ("fast", Some("123"), Some(4), true));

        let ended = [check("fast", 123, 4, Fail), check("other", 456, 5, Pending)];
        let observed = classify_checks(&ended, 0);
        assert_eq!(failed(&observed), ("fast", Some("123"), Some(4), false));
    }

    fn failed(observed: &CheckObservation) -> (&str, Option<&str>, Option<u64>, bool) {
        let failed = observed.failed.as_ref().expect("a failed check");
        (
            &failed.name,
            failed.run_id.as_deref(),
            failed.job_id,
            failed.run_pending,
        )
    }

    #[test]
    fn a_cancelled_run_is_no_failure_while_another_goes_on() {
        use CheckBucket::{Cancel, Fail, Pass, Pending};
        let old = [check("build", 1, 1, Cancel), check("gate", 1, 2, Fail)];
        let with = |other: CheckRun| {
            let checks: Vec<CheckRun> = old.iter().cloned().chain([other]).collect();
            classify_checks(&checks, 0)
        };
        let waiting = with(check("build", 2, 3, Pending));
        assert_eq!(
            (waiting.kind, waiting.failed),
            (CiStatusKind::Pending, None)
        );
        assert_eq!(failed(&with(check("lint", 2, 3, Fail))).0, "gate");
        assert_eq!(with(check("lint", 2, 3, Pass)).kind, CiStatusKind::Fail);
    }

    #[test]
    fn a_failed_status_that_is_no_job_has_no_run() {
        let mut other = check("ci/other", 1, 1, CheckBucket::Fail);
        other.details_url = Some("https://ci.example/job/7".to_owned());
        let observed = classify_checks(&[other], 0);
        assert_eq!(failed(&observed), ("ci/other", None, None, false));
    }

    #[test]
    #[rustfmt::skip]
    fn third_consecutive_status_error_bails() {
        let mut failures=StatusFailureState::default(); for _ in 0..2 { assert_eq!(failures.observe(CiStatus::error()).unwrap().kind,CiStatusKind::Pending); }
        assert_eq!(failures.observe(CiStatus::error()).unwrap_err().bail_reason,Some("ci-status-stale"));
    }
}
