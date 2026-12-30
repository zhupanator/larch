//! A red default branch: whether it is red, and which failure it is.
//!
//! The names of jobs and tests come from logs, so they are untrusted text.
//! They serve comparison and display alone.

pub mod claim;

use crate::{WorkflowRun, logging_util::sanitize_diagnostic_line, redaction::redact};
use regex::Regex;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

/// The test of a [`FailureKey`] whose job names none, and the job of one that
/// stands for more failures than are kept.
pub const ANY: &str = "*";
/// The most failures one reading or one incident names.
pub const MAX_FAILURE_KEYS: usize = 50;
/// The job of a run that failed before it had one.
const WHOLE_RUN: &str = "the workflow itself";
const DISPLAY_CHARS: usize = 160;

/// The line before nextest's last list of its results.
static SUMMARY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*Summary \[").expect("summary pattern"));
/// One line of that list.
static NEXTEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^\s*(?P<status>[A-Z][A-Z0-9 +/-]*) \[\s*[\d.]+s\] (?:\(\s*\d+/\s*\d+\) )?\s*(?P<test>\S+ \S+)\s*$",
    )
    .expect("nextest pattern")
});
/// A failed test of `cargo test`, or the target at which make stopped.
static FAILED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^\s*test (?P<cargo>\S.*?) \.\.\. FAILED\s*$",
        r"|^make(?:\[\d+\])?: \*\*\* \[(?:[^\]]*: )?(?P<make>[^\]\s:]+)\] Error \d+\s*$",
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
    fn any() -> Self {
        Self {
            job: ANY.to_owned(),
            test: ANY.to_owned(),
        }
    }

    /// The name in one bounded line without secrets.
    #[must_use]
    pub fn display(&self) -> String {
        if self.job == ANY {
            return "more failures than are listed".to_owned();
        }
        if self.test == ANY {
            return shown(&self.job);
        }
        shown(&format!("{}: {}", self.job, self.test))
    }
}

/// Untrusted `name` in one bounded line without secrets.
fn shown(name: &str) -> String {
    let safe = redact(&sanitize_diagnostic_line(name))
        .text()
        .replace('`', "'");
    if safe.chars().count() <= DISPLAY_CHARS {
        return safe;
    }
    let cut: String = safe.chars().take(DISPLAY_CHARS - 1).collect();
    format!("{cut}…")
}

/// The failed test that `line` names, if any.
fn failed_test(line: &str, after_summary: bool) -> Option<String> {
    if let Some(found) = NEXTEST.captures(line) {
        let status = &found["status"];
        let passed = status.contains("PASS")
            || ["SLOW", "LEAK", "FLAKY"].contains(&status.split(' ').next().unwrap_or_default());
        return (after_summary && !passed).then(|| found["test"].to_owned());
    }
    let found = FAILED.captures(line)?;
    let test = found.name("cargo").or_else(|| found.name("make"))?;
    Some(test.as_str().to_owned())
}

/// The failures of `failed_jobs`, by a log of `job\tstep\tline` rows as
/// [`crate::render_failed_job_log`] gives it.
///
/// A job without a failed test in its log counts as a whole. So does each job
/// when there are more tests than are kept, and a job about secrets, whose log
/// isn't read. A `-gate` job only repeats the failure of others, so it counts
/// when it is alone.
#[must_use]
pub fn failure_keys(failed_jobs: &[String], log: &str) -> BTreeSet<FailureKey> {
    let mut steps: BTreeMap<(&str, &str), (bool, BTreeSet<String>)> = BTreeMap::new();
    for row in log.lines() {
        let mut fields = row.splitn(3, '\t');
        let (Some(job), Some(step), Some(line)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if job.to_ascii_lowercase().contains("secret")
            || !failed_jobs.iter().any(|failed| failed == job)
        {
            continue;
        }
        let line = LINE_NOISE.replace_all(line, "");
        let (summary, tests) = steps.entry((job, step)).or_default();
        // The output of a test may look like a failure or a summary too, so
        // only what follows the step's last summary counts.
        if SUMMARY.is_match(&line) {
            *summary = true;
            tests.clear();
        } else {
            tests.extend(failed_test(&line, *summary));
        }
    }
    let mut keys: BTreeSet<_> = steps
        .into_iter()
        .flat_map(|((job, _), (_, tests))| {
            tests.into_iter().map(|test| FailureKey {
                job: job.to_owned(),
                test,
            })
        })
        .collect();
    let whole = |job: &str| FailureKey {
        job: job.to_owned(),
        test: ANY.to_owned(),
    };
    let gate = |job: &String| job.ends_with("-gate");
    let only_gates = failed_jobs.iter().all(gate);
    for job in failed_jobs.iter().filter(|job| only_gates || !gate(job)) {
        if !keys.iter().any(|key| &key.job == job) {
            keys.insert(whole(job));
        }
    }
    if keys.is_empty() {
        keys.insert(whole(WHOLE_RUN));
    }
    if keys.len() > MAX_FAILURE_KEYS {
        keys = keys.iter().map(|key| whole(&key.job)).collect();
    }
    if keys.len() > MAX_FAILURE_KEYS {
        keys = BTreeSet::from([FailureKey::any()]);
    }
    keys
}

/// What the push runs of the default branch say about it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MainState {
    /// The repository has no push run of the workflow.
    NoRuns,
    /// The newest run with a result succeeded. When that took more than one
    /// attempt, the jobs of the earlier ones tell whether main is good.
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
    /// The commit of the last run before that which was green at once.
    pub last_green: Option<String>,
}

