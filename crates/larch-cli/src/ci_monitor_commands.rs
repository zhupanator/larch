//! Rust owner for `ci decide`, `ci status`, and the CI polling loop.

use crate::programs::programs;
use crate::{
    argparse_compat::{
        ParsedCommandLine, missing, option_text as text, parse_python_int, parse_with_flags,
    },
    github_repository_resolution::{commits_behind_base, repository_ref, valid_git_label},
    merge_gate,
};
use clap::Args;
use larch_adapters::{
    FetchRequest, GitCli, GitCliError, GitCliPolicy, GitRefspec, GitRemote, classify_process_error,
    github::OctocrabGitHubService,
    runtime::{Cancellation, LarchRuntime, ShutdownSignal, wait_for_shutdown_signal},
};
use larch_core::{
    CI_POLL_INTERVAL_SECONDS, CheckObservation, CheckRun, CiCounters, CiDecision, CiFailure,
    CiReport, CiStatus, CiStatusKind, ExternalProcessRunner, FailedCheck, GitHubActionsError,
    GitHubActionsErrorKind, GitHubActionsService, GitHubRepositoryRef, HeadChecks, MergeGate,
    OpenCheck, ProcessCancellation, ProcessErrorKind, PullRequestCiState, PullRequestMergeState,
    StatusFailureState, WorkflowRun, ci_action_ids, ci_decide, ci_line, ci_merge_state_conflicted,
    classify_checks,
    implement_epic::ci::{CheckState, Conclusion},
    private_atomic_write, read_job_faults, sanitize_diagnostic_line,
};
use std::{
    ffi::OsString,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, Instant},
};

#[rustfmt::skip]
const STATUS_OPTIONS: &[&str] = &["--pr", "--repo", "--base-remote", "--base-ref", "--empty-checks-grace"];
#[rustfmt::skip]
const WAIT_OPTIONS: &[&str] = &["--pr", "--repo", "--base-remote", "--base-ref", "--empty-checks-grace", "--empty-checks-startup-deadline", "--iteration", "--rebase-count", "--fix-attempts", "--timeout", "--output-file", "--failures-file"];
#[rustfmt::skip]
const DECIDE_OPTIONS: &[&str] = &["--ci-status", "--status", "--behind-count", "--behind", "--failed-run-id", "--conflicted", "--iteration", "--rebase-count", "--fix-attempts"];
const STATUS_QUERY_TIMEOUT_SECONDS: u64 = 120;
const STATUS_USAGE: &str = concat!(
    "usage: cli.py ci status [-h] --pr PR --repo REPO [--base-remote BASE_REMOTE]\n",
    "                        [--base-ref BASE_REF]\n",
    "                        [--empty-checks-grace EMPTY_CHECKS_GRACE]",
);
const WAIT_USAGE: &str = concat!(
    "usage: cli.py ci wait [-h] --pr PR --repo REPO [--base-remote BASE_REMOTE]\n",
    "                      [--base-ref BASE_REF]\n",
    "                      [--empty-checks-grace EMPTY_CHECKS_GRACE]\n",
    "                      [--iteration ITERATION] [--rebase-count REBASE_COUNT]\n",
    "                      [--fix-attempts FIX_ATTEMPTS] [--timeout TIMEOUT]\n",
    "                      [--output-file OUTPUT_FILE]\n",
    "                      [--failures-file FAILURES_FILE]",
);
const DECIDE_USAGE: &str = concat!(
    "usage: cli.py ci decide [-h] --ci-status CI_STATUS --behind-count BEHIND_COUNT\n",
    "                        [--failed-run-id FAILED_RUN_ID]\n",
    "                        [--conflicted CONFLICTED] [--iteration ITERATION]\n",
    "                        [--rebase-count REBASE_COUNT]\n",
    "                        [--fix-attempts FIX_ATTEMPTS]",
);
const STATUS_HELP_OPTIONS: &str = "options:\n  -h, --help            show this help message and exit\n  --pr PR\n  --repo REPO\n  --base-remote BASE_REMOTE\n  --base-ref BASE_REF\n  --empty-checks-grace EMPTY_CHECKS_GRACE";
const WAIT_HELP_OPTIONS: &str = "options:\n  -h, --help            show this help message and exit\n  --pr PR\n  --repo REPO\n  --base-remote BASE_REMOTE\n  --base-ref BASE_REF\n  --empty-checks-grace EMPTY_CHECKS_GRACE\n  --iteration ITERATION\n  --rebase-count REBASE_COUNT\n  --fix-attempts FIX_ATTEMPTS\n  --timeout TIMEOUT\n  --output-file OUTPUT_FILE\n  --failures-file FAILURES_FILE";
const DECIDE_HELP_OPTIONS: &str = "options:\n  -h, --help            show this help message and exit\n  --ci-status CI_STATUS, --status CI_STATUS\n  --behind-count BEHIND_COUNT, --behind BEHIND_COUNT\n  --failed-run-id FAILED_RUN_ID\n  --conflicted CONFLICTED\n  --iteration ITERATION\n  --rebase-count REBASE_COUNT\n  --fix-attempts FIX_ATTEMPTS";

#[derive(Args)]
#[command(trailing_var_arg = true)]
pub struct Arguments {
    #[arg(allow_hyphen_values = true)]
    arguments: Vec<OsString>,
}

#[derive(Clone, Debug)]
struct StatusArguments {
    pr: i64,
    repository: GitHubRepositoryRef,
    base_remote: String,
    base_ref: String,
    empty_checks_grace: u64,
}

#[derive(Clone, Debug)]
struct WaitArguments {
    status: StatusArguments,
    counters: CiCounters,
    timeout: u64,
    startup_deadline: u64,
    output_file: Option<PathBuf>,
    failures_file: PathBuf,
}

