//! A red default branch: whether it is red, and which failure it is.
//!
//! The names of jobs and tests come from logs, so they are untrusted text.
//! They serve comparison and display alone.

pub mod claim;

use crate::{WorkflowRun, logging_util::sanitize_diagnostic_line, redaction::redact};
use regex::Regex;
use std::{collections::BTreeSet, sync::LazyLock};

/// The test of a [`FailureKey`] whose job names none.
pub const ANY_TEST: &str = "*";
/// The most failures one reading keeps.
pub const MAX_FAILURE_KEYS: usize = 200;
const DISPLAY_CHARS: usize = 160;

/// One line of nextest's list of failures, a failed test of `cargo test`, or a
/// failed target of make.
static FAILED_TEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^\s*(?:TRY \d+ )?(?:FAIL|TIMEOUT|ABORT|SIG[A-Z]+|LEAK-FAIL) \[[^\]]*\]\s+(?:\(\s*\d+/\d+\)\s+)?(?P<nextest>\S+ \S+)\s*$",
        r"|^\s*test (?P<cargo>\S.*?) \.\.\. FAILED\s*$",
        r"|^make(?:\[\d+\])?: \*\*\* \[(?:[^\]]*: )?(?P<make>[^\]\s:]+)\] Error \d+",
    ))
    .expect("failed test pattern")
});
/// The time GitHub writes before each line, and colours.
static LINE_NOISE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\d{4}-\d{2}-\d{2}T[\d:.]+Z |\x1b\[[0-9;]*m").expect("line noise pattern")
});

/// One failed test of one job, or the whole job when no test is known.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct FailureKey {
    pub job: String,
    pub test: String,
}

impl FailureKey {
    /// Whether two readings can be of one failure.
    #[must_use]
    pub fn meets(&self, other: &Self) -> bool {
        self.job == other.job
            && (self.test == other.test || self.test == ANY_TEST || other.test == ANY_TEST)
    }

    /// The name in one bounded line without secrets.
    #[must_use]
    pub fn display(&self) -> String {
        let name = if self.test == ANY_TEST {
            self.job.clone()
        } else {
            format!("{}: {}", self.job, self.test)
        };
        let safe = redact(&sanitize_diagnostic_line(&name))
            .text()
            .replace('`', "'");
        if safe.chars().count() <= DISPLAY_CHARS {
            return safe;
        }
        let cut: String = safe.chars().take(DISPLAY_CHARS - 1).collect();
        format!("{cut}…")
    }
}

/// The failures of `failed_jobs`, by a log of `job\tstep\tline` rows as
/// [`crate::render_failed_job_log`] gives it.
///
/// A job without a failed test in its log counts as a whole. A `-gate` job
/// only repeats the failure of others, so it counts when it is alone.
#[must_use]
pub fn failure_keys(failed_jobs: &[String], log: &str) -> BTreeSet<FailureKey> {
    let mut keys = BTreeSet::new();
    for row in log.lines() {
        let mut fields = row.splitn(3, '\t');
        let (Some(job), Some(_step), Some(line)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let line = LINE_NOISE.replace_all(line, "");
        let Some(found) = FAILED_TEST.captures(&line) else {
            continue;
        };
        let test = ["nextest", "cargo", "make"]
            .iter()
            .find_map(|name| found.name(name));
        if let Some(test) = test
            && failed_jobs.iter().any(|failed| failed == job)
            && keys.len() < MAX_FAILURE_KEYS
        {
            keys.insert(FailureKey {
                job: job.to_owned(),
                test: test.as_str().to_owned(),
            });
        }
    }
    let gate = |job: &String| job.ends_with("-gate");
    let only_gates = failed_jobs.iter().all(gate);
    for job in failed_jobs.iter().filter(|job| only_gates || !gate(job)) {
        if !keys.iter().any(|key| &key.job == job) {
            keys.insert(FailureKey {
                job: job.clone(),
                test: ANY_TEST.to_owned(),
            });
        }
    }
    keys
}

/// What the push runs of the default branch say about it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MainState {
    /// The repository has no push run of the workflow.
    NoRuns,
    /// The newest run with a result succeeded.
    Green { run: WorkflowRun },
    /// The newest run with a result failed.
    Red(RedRun),
    /// No run that was read has a result.
    Unknown,
}

/// The newest failed run and where the red began, as far as it was read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RedRun {
    pub run: WorkflowRun,
    /// The commit of the oldest failed run since the last green one.
    pub first_red: String,
    /// The commit of the last green run before that.
    pub last_green: Option<String>,
}

/// Whether a run says anything about its commit, and what.
///
/// A run under way has no result yet. A cancelled or skipped one, or one with
/// a conclusion that GitHub adds later, says nothing.
fn result(run: &WorkflowRun) -> Option<bool> {
    if !run.status.eq_ignore_ascii_case("completed") || run.head_sha.is_empty() {
        return None;
    }
    match run.conclusion.as_deref()?.to_ascii_lowercase().as_str() {
        "success" => Some(true),
        "failure" | "timed_out" | "startup_failure" => Some(false),
        _ => None,
    }
}