/// Whether a run says anything about its commit, and what.
///
/// A run that is under way, cancelled or skipped, or that has a conclusion
/// GitHub adds later, says nothing. But if it was tried again, it counts as
/// failed; the jobs of its earlier attempt tell whether it was.
fn result(run: &WorkflowRun) -> Option<bool> {
    if run.head_sha.is_empty() {
        return None;
    }
    let ended = run.status.eq_ignore_ascii_case("completed");
    let conclusion = run.conclusion.as_deref().unwrap_or_default();
    match conclusion.to_ascii_lowercase().as_str() {
        "success" if ended => Some(true),
        "failure" | "timed_out" | "startup_failure" if ended => Some(false),
        _ => (run.attempt > 1).then_some(false),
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
        match (good, run.attempt > 1) {
            (true, false) => {
                last_green = Some(run.head_sha.clone());
                break;
            }
            // It failed before, so it is no sure end of the red.
            (true, true) => {}
            (false, _) => first_red = &run.head_sha,
        }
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
        let row =
            |job: &str, line: &str| format!("{job}\tRun\t2026-12-29T21:16:55.5053301Z {line}");
        let log = [
            row(
                tests,
                "     Summary [   1.000s] 1 test run: 0 passed, 1 failed",
            ),
            row(
                tests,
                "        FAIL [   0.010s] (1/1) larch-core printed::by_a_test",
            ),
            row(tests, "test printed::too ... FAILED"),
            row(
                tests,
                "\u{1b}[31;1m     Summary\u{1b}[0m [   2.000s] 9 tests run",
            ),
            row(
                tests,
                "        SLOW [  61.000s] ( 1/ 9) larch-core slow::one",
            ),
            row(
                tests,
                "  TRY 2 PASS [   0.253s] ( 2/ 9) larch-core passed::later",
            ),
            row(
                tests,
                "        FAIL [   0.253s] ( 3/ 9) larch-cli::bin/larch a::stops",
            ),
            row(
                tests,
                "\u{1b}[31;1m     TIMEOUT\u{1b}[0m [ 60.000s] larch-core c::slow",
            ),
            row(tests, " FAIL + LEAK [   0.010s] ( 5/ 9) larch-core d"),
            row(tests, "   TRY 2 TMT [   0.010s] ( 6/ 9) larch-core e"),
            row(tests, " FLKY-FL 2/2 [   0.010s] ( 8/ 9) larch-core g"),
            row(
                tests,
                "   FLAKY 2/2 [   0.010s] ( 9/ 9) larch-core passed::flaky",
            ),
            row(tests, "       XFAIL [   0.010s] ( 7/ 9) larch-core f"),
            row("doc", "test src/lib.rs - doc (line 3) ... FAILED"),
            row("doc", "test result: FAILED. 0 passed; 1 failed"),
            row(
                "harnesses",
                "make[2]: *** [Makefile:99: optional] Error 1 (ignored)",
            ),
            row("harnesses", "make: *** [Makefile:494: test-plan] Error 1"),
            row(
                "cut short",
                "        FAIL [   0.010s] ( 3/ 9) larch-core early::line",
            ),
            row("after-merge / secrets", "test password=example ... FAILED"),
            row("passed", "test of::another_job ... FAILED"),
        ]
        .join("\n");
        let failed = [
            tests,
            "after-merge / secrets",
            "cut short",
            "doc",
            "harnesses",
            "rust-gate",
        ]
        .map(str::to_owned);

        let keys = failure_keys(&failed, &log);

        assert_eq!(
            keys.into_iter().collect::<Vec<_>>(),
            [
                key("after-merge / secrets", "*"),
                key(tests, "larch-cli::bin/larch a::stops"),
                key(tests, "larch-core c::slow"),
                key(tests, "larch-core d"),
                key(tests, "larch-core e"),
                key(tests, "larch-core f"),
                key(tests, "larch-core g"),
                key("cut short", "*"),
                key("doc", "src/lib.rs - doc (line 3)"),
                key("harnesses", "test-plan"),
            ]
        );
        let gate = ["rust-gate".to_owned()];
        assert_eq!(
            failure_keys(&gate, "").into_iter().collect::<Vec<_>>(),
            [key("rust-gate", "*")]
        );
    }

    #[test]
    fn more_failures_than_are_kept_become_their_jobs_or_one() {
        let rows = |job: &str, count: usize| -> Vec<String> {
            (0..count)
                .map(|id| format!("{job}\tRun\ttest t{id} ... FAILED"))
                .collect()
        };
        let failed = ["a", "b"].map(str::to_owned);
        let log = rows("a", 50).join("\n");
        let keys = failure_keys(&failed, &log);
        assert_eq!(
            keys.into_iter().collect::<Vec<_>>(),
            [key("a", "*"), key("b", "*")]
        );
        let jobs: Vec<_> = (0..51).map(|id| format!("j{id}")).collect();
        assert_eq!(failure_keys(&[], "").len(), 1, "a run without a job");
        let keys = failure_keys(&jobs, "");
        assert_eq!(keys.into_iter().collect::<Vec<_>>(), [key("*", "*")]);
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
        let retried = WorkflowRun {
            attempt: 2,
            ..run(9, "in_progress")
        };
        let runs = [retried, run(2, "success")];
        assert!(matches!(main_state(&runs), MainState::Red(red) if red.first_red == "sha9"));
        let again = |id, result| WorkflowRun {
            attempt: 2,
            ..run(id, result)
        };
        let runs = [
            again(9, "cancelled"),
            again(8, "success"),
            run(7, "success"),
        ];
        let MainState::Red(red) = main_state(&runs) else {
            panic!("a failure whose second attempt was cancelled");
        };
        assert_eq!(
            (red.first_red.as_str(), red.last_green.as_deref()),
            ("sha9", Some("sha7"))
        );
        assert_eq!(main_state(&[]), MainState::NoRuns);
    }
}