trait CiStatusService: Sync {
    async fn read_pull_state(
        &self,
        repository: &GitHubRepositoryRef,
        number: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<PullRequestCiState, GitHubActionsError>;
    async fn read_checks(
        &self,
        repository: &GitHubRepositoryRef,
        git_reference: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<CheckRun>, GitHubActionsError>;
    async fn read_run(
        &self,
        repository: &GitHubRepositoryRef,
        run_id: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<WorkflowRun, GitHubActionsError>;
    async fn read_job_log(
        &self,
        repository: &GitHubRepositoryRef,
        job_id: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<String, GitHubActionsError>;
    /// The try of its run that the job is of, and its steps that didn't run.
    async fn read_job(
        &self,
        repository: &GitHubRepositoryRef,
        job_id: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<(u32, Vec<String>), GitHubActionsError>;
    /// Judge the head as the merge will, and name every check without a success.
    async fn read_gate(
        &self,
        repository: &GitHubRepositoryRef,
        number: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<HeadChecks, String>;
}

impl CiStatusService for OctocrabGitHubService {
    async fn read_pull_state(
        &self,
        repository: &GitHubRepositoryRef,
        number: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<PullRequestCiState, GitHubActionsError> {
        self.pull_request_ci_state(repository, number, cancellation)
            .await
    }

    async fn read_checks(
        &self,
        repository: &GitHubRepositoryRef,
        git_reference: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<CheckRun>, GitHubActionsError> {
        self.check_runs(repository, git_reference, cancellation)
            .await
    }

    async fn read_run(
        &self,
        repository: &GitHubRepositoryRef,
        run_id: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<WorkflowRun, GitHubActionsError> {
        self.workflow_run(repository, run_id, cancellation).await
    }

    async fn read_job_log(
        &self,
        repository: &GitHubRepositoryRef,
        job_id: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<String, GitHubActionsError> {
        self.download_job_log(repository, job_id, cancellation)
            .await
    }

    async fn read_job(
        &self,
        repository: &GitHubRepositoryRef,
        job_id: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<(u32, Vec<String>), GitHubActionsError> {
        self.failed_job(repository, job_id, cancellation).await
    }

    async fn read_gate(
        &self,
        repository: &GitHubRepositoryRef,
        number: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<HeadChecks, String> {
        let (owner, name) = (repository.owner(), repository.name());
        let pull = self
            .release_candidate_pull_request(cancellation, owner, name, number)
            .await
            .map_err(|error| error.to_string())?;
        merge_gate::read_all(self, cancellation, repository, number, &pull.head_oid).await
    }
}

#[derive(Clone, Debug)]
struct WaitResult {
    status: CiStatus,
    decision: CiDecision,
    elapsed: u64,
    /// Of a red alone.
    report: Option<CiReport>,
}

enum WaitCompletion {
    Complete(Box<WaitResult>),
    Signaled(ShutdownSignal, u64),
}

pub fn decide(arguments: &Arguments) -> ExitCode {
    let parsed = match parse(
        arguments.arguments.as_slice(),
        DECIDE_OPTIONS,
        DECIDE_USAGE,
        "decide",
    ) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    let status_text = alias_value(&parsed, "--ci-status", "--status").unwrap_or_default();
    let Some(kind) = CiStatusKind::parse(&status_text) else {
        eprintln!("ERROR: --status must be pass|fail|pending|merged|error, got: {status_text}");
        return ExitCode::from(1);
    };
    if kind == CiStatusKind::NoChecks {
        eprintln!("ERROR: --status must be pass|fail|pending|merged|error, got: {status_text}");
        return ExitCode::from(1);
    }
    let behind = match alias_integer(&parsed, "--behind-count", "--behind") {
        Ok(value) => value,
        Err(code) => return code,
    };
    let iteration = match integer(&parsed, "--iteration", 0, DECIDE_USAGE, "decide") {
        Ok(value) => value,
        Err(code) => return code,
    };
    let rebase_count = match integer(&parsed, "--rebase-count", 0, DECIDE_USAGE, "decide") {
        Ok(value) => value,
        Err(code) => return code,
    };
    let fix_attempts = match integer(&parsed, "--fix-attempts", 0, DECIDE_USAGE, "decide") {
        Ok(value) => value,
        Err(code) => return code,
    };
    for (name, value) in [
        ("behind_count", behind),
        ("iteration", iteration),
        ("rebase_count", rebase_count),
        ("fix_attempts", fix_attempts),
    ] {
        if value < 0 {
            eprintln!("ERROR: {name} must be a non-negative integer, got: {value}");
            return ExitCode::from(1);
        }
    }
    let conflicted_text = text(&parsed, "--conflicted", "false");
    if !matches!(
        conflicted_text.to_ascii_lowercase().as_str(),
        "true" | "false"
    ) {
        eprintln!("ERROR: --conflicted must be true or false, got: {conflicted_text}");
        return ExitCode::from(1);
    }
    let decision = ci_decide(
        &CiStatus {
            kind,
            behind_count: usize::try_from(behind).unwrap_or(usize::MAX),
            failed_run_id: optional_text(&parsed, "--failed-run-id"),
            failed: Vec::new(),
            unfinished: Vec::new(),
            unchecked: Vec::new(),
            open_checks: None,
            conflicted: conflicted_text.eq_ignore_ascii_case("true"),
            checks_empty: false,
            checks_observed: true,
        },
        CiCounters {
            iteration: iteration.cast_unsigned(),
            rebase_count: rebase_count.cast_unsigned(),
            fix_attempts: fix_attempts.cast_unsigned(),
        },
    );
    emit_decision(decision);
    ExitCode::SUCCESS
}

pub fn status(arguments: &Arguments) -> ExitCode {
    let parsed = match parse(
        arguments.arguments.as_slice(),
        STATUS_OPTIONS,
        STATUS_USAGE,
        "status",
    ) {
        Ok(parsed) => parsed,
        Err(_code) => {
            emit_status(&CiStatus::error());
            return ExitCode::SUCCESS;
        }
    };
    let query = match status_arguments(&parsed, STATUS_USAGE, "status") {
        Ok(query) => query,
        Err(_code) => {
            emit_status(&CiStatus::error());
            return ExitCode::SUCCESS;
        }
    };
    let status = live_status(&query).unwrap_or_else(|_| CiStatus::error());
    emit_status(&status);
    ExitCode::SUCCESS
}

pub fn wait(arguments: &Arguments) -> ExitCode {
    let parsed = match parse(
        arguments.arguments.as_slice(),
        WAIT_OPTIONS,
        WAIT_USAGE,
        "wait",
    ) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    let query = match wait_arguments(&parsed) {
        Ok(query) => query,
        Err(code) => return code,
    };
    if let Some(path) = &query.output_file
        && let Err(error) = clean_wait_files(path)
    {
        eprintln!("{error}");
        return ExitCode::from(1);
    }
    // An older list must not pass for the one of this wait.
    if let Err(error) = fs::remove_file(&query.failures_file)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("the old --failures-file could not be removed: {error}");
        return ExitCode::from(1);
    }
    let completion = match live_wait(&query) {
        Ok(completion) => completion,
        Err(error) => {
            if let Some(path) = &query.output_file {
                let fallback = unexpected_wait_result(0);
                if publish_wait_files(path, &answer(&fallback, &query), 1).is_err() {
                    return ExitCode::from(1);
                }
                return ExitCode::SUCCESS;
            }
            eprintln!("{error}");
            return ExitCode::from(1);
        }
    };
    let result = match completion {
        WaitCompletion::Complete(result) => result,
        WaitCompletion::Signaled(signal, elapsed) => {
            let result = unexpected_wait_result(elapsed);
            let code = signal_exit_code(signal);
            if let Some(path) = &query.output_file
                && publish_wait_files(path, &answer(&result, &query), code).is_err()
            {
                return ExitCode::from(1);
            }
            return ExitCode::from(code);
        }
    };
    if let Some(path) = &query.output_file {
        let text = answer(&result, &query);
        if publish_wait_files(path, &text, 0).is_err() {
            return ExitCode::from(1);
        }
    } else {
        print!("{}", answer(&result, &query));
    }
    ExitCode::SUCCESS
}

fn parse(
    arguments: &[OsString],
    options: &[&'static str],
    usage: &str,
    command: &str,
) -> Result<ParsedCommandLine, ExitCode> {
    let parsed = parse_with_flags(arguments, options, &["-h", "--help"], 0);
    if parsed.flag("-h") || parsed.flag("--help") {
        let options = match command {
            "decide" => DECIDE_HELP_OPTIONS,
            "status" => STATUS_HELP_OPTIONS,
            _ => WAIT_HELP_OPTIONS,
        };
        println!("{usage}\n\n{options}");
        return Err(ExitCode::from(1));
    }
    if let Some(error) = parsed.value_error() {
        eprintln!("{usage}\ncli.py ci {command}: error: {error}");
        return Err(ExitCode::from(1));
    }
    let required_state = if command == "decide" {
        vec![
            (
                "--ci-status/--status",
                alias_value(&parsed, "--ci-status", "--status").is_some(),
            ),
            (
                "--behind-count/--behind",
                alias_value(&parsed, "--behind-count", "--behind").is_some(),
            ),
        ]
    } else {
        vec![
            ("--pr", parsed.value("--pr").is_some()),
            ("--repo", parsed.value("--repo").is_some()),
        ]
    };
    if required_state.iter().any(|(_, present)| !present) {
        let error = missing(&required_state);
        eprintln!("{usage}\ncli.py ci {command}: error: {error}");
        return Err(ExitCode::from(1));
    }
    if let Some(error) = parsed.error() {
        eprintln!("{usage}\ncli.py ci {command}: error: {error}");
        return Err(ExitCode::from(1));
    }
    for (option, value) in parsed.entries() {
        if integer_option(option) && parse_python_int(&value.to_string_lossy()).is_none() {
            let diagnostic_option = match *option {
                "--behind-count" | "--behind" => "--behind-count/--behind",
                _ => *option,
            };
            eprintln!(
                "{usage}\ncli.py ci {command}: error: argument {diagnostic_option}: invalid int value: '{}'",
                value.to_string_lossy()
            );
            return Err(ExitCode::from(1));
        }
    }
    Ok(parsed)
}

fn integer_option(option: &str) -> bool {
    matches!(
        option,
        "--pr"
            | "--behind-count"
            | "--behind"
            | "--empty-checks-grace"
            | "--empty-checks-startup-deadline"
            | "--iteration"
            | "--rebase-count"
            | "--fix-attempts"
            | "--timeout"
    )
}

fn status_arguments(
    parsed: &ParsedCommandLine,
    usage: &str,
    command: &str,
) -> Result<StatusArguments, ExitCode> {
    let empty_checks_grace = integer(parsed, "--empty-checks-grace", 120, usage, command)?;
    if empty_checks_grace < 0 {
        eprintln!(
            "ERROR: --empty-checks-grace must be a non-negative integer, got: {empty_checks_grace}"
        );
        return Err(ExitCode::from(1));
    }
    let base_remote = text(parsed, "--base-remote", "origin");
    let base_ref = text(parsed, "--base-ref", "main");
    if !valid_git_label(&base_remote) || !valid_git_label(&base_ref) {
        eprintln!("ERROR: --base-remote/--base-ref contain unsupported characters");
        return Err(ExitCode::from(1));
    }
    let repository_text = text(parsed, "--repo", "");
    let repository = parse_repository(&repository_text).map_err(|error| {
        eprintln!("{error}");
        ExitCode::from(1)
    })?;
    Ok(StatusArguments {
        pr: integer(parsed, "--pr", 0, usage, command)?,
        repository,
        base_remote,
        base_ref,
        empty_checks_grace: empty_checks_grace.cast_unsigned(),
    })
}

fn wait_arguments(parsed: &ParsedCommandLine) -> Result<WaitArguments, ExitCode> {
    let status = status_arguments(parsed, WAIT_USAGE, "wait")?;
    let iteration = integer(parsed, "--iteration", 0, WAIT_USAGE, "wait")?;
    let rebase_count = integer(parsed, "--rebase-count", 0, WAIT_USAGE, "wait")?;
    let fix_attempts = integer(parsed, "--fix-attempts", 0, WAIT_USAGE, "wait")?;
    let timeout = integer(parsed, "--timeout", 1800, WAIT_USAGE, "wait")?;
    let startup_deadline = integer(
        parsed,
        "--empty-checks-startup-deadline",
        0,
        WAIT_USAGE,
        "wait",
    )?;
    for (name, value) in [
        ("rebase-count", rebase_count),
        ("fix-attempts", fix_attempts),
        ("iteration", iteration),
        ("timeout", timeout),
        ("empty-checks-startup-deadline", startup_deadline),
    ] {
        if value < 0 {
            eprintln!("ERROR: --{name} must be a non-negative integer, got: {value}");
            return Err(ExitCode::from(1));
        }
    }
    let output_file = optional_text(parsed, "--output-file").map(PathBuf::from);
    let beside = || Some(appended(output_file.as_deref()?, ".failures.md"));
    let failures_file = optional_text(parsed, "--failures-file")
        .map(PathBuf::from)
        .or_else(beside)
        .unwrap_or_else(|| {
            let name = format!("larch-ci-failures-{}-{}.md", status.pr, std::process::id());
            std::env::temp_dir().join(name)
        });
    // The whole outputs of steps lie beside it, see `keep_outputs`.
    let list = resolved(&failures_file);
    let same = |path: PathBuf| {
        let path = resolved(&path);
        path == list || path.starts_with(&format!("{list}.step-"))
    };
    if output_file
        .as_deref()
        .is_some_and(|output| wait_files(output).into_iter().any(same))
    {
        eprintln!("ERROR: --failures-file must not be a file of --output-file");
        return Err(ExitCode::from(1));
    }
    let control = |path: &PathBuf| path.to_string_lossy().contains(char::is_control);
    if control(&failures_file) || output_file.as_ref().is_some_and(control) {
        eprintln!("ERROR: the paths of the output and the failures must be on one line");
        return Err(ExitCode::from(1));
    }
    Ok(WaitArguments {
        status,
        counters: CiCounters {
            iteration: iteration.cast_unsigned(),
            rebase_count: rebase_count.cast_unsigned(),
            fix_attempts: fix_attempts.cast_unsigned(),
        },
        timeout: timeout.cast_unsigned(),
        startup_deadline: startup_deadline.cast_unsigned(),
        output_file,
        failures_file,
    })
}

fn integer(
    parsed: &ParsedCommandLine,
    option: &str,
    default: i64,
    usage: &str,
    command: &str,
) -> Result<i64, ExitCode> {
    let Some(value) = parsed.value(option) else {
        return Ok(default);
    };
    parse_python_int(&value.to_string_lossy()).ok_or_else(|| {
        eprintln!(
            "{usage}\ncli.py ci {command}: error: argument {option}: invalid int value: '{}'",
            value.to_string_lossy()
        );
        ExitCode::from(1)
    })
}

fn alias_integer(parsed: &ParsedCommandLine, left: &str, right: &str) -> Result<i64, ExitCode> {
    let value = alias_value(parsed, left, right).unwrap_or_default();
    parse_python_int(&value).ok_or_else(|| ExitCode::from(1))
}

fn alias_value(parsed: &ParsedCommandLine, left: &str, right: &str) -> Option<String> {
    parsed
        .entries()
        .iter()
        .rev()
        .find(|(name, _)| *name == left || *name == right)
        .map(|(_, value)| value.to_string_lossy().into_owned())
}

fn optional_text(parsed: &ParsedCommandLine, option: &str) -> Option<String> {
    let value = text(parsed, option, "");
    (!value.is_empty()).then_some(value)
}

fn parse_repository(value: &str) -> Result<GitHubRepositoryRef, String> {
    repository_ref(value).map_err(|()| "repository must use OWNER/REPO form".to_owned())
}

fn live_status(arguments: &StatusArguments) -> Result<CiStatus, String> {
    let runtime = LarchRuntime::new().map_err(|error| error.to_string())?;
    let cwd = std::env::current_dir().map_err(|error| error.to_string())?;
    runtime.block_on(async {
        let runner = programs();
        let cancellation = Cancellation::new();
        let service = OctocrabGitHubService::from_gh(&runner, &cwd, &cancellation)
            .await
            .map_err(|error| error.to_string())?;
        gather_status(&service, &runner, &cancellation, &cwd, arguments).await
    })
}

fn live_wait(arguments: &WaitArguments) -> Result<WaitCompletion, String> {
    let runtime = LarchRuntime::new().map_err(|error| error.to_string())?;
    let cwd = std::env::current_dir().map_err(|error| error.to_string())?;
    runtime.block_on(async {
        let runner = programs();
        let cancellation = Cancellation::new();
        let work = async {
            let service = OctocrabGitHubService::from_gh(&runner, &cwd, &cancellation)
                .await
                .map_err(|error| error.to_string())?;
            Box::pin(poll_ci(&service, &runner, &cancellation, &cwd, arguments))
                .await
                .map(|result| WaitCompletion::Complete(Box::new(result)))
        };
        if arguments.output_file.is_some() {
            let started = Instant::now();
            tokio::select! {
                result = work => result,
                signal = wait_for_shutdown_signal() => {
                    cancellation.cancel();
                    signal.map_or_else(
                        |error| Err(error.to_string()),
                        |signal| Ok(WaitCompletion::Signaled(signal, started.elapsed().as_secs())),
                    )
                }
            }
        } else {
            work.await
        }
    })
}

async fn gather_status<R: ExternalProcessRunner, S: CiStatusService + ?Sized>(
    service: &S,
    runner: &R,
    cancellation: &dyn ProcessCancellation,
    cwd: &Path,
    arguments: &StatusArguments,
) -> Result<CiStatus, String> {
    let number = u64::try_from(arguments.pr).map_err(|_| "pull request number is invalid")?;
    let pull = service
        .read_pull_state(&arguments.repository, number, cancellation)
        .await;
    if pull
        .as_ref()
        .is_err_and(|error| error.kind() == GitHubActionsErrorKind::DeadlineExceeded)
    {
        eprintln!(
            "gather_status: gh pr view timed out after {STATUS_QUERY_TIMEOUT_SECONDS}s; treating as CI status failure"
        );
        return Err("pull request state query timed out".to_owned());
    }
    if pull.as_ref().is_ok_and(|state| state.merged) {
        return Ok(CiStatus {
            kind: CiStatusKind::Merged,
            ..CiStatus::pending()
        });
    }
    let head_reference = format!("pull/{number}/head");
    let merge_state = pull.map_or(PullRequestMergeState::Unknown, |state| state.merge_state);
    let conflicted = ci_merge_state_conflicted(merge_state);
    let policy = GitCliPolicy::new(cwd.to_path_buf())
        .map_err(|error| error.to_string())?
        .with_timeout(Duration::from_secs(STATUS_QUERY_TIMEOUT_SECONDS));
    let git = GitCli::new(runner, policy);
    let fetched = git
        .fetch(
            FetchRequest {
                remote: GitRemote::new(arguments.base_remote.clone())
                    .map_err(|error| error.to_string())?,
                refspec: Some(
                    GitRefspec::new(arguments.base_ref.clone())
                        .map_err(|error| error.to_string())?,
                ),
                quiet: true,
                no_tags: false,
                mode: larch_adapters::FetchMode::Standard,
            },
            cancellation,
        )
        .await;
    match fetched {
        Ok(_) => {}
        Err(GitCliError::Process(error))
            if classify_process_error(&error) == ProcessErrorKind::TimedOut =>
        {
            eprintln!(
                "gather_status: git fetch timed out after {STATUS_QUERY_TIMEOUT_SECONDS}s; treating as CI status failure"
            );
            return Err(error.to_string());
        }
        Err(_) => {
            let mut pending = CiStatus::pending();
            pending.conflicted = conflicted;
            return Ok(pending);
        }
    }
    let mut checks = check_runs(service, arguments, &head_reference, cancellation).await?;
    if checks.is_empty() && arguments.empty_checks_grace > 0 {
        tokio::time::sleep(Duration::from_secs(arguments.empty_checks_grace)).await;
        checks = check_runs(service, arguments, &head_reference, cancellation).await?;
    }
    let repository = &arguments.repository;
    let mut observation = classify_checks(repository, &checks, arguments.empty_checks_grace);
    let (behind_count, squash_merged) = behind_state(cwd, arguments).unwrap_or((0, false));
    if squash_merged {
        return Ok(CiStatus {
            kind: CiStatusKind::Merged,
            checks_empty: observation.empty,
            checks_observed: true,
            ..CiStatus::pending()
        });
    }
    if observation.kind != CiStatusKind::Pending || !observation.failed.is_empty() {
        settle(service, arguments, &mut observation, cancellation).await;
    }
    let mut status = CiStatus {
        kind: observation.kind,
        behind_count,
        failed_run_id: None,
        failed: observation.failed,
        unfinished: observation.unfinished,
        unchecked: observation.unchecked,
        open_checks: None,
        conflicted,
        checks_empty: observation.empty,
        checks_observed: true,
    };
    if status.kind != CiStatusKind::Pending || status.checks_empty {
        ask_merge(service, arguments, &mut status, cancellation).await;
    }
    name_run(&mut status);
    Ok(status)
}

/// Hold a result back while a run of the checks goes on. A job shows no check before the
/// jobs that it needs have ended, so only its run says that more is to come. And while a
/// run is tried again, the failures of the try before can still show: they don't count.
async fn settle(
    service: &(impl CiStatusService + ?Sized),
    arguments: &StatusArguments,
    observation: &mut CheckObservation,
    cancellation: &dyn ProcessCancellation,
) {
    let repository = &arguments.repository;
    for id in observation.runs.clone() {
        match service.read_run(repository, id, cancellation).await {
            Ok(run) if run.status == "completed" => continue,
            Ok(run) => {
                if run.attempt > 1 {
                    let mut failed = Vec::new();
                    for check in std::mem::take(&mut observation.failed) {
                        let job = check.job_id.filter(|_| check.run_id == Some(id));
                        let old = match job {
                            Some(job) => {
                                let job = service.read_job(repository, job, cancellation).await;
                                job.is_ok_and(|(attempt, _)| attempt < run.attempt)
                            }
                            None => false,
                        };
                        if !old {
                            failed.push(check);
                        }
                    }
                    observation.failed = failed;
                }
                observation.unfinished.push(format!("run {id}"));
            }
            // A login that may not read runs still sees the checks.
            Err(error)
                if observation.failed.is_empty()
                    && error.kind() == GitHubActionsErrorKind::Authorization =>
            {
                continue;
            }
            Err(_) => {
                let run = format!("run {id}, whose state could not be read");
                observation.unfinished.push(run);
            }
        }
        observation.kind = CiStatusKind::Pending;
    }
}

/// How long the log of one failed job may take.
const LOG_TIME: Duration = Duration::from_secs(120);

/// The failures while other checks go on.
#[derive(Default)]
struct Red {
    told: String,
    /// The status with the newest failures.
    known: Option<CiStatus>,
    /// The failures that the merge read last. The list of the checks can lack some.
    merge: Vec<FailedCheck>,
}

impl Red {
    /// Keep what has failed so far, and say whether it is another list than before. The
    /// last look ends the wait with it. A status that could not be read, or not whole,
    /// takes nothing away.
    fn look(&mut self, status: &mut CiStatus, last: bool) -> bool {
        if status.kind != CiStatusKind::Pending {
            *self = Self::default();
            return false;
        }
        if !status.checks_observed {
            match &self.known {
                Some(known) if status.failed.is_empty() => *status = known.clone(),
                Some(known) => add_failures(status, &known.failed),
                None => {}
            }
        } else if status.open_checks.is_some() {
            self.merge.clone_from(&status.failed);
        }
        let mut known = status.clone();
        add_failures(&mut known, &self.merge);
        self.known = (!known.failed.is_empty()).then_some(known);
        if status.failed.is_empty() {
            return false;
        }
        let names: Vec<_> = status
            .failed
            .iter()
            .map(|check| ci_line(&check.name))
            .collect();
        let names = names.join(", ");
        let other = names != self.told;
        self.told = names;
        if last {
            end_red(status);
        }
        other && !last
    }

    /// What is known when the status can't be read any more.
    fn after_errors(&mut self) -> Option<CiStatus> {
        let mut status = self.known.take()?;
        let lost = "the state of the checks, which could not be read any more";
        status.unfinished.push(lost.to_owned());
        end_red(&mut status);
        Some(status)
    }
}

/// Add the failures that `status` lacks.
fn add_failures(status: &mut CiStatus, others: &[FailedCheck]) {
    for other in others {
        let is_same = |check: &FailedCheck| match (check.job_id, other.job_id) {
            (Some(job), Some(of)) => job == of,
            _ => check.url == other.url && check.name == other.name,
        };
        if !status.failed.iter().any(is_same) {
            status.failed.push(other.clone());
        }
    }
}

/// Take the failures so far for the answer.
fn end_red(status: &mut CiStatus) {
    status.kind = CiStatusKind::Fail;
    name_run(status);
}

fn name_run(status: &mut CiStatus) {
    let red = status.kind == CiStatusKind::Fail;
    let run = status.failed.iter().find_map(|check| check.run_id);
    status.failed_run_id = run.filter(|_| red).map(|run| run.to_string());
}

/// Read what every failed check says of its failure, four at a time.
async fn read_report(
    service: &(impl CiStatusService + ?Sized),
    repository: &GitHubRepositoryRef,
    status: &CiStatus,
    cancellation: &dyn ProcessCancellation,
) -> CiReport {
    let lane = async |first: usize| {
        let mut read = Vec::new();
        for (index, check) in status.failed.iter().enumerate().skip(first).step_by(4) {
            let failure = read_failure(service, repository, check, cancellation).await;
            read.push((index, failure));
        }
        read
    };
    let lanes = tokio::join!(lane(0), lane(1), lane(2), lane(3));
    let lanes = <[_; 4]>::from(lanes);
    let mut failures: Vec<_> = lanes.into_iter().flatten().collect();
    failures.sort_by_key(|(index, _)| *index);
    CiReport {
        failures: failures.into_iter().map(|(_, failure)| failure).collect(),
        unfinished: status.unfinished.clone(),
        unchecked: status.unchecked.clone(),
    }
}

async fn read_failure(
    service: &(impl CiStatusService + ?Sized),
    repository: &GitHubRepositoryRef,
    check: &FailedCheck,
    cancellation: &dyn ProcessCancellation,
) -> CiFailure {
    let mut failure = CiFailure {
        check: check.clone(),
        faults: Err("the check is not a job of GitHub Actions".to_owned()),
        steps_not_run: Some(Vec::new()),
        outputs: Vec::new(),
    };
    let Some(job) = check.job_id else {
        return failure;
    };
    let steps = service.read_job(repository, job, cancellation);
    let steps = tokio::time::timeout(LOG_TIME, steps).await;
    failure.steps_not_run = steps.ok().and_then(Result::ok).map(|(_, steps)| steps);
    let log = async {
        let log = service.read_job_log(repository, job, cancellation).await;
        if log.is_ok() {
            return log;
        }
        // GitHub can need a moment to store the log of a job that just ended.
        tokio::time::sleep(Duration::from_secs(5)).await;
        service.read_job_log(repository, job, cancellation).await
    };
    failure.faults = match tokio::time::timeout(LOG_TIME, log).await {
        Ok(Ok(log)) => Ok(read_job_faults(&log)),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err("its download took more than two minutes".to_owned()),
    };
    failure
}

/// Before the time ends, ask also while checks go on.
async fn last_look(
    service: &(impl CiStatusService + ?Sized),
    arguments: &StatusArguments,
    status: &mut CiStatus,
    cancellation: &dyn ProcessCancellation,
) {
    if status.open_checks.is_none() {
        ask_merge(service, arguments, status, cancellation).await;
        if status.kind == CiStatusKind::Error {
            status.kind = CiStatusKind::Pending;
        }
        name_run(status);
    }
}

/// Take the state of the head from the merge's own read of it. It knows more than the list
/// of the checks: runs that failed before their first job, and what the target requires.
/// So no pass stands that the merge would refuse, and no failure is missing. If it can't be
/// read, the status is an error, which keeps the failures that are known.
async fn ask_merge(
    service: &(impl CiStatusService + ?Sized),
    arguments: &StatusArguments,
    status: &mut CiStatus,
    cancellation: &dyn ProcessCancellation,
) {
    let repository = &arguments.repository;
    let number = arguments.pr.unsigned_abs();
    match service.read_gate(repository, number, cancellation).await {
        Ok(head) => take_head(repository, status, head),
        Err(error) => {
            let lost = format!("what the merge requires, which could not be read: {error}");
            status.unfinished.push(lost);
            status.kind = CiStatusKind::Error;
            status.checks_observed = false;
        }
    }
}

fn take_head(repository: &GitHubRepositoryRef, status: &mut CiStatus, head: HeadChecks) {
    let is_result = |check: &OpenCheck| check.state != CheckState::Missing;
    if status.checks_empty && !head.open.iter().any(is_result) {
        // Only that nothing is there yet.
        return;
    }
    let why = match head.gate {
        MergeGate::Open(gate) => Some(ci_line(&sanitize_diagnostic_line(&gate.why))),
        MergeGate::Passed { .. } => None,
    };
    let (mut failed, mut cancelled) = (Vec::new(), Vec::new());
    let (mut unfinished, mut unchecked) = (Vec::new(), Vec::new());
    let mut goes_on = false;
    for check in head.open {
        let ids = ci_action_ids(repository, &check.url);
        let row = |name: &str| FailedCheck {
            name: name.to_owned(),
            url: check.url.clone(),
            run_id: ids.map(|(run, _)| run),
            // GitHub can give a job no page of its own.
            job_id: ids.and_then(|(_, job)| job.or(check.job)),
        };
        match check.state {
            CheckState::Done(Conclusion::Skipped) => unchecked.push(check.name),
            CheckState::Done(Conclusion::Cancelled) => {
                cancelled.push(row(&check.told));
                unchecked.push(check.name);
            }
            CheckState::Done(_) => failed.push(row(&check.name)),
            state => {
                goes_on |= state != CheckState::Missing;
                unfinished.push(check.told);
            }
        }
    }
    // Beside a failure a cancelled check is only what that kept from running.
    if failed.is_empty() {
        failed = cancelled;
    }
    failed.sort_by_key(|check| check.job_id.unwrap_or(u64::MAX));
    if why.is_some()
        && let Some(unread) = head.unread
    {
        unfinished.push(format!(
            "what the target requires, of which a part could not be read: {unread}"
        ));
    }
    let was_red = status.kind == CiStatusKind::Fail;
    status.kind = if why.is_none() {
        CiStatusKind::Pass
    } else if goes_on || failed.is_empty() {
        CiStatusKind::Pending
    } else {
        CiStatusKind::Fail
    };
    status.open_checks = why.filter(|_| !was_red || goes_on);
    status.failed = failed;
    status.unfinished = unfinished;
    status.unchecked = unchecked;
    status.checks_empty = false;
}

async fn check_runs(
    service: &(impl CiStatusService + ?Sized),
    arguments: &StatusArguments,
    head_reference: &str,
    cancellation: &dyn ProcessCancellation,
) -> Result<Vec<CheckRun>, String> {
    service
        .read_checks(&arguments.repository, head_reference, cancellation)
        .await
        .map_err(|error| {
            if error.kind() == GitHubActionsErrorKind::DeadlineExceeded {
                eprintln!(
                    "gather_status: gh pr checks timed out after {STATUS_QUERY_TIMEOUT_SECONDS}s; treating as CI status failure"
                );
            }
            error.to_string()
        })
}

fn behind_state(cwd: &Path, arguments: &StatusArguments) -> Result<(usize, bool), String> {
    let commits = commits_behind_base(cwd, &arguments.base_remote, &arguments.base_ref)?;
    let needle = format!("(#{})", arguments.pr).into_bytes();
    let merged = !commits.is_empty()
        && commits
            .iter()
            .any(|commit| contains_bytes(&commit.subject, &needle));
    Ok((commits.len(), merged))
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

/// Every failure, and the whole output of each step that is not understood in a file.
async fn report(
    service: &(impl CiStatusService + ?Sized),
    arguments: &WaitArguments,
    status: &CiStatus,
    cancellation: &dyn ProcessCancellation,
) -> CiReport {
    let repository = &arguments.status.repository;
    let mut report = read_report(service, repository, status, cancellation).await;
    keep_outputs(arguments, &mut report);
    report
}

async fn poll_ci<R: ExternalProcessRunner, S: CiStatusService + ?Sized>(
    service: &S,
    runner: &R,
    cancellation: &dyn ProcessCancellation,
    cwd: &Path,
    arguments: &WaitArguments,
) -> Result<WaitResult, String> {
    let interval = Duration::from_secs(CI_POLL_INTERVAL_SECONDS);
    let timeout = Duration::from_secs(arguments.timeout);
    let started = Instant::now();
    // The time in requests counts too. A caller with a limit of its own relies on it.
    let clock = tokio::time::Instant::now();
    let mut suspended = Duration::ZERO;
    let mut polls = 0_u64;
    let mut failures = StatusFailureState::default();
    let mut startup_empty_since = None;
    let mut startup_active = arguments.startup_deadline > 0;
    let mut red = Red::default();
    loop {
        eprintln!(
            "ci_monitor: CI status query #{} in progress after {}s",
            polls + 1,
            started.elapsed().as_secs()
        );
        let left = timeout.saturating_sub(clock.elapsed().saturating_sub(suspended));
        let mut query = arguments.status.clone();
        query.empty_checks_grace = query.empty_checks_grace.min(left.as_secs().max(1));
        let raw = gather_status(service, runner, cancellation, cwd, &query)
            .await
            .unwrap_or_else(|_| CiStatus::error());
        let mut status = match failures.observe(raw) {
            Ok(status) => status,
            Err(decision) => match red.after_errors() {
                Some(known) => known,
                None => return Ok(terminal(CiStatus::error(), decision, started)),
            },
        };
        let spent = clock.elapsed().saturating_sub(suspended);
        let last = spent + interval >= timeout;
        if last && status.kind == CiStatusKind::Pending && status.checks_observed {
            last_look(service, &arguments.status, &mut status, cancellation).await;
        }
        if red.look(&mut status, last) {
            eprintln!(
                "ci_monitor: failed so far: {}; others go on, and the answer comes when all have ended",
                red.told
            );
        }
        if status.kind == CiStatusKind::NoChecks {
            return Ok(terminal(
                status,
                CiDecision::bail("no-ci-checks-observed"),
                started,
            ));
        }
        let decision = ci_decide(&status, arguments.counters);
        if decision.action != "wait" {
            let mut result = terminal(status, decision, started);
            if result.status.kind == CiStatusKind::Fail {
                result.report =
                    Some(report(service, arguments, &result.status, cancellation).await);
            }
            return Ok(result);
        }
        if startup_active && status.checks_observed {
            if status.checks_empty {
                let empty_since = startup_empty_since.get_or_insert_with(Instant::now);
                if empty_since.elapsed().as_secs() >= arguments.startup_deadline {
                    let mut no_checks = status;
                    no_checks.kind = CiStatusKind::NoChecks;
                    return Ok(terminal(
                        no_checks,
                        CiDecision::bail("no-ci-checks-observed"),
                        started,
                    ));
                }
            } else {
                startup_active = false;
                startup_empty_since = None;
            }
        }
        if last {
            return Ok(terminal(
                status,
                CiDecision::bail("poll-budget-exhausted"),
                started,
            ));
        }
        polls += 1;
        let pause = pause(&status, timeout.saturating_sub(spent));
        eprintln!(
            "ci_monitor: poll {polls} pending after {}s{}; sleeping {}s",
            started.elapsed().as_secs(),
            open_told(&status),
            pause.as_secs()
        );
        let sleep_started = Instant::now();
        tokio::time::sleep(pause).await;
        if sleep_started.elapsed() > Duration::from_secs(60) {
            eprintln!(
                "ci_monitor: detected {}s real-time gap during poll {polls} (threshold 60s); probable host suspend, not counting it",
                sleep_started.elapsed().as_secs()
            );
            suspended += sleep_started.elapsed().saturating_sub(pause);
        }
    }
}

/// How long to wait for the next look, with `left` of the time.
fn pause(status: &CiStatus, left: Duration) -> Duration {
    let interval = Duration::from_secs(CI_POLL_INTERVAL_SECONDS);
    if status.open_checks.is_none() {
        return interval;
    }
    // The look at what the target requires takes a dozen requests or more. But the last
    // look comes at the end of the time.
    let left = left.saturating_sub(interval);
    (interval * 5).min(left).max(interval)
}

fn terminal(status: CiStatus, decision: CiDecision, started: Instant) -> WaitResult {
    let suffix = decision
        .bail_reason
        .map_or_else(String::new, |reason| format!(" ({reason})"));
    eprintln!(
        "ci_monitor: CI {} after {}s -> {}{}{}",
        status.kind.as_str(),
        started.elapsed().as_secs(),
        decision.action,
        suffix,
        open_told(&status)
    );
    WaitResult {
        status,
        decision,
        elapsed: started.elapsed().as_secs(),
        report: None,
    }
}

fn open_told(status: &CiStatus) -> String {
    status
        .open_checks
        .as_ref()
        .map_or_else(String::new, |open| format!("; not passed: {open}"))
}

/// The line that names what keeps a head with green checks from being merged.
fn open_line(status: &CiStatus) -> String {
    status
        .open_checks
        .as_ref()
        .map_or_else(String::new, |open| format!("OPEN_CHECKS={open}\n"))
}

const fn unexpected_wait_result(elapsed: u64) -> WaitResult {
    WaitResult {
        status: CiStatus::pending(),
        decision: CiDecision::bail("ci-wait-unexpected-exit"),
        elapsed,
        report: None,
    }
}

const fn signal_exit_code(signal: ShutdownSignal) -> u8 {
    match signal {
        ShutdownSignal::Hangup => 129,
        ShutdownSignal::Interrupt => 130,
        ShutdownSignal::Terminate => 143,
    }
}

fn emit_status(status: &CiStatus) {
    println!("CI_STATUS={}", status.kind.as_str());
    println!("BEHIND_COUNT={}", status.behind_count);
    println!(
        "FAILED_RUN_ID={}",
        status.failed_run_id.as_deref().unwrap_or_default()
    );
    println!("CONFLICTED={}", status.conflicted);
    print!("{}", open_line(status));
}

fn emit_decision(decision: CiDecision) {
    println!("ACTION={}", decision.action);
    println!("BAIL_REASON={}", decision.bail_reason.unwrap_or_default());
}

/// How many faults, and how many names of a list, the result itself shows, and how many
/// failed checks. Its file has them all.
const SHOWN: usize = 30;
const CHECKS_SHOWN: usize = 100;
/// The longest value of the result.
const VALUE_BYTES: usize = 1000;

/// Write the whole output of each step that is not understood beside the file of the
/// failures. Its last lines alone can miss the first of many faults.
fn keep_outputs(query: &WaitArguments, report: &mut CiReport) {
    let mut number = 0;
    for failure in &mut report.failures {
        let unread = failure.faults.iter().flat_map(|faults| &faults.unread);
        let outputs = unread.map(|step| {
            number += 1;
            let file = appended(&query.failures_file, &format!(".step-{number}.log"));
            let file = std::path::absolute(&file).unwrap_or(file);
            let root = file.parent().unwrap_or_else(|| Path::new("/"));
            // The download has a limit of its own.
            step.keep(&file, root, usize::MAX).map_or_else(
                |error| format!("its whole output could not be written: {error}"),
                |kept| kept.pointer(&file.display().to_string()),
            )
        });
        failure.outputs = outputs.collect();
    }
}

/// Write the file with every failure, and give its path, or nothing if that failed.
fn write_failures(query: &WaitArguments, report: &CiReport) -> String {
    let file = &query.failures_file;
    let written = atomic_output_write(file, &report.render());
    if let Err(error) = &written {
        eprintln!("ci_monitor: the list of all failures could not be written: {error}");
    }
    written.map_or_default(|()| file.display().to_string())
}

fn wait_output(result: &WaitResult, iteration: u64) -> String {
    format!(
        "ACTION={}\nCI_STATUS={}\nBEHIND_COUNT={}\nCONFLICTED={}\nFAILED_RUN_ID={}\nBAIL_REASON={}\nITERATION={}\nELAPSED={}\n{}",
        result.decision.action,
        result.status.kind.as_str(),
        result.status.behind_count,
        result.status.conflicted,
        result.status.failed_run_id.as_deref().unwrap_or_default(),
        result.decision.bail_reason.unwrap_or_default(),
        iteration,
        result.elapsed,
        open_line(&result.status),
    )
}

/// The whole answer of a wait.
fn answer(result: &WaitResult, query: &WaitArguments) -> String {
    let red = result.report.as_ref();
    let red = red.map_or_else(String::new, |report| red_output(report, query));
    wait_output(result, query.counters.iteration) + &red
}

/// What a red has more: the file with every failure, the failed checks, the first faults,
/// and how many others there are.
fn red_output(report: &CiReport, query: &WaitArguments) -> String {
    let mut text = String::new();
    let file = write_failures(query, report);
    let mut field = |key: &str, value: &str| {
        let value = if value.len() > VALUE_BYTES {
            let end = value.floor_char_boundary(VALUE_BYTES);
            format!("{} ... (cut here, see FAILURES_FILE)", &value[..end])
        } else {
            value.to_owned()
        };
        let _ = writeln!(text, "{key}={value}");
    };
    let mut list = |count: &str, one: &str, lines: &[String], most: usize| {
        let shown = lines.len().min(most);
        field(count, &lines.len().to_string());
        for (index, line) in lines[..shown].iter().enumerate() {
            field(&format!("{one}_{}", index + 1), line);
        }
        field(
            &format!("{count}_NOT_SHOWN"),
            &(lines.len() - shown).to_string(),
        );
    };
    list(
        "FAILED_CHECKS",
        "FAILED_CHECK",
        &report.checks(),
        CHECKS_SHOWN,
    );
    list("FAULTS", "FAULT", &report.lines(), SHOWN);
    list(
        "WITHOUT_RESULT",
        "WITHOUT_RESULT",
        &report.without_result(),
        SHOWN,
    );
    list("NOT_CHECKED", "NOT_CHECKED", &report.not_checked(), SHOWN);
    let runs: Vec<String> = report.run_ids().iter().map(u64::to_string).collect();
    format!(
        "{text}FAILED_RUN_IDS={}\nFAILURES_FILE={file}\n",
        runs.join(",")
    )
}

/// `path` with its folder in the one form that the system knows and in small letters, so
/// that two ways to write a path are equal, also on a disk that knows no case.
fn resolved(path: &Path) -> String {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let folder = path.parent().and_then(|folder| folder.canonicalize().ok());
    let path = match (folder, path.file_name()) {
        (Some(folder), Some(name)) => folder.join(name),
        _ => path,
    };
    path.to_string_lossy().to_lowercase()
}

/// The files of a wait with the output file `path`, but for that of the failures.
fn wait_files(path: &Path) -> [PathBuf; 3] {
    ["", ".done", ".tmp"].map(|suffix| appended(path, suffix))
}

fn clean_wait_files(path: &Path) -> Result<(), String> {
    for candidate in wait_files(path) {
        if let Err(error) = fs::remove_file(&candidate)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(error.to_string());
        }
    }
    Ok(())
}

fn publish_wait_files(path: &Path, text: &str, code: u8) -> Result<(), String> {
    atomic_output_write(path, text)?;
    atomic_output_write(&appended(path, ".done"), &format!("{code}\n"))
}

fn atomic_output_write(path: &Path, text: &str) -> Result<(), String> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| error.to_string())?
            .join(path)
    };
    let parent = absolute
        .parent()
        .ok_or_else(|| "CI wait output path has no parent".to_owned())?;
    private_atomic_write(&absolute, text, parent).map_err(|error| error.to_string())
}

fn appended(path: &Path, suffix: &str) -> PathBuf {
    let mut value = path.as_os_str().to_os_string();
    value.push(suffix);
    PathBuf::from(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use larch_core::{
        CheckBucket, DuplicatePolicy, GitHubActionsError, KvDocument, OpenGate, ParseOptions,
        ProcessError,
    };
    use larch_test_support::{
        FakeProcessRunner, GitFixture, GitRepository, NeverCancelled, ProcessOutputBuilder,
    };
    use std::{
        collections::{BTreeMap, VecDeque},
        sync::Mutex,
    };

    type Checks = Result<Vec<CheckRun>, GitHubActionsError>;

    #[derive(Default)]
    struct FakeCiService {
        pulls: Mutex<VecDeque<Result<PullRequestCiState, GitHubActionsError>>>,
        checks: Mutex<VecDeque<Checks>>,
        /// Status and attempt of the runs that can be read, a poll after the other. The
        /// last one stays.
        runs: Mutex<BTreeMap<u64, VecDeque<(&'static str, u32)>>>,
        /// The answers for the log of each job.
        logs: Mutex<BTreeMap<u64, VecDeque<String>>>,
        /// What the list of the checks takes.
        delay: Duration,
        /// The merge's judgements, and after the last those of the next list of the checks.
        gates: Mutex<VecDeque<Result<MergeGate, String>>>,
        /// The checks of the judgements, else the one that each names.
        open: Mutex<VecDeque<Vec<OpenCheck>>>,
    }

    impl FakeCiService {
        fn new(
            pulls: impl IntoIterator<Item = Result<PullRequestCiState, GitHubActionsError>>,
            checks: impl IntoIterator<Item = Checks>,
        ) -> Self {
            Self {
                pulls: Mutex::new(pulls.into_iter().collect()),
                checks: Mutex::new(checks.into_iter().collect()),
                ..Self::default()
            }
        }
    }

    fn open(name: &str, at: &str, state: CheckState) -> OpenCheck {
        OpenCheck {
            name: name.to_owned(),
            told: name.to_owned(),
            job: None,
            url: format!("https://github.com/o/r/actions/runs/{at}"),
            state,
        }
    }

    fn refusal(why: &str, run: Option<&str>) -> MergeGate {
        MergeGate::Open(OpenGate {
            why: why.to_owned(),
            failed: run.is_some(),
            failed_run_id: run.map(str::to_owned),
        })
    }

    impl FakeCiService {
        fn head(&self) -> Result<HeadChecks, String> {
            let gate = self.gates.lock().unwrap().pop_front();
            let mut rows = self.open.lock().unwrap().pop_front();
            let gate = match gate {
                Some(gate) => gate?,
                None => self.next_list(&mut rows)?,
            };
            if let (MergeGate::Open(gate), None) = (&gate, &rows) {
                let run = gate.failed_run_id.as_deref();
                let cancelled = CheckState::Done(Conclusion::Cancelled);
                let state = if gate.failed {
                    cancelled
                } else {
                    CheckState::Missing
                };
                rows = Some(vec![open(&gate.why, run.unwrap_or("12"), state)]);
            }
            let open = rows.unwrap_or_default();
            Ok(HeadChecks {
                gate,
                open,
                unread: None,
            })
        }

        fn next_list(&self, rows: &mut Option<Vec<OpenCheck>>) -> Result<MergeGate, String> {
            use CheckBucket::{Cancel, Fail, Pass, Pending, Skipping};
            let next = self.checks.lock().unwrap().front().cloned().unwrap();
            let mut checks = next.map_err(|error| error.to_string())?;
            checks.retain(|check| check.bucket != Pass);
            let mut passed = true;
            let found = checks.iter().map(|check| {
                passed &= check.bucket == Skipping;
                let state = match check.bucket {
                    Fail => CheckState::Done(Conclusion::Failure),
                    Cancel => CheckState::Done(Conclusion::Cancelled),
                    Pending => CheckState::Running,
                    Pass | Skipping => CheckState::Done(Conclusion::Skipped),
                };
                let url = check.details_url.clone().unwrap_or_default();
                OpenCheck {
                    url,
                    ..open(&check.name, "", state)
                }
            });
            let found: Vec<_> = found.collect();
            *rows = Some(found);
            Ok(if passed {
                MergeGate::Passed { unread: None }
            } else {
                refusal("open", None)
            })
        }
    }

    #[rustfmt::skip]
    impl CiStatusService for FakeCiService {
        fn read_pull_state(&self, _repository: &GitHubRepositoryRef, _number: u64, _cancellation: &dyn ProcessCancellation) -> impl Future<Output = Result<PullRequestCiState, GitHubActionsError>> {
            std::future::ready(self.pulls.lock().unwrap().pop_front().unwrap())
        }
        fn read_checks(&self, _repository: &GitHubRepositoryRef, _git_reference: &str, _cancellation: &dyn ProcessCancellation) -> impl Future<Output = Checks> {
            let mut checks = self.checks.lock().unwrap();
            let next = if checks.len() > 1 { checks.pop_front() } else { checks.front().cloned() };
            async { tokio::time::sleep(self.delay).await; next.unwrap() }
        }
        fn read_gate(&self, _repository: &GitHubRepositoryRef, _number: u64, _cancellation: &dyn ProcessCancellation) -> impl Future<Output = Result<HeadChecks, String>> {
            std::future::ready(self.head())
        }
        fn read_run(&self, _repository: &GitHubRepositoryRef, run_id: u64, _cancellation: &dyn ProcessCancellation) -> impl Future<Output = Result<WorkflowRun, GitHubActionsError>> {
            let run = self.runs.lock().unwrap().get_mut(&run_id).and_then(|run| if run.len() > 1 { run.pop_front() } else { run.front().copied() });
            std::future::ready(run.ok_or_else(offline).map(|(status, attempt)| WorkflowRun { database_id: run_id, status: status.to_owned(), conclusion: None, head_sha: String::new(), event: String::new(), workflow_name: "nightly".to_owned(), attempt }))
        }
        fn read_job_log(&self, _repository: &GitHubRepositoryRef, job_id: u64, _cancellation: &dyn ProcessCancellation) -> impl Future<Output = Result<String, GitHubActionsError>> {
            let log = self.logs.lock().unwrap().get_mut(&job_id).and_then(|log| if log.len() > 1 { log.pop_front() } else { log.front().cloned() });
            std::future::ready(log.filter(|log| !log.is_empty()).ok_or_else(offline))
        }
        fn read_job(&self, _repository: &GitHubRepositoryRef, job_id: u64, _cancellation: &dyn ProcessCancellation) -> impl Future<Output = Result<(u32, Vec<String>), GitHubActionsError>> {
            std::future::ready(match job_id { 4 => Ok((1, vec!["scan".to_owned()])), 5 => Ok((2, Vec::new())), _ => Err(offline()) })
        }
    }

    fn offline() -> GitHubActionsError {
        GitHubActionsError::new(GitHubActionsErrorKind::Transport, "offline")
    }

    fn job(run: u64, job: u64, name: &str, bucket: CheckBucket) -> CheckRun {
        CheckRun {
            name: name.to_owned(),
            details_url: Some(format!(
                "https://github.com/o/r/actions/runs/{run}/job/{job}"
            )),
            bucket,
            ..pass_check()
        }
    }

    fn log(output: &str) -> String {
        format!(
            "{output}\n##[error]Process completed with exit code 1.\nCleaning up orphan processes\n"
        )
    }

    /// Wait for these checks, a poll after the other, and give the result, its fields and
    /// the file of the failures.
    async fn wait_for(
        polls: Vec<Checks>,
        runs: &[(u64, &[(&'static str, u32)])],
        logs: &[(u64, &[String])],
        timeout: u64,
    ) -> (WaitResult, BTreeMap<String, String>, String) {
        wait_on(always(polls), runs, logs, timeout).await
    }

    /// An open pull request without a conflict, with these checks.
    fn always(polls: impl IntoIterator<Item = Checks>) -> FakeCiService {
        let clean = || Ok(pull(false, PullRequestMergeState::Clean));
        FakeCiService::new(std::iter::repeat_with(clean).take(200), polls)
    }

    async fn wait_on(
        mut service: FakeCiService,
        runs: &[(u64, &[(&'static str, u32)])],
        logs: &[(u64, &[String])],
        timeout: u64,
    ) -> (WaitResult, BTreeMap<String, String>, String) {
        let runs = runs
            .iter()
            .map(|(id, run)| (*id, run.iter().copied().collect()));
        service.runs = Mutex::new(runs.collect());
        let logs = logs
            .iter()
            .map(|(id, logs)| (*id, logs.iter().cloned().collect()));
        service.logs = Mutex::new(logs.collect());
        let fetch = || Ok(ProcessOutputBuilder::success().build());
        let runner = FakeProcessRunner::new(std::iter::repeat_with(fetch).take(200));
        let root = tempfile::tempdir().unwrap();
        let mut query = wait_query(timeout, 0, 0);
        query.failures_file = root.path().join("failures.md");
        let result = poll_ci(&service, &runner, &NeverCancelled, root.path(), &query)
            .await
            .unwrap();
        let output = answer(&result, &query);
        let fields = KvDocument::parse(&output, ParseOptions::legacy()).unwrap();
        let fields = fields.select(DuplicatePolicy::Last);
        let file = fs::read_to_string(root.path().join("failures.md"));
        (result, fields, file.unwrap_or_default())
    }

    #[tokio::test(start_paused = true)]
    async fn a_red_names_every_fault_of_every_job_once_all_have_ended() {
        use CheckBucket::{Fail, Pass, Pending, Skipping};
        let checks = |slow, late: &[CheckRun]| {
            let mut checks = vec![
                job(9, 4, "lint", Fail),
                job(9, 5, "tests", slow),
                job(9, 6, "docs", Pass),
            ];
            checks.extend_from_slice(late);
            checks
        };
        let late = [job(9, 7, "gate", Fail), job(9, 8, "publish", Skipping)];
        let many: String = (0..400).fold(String::new(), |rows, row| {
            rows + "docs/a.md:" + &row.to_string() + ": no owner\n"
        });
        // After the second poll every check has ended, and the gate has none yet, also
        // not when the run has just ended.
        let polls = vec![
            Ok(checks(Pending, &[])),
            Ok(checks(Fail, &[])),
            Ok(checks(Fail, &[])),
            Ok(checks(Fail, &late)),
        ];
        let (result, fields, file) = wait_for(
            polls,
            &[(
                9,
                &[("in_progress", 1), ("in_progress", 1), ("completed", 1)],
            )],
            &[
                // The log comes a moment after the job's end.
                (4, &[String::new(), log("a.rs:1: x")]),
                (5, &[log(&many)]),
                (
                    7,
                    &["##[error]tests result=failure\nCleaning up orphan processes".to_owned()],
                ),
            ],
            600,
        )
        .await;
        assert_eq!(result.decision.action, "evaluate_failure");
        for (key, value) in [
            ("FAILED_RUN_ID", "9"),
            ("FAILED_RUN_IDS", "9"),
            ("FAILED_CHECKS", "3"),
            (
                "FAILED_CHECK_1",
                "lint https://github.com/o/r/actions/runs/9/job/4",
            ),
            ("FAULTS", "402"),
            ("FAULT_1", "lint: lint at a.rs:1: x"),
            ("FAULT_30", "tests: lint at docs/a.md:28: no owner"),
            ("FAULTS_NOT_SHOWN", "372"),
            ("WITHOUT_RESULT", "0"),
            ("NOT_CHECKED", "3"),
            ("NOT_CHECKED_1", "lint / scan"),
            (
                "NOT_CHECKED_2",
                "gate / its list of steps could not be read",
            ),
            ("NOT_CHECKED_3", "publish"),
        ] {
            assert_eq!(fields[key], value, "{key}");
        }
        assert!(!fields.contains_key("FAULT_31"));
        assert!(fields["FAILURES_FILE"].ends_with("failures.md"));
        assert_eq!(file.matches("- lint at docs/a.md:").count(), 400);
        assert!(file.contains("- gate tests: tests result=failure"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_job_that_does_not_end_is_named_after_the_limit() {
        use CheckBucket::{Fail, Pending};
        let checks = || vec![job(9, 4, "lint", Fail), job(8, 5, "slow", Pending)];
        // The end of the whole wait and a status that can't be read any more hide nothing
        // of what is known.
        for (polls, timeout, lost) in [
            (vec![Ok(checks())], 30, false),
            (vec![Ok(checks()), Err(offline())], 1800, true),
        ] {
            let logs = [(4, &[log("a.rs:1: x")][..])];
            let runs = [(9, &[("completed", 1)][..]), (8, &[("in_progress", 1)][..])];
            let (result, fields, file) = wait_for(polls, &runs, &logs, timeout).await;
            assert_eq!(result.decision.action, "evaluate_failure");
            assert_eq!(fields["WITHOUT_RESULT_1"], "slow");
            assert_eq!(fields["FAULTS"], "1");
            assert!(file.contains("## Without a result yet\n\n- slow\n"));
            assert_eq!(file.contains("could not be read any more"), lost);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_failures_of_an_earlier_try_do_not_count() {
        use CheckBucket::Fail;
        let runs = [(9, &[("queued", 2)][..])];
        let old = job(9, 4, "lint", Fail);
        let polls = vec![Ok(vec![old.clone()]), Ok(vec![pass_check()])];
        let (result, ..) = wait_for(polls, &runs, &[], 1800).await;
        assert_eq!(result.decision.action, "merge");
        assert_eq!(result.report, None);
        // The failures of the newest try do.
        let one = always([Ok(vec![old, job(9, 5, "tests", Fail)])]);
        *one.gates.lock().unwrap() = [Err("offline".to_owned())].into();
        let (_, fields, _) = wait_on(one, &runs, &[], 1800).await;
        assert_eq!(fields["FAILED_CHECKS"], "1");
        assert!(fields["FAILED_CHECK_1"].starts_with("tests "));
    }

    #[tokio::test(start_paused = true)]
    async fn the_last_read_loses_nothing_and_a_new_run_is_waited_for() {
        use CheckBucket::{Fail, Pass, Pending};
        let lint = job(9, 4, "lint", Fail);
        let runs = [
            (9, &[("completed", 1)][..]),
            (8, &[("in_progress", 1), ("completed", 1)][..]),
        ];
        // The merge's read fails at first, and then shows a job that goes on.
        let first = Ok(vec![lint.clone()]);
        let build = |bucket| Ok(vec![lint.clone(), job(8, 6, "build", bucket)]);
        let polls = vec![
            first.clone(),
            Err(offline()),
            first,
            build(Pending),
            build(Fail),
        ];
        let (_, fields, _) = wait_for(polls, &runs, &[], 1800).await;
        assert_eq!(fields["WITHOUT_RESULT"], "0");
        assert_eq!(fields["FAILED_CHECKS"], "2");
        assert_eq!(fields["FAILED_RUN_IDS"], "8,9");
        // Green checks of a run that goes on are no pass.
        let polls = vec![Ok(vec![job(8, 6, "build", Pass)]), Ok(vec![lint])];
        let runs = [(9, &[("completed", 1)][..]), (8, &[("in_progress", 1)][..])];
        let (result, ..) = wait_for(polls, &runs, &[], 1800).await;
        assert_eq!(result.decision.action, "evaluate_failure");
    }

    #[test]
    fn the_head_as_the_merge_reads_it_replaces_the_list() {
        use CheckState::{Done, Missing, Running, WaitingApproval};
        use Conclusion::{Cancelled, Failure, Skipped};
        let look = |open: Vec<OpenCheck>, unread: Option<&str>| {
            let mut status = CiStatus::pending();
            let head = HeadChecks {
                gate: refusal("why", None),
                open,
                unread: unread.map(str::to_owned),
            };
            take_head(&query().repository, &mut status, head);
            status
        };
        // The second job has no page of its own, and two commit statuses no address.
        let mut second = open("CI/tests", "9", Done(Failure));
        second.job = Some(5);
        let mut own = open("status/a", "", Done(Failure));
        own.url = String::new();
        let rows = vec![
            own.clone(),
            own,
            second,
            open("CI/lint", "9/job/4", Done(Failure)),
            open("CI/docs", "9/job/6", Done(Cancelled)),
            open("CI/off", "9/job/7", Done(Skipped)),
            open("bad.yml", "7", Done(Failure)),
            open("required", "", Missing),
        ];
        let status = look(rows, Some("rules"));
        assert_eq!(status.kind, CiStatusKind::Fail);
        let failed = status
            .failed
            .iter()
            .map(|check| (&*check.name, check.job_id));
        assert_eq!(
            failed.collect::<Vec<_>>(),
            [
                ("CI/lint", Some(4)),
                ("CI/tests", Some(5)),
                ("status/a", None),
                ("status/a", None),
                ("bad.yml", None)
            ]
        );
        assert_eq!(status.unchecked, ["CI/docs", "CI/off"]);
        assert_eq!(status.unfinished.len(), 2);
        assert!(status.unfinished[1].ends_with("could not be read: rules"));
        // The answer waits for what goes on.
        for state in [Running, WaitingApproval] {
            let slow = open("CI/slow", "9/job/6", state);
            let status = look(
                vec![open("CI/docs", "9/job/5", Done(Cancelled)), slow],
                None,
            );
            assert_eq!(status.kind, CiStatusKind::Pending);
            assert_eq!(status.failed[0].name, "CI/docs");
            assert_eq!(status.unfinished, ["CI/slow"]);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn what_only_the_merge_reads_is_a_failure_in_the_list() {
        use CheckBucket::{Cancel, Fail, Pending};
        let runs = [(9, &[("completed", 1)][..]), (8, &[("in_progress", 1)][..])];
        let service = |checks: Vec<CheckRun>| always([Ok(checks)]);
        let lint = || job(9, 4, "lint", Fail);
        let failed = |name: &str, at: &str| open(name, at, CheckState::Done(Conclusion::Failure));
        // Green for GitHub, but no pass for the merge.
        let mut one = service(vec![job(9, 4, "lint", Cancel)]);
        one.gates = Mutex::new([Ok(refusal("required check lint: cancelled", Some("9")))].into());
        let (_, fields, _) = wait_on(one, &runs, &[], 600).await;
        for (key, value) in [
            ("OPEN_CHECKS", "required check lint: cancelled"),
            ("FAILED_CHECKS", "1"),
            ("FAILED_RUN_IDS", "9"),
            ("NOT_CHECKED", "1"),
        ] {
            assert_eq!(fields[key], value);
        }
        // A run that failed before its first job shows no check at all.
        let mut one = service(Vec::new());
        one.gates = Mutex::new([Ok(refusal("bad", Some("7")))].into());
        let (_, fields, _) = wait_on(one, &runs, &[], 600).await;
        assert_eq!(fields["FAILED_RUN_IDS"], "7");
        // The time ends while another check goes on.
        let one = service(vec![lint(), job(8, 5, "slow", Pending)]);
        let rows = vec![
            failed("lint", "9/job/4"),
            failed("bad", "7"),
            open("slow", "8", CheckState::Running),
        ];
        *one.gates.lock().unwrap() = [Ok(refusal("bad", Some("7")))].into();
        *one.open.lock().unwrap() = [rows.clone()].into();
        let (_, fields, _) = wait_on(one, &runs, &[], 10).await;
        assert_eq!(fields["FAILED_RUN_IDS"], "7,9");
        assert_eq!(fields["WITHOUT_RESULT_1"], "slow");
        // The merge's read fails after it named that run.
        let one = service(vec![lint()]);
        let lost = || Err("offline".to_owned());
        *one.gates.lock().unwrap() = [Ok(refusal("bad", Some("7"))), lost(), lost(), lost()].into();
        *one.open.lock().unwrap() = [rows.clone()].into();
        let (_, fields, _) = wait_on(one, &runs, &[], 600).await;
        assert_eq!(fields["FAILED_RUN_IDS"], "7,9");
        // Nor does the list of the checks forget it, or a failure that it shows anew.
        let docs = job(9, 6, "docs", Fail);
        let slow = || job(8, 5, "slow", Pending);
        let one = always([
            Ok(vec![lint()]),
            Ok(vec![slow()]),
            Ok(vec![lint(), docs]),
            Err(offline()),
        ]);
        let going = rows;
        *one.gates.lock().unwrap() = [Ok(refusal("bad", Some("7"))), lost()].into();
        *one.open.lock().unwrap() = [going].into();
        let (_, fields, _) = wait_on(one, &runs, &[], 600).await;
        assert_eq!(fields["FAILED_CHECKS"], "3");
        assert_eq!(fields["FAILED_RUN_IDS"], "7,9");
        // A try that passed in the meantime is a pass.
        for checks in [vec![lint()], vec![slow()]] {
            let one = service(checks);
            let passed = MergeGate::Passed { unread: None };
            *one.gates.lock().unwrap() = [Ok(passed)].into();
            let (result, ..) = wait_on(one, &runs, &[], 10).await;
            assert_eq!(result.decision.action, "merge");
        }
        // It never succeeds: what the checks show is the answer, and says so.
        let one = service(vec![lint()]);
        *one.gates.lock().unwrap() = [lost(), lost(), lost()].into();
        let (_, fields, _) = wait_on(one, &runs, &[], 600).await;
        assert!(fields["FAILED_CHECK_1"].starts_with("lint "));
        assert_eq!(
            fields["WITHOUT_RESULT_1"],
            "what the merge requires, which could not be read: offline"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_time_of_requests_counts_too() {
        let slow = job(9, 5, "slow", CheckBucket::Pending);
        let polls = [Ok(vec![job(9, 4, "lint", CheckBucket::Fail), slow])];
        let clean = std::iter::repeat_with(|| Ok(pull(false, PullRequestMergeState::Clean)));
        let mut service = FakeCiService::new(clean.take(200), polls);
        service.delay = Duration::from_secs(20);
        let fetch = || Ok(ProcessOutputBuilder::success().build());
        let runner = FakeProcessRunner::new(std::iter::repeat_with(fetch).take(200));
        let start = tokio::time::Instant::now();
        let query = wait_query(600, 0, 0);
        let wait = poll_ci(&service, &runner, &NeverCancelled, Path::new("/"), &query);
        assert_eq!(wait.await.unwrap().status.kind, CiStatusKind::Fail);
        let took = start.elapsed().as_secs();
        assert!((570..640).contains(&took), "{took}");
    }

    #[tokio::test(start_paused = true)]
    async fn an_unknown_form_leads_to_the_whole_output() {
        let rows = "E   assert 1 == 2\n".repeat(300);
        let checks = vec![job(9, 4, "pytest", CheckBucket::Fail)];
        let logs = [(4, &[log(&rows)][..])];
        let runs = [(9, &[("completed", 1)][..])];
        let (result, fields, file) = wait_for(vec![Ok(checks)], &runs, &logs, 1800).await;
        let step = &result.report.unwrap().failures[0]
            .faults
            .clone()
            .unwrap()
            .unread[0];
        assert!(step.whole.contains(&rows));
        let said = &fields["FAULT_1"];
        assert!(
            said.contains("read all 302 lines of the output in "),
            "{said}"
        );
        assert!(file.contains("failures.md.step-1.log: any of them can name another fault"));
    }

    #[test]
    fn a_merge_after_a_red_stays_a_merge() {
        let failed = vec![FailedCheck {
            name: "lint".to_owned(),
            url: String::new(),
            run_id: None,
            job_id: None,
        }];
        let mut red = Red::default();
        red.look(
            &mut CiStatus {
                failed,
                checks_observed: true,
                ..CiStatus::pending()
            },
            false,
        );
        let mut merged = CiStatus {
            kind: CiStatusKind::Merged,
            ..CiStatus::pending()
        };
        red.look(&mut merged, true);
        assert_eq!(merged.kind, CiStatusKind::Merged);
    }

    #[tokio::test(start_paused = true)]
    async fn what_could_not_be_read_is_said() {
        let mut other = job(1, 1, "scan", CheckBucket::Fail);
        other.details_url = Some("https://ci.example/7".to_owned());
        let jobs = vec![job(9, 4, "lint", CheckBucket::Fail), other];
        let service = always([Ok(jobs)]);
        *service.gates.lock().unwrap() = [Err("offline".to_owned())].into();
        let (_, fields, _) = wait_on(service, &[], &[], 1800).await;
        assert_eq!(fields["FAULTS"], "2");
        assert_eq!(fields["FAULT_1"], "lint: no log could be read: offline");
        let none = "scan: no log could be read: the check is not a job of GitHub Actions";
        assert_eq!(fields["FAULT_2"], none);
        let run = "run 9, whose state could not be read";
        assert_eq!(fields["WITHOUT_RESULT_1"], run);
    }

    #[test]
    fn the_file_of_the_failures_has_a_path_of_its_own() {
        for (path, output, good) in [
            ("/usr/failures", "/usr/out", true),
            ("/usr/out", "/usr/out", false),
            ("/usr/out.done", "/usr/out", false),
            ("/usr/OUT", "/usr/out", false),
            ("/usr/bin/../out", "/usr/out", false),
            ("/usr/x\nACTION=merge", "/usr/out", false),
            // The whole output of a step has this path.
            ("/usr/x", "/usr/x.step-1.log", false),
        ] {
            let values = [
                "--pr",
                "7",
                "--repo",
                "o/r",
                "--output-file",
                output,
                "--failures-file",
                path,
            ];
            let parsed = parse(&raw(&values).arguments, WAIT_OPTIONS, WAIT_USAGE, "wait").unwrap();
            assert_eq!(wait_arguments(&parsed).is_ok(), good, "{path}");
        }
    }

    #[rustfmt::skip]
    fn raw(values: &[&str]) -> Arguments { Arguments { arguments: values.iter().map(OsString::from).collect() } }

    #[rustfmt::skip]
    fn query() -> StatusArguments {
        StatusArguments { pr: 7, repository: GitHubRepositoryRef::new("o", "r").unwrap(), base_remote: "origin".to_owned(), base_ref: "main".to_owned(), empty_checks_grace: 0 }
    }

    #[rustfmt::skip]
    fn pull(merged: bool, merge_state: PullRequestMergeState) -> PullRequestCiState { PullRequestCiState { merged, merge_state } }

    #[rustfmt::skip]
    fn pass_check() -> CheckRun {
        CheckRun { name: "ci".to_owned(), status: "completed".to_owned(), conclusion: Some("success".to_owned()), details_url: None, description: None, wall_clock_seconds: None, bucket: CheckBucket::Pass }
    }

    #[rustfmt::skip]
    fn pending_check() -> CheckRun { CheckRun { status: "in_progress".to_owned(), bucket: CheckBucket::Pending, ..pass_check() } }

    #[rustfmt::skip]
    fn wait_query(timeout: u64, startup_deadline: u64, empty_checks_grace: u64) -> WaitArguments {
        let mut status=query(); status.empty_checks_grace=empty_checks_grace;
        WaitArguments { status, counters: CiCounters { iteration: 0, rebase_count: 0, fix_attempts: 0 }, timeout, startup_deadline, output_file: None, failures_file: PathBuf::from("unused") }
    }

    #[rustfmt::skip]
    async fn run_poll(pulls: impl IntoIterator<Item = Result<PullRequestCiState, GitHubActionsError>>, checks: impl IntoIterator<Item = Result<Vec<CheckRun>, GitHubActionsError>>, processes: impl IntoIterator<Item = Result<larch_core::ProcessOutput, ProcessError>>, arguments: &WaitArguments) -> WaitResult {
        let service=FakeCiService::new(pulls,checks); let runner=FakeProcessRunner::new(processes); let root=tempfile::tempdir().unwrap();
        poll_ci(&service,&runner,&NeverCancelled,root.path(),arguments).await.unwrap()
    }

    #[rustfmt::skip]
    fn gather_once(pull: Result<PullRequestCiState, GitHubActionsError>, checks: impl IntoIterator<Item = Result<Vec<CheckRun>, GitHubActionsError>>, processes: impl IntoIterator<Item = Result<larch_core::ProcessOutput, ProcessError>>) -> Result<CiStatus, String> {
        let service=FakeCiService::new([pull],checks); let runner=FakeProcessRunner::new(processes); let root=tempfile::tempdir().unwrap();
        LarchRuntime::new().unwrap().block_on(gather_status(&service,&runner,&NeverCancelled,root.path(),&query()))
    }

    #[test]
    #[rustfmt::skip]
    fn wait_parser_preserves_defaults_and_additive_startup_deadline() {
        let parsed=parse(&raw(&["--pr","7","--repo","o/r"]).arguments,WAIT_OPTIONS,WAIT_USAGE,"wait").unwrap(); let query=wait_arguments(&parsed).unwrap();
        assert_eq!((query.status.empty_checks_grace,query.timeout,query.startup_deadline),(120,1800,0));
    }

    #[test]
    #[rustfmt::skip]
    fn output_file_contract_keeps_order_and_done_marker() {
        let root=tempfile::tempdir().unwrap(); let path=root.path().join("wait.env"); let result=WaitResult { status: CiStatus::pending(), decision: CiDecision::bail("poll-budget-exhausted"), elapsed: 12, report: None }; let mut query=wait_query(1,0,0); query.counters.iteration=3;
        publish_wait_files(&path,&wait_output(&result,3),0).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(),"ACTION=bail\nCI_STATUS=pending\nBEHIND_COUNT=0\nCONFLICTED=false\nFAILED_RUN_ID=\nBAIL_REASON=poll-budget-exhausted\nITERATION=3\nELAPSED=12\n"); assert_eq!(fs::read_to_string(root.path().join("wait.env.done")).unwrap(),"0\n");
    }

    #[test]
    #[rustfmt::skip]
    fn squash_race_search_is_byte_preserving() { assert!(contains_bytes(b"Port the monitor (#8619)",b"(#8619)")); assert!(!contains_bytes(b"Port the monitor (#8620)",b"(#8619)")); }

    #[test]
    #[rustfmt::skip]
    fn status_gathering_preserves_failure_and_fallback_boundaries() {
        assert_eq!(gather_once(Ok(pull(true,PullRequestMergeState::Unknown)),[],[]).unwrap().kind,CiStatusKind::Merged);
        assert!(gather_once(Err(GitHubActionsError::new(GitHubActionsErrorKind::DeadlineExceeded,"late")),[],[]).is_err());
        let failed_fetch=gather_once(Err(GitHubActionsError::new(GitHubActionsErrorKind::Transport,"offline")),[],[Ok(ProcessOutputBuilder::failure(1).build())]).unwrap();
        assert_eq!(failed_fetch.kind,CiStatusKind::Pending); assert!(failed_fetch.conflicted);
        assert!(gather_once(Ok(pull(false,PullRequestMergeState::Clean)),[],[Err(ProcessError::new(ProcessErrorKind::TimedOut,"late",None))]).is_err());
        let passing=gather_once(Ok(pull(false,PullRequestMergeState::Dirty)),[Ok(vec![pass_check()])],[Ok(ProcessOutputBuilder::success().build())]).unwrap();
        assert_eq!(passing.kind,CiStatusKind::Pass); assert!(passing.conflicted&&passing.checks_observed);
        assert!(gather_once(Ok(pull(false,PullRequestMergeState::Clean)),[Err(GitHubActionsError::new(GitHubActionsErrorKind::DeadlineExceeded,"late"))],[Ok(ProcessOutputBuilder::success().build())]).is_err());
    }

    #[test]
    #[rustfmt::skip]
    fn immediate_passing_poll_reaches_the_terminal_merge_decision() {
        let result=LarchRuntime::new().unwrap().block_on(run_poll([Ok(pull(false,PullRequestMergeState::Clean))],[Ok(vec![pass_check()])],[Ok(ProcessOutputBuilder::success().build())],&wait_query(1,0,0)));
        assert_eq!(result.decision.action,"merge");
    }

    #[tokio::test(start_paused = true)]
    async fn green_checks_pass_only_when_the_merge_would_take_them() {
        let open = |failed: bool, run: Option<&str>| {
            Ok(MergeGate::Open(OpenGate {
                why: "required check lint\nX=1".to_owned(),
                failed,
                failed_run_id: run.map(str::to_owned),
            }))
        };
        let passed = || {
            let unread = Some("the rules can't be read".to_owned());
            Ok(MergeGate::Passed { unread })
        };
        let root = tempfile::tempdir().unwrap();
        for (gates, action, kind, run) in [
            (vec![passed()], "merge", CiStatusKind::Pass, None),
            // Cancelled.
            (
                vec![open(true, Some("12"))],
                "evaluate_failure",
                CiStatusKind::Fail,
                Some("12"),
            ),
            // Without a result, which may still come.
            (
                vec![open(false, None), passed()],
                "merge",
                CiStatusKind::Pass,
                None,
            ),
            (
                vec![open(false, None), open(false, None)],
                "bail",
                CiStatusKind::Pending,
                None,
            ),
            // One failed read is no answer.
            (
                vec![Err("offline".to_owned()), passed()],
                "merge",
                CiStatusKind::Pass,
                None,
            ),
        ] {
            let clean = || Ok(pull(false, PullRequestMergeState::Clean));
            let mut service = FakeCiService::new(
                [clean(), clean()],
                [Ok(vec![pass_check()]), Ok(vec![pass_check()])],
            );
            service.gates = Mutex::new(gates.into());
            let runner =
                FakeProcessRunner::new([0, 1].map(|_| Ok(ProcessOutputBuilder::success().build())));
            let started = tokio::time::Instant::now();
            let result = poll_ci(
                &service,
                &runner,
                &NeverCancelled,
                root.path(),
                &wait_query(60, 0, 0),
            )
            .await
            .unwrap();
            assert_eq!(
                (
                    result.decision.action,
                    result.status.kind,
                    result.status.failed_run_id.as_deref()
                ),
                (action, kind, run)
            );
            assert!(started.elapsed() < Duration::from_secs(61));
            // The answer names what is open, on one line of its own.
            let output = wait_output(&result, 0);
            assert_eq!(
                output.contains("\nOPEN_CHECKS=required check lintX=1\n"),
                kind != CiStatusKind::Pass,
                "{output}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    #[rustfmt::skip]
    async fn paused_poll_covers_budgets_failures_and_empty_check_deadlines() {
        let clean=||Ok(pull(false,PullRequestMergeState::Clean)); let fetch=||Ok(ProcessOutputBuilder::success().build());
        let budget=run_poll([clean(),clean()],[Ok(vec![pending_check()]),Ok(vec![pending_check()])],[fetch(),fetch()],&wait_query(11,0,0)).await;
        assert_eq!(budget.decision.bail_reason,Some("poll-budget-exhausted"));
        let deadline=||Err(GitHubActionsError::new(GitHubActionsErrorKind::DeadlineExceeded,"late"));
        let stale=run_poll([deadline(),deadline(),deadline()],[],[],&wait_query(30,0,0)).await;
        assert_eq!(stale.decision.bail_reason,Some("ci-status-stale"));
        let no_checks=run_poll([clean()],[Ok(vec![]),Ok(vec![])],[fetch()],&wait_query(10,0,1)).await;
        assert_eq!(no_checks.decision.bail_reason,Some("no-ci-checks-observed"));
    }

    #[test]
    #[rustfmt::skip]
    fn parser_and_output_helpers_cover_rejection_and_cleanup_edges() {
        assert!(valid_git_label("origin/release-1")&&!valid_git_label("")&&!valid_git_label("origin main"));
        assert!(parse_repository("owner/repo").is_ok()&&parse_repository("owner").is_err()&&parse_repository("owner/repo/extra").is_err());
        for values in [&["--pr","7","--repo","o/r","--empty-checks-grace","-1"][..],&["--pr","7","--repo","o/r","--base-ref","bad ref"][..]] { let parsed=parse(&raw(values).arguments,STATUS_OPTIONS,STATUS_USAGE,"status").unwrap(); assert!(status_arguments(&parsed,STATUS_USAGE,"status").is_err()); }
        assert_eq!((signal_exit_code(ShutdownSignal::Hangup),signal_exit_code(ShutdownSignal::Interrupt),signal_exit_code(ShutdownSignal::Terminate)),(129,130,143));
        let root=tempfile::tempdir().unwrap(); let path=root.path().join("wait.env");
        for candidate in [&path,&appended(&path,".done"),&appended(&path,".tmp")] { fs::write(candidate,"stale").unwrap(); }
        clean_wait_files(&path).unwrap(); assert!(!path.exists()&&!appended(&path,".done").exists()); assert_eq!(unexpected_wait_result(4).elapsed,4);
    }

    #[test]
    #[rustfmt::skip]
    fn behind_state_detects_the_squash_merge_subject() {
        let repository=GitRepository::in_process(GitFixture::Refs); repository.write("next.txt",b"next\n").unwrap();
        for args in [&["add","next.txt"][..],&["commit","--quiet","-m","Port monitor (#7)"][..],&["update-ref","refs/remotes/origin/main","HEAD"][..],&["reset","--hard","HEAD^"][..]] { assert!(repository.git(args).unwrap().success()); }
        assert_eq!(behind_state(repository.root(),&query()).unwrap(),(1,true));
    }
}