/// Classify `runs`, newest first. Unlike `classify_main_health`, a run under
/// way hides no older failure.
#[must_use]
pub fn main_state(runs: &[WorkflowRun]) -> MainState {
    if runs.is_empty() {
        return MainState::NoRuns;
    }
    let mut results = runs
        .iter()
        .filter_map(|run| result(run).map(|good| (run, good)));
    let Some((newest, good)) = results.next() else {
        return MainState::Unknown;
    };
    if good {
        return MainState::Green {
            run: newest.clone(),
        };
    }
    let mut first_red = &newest.head_sha;
    let mut last_green = None;
    for (run, good) in results {
        if good {
            last_green = Some(run.head_sha.clone());
            break;
        }
        first_red = &run.head_sha;
    }
    MainState::Red(RedRun {
        run: newest.clone(),
        first_red: first_red.clone(),
        last_green,
    })
}

#[cfg(test)]
mod tests {
    use super::{FailureKey, MainState, failure_keys, main_state};
    use crate::WorkflowRun;

    fn key(job: &str, test: &str) -> FailureKey {
        FailureKey {
            job: job.to_owned(),
            test: test.to_owned(),
        }
    }

    fn run(id: u64, result: &str) -> WorkflowRun {
        let running = result == "in_progress";
        WorkflowRun {
            database_id: id,
            status: if running { result } else { "completed" }.to_owned(),
            conclusion: (!running).then(|| result.to_owned()),
            head_sha: format!("sha{id}"),
            event: "push".to_owned(),
            workflow_name: "CI".to_owned(),
            attempt: 1,
        }
    }

    #[test]
    fn the_failures_are_the_named_tests_and_the_jobs_that_name_none() {
        let tests = "after-merge / tests";
        let log = [
            format!("{tests}\tRun\t2026-12-29T21:16:55.5053301Z         FAIL [   0.253s] (1007/2517) larch-cli::bin/larch a::b::stops"),
            format!("{tests}\tRun\t2026-12-29T21:16:55.5053302Z \u{1b}[31;1m     TIMEOUT\u{1b}[0m [ 60.000s] larch-core c::slow"),
            format!("{tests}\tRun\t2026-12-29T21:16:55.5053303Z test src/lib.rs - doc (line 3) ... FAILED"),
            format!("{tests}\tRun\t2026-12-29T21:16:55.5053304Z test result: FAILED. 0 passed; 1 failed"),
            "after-merge / harnesses\tRun\tmake: *** [Makefile:494: test-plan] Error 1".to_owned(),
            "passed\tRun\ttest of::another_job ... FAILED".to_owned(),
        ]
        .join("\n");
        let failed = [tests, "after-merge / harnesses", "lint", "rust-gate"].map(str::to_owned);

        let keys = failure_keys(&failed, &log);

        assert_eq!(
            keys.into_iter().collect::<Vec<_>>(),
            [
                key("after-merge / harnesses", "test-plan"),
                key(tests, "larch-cli::bin/larch a::b::stops"),
                key(tests, "larch-core c::slow"),
                key(tests, "src/lib.rs - doc (line 3)"),
                key("lint", "*"),
            ]
        );
        let gate = ["rust-gate".to_owned()];
        assert_eq!(
            failure_keys(&gate, "").into_iter().collect::<Vec<_>>(),
            [key("rust-gate", "*")]
        );
    }

    #[test]
    fn failures_meet_by_test_or_by_a_job_that_names_none() {
        assert!(key("a", "x").meets(&key("a", "x")));
        assert!(key("a", "x").meets(&key("a", "*")) && key("a", "*").meets(&key("a", "x")));
        assert!(!key("a", "x").meets(&key("a", "y")));
        assert!(!key("a", "*").meets(&key("b", "*")));
    }

    #[test]
    fn a_shown_name_is_one_short_line_without_a_secret() {
        let secret = format!("ghp_{}", "a".repeat(36));
        let shown = key("job", &format!("`x`\n{secret} {}", "y".repeat(400))).display();
        assert!(
            !shown.contains(&secret) && !shown.contains(['`', '\n']),
            "{shown}"
        );
        assert_eq!(shown.chars().count(), 160);
        assert_eq!(key("lint", "*").display(), "lint");
    }

    #[test]
    fn a_run_under_way_or_cancelled_hides_no_older_failure() {
        let runs = [
            run(6, "in_progress"),
            run(5, "cancelled"),
            run(4, "failure"),
            run(3, "timed_out"),
            run(2, "success"),
            run(1, "failure"),
        ];
        let MainState::Red(red) = main_state(&runs) else {
            panic!("main is red");
        };
        assert_eq!(red.run.database_id, 4);
        assert_eq!(red.first_red, "sha3");
        assert_eq!(red.last_green.as_deref(), Some("sha2"));
        assert_eq!(
            main_state(&runs[4..]),
            MainState::Green {
                run: runs[4].clone()
            }
        );
        assert_eq!(main_state(&runs[..2]), MainState::Unknown);
        assert_eq!(main_state(&[]), MainState::NoRuns);
    }
}
