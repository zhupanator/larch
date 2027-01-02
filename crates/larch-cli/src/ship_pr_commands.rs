//! Rust owner for the complete `ship pr` lifecycle (#8628).
//!
//! Fresh and resumed runs share one durable state machine. The owner prepares
//! and pushes the feature branch, evaluates the architectural and migration
//! gates, reconciles PR creation, waits for CI, delegates the separately owned
//! merge and finalize verbs, and verifies post-merge health. A merged or closed
//! PR is classified before any checkout or Git mutation (I-Ship-1).

use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use larch_adapters::{
    FetchRequest, ForceWithLease, GitRef, GitRefspec, GitRemote, GixRepository, LsRemoteRequest,
    PushRequest, RebaseRequest,
    github::{GitHubOperationError, PullRequest, PullRequestSpec, PullRequestState},
};
use larch_core::{
    AssessmentKind, ChildEnvironment, DuplicatePolicy, Head, KvDocument, ParseOptions,
    RepositoryRead, Revision, ShipOutcome, ShipPrBody, ShipResult, ShipState, StatusOptions,
    compose_ship_pr_body, current_ship_assessment, ensure_under, guideline_active_exception,
    materialize, parse_receipt, private_atomic_write, redact_outbound, ship_pr_title,
    validate_run_id, validate_ship_result_env,
};
use serde_json::Value;

use crate::{
    architectural_assessment_commands::LiveAssessmentGit,
    argparse_compat::{ParsedCommandLine, parse_required_with_help},
    git_command_runtime::GitCommandRuntime,
    github_repository_resolution::{remote_slug, repository_ref},
    github_service::with_github_service,
    implement_child_seam::{
        delegate_larch_watched, delegate_larch_with_environment, delegate_larch_with_options,
        delegate_merge_wait, verify_merge_wait,
    },
    implement_preflight_commands::{GovernanceGateOutcome, parse_governance_gate_output},
    implement_scope_disposition_commands::{ship_pr_disposition, validate_ship_disposition},
    migration_governance_commands::lower_sha1,
    push_guard::{own_tip, theirs},
    ship_checks::{
        Beside, Hold, QUICK, check_is_owed, demanded_checks, demanded_merge_checks, head_of,
    },
    ship_commands::validate_tmpdir,
};

const PROGRAM: &str = "cli.py";
const USAGE: &str = concat!(
    "usage: cli.py [-h] [--branch BRANCH] [--issue ISSUE] [--repo REPO]\n",
    "              [--run-id RUN_ID] [--tmpdir TMPDIR]\n",
    "              [--manifest-path MANIFEST_PATH] [--state-file STATE_FILE]\n",
    "              [--tool-label TOOL_LABEL] [--merge MERGE] [--draft DRAFT]\n",
    "              [--forked FORKED] [--repo-unavailable REPO_UNAVAILABLE]\n",
    "              [--no-admin-fallback NO_ADMIN_FALLBACK]\n",
    "              [--no-logs-commit [NO_LOGS_COMMIT]]\n",
    "              [--expected-session-id EXPECTED_SESSION_ID]\n",
    "              [--expected-tmpdir-basename-prefix EXPECTED_TMPDIR_BASENAME_PREFIX]\n",
    "              [--result-env-path RESULT_ENV_PATH]",
);
const HELP: &str = concat!(
    "usage: cli.py [-h] [--branch BRANCH] [--issue ISSUE] [--repo REPO]\n",
    "              [--run-id RUN_ID] [--tmpdir TMPDIR]\n",
    "              [--manifest-path MANIFEST_PATH] [--state-file STATE_FILE]\n",
    "              [--tool-label TOOL_LABEL] [--merge MERGE] [--draft DRAFT]\n",
    "              [--forked FORKED] [--repo-unavailable REPO_UNAVAILABLE]\n",
    "              [--no-admin-fallback NO_ADMIN_FALLBACK]\n",
    "              [--no-logs-commit [NO_LOGS_COMMIT]]\n",
    "              [--expected-session-id EXPECTED_SESSION_ID]\n",
    "              [--expected-tmpdir-basename-prefix EXPECTED_TMPDIR_BASENAME_PREFIX]\n",
    "              [--result-env-path RESULT_ENV_PATH]\n\n",
    "Run the Rust ship-pr driver\n\n",
    "options:\n",
    "  -h, --help            show this help message and exit\n",
    "  --branch BRANCH\n  --issue ISSUE\n  --repo REPO\n  --run-id RUN_ID\n",
    "  --tmpdir TMPDIR\n  --manifest-path MANIFEST_PATH\n  --state-file STATE_FILE\n",
    "  --tool-label TOOL_LABEL\n  --merge MERGE\n  --draft DRAFT\n  --forked FORKED\n",
    "  --repo-unavailable REPO_UNAVAILABLE\n  --no-admin-fallback NO_ADMIN_FALLBACK\n",
    "  --no-logs-commit [NO_LOGS_COMMIT]\n  --expected-session-id EXPECTED_SESSION_ID\n",
    "  --expected-tmpdir-basename-prefix EXPECTED_TMPDIR_BASENAME_PREFIX\n",
    "  --result-env-path RESULT_ENV_PATH",
);
#[rustfmt::skip]
const OPTIONS: &[&str] = &[
    "--branch", "--issue", "--repo", "--run-id", "--tmpdir", "--manifest-path",
    "--state-file", "--tool-label", "--merge", "--draft", "--forked",
    "--repo-unavailable", "--no-admin-fallback", "--no-logs-commit",
    "--expected-session-id", "--expected-tmpdir-basename-prefix", "--result-env-path",
];
const DEFAULT_TEST_PLAN: &str = "- [ ] `make rust-check`\n- [ ] `make test-harnesses`\n";
const MANIFEST_LIMIT: u64 = 1024 * 1024;
/// As long as `/implement-epic` waits.
const CI_WAIT_SECONDS: u64 = 7_200;
/// What `ci wait` may take after that for a last look and the logs of many failed jobs.
const CI_LOGS_SECONDS: u64 = 3_600;
const MERGE_WAIT_SECONDS: u64 = 7_500;
const MERGE_LOOP_LIMIT: u64 = 50;
/// How often the default branch may move while its CI health is read.
const MAIN_HEALTH_LOOKS: usize = 5;
const PHASE14_FLAG: &str = "ship-pr-rrr-after-phase14.flag";
const RESUME_PHASE: &str = "ship-pr-rrr-phase14";
const RESUME_CALLER: &str = "ship_pr_pre_push";
/// `needs_user_reason` for the one governance refusal the run can repair mid-run.
pub const GOVERNANCE_STALE_SCOPE_REASON: &str = "migration-governance-stale-plan-base-scope";
/// `needs_user_reason` when the check beside CI found a fault or has no result.
pub const CHECK_REASON: &str = "step6-check";
/// `needs_user_reason` when the list of demanded checks is missing or doesn't hold.
pub const DEMANDED_LIST_REASON: &str = "demanded-list";
/// `needs_user_reason` when a check that is demanded before a push failed.
pub const DEMANDED_FAILED_REASON: &str = "demanded-check-failed";
/// `needs_user_reason` when a push would undo what others did to the branch.
const REMOTE_MOVED_REASON: &str = "remote-branch-moved";
/// The result of a Step 6 that may have run no check.
const STEP6_RESULT: &str = "bgjob/implement-step6-checks.result.env";
/// Ship-state keys carrying the last governance-gate evidence for route-exit.
pub const GOVERNANCE_REASONS_KEY: &str = "GOVERNANCE_REASONS";
pub const GOVERNANCE_RECEIPT_BASE_KEY: &str = "GOVERNANCE_RECEIPT_BASE_SHA";
pub const GOVERNANCE_TARGET_BASE_KEY: &str = "GOVERNANCE_TARGET_BASE_SHA";

#[allow(clippy::struct_excessive_bools)] // Mirrors independent switches in the frozen CLI wire.
struct ShipPrContext {
    branch: String,
    issue: u64,
    repo: String,
    run_id: String,
    tmpdir: PathBuf,
    state_file: PathBuf,
    manifest: Option<PathBuf>,
    merge: bool,
    draft: bool,
    forked: bool,
    repo_unavailable: bool,
    no_admin_fallback: bool,
    no_logs_commit: bool,
    pr_title: String,
    summary: String,
    mermaid: String,
    test_plan: String,
    result_env: Option<PathBuf>,
    resume: ResumeState,
}

#[derive(Default)]
struct ResumeState {
    phase: String,
    resume_phase: String,
    caller_kind: String,
    pr_number: Option<u64>,
    pr_url: String,
    merge_result: String,
    iteration: u64,
    rebase_count: u64,
    fix_attempts: u64,
    transient_retries: u64,
}

struct AssessmentNotes {
    invariants: String,
    guidelines: String,
}

#[derive(Debug)]
enum DriverFailure {
    Result(Box<ShipResult>),
    Conflict { detail: String, files: String },
}

/// Run the Rust ship PR owner.
pub fn pr(arguments: &[OsString]) -> ExitCode {
    let normalized = normalize_optional_bool(arguments);
    let parsed =
        match parse_required_with_help(&normalized, PROGRAM, USAGE, HELP, OPTIONS, &[], &[]) {
            Ok(parsed) => parsed,
            Err(code) if code == ExitCode::SUCCESS => return code,
            Err(_) => {
                return emit(
                    &ShipResult {
                        outcome: ShipOutcome::InternalError,
                        detail: "argparse failed with exit 2".to_owned(),
                        ..ShipResult::default()
                    },
                    None,
                    None,
                );
            }
        };
    let context = match ShipPrContext::load(&parsed) {
        Ok(context) => context,
        Err(result) => return emit(&result, None, None),
    };
    if let Some(path) = context.result_env.as_deref()
        && let Err(error) = validate_ship_result_env(path, &context.tmpdir)
    {
        return emit(
            &internal(format!("invalid ship result env: {error}")),
            None,
            None,
        );
    }
    let (mut result, active_handoff) = match run(&context) {
        Ok(result) => (Box::new(result), false),
        Err(DriverFailure::Result(result)) => (result, false),
        Err(DriverFailure::Conflict { detail, files }) => {
            let updates = [
                ("PHASE", "rebase".to_owned()),
                ("RESUME_PHASE", "ship-pr-rrr-phase14".to_owned()),
                ("CALLER_KIND", "ship_pr_pre_push".to_owned()),
                ("CONFLICT_FILES", files),
                ("STALL_TRACKING", "true".to_owned()),
                ("STALL_STEP", "rebase-failed".to_owned()),
            ];
            if let Err(error) = patch_state(&context, &updates) {
                (internal(error), false)
            } else {
                (stalled(detail), true)
            }
        }
    };
    hydrate_result_identity(&context, &mut result);
    if result.outcome == ShipOutcome::Stalled && !active_handoff {
        let step = slug(&result.detail);
        let phase = state_value(&context, "PHASE");
        let merge_result = state_value(&context, "MERGE_RESULT");
        let mut updates = vec![
            ("STALL_TRACKING", "true".to_owned()),
            ("STALL_STEP", step),
            ("EXIT_CODE", "4".to_owned()),
        ];
        if !preserves_resume_phase(&phase, &merge_result) {
            updates.push(("PHASE", "stalled".to_owned()));
        }
        if let Err(error) = patch_state(&context, &updates) {
            result = internal(error);
        }
    }
    emit(
        &result,
        context.result_env.as_deref(),
        Some(&context.tmpdir),
    )
}

#[allow(clippy::too_many_lines)] // Fresh PR preparation and its state transitions are one transaction.
fn run(context: &ShipPrContext) -> Result<ShipResult, DriverFailure> {
    let repo_root = env::current_dir()
        .ok()
        .and_then(|path| fs::canonicalize(path).ok())
        .ok_or_else(|| DriverFailure::Result(stalled("cwd is not in a repo")))?;
    if let Some(number) = context.resume.pr_number {
        return run_resume(context, &repo_root, number);
    }
    run_fresh(context, &repo_root)
}

#[allow(clippy::too_many_lines)] // Fresh PR preparation and its state transitions are one transaction.
fn run_fresh(context: &ShipPrContext, repo_root: &Path) -> Result<ShipResult, DriverFailure> {
    validate_checkout(context, repo_root).map_err(DriverFailure::Result)?;
    let mut clear = terminal_clear_updates();
    clear.extend([
        ("PHASE", "pr-prep".to_owned()),
        ("EXIT_CODE", String::new()),
    ]);
    patch_state(context, &clear).map_err(|error| DriverFailure::Result(internal(error)))?;
    prepare_branch(context, repo_root)?;
    if context.resume.resume_phase == RESUME_PHASE && context.resume.caller_kind == RESUME_CALLER {
        patch_state(
            context,
            &[
                ("RESUME_PHASE", String::new()),
                ("CALLER_KIND", String::new()),
                ("CONFLICT_FILES", String::new()),
            ],
        )
        .map_err(|error| DriverFailure::Result(internal(error)))?;
    }
    patch_state(context, &[("PHASE", "assessments".to_owned())])
        .map_err(|error| DriverFailure::Result(internal(error)))?;
    let assessments = assessment_gate(context, repo_root)?;
    if context.repo_unavailable {
        // Nothing is pushed, so the check runs beside nothing.
        if check_is_owed(&context.tmpdir, repo_root) {
            return Err(recheck(context, "the check of the review's changes is due"));
        }
        patch_done(context).map_err(|error| DriverFailure::Result(internal(error)))?;
        return Ok(ShipResult {
            detail: "local-only".to_owned(),
            ..ShipResult::default()
        });
    }
    let gate = validate_ship_disposition(&context.tmpdir, repo_root, context.manifest.as_deref())
        .map_err(|error| DriverFailure::Result(stalled(error)))?;
    if !gate.ok {
        return Err(DriverFailure::Result(Box::new(ShipResult {
            outcome: ShipOutcome::NeedsUserInput,
            needs_user_reason: "scope-disposition".to_owned(),
            detail: gate.reason,
            ..ShipResult::default()
        })));
    }
    governance_gate(context, repo_root)?;
    let (title, body) = pull_request_content(context, repo_root, &assessments)?;
    patch_state(context, &[("PHASE", "pr-create".to_owned())])
        .map_err(|error| DriverFailure::Result(internal(error)))?;
    push_branch(context, repo_root)?;
    let (number, created) = ensure_pull_request(context, &title, &body)?;
    let number_i64 = i64::try_from(number)
        .map_err(|_| DriverFailure::Result(internal("pull request number exceeds result wire")))?;
    let url = format!("https://github.com/{}/pull/{number}", context.repo);
    let phase = if context.merge && !context.draft && !context.forked {
        "ci-initial"
    } else {
        "done"
    };
    let mut updates = vec![
        ("PHASE", phase.to_owned()),
        ("PR_NUMBER", number.to_string()),
        ("PR_URL", url.clone()),
        ("PR_TITLE", title),
        ("PR_CLOSED", "false".to_owned()),
    ];
    if phase == "done" {
        updates.extend(terminal_clear_updates());
    }
    patch_state(context, &updates).map_err(|error| DriverFailure::Result(internal(error)))?;
    let result = ShipResult {
        pr_number: Some(number_i64),
        pr_url: url,
        detail: if created { "created" } else { "existing" }.to_owned(),
        ..ShipResult::default()
    };
    if phase == "done" {
        end_unmerged(context, repo_root)?;
        Ok(result)
    } else {
        run_merge_loop(context, repo_root, number, result.pr_url)
    }
}

#[allow(clippy::too_many_lines)] // Resume branches mirror the durable phase wire one for one.
fn run_resume(
    context: &ShipPrContext,
    repo_root: &Path,
    number: u64,
) -> Result<ShipResult, DriverFailure> {
    let pull_request = read_pull_request(context, number)?;
    let url = format!("https://github.com/{}/pull/{number}", context.repo);
    if !context.resume.pr_url.is_empty() && context.resume.pr_url != url {
        return Err(DriverFailure::Result(stalled(
            "persisted pull request URL does not match repository identity",
        )));
    }
    if pull_request.base_ref() != "main" {
        return Err(DriverFailure::Result(stalled(
            "pull request base does not match main",
        )));
    }
    if pull_request.merged() {
        if context.resume.phase == "emergency-repair" {
            // The run of the merge commit stays red. Main is good again once a
            // later one is green.
            if let Some(result) = main_health_gate(context, None, true)? {
                return Err(DriverFailure::Result(Box::new(result)));
            }
            return finalize_postmerge(context, number, url, effective_merge_result(context));
        }
        if context.resume.phase == "done" {
            if context.merge && !context.draft {
                return finalize_postmerge(context, number, url, effective_merge_result(context));
            }
            return Ok(ShipResult {
                pr_number: result_number(number)?,
                pr_url: url,
                merge_result: effective_merge_result(context),
                detail: "already-complete".to_owned(),
                ..ShipResult::default()
            });
        }
        return postmerge(context, &pull_request, number, url);
    }
    if pull_request.state() == PullRequestState::Closed {
        return Err(DriverFailure::Result(stalled(CLOSED)));
    }
    if pull_request.head_ref() != context.branch {
        let detail = format!(
            "PR head {} does not match checkout {}",
            pull_request.head_ref(),
            context.branch
        );
        patch_needs_user(context, "checkout-mismatch", &detail, "pr-resume")?;
        return Err(DriverFailure::Result(Box::new(ShipResult {
            outcome: ShipOutcome::NeedsUserInput,
            needs_user_reason: "checkout-mismatch".to_owned(),
            detail,
            ..ShipResult::default()
        })));
    }
    if context.resume.merge_result == "queued" {
        return finish_queued_merge(context, number, url);
    }
    validate_checkout(context, repo_root).map_err(DriverFailure::Result)?;
    let phase14 = context.tmpdir.join(PHASE14_FLAG);
    let active_handoff =
        context.resume.resume_phase == RESUME_PHASE && context.resume.caller_kind == RESUME_CALLER;
    if context.resume.resume_phase == RESUME_PHASE && !active_handoff {
        return Err(DriverFailure::Result(Box::new(ShipResult {
            outcome: ShipOutcome::NeedsUserInput,
            needs_user_reason: "unsupported-rebase-continuation".to_owned(),
            pr_number: result_number(number)?,
            pr_url: url,
            detail: "ship driver cannot resume the unresolved rebase-conflict continuation"
                .to_owned(),
            ..ShipResult::default()
        })));
    }
    if active_handoff && !safe_regular(&phase14) {
        private_atomic_write(
            &phase14,
            "RESUME_PHASE=ship-pr-rrr-phase14\n",
            &context.tmpdir,
        )
        .map_err(|error| DriverFailure::Result(internal(error.to_string())))?;
    }
    if safe_regular(&phase14) {
        rebase_for_merge(context, repo_root, number, context.resume.rebase_count)?;
    } else {
        push_repairs(context, repo_root)?;
        reconcile_open_pull_request(context, repo_root, number)?;
    }
    if !context.merge
        || context.draft
        || context.forked
        || context.repo_unavailable
        || pull_request.draft()
    {
        end_unmerged(context, repo_root)?;
        patch_done(context).map_err(|error| DriverFailure::Result(internal(error)))?;
        return Ok(ShipResult {
            pr_number: result_number(number)?,
            pr_url: url,
            detail: "existing".to_owned(),
            ..ShipResult::default()
        });
    }
    run_merge_loop(context, repo_root, number, url)
}

#[allow(clippy::too_many_lines, clippy::cognitive_complexity)] // Each branch is a frozen CI/merge action.
fn run_merge_loop(
    context: &ShipPrContext,
    repo_root: &Path,
    number: u64,
    url: String,
) -> Result<ShipResult, DriverFailure> {
    let mut iteration = state_counter(context, "ITERATION", context.resume.iteration);
    let mut rebase_count = state_counter(context, "REBASE_COUNT", context.resume.rebase_count);
    let fix_attempts = state_counter(context, "FIX_ATTEMPTS", context.resume.fix_attempts);
    // The commit that what is due only before the merge has passed on.
    let mut checked = None;
    let mut beside = Beside::start(&context.tmpdir, repo_root);
    // Repaired and pushed at once, such a fault costs only the young CI run.
    if let Some(fault) = beside.as_mut().and_then(|check| check.fault_within(QUICK)) {
        return Err(recheck(context, fault));
    }
    loop {
        if iteration > MERGE_LOOP_LIMIT {
            return Err(DriverFailure::Result(stalled(
                "merge loop iteration cap reached",
            )));
        }
        // After a rebase another commit is to be checked.
        Beside::follow(&mut beside, &context.tmpdir, repo_root);
        #[rustfmt::skip]
        let progress = [
            ("PHASE", "ci-initial".to_owned()), ("ITERATION", iteration.to_string()),
            ("REBASE_COUNT", rebase_count.to_string()), ("FIX_ATTEMPTS", fix_attempts.to_string()),
            ("TRANSIENT_RETRIES", context.resume.transient_retries.to_string()),
        ];
        patch_state(context, &progress).map_err(|error| DriverFailure::Result(internal(error)))?;
        let fields = wait_for_ci(context, number, iteration, rebase_count, fix_attempts)?;
        // Not in a result's detail, which the stalled step gets its name from.
        if let Some(open) = fields.get("OPEN_CHECKS") {
            eprintln!("ship pr: CI has not passed: {}", safe_detail(open));
        }
        if let Some(unread) = fields.get("CI_NOT_READ") {
            eprintln!("ship pr: {}", safe_detail(unread));
        }
        let action = required_field(&fields, "ACTION")?;
        // The wait can take an hour.
        Beside::follow(&mut beside, &context.tmpdir, repo_root);
        if let Some(check) = beside.as_mut() {
            let fault = match action {
                "already_merged" | "evaluate_failure" => None,
                // Nothing merges, and no run without CI ends, before the check has.
                "merge" | "bail" => check.fault(),
                _ => check.fault_within(Duration::ZERO),
            };
            if let Some(fault) = fault {
                return Err(recheck(context, fault));
            }
        }
        match action {
            "already_merged" => {
                let pull_request = read_pull_request(context, number)?;
                if !pull_request.merged() {
                    return Err(DriverFailure::Result(stalled(
                        "CI reported a merge that the pull-request read did not confirm",
                    )));
                }
                return postmerge(context, &pull_request, number, url);
            }
            "rebase" | "rebase_then_evaluate" => {
                rebase_for_merge(context, repo_root, number, rebase_count)?;
                rebase_count = rebase_count.saturating_add(1);
                iteration = iteration.saturating_add(1);
            }
            "wait" => iteration = iteration.saturating_add(1),
            "evaluate_failure" => {
                let fault = (beside.as_mut()).and_then(|check| check.fault_within(Duration::ZERO));
                return ci_failure(context, number, url, &fields, fault);
            }
            "merge" => {
                let head = head_of(repo_root).ok();
                if head.is_none() || checked != head {
                    demanded_merge_checks(&context.tmpdir, repo_root)
                        .map_err(|hold| held(context, hold))?;
                    checked = head;
                }
                if let Some(result) = main_health_gate(context, None, false)? {
                    return Err(DriverFailure::Result(Box::new(result)));
                }
                // That can wait for minutes too, and nothing merges but what was checked.
                if head_of(repo_root).ok() != checked {
                    iteration = iteration.saturating_add(1);
                    continue;
                }
                match submit_merge(context, number)? {
                    MergeDisposition::Merged(result) => {
                        let pull_request = read_pull_request(context, number)?;
                        if !pull_request.merged() {
                            return Err(DriverFailure::Result(stalled(
                                "merge mutation was not confirmed by a typed read-back",
                            )));
                        }
                        patch_state(context, &[("MERGE_RESULT", result)])
                            .map_err(|error| DriverFailure::Result(internal(error)))?;
                        return postmerge(context, &pull_request, number, url);
                    }
                    MergeDisposition::Queued => {
                        patch_state(
                            context,
                            &[
                                ("PHASE", "merge".to_owned()),
                                ("MERGE_RESULT", "queued".to_owned()),
                                ("PR_CLOSED", "false".to_owned()),
                            ],
                        )
                        .map_err(|error| DriverFailure::Result(internal(error)))?;
                        return finish_queued_merge(context, number, url);
                    }
                    MergeDisposition::Rebase => {
                        rebase_for_merge(context, repo_root, number, rebase_count)?;
                        rebase_count = rebase_count.saturating_add(1);
                        iteration = iteration.saturating_add(1);
                    }
                    MergeDisposition::Retry => {
                        iteration = iteration.saturating_add(1);
                        if iteration.saturating_sub(context.resume.iteration) >= 3 {
                            return Err(DriverFailure::Result(stalled(
                                "merge CI remained not ready after three reconciliations",
                            )));
                        }
                    }
                    MergeDisposition::NeedsReview(detail) => {
                        patch_needs_user(context, "review-required", &detail, "merge")?;
                        return Err(DriverFailure::Result(Box::new(ShipResult {
                            outcome: ShipOutcome::NeedsUserInput,
                            needs_user_reason: "review-required".to_owned(),
                            pr_number: result_number(number)?,
                            pr_url: url,
                            detail,
                            ..ShipResult::default()
                        })));
                    }
                    MergeDisposition::Stalled(detail, result) => {
                        let durable_result = match result.as_str() {
                            "version_already_published"
                            | "policy_denied"
                            | "admin_failed"
                            | "error" => result.clone(),
                            _ => "error".to_owned(),
                        };
                        patch_state(context, &[("MERGE_RESULT", durable_result)])
                            .map_err(|error| DriverFailure::Result(internal(error)))?;
                        return Err(DriverFailure::Result(Box::new(ShipResult {
                            outcome: ShipOutcome::Stalled,
                            merge_result: result,
                            detail,
                            ..ShipResult::default()
                        })));
                    }
                }
            }
            "bail" => {
                let reason = fields
                    .get("BAIL_REASON")
                    .map(String::as_str)
                    .filter(|value| !value.is_empty())
                    .unwrap_or("ci-wait-bailed");
                if reason == "no-ci-checks-observed"
                    && (fields.get("BEHIND_COUNT").is_some_and(|value| value != "0")
                        || fields.get("CONFLICTED").is_some_and(|value| truthy(value)))
                {
                    private_atomic_write(
                        &context.tmpdir.join(PHASE14_FLAG),
                        "RESUME_PHASE=ship-pr-rrr-phase14\nREASON=no-ci-checks-observed\n",
                        &context.tmpdir,
                    )
                    .map_err(|error| DriverFailure::Result(internal(error.to_string())))?;
                } else if reason == "no-ci-checks-observed" {
                    // Without CI the driver goes no further, and a person merges.
                    demanded_merge_checks(&context.tmpdir, repo_root)
                        .map_err(|hold| held(context, hold))?;
                }
                if reason == "fix-attempts-exhausted" {
                    patch_needs_user(context, reason, reason, "ci-initial")?;
                    return Err(DriverFailure::Result(Box::new(escalation_handoff(
                        ShipResult {
                            outcome: ShipOutcome::NeedsUserInput,
                            needs_user_reason: reason.to_owned(),
                            pr_number: result_number(number)?,
                            pr_url: url,
                            detail: reason.to_owned(),
                            ..ShipResult::default()
                        },
                        reason,
                        "ci-initial",
                    ))));
                }
                return Err(DriverFailure::Result(stalled(reason)));
            }
            action => {
                return Err(DriverFailure::Result(internal(format!(
                    "unsupported CI action: {action}"
                ))));
            }
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
enum MergeDisposition {
    Merged(String),
    Queued,
    Rebase,
    Retry,
    NeedsReview(String),
    Stalled(String, String),
}

fn submit_merge(context: &ShipPrContext, number: u64) -> Result<MergeDisposition, DriverFailure> {
    let mut arguments = vec![
        "merge".into(),
        "pr".into(),
        "--pr".into(),
        number.to_string().into(),
        "--repo".into(),
        context.repo.clone().into(),
    ];
    if context.no_admin_fallback {
        arguments.push("--no-admin-fallback".into());
    }
    let output = delegate_larch_with_options(&arguments, &[], Duration::from_secs(600))
        .map_err(|error| DriverFailure::Result(internal(error)))?;
    let fields = output_fields(output.stdout())?;
    if fields.get("MERGE_RESULT").map(String::as_str) == Some("ci_not_ready") {
        let why = fields.get("ERROR").map_or_default(String::as_str);
        eprintln!("ship pr: not merged: {}", safe_detail(why));
    }
    classify_merge(&fields).map_err(|error| DriverFailure::Result(internal(error)))
}

fn classify_merge(fields: &BTreeMap<String, String>) -> Result<MergeDisposition, String> {
    let result = fields
        .get("MERGE_RESULT")
        .map(String::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "missing result field: MERGE_RESULT".to_owned())?;
    let detail = safe_detail(fields.get("ERROR").map_or_default(String::as_str));
    Ok(match result {
        "merged" | "admin_merged" | "already_merged" => MergeDisposition::Merged(result.to_owned()),
        "queued" => MergeDisposition::Queued,
        "main_advanced" => MergeDisposition::Rebase,
        "ci_not_ready" => MergeDisposition::Retry,
        "review_required" => MergeDisposition::NeedsReview(if detail.is_empty() {
            "PR requires approving review".to_owned()
        } else {
            detail
        }),
        other => MergeDisposition::Stalled(
            if detail.is_empty() {
                format!("merge did not complete: {other}")
            } else {
                detail
            },
            other.to_owned(),
        ),
    })
}

fn finish_queued_merge(
    context: &ShipPrContext,
    number: u64,
    url: String,
) -> Result<ShipResult, DriverFailure> {
    let output = delegate_merge_wait(
        number,
        &context.repo,
        Duration::from_secs(MERGE_WAIT_SECONDS),
    )
    .map_err(|error| DriverFailure::Result(stalled(error)))?;
    verify_merge_wait(&output).map_err(|error| DriverFailure::Result(stalled(error)))?;
    let pull_request = read_pull_request(context, number)?;
    if !pull_request.merged() {
        return Err(DriverFailure::Result(stalled(
            "merge queue completion was not confirmed by a typed read-back",
        )));
    }
    patch_state(context, &[("MERGE_RESULT", "merged".to_owned())])
        .map_err(|error| DriverFailure::Result(internal(error)))?;
    postmerge(context, &pull_request, number, url)
}

fn rebase_for_merge(
    context: &ShipPrContext,
    repo_root: &Path,
    number: u64,
    rebase_count: u64,
) -> Result<(), DriverFailure> {
    patch_state(context, &[("PHASE", "rebase".to_owned())])
        .map_err(|error| DriverFailure::Result(internal(error)))?;
    refresh_run_log(context, false);
    prepare_branch(context, repo_root)?;
    // A push that has to wait, or a break, leaves this for the next run.
    let phase14 = context.tmpdir.join(PHASE14_FLAG);
    if !safe_regular(&phase14) {
        private_atomic_write(
            &phase14,
            "RESUME_PHASE=ship-pr-rrr-phase14\n",
            &context.tmpdir,
        )
        .map_err(|error| DriverFailure::Result(internal(error.to_string())))?;
    }
    push_branch(context, repo_root)?;
    reconcile_open_pull_request(context, repo_root, number)?;
    fs::remove_file(&phase14).map_err(|error| {
        DriverFailure::Result(internal(format!("cannot clear phase14 flag: {error}")))
    })?;
    patch_state(
        context,
        &[
            ("PHASE", "ci-initial".to_owned()),
            ("REBASE_COUNT", rebase_count.saturating_add(1).to_string()),
            ("RESUME_PHASE", String::new()),
            ("CALLER_KIND", String::new()),
            ("CONFLICT_FILES", String::new()),
        ],
    )
    .map_err(|error| DriverFailure::Result(internal(error)))
}

fn reconcile_open_pull_request(
    context: &ShipPrContext,
    repo_root: &Path,
    expected_number: u64,
) -> Result<(), DriverFailure> {
    patch_state(context, &[("PHASE", "assessments".to_owned())])
        .map_err(|error| DriverFailure::Result(internal(error)))?;
    let assessments = assessment_gate(context, repo_root)?;
    let gate = validate_ship_disposition(&context.tmpdir, repo_root, context.manifest.as_deref())
        .map_err(|error| DriverFailure::Result(stalled(error)))?;
    if !gate.ok {
        return Err(DriverFailure::Result(Box::new(ShipResult {
            outcome: ShipOutcome::NeedsUserInput,
            needs_user_reason: "scope-disposition".to_owned(),
            detail: gate.reason,
            ..ShipResult::default()
        })));
    }
    governance_gate(context, repo_root)?;
    let (title, body) = pull_request_content(context, repo_root, &assessments)?;
    // For a closed one this would open another.
    still_open(context, expected_number)?;
    let (number, _created) = ensure_pull_request(context, &title, &body)?;
    if number != expected_number {
        return Err(DriverFailure::Result(stalled(
            "open PR reconciliation changed pull request identity",
        )));
    }
    let mut updates = terminal_clear_updates();
    updates.extend([
        ("PR_CLOSED", "false".to_owned()),
        ("PR_NUMBER", number.to_string()),
        (
            "PR_URL",
            format!("https://github.com/{}/pull/{number}", context.repo),
        ),
        ("PR_TITLE", title),
        ("MERGE_RESULT", String::new()),
    ]);
    patch_state(context, &updates).map_err(|error| DriverFailure::Result(internal(error)))
}

fn wait_for_ci(
    context: &ShipPrContext,
    number: u64,
    iteration: u64,
    rebase_count: u64,
    fix_attempts: u64,
) -> Result<BTreeMap<String, String>, DriverFailure> {
    let startup_deadline = if iteration == 0 && rebase_count == 0 && fix_attempts == 0 {
        "300"
    } else {
        "0"
    };
    let base_remote = if context.forked { "upstream" } else { "origin" };
    #[rustfmt::skip]
    let arguments = vec![
        "ci".into(), "wait".into(), "--pr".into(), number.to_string().into(),
        "--repo".into(), context.repo.clone().into(), "--base-remote".into(), base_remote.into(),
        "--base-ref".into(), "main".into(), "--empty-checks-grace".into(), "0".into(),
        "--empty-checks-startup-deadline".into(), startup_deadline.into(),
        "--iteration".into(), iteration.to_string().into(), "--rebase-count".into(), rebase_count.to_string().into(),
        "--fix-attempts".into(), fix_attempts.to_string().into(), "--timeout".into(), CI_WAIT_SECONDS.to_string().into(),
        "--failures-file".into(), context.tmpdir.join(CI_FAILURES).into(),
    ];
    let output = delegate_larch_watched(
        &arguments,
        &[early_tmpdir_environment(context)],
        Duration::from_secs(CI_WAIT_SECONDS + CI_LOGS_SECONDS),
    )
    .map_err(|error| DriverFailure::Result(stalled(error)))?;
    if !output.status().success() {
        return Err(DriverFailure::Result(stalled(
            "CI wait command exited without a verdict",
        )));
    }
    let fields = output_fields(output.stdout())?;
    for key in [
        "ACTION",
        "CI_STATUS",
        "BEHIND_COUNT",
        "CONFLICTED",
        "FAILED_RUN_ID",
        "BAIL_REASON",
        "ITERATION",
        "ELAPSED",
    ] {
        if !fields.contains_key(key) {
            return Err(DriverFailure::Result(internal(format!(
                "CI wait result is missing {key}"
            ))));
        }
    }
    Ok(fields)
}

/// Where `ci wait` writes every failure.
const CI_FAILURES: &str = "ci-failures.md";

/// How many jobs of `run` failed, and the errors of their logs or why there are none.
fn distill_run(context: &ShipPrContext, run: &str) -> (i64, Result<String, String>) {
    let path = context.tmpdir.join(format!("ci-errors-{run}.md"));
    #[rustfmt::skip]
    let output = delegate_larch_with_environment(
        &[
            "ci".into(), "distill-log".into(), "--run-id".into(), run.into(),
            "--repo".into(), context.repo.clone().into(), "--output".into(), path.as_os_str().into(),
        ],
        &[early_tmpdir_environment(context)],
    );
    let Ok(output) = output else {
        return (0, Err("distill-exception".to_owned()));
    };
    let fields = output_fields(output.stdout()).unwrap_or_default();
    let jobs = fields.get("FAILED_JOBS_COUNT");
    let jobs = jobs.and_then(|value| value.parse().ok()).unwrap_or(0);
    let good = output.status().success() && fields.get("STATUS").is_some_and(|it| it == "ok");
    let digest = fs::read_to_string(&path).ok().filter(|_| good);
    let class = fields
        .get("BAIL_CLASS")
        .map_or("distill-failed", |class| class);
    (jobs, digest.ok_or_else(|| class.to_owned()))
}

fn ci_failure(
    context: &ShipPrContext,
    number: u64,
    url: String,
    fields: &BTreeMap<String, String>,
    beside: Option<&str>,
) -> Result<ShipResult, DriverFailure> {
    let reason = "first-fixer-non-health";
    let field = |key: &str| fields.get(key).map_or_default(String::as_str);
    let failed_run_id = field("FAILED_RUN_ID");
    #[rustfmt::skip]
    let failure = [
        ("PHASE", "stalled".to_owned()), ("STALL_TRACKING", "true".to_owned()),
        ("STALL_STEP", reason.to_owned()), ("BAIL_REASON", reason.to_owned()),
        ("BAIL_NEEDS_USER_INPUT", "true".to_owned()), ("FAILED_RUN_ID", failed_run_id.to_owned()),
        ("EXIT_CODE", "3".to_owned()),
    ];
    patch_state(context, &failure).map_err(|error| DriverFailure::Result(internal(error)))?;
    let mut result = ShipResult {
        outcome: ShipOutcome::NeedsUserInput,
        needs_user_reason: reason.to_owned(),
        failed_run_id: failed_run_id.to_owned(),
        pr_number: result_number(number)?,
        pr_url: url,
        detail: reason.to_owned(),
        ..ShipResult::default()
    };
    // The fixer gets every failure at once: the list of them all, then the logs' errors.
    // What is missing is said.
    // Without a name in the result, the list could not be written.
    let named = !field("FAILURES_FILE").is_empty();
    let list = named.then(|| fs::read_to_string(context.tmpdir.join(CI_FAILURES)).ok());
    let list = list.flatten();
    let mut any = list.is_some();
    let mut evidence = list.unwrap_or_else(|| {
        "The list of all failures could not be read. What follows can be incomplete.\n".to_owned()
    });
    for run in field("FAILED_RUN_IDS").split(',') {
        if run.is_empty() || !run.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        let (jobs, digest) = distill_run(context, run);
        result.failed_jobs_count += jobs;
        match digest {
            Ok(digest) => {
                evidence.extend(["\n", &digest]);
                any = true;
            }
            Err(class) => {
                evidence.extend(["\nThe logs of run ", run, " gave no digest: ", &class, "\n"]);
                result.ci_errors_distill_class = class;
            }
        }
    }
    if let Some(fault) = beside {
        evidence.extend([
            "\nThe local check beside CI found this too. It ran in a fresh checkout, without the files that Git ignores: that one of them is missing there is no fault of the change.\n",
            fault,
        ]);
        any = true;
    }
    if any {
        let path = context.tmpdir.join("ci-errors.md");
        private_atomic_write(&path, &evidence, &context.tmpdir)
            .map_err(|error| DriverFailure::Result(internal(error.to_string())))?;
        result.ci_errors_file = path.display().to_string();
    }
    Ok(escalation_handoff(result, reason, "ci-initial"))
}

fn postmerge(
    context: &ShipPrContext,
    pull_request: &PullRequest,
    number: u64,
    url: String,
) -> Result<ShipResult, DriverFailure> {
    if !pull_request.merged() || pull_request.number() != number {
        return Err(DriverFailure::Result(stalled(
            "postmerge requires a confirmed merged pull request",
        )));
    }
    let merge_result = effective_merge_result(context);
    let mut updates = terminal_clear_updates();
    updates.extend([
        ("PHASE", "postmerge-push-watch".to_owned()),
        ("PR_CLOSED", "true".to_owned()),
        ("PR_NUMBER", number.to_string()),
        ("PR_URL", url.clone()),
        ("MERGE_RESULT", merge_result.clone()),
    ]);
    patch_state(context, &updates).map_err(|error| DriverFailure::Result(internal(error)))?;
    if let Some(result) = main_health_gate(context, pull_request.merge_commit_oid(), true)? {
        return Err(DriverFailure::Result(Box::new(result)));
    }
    finalize_postmerge(context, number, url, merge_result)
}

fn finalize_postmerge(
    context: &ShipPrContext,
    number: u64,
    url: String,
    merge_result: String,
) -> Result<ShipResult, DriverFailure> {
    private_atomic_write(
        &context.tmpdir.join("post-merge-sentinel"),
        &format!("MERGE_RESULT={merge_result}\n"),
        &context.tmpdir,
    )
    .map_err(|error| DriverFailure::Result(internal(error.to_string())))?;
    let bail_file = context.tmpdir.join("final-bail-reason.txt");
    private_atomic_write(&bail_file, "", &context.tmpdir)
        .map_err(|error| DriverFailure::Result(internal(error.to_string())))?;
    let output = crate::implement_finalize_commands::execute(
        crate::implement_finalize_commands::FinalizePhase::Postmerge,
        &[
            "--state-file".into(),
            context.state_file.as_os_str().into(),
            "--implement-tmpdir".into(),
            context.tmpdir.as_os_str().into(),
            "--final-bail-reason-file".into(),
            bail_file.as_os_str().into(),
        ],
    );
    let fields = output_fields(output.stdout.as_bytes())?;
    if output.code != 0 || fields.get("OUTCOME").map(String::as_str) != Some("OK") {
        let detail = fields
            .get("FINALIZE_WARNINGS")
            .filter(|value| !value.is_empty())
            .cloned()
            .or_else(|| fields.get("STATUS").cloned())
            .unwrap_or_else(|| "postmerge finalization failed".to_owned());
        return Err(DriverFailure::Result(stalled(detail)));
    }
    patch_done(context).map_err(|error| DriverFailure::Result(internal(error)))?;
    refresh_run_log(context, true);
    Ok(ShipResult {
        pr_number: result_number(number)?,
        pr_url: url,
        merge_result,
        detail: fields.get("STATUS").cloned().unwrap_or_default(),
        ..ShipResult::default()
    })
}

/// Whether the default branch is good enough, `None` if it is. `merged_commit`
/// asks about the run of that commit, and nothing about the newest one.
fn main_health_gate(
    context: &ShipPrContext,
    merged_commit: Option<&str>,
    postmerge: bool,
) -> Result<Option<ShipResult>, DriverFailure> {
    let mut commit = resolve_main_health_commit(merged_commit, postmerge)?;
    for _ in 0..MAIN_HEALTH_LOOKS {
        if let Some(result) = main_health_at(context, &commit, postmerge)? {
            return Ok(Some(result));
        }
        // The branch can have moved while its run was waited for.
        let newest = resolve_main_health_commit(merged_commit, postmerge)?;
        if newest == commit {
            return Ok(None);
        }
        commit = newest;
    }
    Err(DriverFailure::Result(stalled(
        "the default branch kept moving while its CI health was read",
    )))
}

fn main_health_at(
    context: &ShipPrContext,
    commit: &str,
    postmerge: bool,
) -> Result<Option<ShipResult>, DriverFailure> {
    #[rustfmt::skip]
    let arguments = [
        "ci".into(), "main-health".into(), "--repo".into(), context.repo.clone().into(),
        "--base-ref".into(), "main".into(), "--commit".into(), commit.into(), "--wait".into(),
    ];
    let output = delegate_larch_with_options(
        &arguments,
        &[early_tmpdir_environment(context)],
        Duration::from_secs(1_000),
    )
    .map_err(|error| DriverFailure::Result(stalled(error)))?;
    let fields = output_fields(output.stdout())?;
    let status = fields.get("MAIN_CI_STATUS").map_or("error", String::as_str);
    if output.status().success() && matches!(status, "pass" | "skip") {
        return Ok(None);
    }
    let detail = safe_detail(
        fields
            .get("MAIN_HEALTH_DETAIL")
            .map_or_default(String::as_str),
    );
    if status != "fail" {
        return Err(DriverFailure::Result(stalled(if detail.is_empty() {
            format!("default-branch CI health is {status}")
        } else {
            detail
        })));
    }
    let failed_run_id = fields
        .get("MAIN_FAILED_RUN_ID")
        .cloned()
        .unwrap_or_default();
    let health_head = fields
        .get("MAIN_HEALTH_HEAD_SHA")
        .filter(|value| valid_oid(value))
        .map_or(commit, String::as_str);
    let (reason, step) = if postmerge {
        ("postmerge-main-ci-fail", "postmerge-push-watch")
    } else {
        ("main-ci-fail", "main-ci")
    };
    patch_needs_user(context, reason, &detail, step)?;
    if postmerge {
        #[rustfmt::skip]
        let merged = [
            ("PHASE", "emergency-repair".to_owned()), ("ORIGINAL_BRANCH_FORBIDDEN", "true".to_owned()),
            ("MAIN_HEALTH_HEAD_SHA", health_head.to_owned()),
        ];
        patch_state(context, &merged).map_err(|error| DriverFailure::Result(internal(error)))?;
    }
    #[rustfmt::skip]
    let result = ShipResult {
        outcome: ShipOutcome::NeedsUserInput,
        needs_user_reason: reason.to_owned(),
        failed_run_id,
        pr_number: state_value(context, "PR_NUMBER").parse::<i64>().ok(),
        pr_url: state_value(context, "PR_URL"),
        merge_result: effective_merge_result(context),
        detail: if detail.is_empty() { "default-branch CI health is fail".to_owned() } else { detail },
        main_health_head_sha: health_head.to_owned(),
        original_branch_forbidden: if postmerge { "true".to_owned() } else { String::new() },
        ..ShipResult::default()
    };
    Ok(Some(if postmerge {
        result
    } else {
        escalation_handoff(result, reason, "main-ci")
    }))
}

fn resolve_main_health_commit(
    merged_commit: Option<&str>,
    postmerge: bool,
) -> Result<String, DriverFailure> {
    if let Some(commit) = merged_commit.filter(|commit| !commit.is_empty()) {
        return Ok(commit.to_owned());
    }
    #[cfg(test)]
    if let Some(commit) = tests::next_main_head() {
        return Ok(commit);
    }
    let repo_root = env::current_dir()
        .ok()
        .and_then(|path| fs::canonicalize(path).ok())
        .ok_or_else(|| DriverFailure::Result(stalled("cwd is not in a repo")))?;
    let runtime = GitCommandRuntime::for_repository(&repo_root)
        .map_err(|error| DriverFailure::Result(internal(error)))?;
    runtime
        .runtime
        .block_on(
            runtime.git_cli().fetch(
                FetchRequest {
                    remote: GitRemote::new("origin")
                        .map_err(|error| DriverFailure::Result(stalled(error.to_string())))?,
                    refspec: Some(
                        GitRefspec::new("main")
                            .map_err(|error| DriverFailure::Result(stalled(error.to_string())))?,
                    ),
                    quiet: true,
                    no_tags: false,
                    mode: larch_adapters::FetchMode::Standard,
                },
                &runtime.cancellation,
            ),
        )
        .map_err(|_| {
            DriverFailure::Result(stalled(if postmerge {
                "post-merge push watch could not refresh origin/main"
            } else {
                "pre-merge main-health gate could not refresh origin/main"
            }))
        })?;
    GixRepository::open(&repo_root)
        .and_then(|repository| repository.resolve_revision(&Revision::new(b"origin/main")))
        .map(|commit| commit.to_hex())
        .map_err(|_| {
            DriverFailure::Result(stalled(if postmerge {
                "post-merge push watch could not resolve merged main HEAD"
            } else {
                "pre-merge main-health gate could not resolve origin/main HEAD"
            }))
        })
}

fn governance_gate(context: &ShipPrContext, repo_root: &Path) -> Result<(), DriverFailure> {
    if context.repo_unavailable {
        return Ok(());
    }
    let target = repository_ref(&context.repo)
        .map_err(|()| DriverFailure::Result(stalled("invalid repository slug")))?;
    let issue = with_github_service(async |service, cancellation| {
        service
            .issue_read(cancellation, target.owner(), target.name(), context.issue)
            .await
            .map_err(|error| github_error(&error))
    })
    .map_err(|error| DriverFailure::Result(stalled(error.into_detail())))?;
    let body_file = context.tmpdir.join("ship-governance-body.md");
    private_atomic_write(&body_file, &issue.body, &context.tmpdir)
        .map_err(|error| DriverFailure::Result(internal(error.to_string())))?;
    let base_remote = if context.forked { "upstream" } else { "origin" };
    let repository = GixRepository::open(repo_root)
        .map_err(|error| DriverFailure::Result(stalled(error.to_string())))?;
    let base_label = format!("{base_remote}/main");
    let base_sha = repository
        .resolve_revision(&Revision::new(base_label.as_bytes()))
        .map_err(|_| DriverFailure::Result(stalled("migration governance base is unavailable")))?
        .to_hex();
    let arguments = crate::implement_preflight_commands::governance_gate_argv(
        &context.issue.to_string(),
        &context.repo,
        &body_file,
        repo_root,
        &base_sha,
    );
    let output = delegate_larch_with_options(&arguments, &[], Duration::from_secs(180))
        .map_err(|error| DriverFailure::Result(stalled(error)))?;
    let receipt_base = parse_receipt(&issue.body).map_or_default(|receipt| receipt.base_sha);
    route_governance_outcome(
        context,
        &parse_governance_gate_output(output.stdout(), output.stderr()),
        &receipt_base,
        &base_sha,
    )
}

/// Persist the gate evidence and route its verdict (#8993).
///
/// A sole `stale-plan-base-scope` is the one reason the orchestrator can repair
/// mid-run: the branch already absorbed the base advance, so route-exit sends
/// it to the bounded `governance-refresh` re-probe instead of a stall that a
/// reship would replay byte-identically. Every other reason names its tokens
/// in the stall detail; a missing verdict stalls as unevaluated.
fn route_governance_outcome(
    context: &ShipPrContext,
    outcome: &GovernanceGateOutcome,
    receipt_base: &str,
    target_base: &str,
) -> Result<(), DriverFailure> {
    let (reasons, receipt, target) = match outcome {
        GovernanceGateOutcome::Passed => (String::new(), String::new(), String::new()),
        GovernanceGateOutcome::Blocked(reasons) => (
            reasons.join(","),
            receipt_base.to_owned(),
            target_base.to_owned(),
        ),
        GovernanceGateOutcome::NoVerdict => ("no-verdict".to_owned(), String::new(), String::new()),
    };
    patch_state(
        context,
        &[
            (GOVERNANCE_REASONS_KEY, reasons.clone()),
            (GOVERNANCE_RECEIPT_BASE_KEY, receipt),
            (GOVERNANCE_TARGET_BASE_KEY, target),
        ],
    )
    .map_err(|error| DriverFailure::Result(internal(error)))?;
    match outcome {
        GovernanceGateOutcome::Passed => Ok(()),
        GovernanceGateOutcome::Blocked(_)
            if outcome.sole_stale_plan_base_scope() && lower_sha1(receipt_base) =>
        {
            Err(DriverFailure::Result(Box::new(ShipResult {
                outcome: ShipOutcome::NeedsUserInput,
                needs_user_reason: GOVERNANCE_STALE_SCOPE_REASON.to_owned(),
                detail: format!("migration governance blocked: {reasons}"),
                ..ShipResult::default()
            })))
        }
        GovernanceGateOutcome::Blocked(_) => Err(DriverFailure::Result(stalled(format!(
            "migration governance blocked: {reasons}"
        )))),
        GovernanceGateOutcome::NoVerdict => Err(DriverFailure::Result(stalled(
            "migration governance could not be evaluated: no verdict envelope",
        ))),
    }
}

fn pull_request_content(
    context: &ShipPrContext,
    repo_root: &Path,
    assessments: &AssessmentNotes,
) -> Result<(String, String), DriverFailure> {
    let disposition = ship_pr_disposition(&context.tmpdir, repo_root, context.manifest.as_deref())
        .map_err(|error| DriverFailure::Result(stalled(error)))?;
    let repository = GixRepository::open(repo_root)
        .map_err(|error| DriverFailure::Result(stalled(error.to_string())))?;
    let head = head_identity(&repository, &context.branch)
        .map_err(|error| DriverFailure::Result(stalled(error)))?;
    let subject = head_subject(&repository, &head);
    let title = ship_pr_title(context.issue, &context.pr_title, &subject);
    let body = compose_ship_pr_body(&ShipPrBody {
        summary: &summary(context),
        mermaid: &context.mermaid,
        test_plan: &context.test_plan,
        architectural_invariants_note: &assessments.invariants,
        architectural_guidelines_note: &assessments.guidelines,
        deferred_inventory: &disposition.deferred_inventory,
        issue_number: context.issue,
        partial: disposition.partial,
    })
    .map_err(|error| DriverFailure::Result(stalled(error)))?;
    Ok((title, body))
}

fn ensure_pull_request(
    context: &ShipPrContext,
    title: &str,
    body: &str,
) -> Result<(u64, bool), DriverFailure> {
    let target = repository_ref(&context.repo)
        .map_err(|()| DriverFailure::Result(stalled("invalid repository slug")))?;
    let head = github_head(context)
        .ok_or_else(|| DriverFailure::Result(stalled("cannot resolve fork head repository")))?;
    let spec = PullRequestSpec {
        owner: target.owner(),
        repo: target.name(),
        head: &head,
        base: "main",
        title,
        body,
        draft: context.draft,
    };
    with_github_service(async |service, cancellation| {
        service
            .ensure_pull_request(cancellation, &spec)
            .await
            .map(|ensured| (ensured.pull_request().number(), ensured.created()))
            .map_err(|error| github_error(&error))
    })
    .map_err(|error| {
        let detail = error.into_detail();
        DriverFailure::Result(detail.strip_prefix("transient:").map_or_else(
            || stalled(detail.as_str()),
            |detail| transient(detail.trim()),
        ))
    })
}

fn read_pull_request(context: &ShipPrContext, number: u64) -> Result<PullRequest, DriverFailure> {
    let target = repository_ref(&context.repo)
        .map_err(|()| DriverFailure::Result(stalled("invalid repository slug")))?;
    let pull_request = with_github_service(async |service, cancellation| {
        service
            .get_pull_request(cancellation, target.owner(), target.name(), number)
            .await
            .map_err(|error| github_error(&error))
    })
    .map_err(|error| {
        let detail = error.into_detail();
        DriverFailure::Result(detail.strip_prefix("transient:").map_or_else(
            || stalled(detail.as_str()),
            |detail| transient(detail.trim()),
        ))
    })?;
    if pull_request.number() != number {
        return Err(DriverFailure::Result(stalled(
            "pull request read returned a mismatched identity",
        )));
    }
    Ok(pull_request)
}

fn output_fields(bytes: &[u8]) -> Result<BTreeMap<String, String>, DriverFailure> {
    KvDocument::parse(&String::from_utf8_lossy(bytes), ParseOptions::legacy())
        .map(|document| document.select(DuplicatePolicy::Last))
        .map_err(|error| DriverFailure::Result(internal(error.to_string())))
}

fn required_field<'a>(
    fields: &'a BTreeMap<String, String>,
    key: &str,
) -> Result<&'a str, DriverFailure> {
    fields
        .get(key)
        .map(String::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| DriverFailure::Result(internal(format!("missing result field: {key}"))))
}

fn result_number(number: u64) -> Result<Option<i64>, DriverFailure> {
    i64::try_from(number)
        .map(Some)
        .map_err(|_| DriverFailure::Result(internal("pull request number exceeds result wire")))
}

fn effective_merge_result(context: &ShipPrContext) -> String {
    match state_value(context, "MERGE_RESULT").as_str() {
        result @ ("merged" | "admin_merged" | "already_merged") => result.to_owned(),
        _ => "merged".to_owned(),
    }
}

fn state_value(context: &ShipPrContext, key: &str) -> String {
    ShipState::read(&context.state_file)
        .ok()
        .and_then(|state| state.get(key).map(str::to_owned))
        .unwrap_or_default()
}

fn state_counter(context: &ShipPrContext, key: &str, fallback: u64) -> u64 {
    state_value(context, key).parse::<u64>().unwrap_or(fallback)
}

fn hydrate_result_identity(context: &ShipPrContext, result: &mut ShipResult) {
    if result.pr_number.is_none() {
        result.pr_number = state_value(context, "PR_NUMBER").parse::<i64>().ok();
    }
    if result.pr_url.is_empty() {
        result.pr_url = state_value(context, "PR_URL");
    }
    if result.merge_result.is_empty() {
        result.merge_result = state_value(context, "MERGE_RESULT");
    }
}

fn preserves_resume_phase(phase: &str, merge_result: &str) -> bool {
    matches!(phase, "postmerge" | "postmerge-push-watch")
        || (phase == "merge" && merge_result == "queued")
}

fn patch_done(context: &ShipPrContext) -> Result<(), String> {
    let mut updates = terminal_clear_updates();
    updates.extend([
        ("PHASE", "done".to_owned()),
        ("RESUME_PHASE", String::new()),
        ("CALLER_KIND", String::new()),
        ("CONFLICT_FILES", String::new()),
    ]);
    patch_state(context, &updates)
}

fn patch_needs_user(
    context: &ShipPrContext,
    reason: &str,
    detail: &str,
    step: &str,
) -> Result<(), DriverFailure> {
    patch_state(
        context,
        &[
            ("PHASE", "stalled".to_owned()),
            ("STALL_TRACKING", "true".to_owned()),
            ("STALL_STEP", step.to_owned()),
            ("BAIL_REASON", reason.to_owned()),
            ("BAIL_NEEDS_USER_INPUT", "true".to_owned()),
            ("BAIL_FAILURE_DETAIL_LOG", safe_detail(detail)),
            ("EXIT_CODE", "3".to_owned()),
        ],
    )
    .map_err(|error| DriverFailure::Result(internal(error)))
}

#[rustfmt::skip]
fn terminal_clear_updates() -> Vec<(&'static str, String)> {
    vec![
        ("STALL_TRACKING", "false".to_owned()), ("STALL_STEP", String::new()),
        ("EXIT_CODE", "0".to_owned()), ("BAIL_REASON", String::new()),
        ("BAIL_NEEDS_USER_INPUT", "false".to_owned()), ("FAILED_RUN_ID", String::new()),
        ("BAIL_FAILURE_DETAIL_LOG", String::new()),
        (GOVERNANCE_REASONS_KEY, String::new()),
        (GOVERNANCE_RECEIPT_BASE_KEY, String::new()),
        (GOVERNANCE_TARGET_BASE_KEY, String::new()),
    ]
}

fn refresh_run_log(context: &ShipPrContext, postmerge: bool) {
    #[rustfmt::skip]
    let mut arguments = vec![
        "run-log".into(), "refresh".into(), "--implement-tmpdir".into(), context.tmpdir.as_os_str().into(),
        "--run-id".into(), context.run_id.clone().into(), "--state-file".into(), context.state_file.as_os_str().into(),
        "--no-logs-commit".into(), context.no_logs_commit.to_string().into(),
        "--forked-target".into(), context.forked.to_string().into(), "--stall-tracking".into(), "false".into(),
    ];
    if postmerge {
        #[rustfmt::skip]
        arguments.extend([
            "--merge-result".into(), effective_merge_result(context).into(),
            "--postmerge".into(), "true".into(), "--render-reports".into(), "true".into(),
        ]);
    }
    let _ignored =
        delegate_larch_with_environment(&arguments, &[early_tmpdir_environment(context)]);
}

fn early_tmpdir_environment(context: &ShipPrContext) -> (ChildEnvironment, OsString) {
    (
        ChildEnvironment::ImplementTmpdir,
        context.tmpdir.as_os_str().to_owned(),
    )
}

fn safe_regular(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && !metadata.file_type().is_symlink())
}

fn safe_detail(detail: &str) -> String {
    let detail = redact_outbound(detail).replace(['\r', '\n'], " ");
    if detail.contains("[content truncated") {
        "redacted".to_owned()
    } else {
        detail.chars().take(500).collect()
    }
}

fn escalation_handoff(mut result: ShipResult, trigger: &str, phase: &str) -> ShipResult {
    result.ledger_ready = true;
    "ship-pr".clone_into(&mut result.ledger_site);
    trigger.clone_into(&mut result.ledger_trigger);
    "8".clone_into(&mut result.ledger_step);
    phase.clone_into(&mut result.ledger_phase);
    "ship-pr".clone_into(&mut result.ledger_dispatcher);
    result.ledger_exit_code = Some(3);
    result.ledger_failure_detail_log = result.ci_errors_file.clone();
    result
}

impl ShipPrContext {
    #[allow(clippy::too_many_lines)] // Loading the frozen argparse, env, and state overlay is one boundary.
    fn load(parsed: &ParsedCommandLine) -> Result<Self, Box<ShipResult>> {
        let arg = |name: &str| {
            parsed
                .value(name)
                .map(|value| value.to_string_lossy().into_owned())
        };
        let text = |name: &str, env_names: &[&str]| {
            arg(name)
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| {
                    env_names
                        .iter()
                        .find_map(|name| env::var(name).ok().filter(|value| !value.is_empty()))
                        .unwrap_or_default()
                })
        };
        let tmpdir = PathBuf::from(text("--tmpdir", &["IMPLEMENT_TMPDIR"]));
        validate_tmpdir(&tmpdir).map_err(stalled)?;
        let tmpdir = fs::canonicalize(&tmpdir).map_err(|_| stalled("invalid implement tmpdir"))?;
        let supplied_state = text("--state-file", &["SHIP_PR_STATE_FILE"]);
        let state_file = if supplied_state.is_empty() {
            tmpdir.join("ship-pr-state.sh")
        } else {
            PathBuf::from(supplied_state)
        };
        let state_file = ensure_under(&state_file, &tmpdir, "ship state")
            .map_err(|_| stalled("invalid state_file"))?;
        let state = ShipState::read(&state_file)
            .and_then(|state| state.render().map(|_| state))
            .map_err(|error| internal(error.to_string()))?;
        let overlay = |key: &str, fallback: String| {
            state
                .get(key)
                .filter(|value| !value.is_empty())
                .map_or(fallback, str::to_owned)
        };
        let branch = overlay("BRANCH_NAME", text("--branch", &["BRANCH_NAME", "BRANCH"]));
        let issue_text = overlay("ISSUE_NUMBER", text("--issue", &["ISSUE_NUMBER", "ISSUE"]));
        let issue = issue_text
            .parse::<u64>()
            .ok()
            .filter(|issue| *issue > 0)
            .ok_or_else(|| stalled("invalid issue number for PR ensure"))?;
        let supplied_repo = text("--repo", &["REPO"]);
        if let Some(saved) = state.get("REPO").filter(|value| !value.is_empty())
            && !supplied_repo.is_empty()
            && saved != supplied_repo
        {
            return Err(stalled("state REPO does not match context repo"));
        }
        let repo = overlay("REPO", supplied_repo);
        repository_ref(&repo).map_err(|()| stalled("invalid repository slug"))?;
        let supplied_run_id = text("--run-id", &["RUN_ID", "LARCH_RUN_ID"]);
        if let Some(saved) = state.get("RUN_ID").filter(|value| !value.is_empty())
            && !supplied_run_id.is_empty()
            && saved != supplied_run_id
        {
            return Err(stalled("state RUN_ID does not match context run id"));
        }
        let run_id = overlay("RUN_ID", supplied_run_id);
        validate_run_id(&run_id).map_err(|error| stalled(error.to_string()))?;
        let bool_value = |option: &str, env_names: &[&str], state_key: &str| {
            state
                .get(state_key)
                .filter(|value| !value.is_empty())
                .map_or_else(
                    || {
                        arg(option).map_or_else(
                            || {
                                env_names
                                    .iter()
                                    .any(|name| env::var(name).is_ok_and(|value| truthy(&value)))
                            },
                            |argument| truthy(&argument),
                        )
                    },
                    truthy,
                )
        };
        let counter = |key: &str| {
            let raw = state.get(key).unwrap_or("0");
            raw.parse::<u64>()
                .map_err(|_| stalled(format!("invalid ship state {key}")))
        };
        let pr_number = match state.get("PR_NUMBER").unwrap_or_default() {
            "" => None,
            raw => Some(
                raw.parse::<u64>()
                    .ok()
                    .filter(|number| *number > 0)
                    .ok_or_else(|| stalled("invalid ship state PR_NUMBER"))?,
            ),
        };
        let manifest_text = overlay("MANIFEST_PATH", text("--manifest-path", &["MANIFEST_PATH"]));
        let result_env_text = text("--result-env-path", &[]);
        Ok(Self {
            branch,
            issue,
            repo,
            run_id,
            tmpdir,
            state_file,
            manifest: (!manifest_text.is_empty()).then(|| PathBuf::from(manifest_text)),
            merge: bool_value("--merge", &["MERGE"], "MERGE"),
            draft: bool_value("--draft", &["DRAFT"], "DRAFT"),
            forked: bool_value("--forked", &["FORKED_TARGET", "FORKED"], "FORKED_TARGET"),
            repo_unavailable: bool_value(
                "--repo-unavailable",
                &["REPO_UNAVAILABLE"],
                "REPO_UNAVAILABLE",
            ),
            no_admin_fallback: bool_value(
                "--no-admin-fallback",
                &["NO_ADMIN_FALLBACK"],
                "NO_ADMIN_FALLBACK",
            ),
            no_logs_commit: bool_value("--no-logs-commit", &["NO_LOGS_COMMIT"], "NO_LOGS_COMMIT"),
            pr_title: overlay("PR_TITLE", env::var("PR_TITLE").unwrap_or_default()),
            summary: env::var("PR_SUMMARY").unwrap_or_default(),
            mermaid: env::var("PR_MERMAID").unwrap_or_default(),
            test_plan: env::var("PR_TEST_PLAN")
                .ok()
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| DEFAULT_TEST_PLAN.to_owned()),
            result_env: (!result_env_text.is_empty()).then(|| PathBuf::from(result_env_text)),
            resume: ResumeState {
                phase: state.get("PHASE").unwrap_or_default().to_owned(),
                resume_phase: state.get("RESUME_PHASE").unwrap_or_default().to_owned(),
                caller_kind: state.get("CALLER_KIND").unwrap_or_default().to_owned(),
                pr_number,
                pr_url: state.get("PR_URL").unwrap_or_default().to_owned(),
                merge_result: state.get("MERGE_RESULT").unwrap_or_default().to_owned(),
                iteration: counter("ITERATION")?,
                rebase_count: counter("REBASE_COUNT")?,
                fix_attempts: counter("FIX_ATTEMPTS")?,
                transient_retries: counter("TRANSIENT_RETRIES")?,
            },
        })
    }
}

fn validate_checkout(context: &ShipPrContext, repo_root: &Path) -> Result<(), Box<ShipResult>> {
    let repository = GixRepository::open(repo_root).map_err(|error| stalled(error.to_string()))?;
    let _head = head_identity(&repository, &context.branch).map_err(stalled)?;
    if matches!(context.branch.as_str(), "main" | "master") && !context.forked {
        return Err(stalled("protected branch"));
    }
    let status = repository
        .local_status(&StatusOptions::default())
        .map_err(|error| stalled(error.to_string()))?;
    if status.is_dirty() {
        return Err(stalled("dirty worktree before PR create"));
    }
    Ok(())
}

fn head_identity(repository: &GixRepository, branch: &str) -> Result<larch_core::ObjectId, String> {
    match repository.head().map_err(|error| error.to_string())? {
        Head::Symbolic { name, target }
            if name.as_bytes() == format!("refs/heads/{branch}").as_bytes() =>
        {
            Ok(target)
        }
        Head::Symbolic { .. } => Err("wrong branch".to_owned()),
        Head::Detached { .. } | Head::Unborn { .. } => {
            Err("detached HEAD or no current branch".to_owned())
        }
    }
}

pub fn head_subject(repository: &GixRepository, head: &larch_core::ObjectId) -> String {
    repository
        .walk_commits(head, 1)
        .ok()
        .and_then(|commits| commits.first().map(|commit| commit.subject.clone()))
        .map_or_default(|subject| String::from_utf8_lossy(&subject).trim().to_owned())
}

fn prepare_branch(context: &ShipPrContext, repo_root: &Path) -> Result<(), DriverFailure> {
    let remote_name = if context.forked { "upstream" } else { "origin" };
    let runtime = GitCommandRuntime::for_repository(repo_root)
        .map_err(|error| DriverFailure::Result(internal(error)))?;
    let remote = GitRemote::new(remote_name)
        .map_err(|error| DriverFailure::Result(stalled(error.to_string())))?;
    let main = GitRefspec::new("main")
        .map_err(|error| DriverFailure::Result(stalled(error.to_string())))?;
    runtime
        .runtime
        .block_on(runtime.git_cli().fetch(
            FetchRequest {
                remote,
                refspec: Some(main),
                quiet: false,
                no_tags: false,
                mode: larch_adapters::FetchMode::Standard,
            },
            &runtime.cancellation,
        ))
        .map_err(|_| DriverFailure::Result(transient("fetch failed")))?;
    let repository = GixRepository::open(repo_root)
        .map_err(|error| DriverFailure::Result(stalled(error.to_string())))?;
    let head = repository
        .resolve_revision(&Revision::new(b"HEAD"))
        .map_err(|error| DriverFailure::Result(stalled(error.to_string())))?;
    let base_label = format!("{remote_name}/main");
    let base = repository
        .resolve_revision(&Revision::new(base_label.as_bytes()))
        .map_err(|_| DriverFailure::Result(stalled("could not resolve merge base")))?;
    if repository
        .is_ancestor(&base, &head)
        .map_err(|error| DriverFailure::Result(stalled(error.to_string())))?
    {
        return Ok(());
    }
    let upstream = GitRef::new(base_label)
        .map_err(|error| DriverFailure::Result(stalled(error.to_string())))?;
    if runtime
        .runtime
        .block_on(runtime.git_cli().rebase(
            RebaseRequest::Start {
                onto: None,
                upstream,
                branch: None,
            },
            &runtime.cancellation,
        ))
        .is_ok()
    {
        return Ok(());
    }
    let files = GixRepository::open(repo_root)
        .ok()
        .and_then(|repository| repository.local_status(&StatusOptions::default()).ok())
        .map_or_default(|status| {
            status
                .unmerged
                .iter()
                .map(|entry| String::from_utf8_lossy(entry.path.as_bytes()).into_owned())
                .collect::<Vec<_>>()
        });
    let detail = if files.is_empty() {
        "rebase failed".to_owned()
    } else {
        format!("rebase failed; conflicts in: {}", files.join(", "))
    };
    if files.is_empty() {
        let _aborted = runtime.runtime.block_on(
            runtime
                .git_cli()
                .rebase(RebaseRequest::Abort, &runtime.cancellation),
        );
        Err(DriverFailure::Result(stalled(detail)))
    } else {
        Err(DriverFailure::Conflict {
            detail,
            files: files.join(","),
        })
    }
}

fn assessment_gate(
    context: &ShipPrContext,
    repo_root: &Path,
) -> Result<AssessmentNotes, DriverFailure> {
    let base_remote = if context.forked { "upstream" } else { "origin" };
    let git = LiveAssessmentGit::for_base_remote(base_remote);
    let (statuses, pending) = materialize(
        &["invariants", "guidelines"],
        repo_root,
        &context.tmpdir,
        &git,
    )
    .map_err(|error| DriverFailure::Result(stalled(error)))?;
    if statuses.values().any(|status| status == "log-pending") {
        return Err(DriverFailure::Result(stalled(
            "architectural guideline warning log is pending",
        )));
    }
    if !pending.is_empty() {
        return Err(DriverFailure::Result(Box::new(ShipResult {
            outcome: ShipOutcome::NeedsUserInput,
            needs_user_reason: "architectural-assessments".to_owned(),
            detail: pending
                .iter()
                .map(|evidence| evidence.kind.key())
                .collect::<Vec<_>>()
                .join(","),
            ..ShipResult::default()
        })));
    }
    let repository = GixRepository::open(repo_root)
        .map_err(|error| DriverFailure::Result(stalled(error.to_string())))?;
    let head = repository
        .resolve_revision(&Revision::new(b"HEAD"))
        .map_err(|error| DriverFailure::Result(stalled(error.to_string())))?
        .to_hex();
    let mut notes = AssessmentNotes {
        invariants: String::new(),
        guidelines: String::new(),
    };
    let mut missing = Vec::new();
    for kind in [AssessmentKind::Invariants, AssessmentKind::Guidelines] {
        let base_ref = format!("{base_remote}/main");
        let Some(assessment) =
            current_ship_assessment(kind, repo_root, &context.tmpdir, &head, &base_ref, &git)
                .map_err(|error| DriverFailure::Result(stalled(error)))?
        else {
            missing.push(kind.key());
            continue;
        };
        if kind == AssessmentKind::Invariants && assessment.state == "violation" {
            return Err(DriverFailure::Result(Box::new(ShipResult {
                outcome: ShipOutcome::NeedsUserInput,
                needs_user_reason: "architectural-invariants-violation".to_owned(),
                detail: assessment.assessment,
                ..ShipResult::default()
            })));
        }
        if kind == AssessmentKind::Guidelines
            && assessment.state == "deviation"
            && guideline_active_exception(&assessment.assessment).is_none()
        {
            return Err(DriverFailure::Result(Box::new(ShipResult {
                outcome: ShipOutcome::NeedsUserInput,
                needs_user_reason: "architectural-guideline-deviation-unresolved".to_owned(),
                detail: assessment.assessment,
                ..ShipResult::default()
            })));
        }
        if kind == AssessmentKind::Invariants {
            notes.invariants = assessment.assessment;
        } else {
            notes.guidelines = assessment.assessment;
        }
    }
    if !missing.is_empty() {
        return Err(DriverFailure::Result(Box::new(ShipResult {
            outcome: ShipOutcome::NeedsUserInput,
            needs_user_reason: "architectural-assessments".to_owned(),
            detail: missing.join(","),
            ..ShipResult::default()
        })));
    }
    Ok(notes)
}

const CLOSED: &str = "PR is closed but was not merged; refusing pre-merge mutations";

/// Send the run to Step 6's check in the worktree, which is what decides, and
/// whose repair the driver then pushes.
fn recheck(context: &ShipPrContext, fault: &str) -> DriverFailure {
    eprintln!("ship pr: the check beside CI: {}", safe_detail(fault));
    // Its result may be of a run without the check.
    let _ = fs::remove_file(context.tmpdir.join(STEP6_RESULT));
    needs_user(
        context,
        CHECK_REASON,
        "run Step 6 with --force-checks true, then relaunch Step 8",
        "",
    )
}

/// Where the run ends without a merge, wait for the check beside CI, and run what
/// is due before the merge, since a person merges.
fn end_unmerged(context: &ShipPrContext, repo_root: &Path) -> Result<(), DriverFailure> {
    let mut beside = Beside::start(&context.tmpdir, repo_root);
    if let Some(fault) = beside.as_mut().and_then(Beside::fault) {
        return Err(recheck(context, fault));
    }
    demanded_merge_checks(&context.tmpdir, repo_root).map_err(|hold| held(context, hold))
}

fn needs_user(
    context: &ShipPrContext,
    reason: &str,
    detail: &str,
    evidence: &str,
) -> DriverFailure {
    if let Err(error) = patch_needs_user(context, reason, detail, reason) {
        return error;
    }
    DriverFailure::Result(Box::new(ShipResult {
        outcome: ShipOutcome::NeedsUserInput,
        needs_user_reason: reason.to_owned(),
        detail: detail.to_owned(),
        ci_errors_file: evidence.to_owned(),
        ..ShipResult::default()
    }))
}

fn head_now(repo_root: &Path) -> Result<larch_core::ObjectId, DriverFailure> {
    head_of(repo_root).map_err(|why| DriverFailure::Result(stalled(why)))
}

/// Run what the repository demands before a push, and see that the pull request is
/// still open: the checks can take an hour. The commit that they ran on.
fn demanded_before_push(
    context: &ShipPrContext,
    repo_root: &Path,
) -> Result<larch_core::ObjectId, DriverFailure> {
    let checked = head_now(repo_root)?;
    demanded_checks(&context.tmpdir, repo_root).map_err(|hold| held(context, hold))?;
    let failed = |why: String| DriverFailure::Result(stalled(why));
    let state = ShipState::read(&context.state_file).map_err(|error| failed(error.to_string()))?;
    match state.get("PR_NUMBER").unwrap_or_default() {
        "" | "0" => {}
        number => {
            let number = number
                .parse()
                .map_err(|_| failed(format!("PR_NUMBER={number} is no number")))?;
            still_open(context, number)?;
        }
    }
    Ok(checked)
}

/// Push nothing but the commit that was `checked`.
fn still_at(repo_root: &Path, checked: &larch_core::ObjectId) -> Result<(), DriverFailure> {
    if head_now(repo_root)? == *checked {
        return Ok(());
    }
    Err(DriverFailure::Result(transient(
        "another commit is checked out since the checks before the push",
    )))
}

/// Stop where somebody merged or closed the pull request meanwhile.
fn still_open(context: &ShipPrContext, number: u64) -> Result<(), DriverFailure> {
    let pull_request = read_pull_request(context, number)?;
    if pull_request.merged() {
        // The next run takes it from there, without another rebase.
        patch_state(context, &[("PR_CLOSED", "true".to_owned())])
            .map_err(|error| DriverFailure::Result(internal(error)))?;
        return Err(DriverFailure::Result(transient(
            "the pull request was merged while this run worked on it",
        )));
    }
    if pull_request.state() == PullRequestState::Closed {
        return Err(DriverFailure::Result(stalled(CLOSED)));
    }
    Ok(())
}

/// What a check that the repository demands leaves to do.
fn held(context: &ShipPrContext, hold: Hold) -> DriverFailure {
    match hold {
        Hold::List(why) => needs_user(
            context,
            DEMANDED_LIST_REASON,
            &safe_detail(&format!(
                "{why}; follow skills/implement/references/demanded-checks.md, then relaunch Step 8"
            )),
            "",
        ),
        Hold::Failed { check, evidence } => needs_user(
            context,
            DEMANDED_FAILED_REASON,
            &safe_detail(&format!(
                "`{check}`, which the repository demands, hasn't passed"
            )),
            &evidence.display().to_string(),
        ),
        Hold::Untold(why) => DriverFailure::Result(stalled(why)),
    }
}

/// Push the commits that a repair left, on top of what was pushed or in place of
/// an older state of this checkout's own.
fn push_repairs(context: &ShipPrContext, repo_root: &Path) -> Result<(), DriverFailure> {
    let failed = |error: String| DriverFailure::Result(stalled(error));
    let runtime = GitCommandRuntime::for_repository(repo_root).map_err(failed)?;
    let Some(pushed) = remote_head(context, &runtime)? else {
        return Ok(());
    };
    let tip = pushed;
    let pushed = theirs(repo_root, "origin", &context.branch, &tip).map_err(failed)?;
    let repository = GixRepository::open(repo_root).map_err(|error| failed(error.to_string()))?;
    let head = repository
        .resolve_revision(&Revision::new(b"HEAD"))
        .map_err(|error| failed(error.to_string()))?;
    let contains = |newer, older| {
        repository
            .is_ancestor(older, newer)
            .map_err(|error| failed(error.to_string()))
    };
    // Others' commits on top of the own ones: there is nothing to push.
    if contains(&pushed, &head)? {
        return Ok(());
    }
    if !contains(&head, &pushed)? {
        return push_branch(context, repo_root);
    }
    refuse_others(context, repo_root, Some(&tip))?;
    let checked = demanded_before_push(context, repo_root)?;
    still_at(repo_root, &checked)?;
    // Not by force: a commit that came from elsewhere stays.
    let output = delegate_larch_with_options(
        &["push".into(), "branch".into()],
        &[early_tmpdir_environment(context)],
        Duration::from_mins(15),
    )
    .map_err(failed)?;
    if output.status().success() {
        Ok(())
    } else {
        Err(failed("the push of the repairs failed".to_owned()))
    }
}

/// The commit that the feature branch has on `origin`, if it is there.
fn remote_head(
    context: &ShipPrContext,
    runtime: &GitCommandRuntime,
) -> Result<Option<String>, DriverFailure> {
    let remote = GitRemote::new("origin")
        .map_err(|error| DriverFailure::Result(stalled(error.to_string())))?;
    let reference_text = format!("refs/heads/{}", context.branch);
    let reference = GitRef::new(&reference_text)
        .map_err(|error| DriverFailure::Result(stalled(error.to_string())))?;
    let probe = runtime
        .runtime
        .block_on(runtime.git_cli().ls_remote(
            LsRemoteRequest {
                remote: larch_adapters::GitLsRemoteTarget::Configured(remote),
                patterns: vec![reference],
                heads: true,
                exit_code: false,
            },
            &runtime.cancellation,
        ))
        .map_err(|_| DriverFailure::Result(stalled("remote branch probe failed")))?;
    let output = String::from_utf8_lossy(probe.output().stdout());
    let fields = output.split_whitespace().collect::<Vec<_>>();
    match fields.as_slice() {
        [] => Ok(None),
        [oid, observed] if valid_oid(oid) && *observed == reference_text => {
            Ok(Some((*oid).to_owned()))
        }
        _ => Err(DriverFailure::Result(stalled(
            "remote branch probe returned an invalid ref",
        ))),
    }
}

/// Stop where a push would undo what others did to the branch, now at `tip`.
fn refuse_others(
    context: &ShipPrContext,
    repo_root: &Path,
    tip: Option<&str>,
) -> Result<(), DriverFailure> {
    own_tip(repo_root, "origin", &context.branch, tip)
        .map_err(|why| needs_user(context, REMOTE_MOVED_REASON, &safe_detail(&why), ""))
}

fn push_branch(context: &ShipPrContext, repo_root: &Path) -> Result<(), DriverFailure> {
    validate_checkout(context, repo_root).map_err(DriverFailure::Result)?;
    let checked = demanded_before_push(context, repo_root)?;
    let runtime = GitCommandRuntime::for_repository(repo_root)
        .map_err(|error| DriverFailure::Result(internal(error)))?;
    let remote = GitRemote::new("origin")
        .map_err(|error| DriverFailure::Result(stalled(error.to_string())))?;
    let reference = GitRef::new(format!("refs/heads/{}", context.branch))
        .map_err(|error| DriverFailure::Result(stalled(error.to_string())))?;
    let oid = remote_head(context, &runtime)?;
    refuse_others(context, repo_root, oid.as_deref())?;
    let force_with_lease = match oid {
        Some(oid) => Some(ForceWithLease::Expecting {
            reference,
            oid: GitRef::new(oid)
                .map_err(|error| DriverFailure::Result(stalled(error.to_string())))?,
        }),
        None => Some(ForceWithLease::ExpectingAbsent { reference }),
    };
    still_at(repo_root, &checked)?;
    let refspec = GitRefspec::new(format!("HEAD:refs/heads/{}", context.branch))
        .map_err(|error| DriverFailure::Result(stalled(error.to_string())))?;
    runtime
        .runtime
        .block_on(runtime.git_cli().push(
            PushRequest {
                remote: larch_adapters::GitPushTarget::Configured(remote),
                refspecs: vec![refspec],
                force_with_lease,
                set_upstream: true,
                prune: false,
            },
            &runtime.cancellation,
        ))
        .map_err(|_| DriverFailure::Result(stalled("branch push failed before PR create")))?;
    Ok(())
}

fn patch_state(context: &ShipPrContext, updates: &[(&str, String)]) -> Result<(), String> {
    let mut state = ShipState::read(&context.state_file).map_err(|error| error.to_string())?;
    for (key, value) in updates {
        if *key == "CONFLICT_FILES" && value.is_empty() {
            state.remove(key).map_err(|error| error.to_string())?;
        } else {
            state
                .set(key, value.clone())
                .map_err(|error| error.to_string())?;
        }
    }
    state
        .write(&context.state_file, &context.tmpdir)
        .map_err(|error| error.to_string())
}

fn summary(context: &ShipPrContext) -> String {
    if !context.summary.is_empty() {
        return context.summary.clone();
    }
    let Some(path) = context.manifest.as_deref() else {
        return "- Implement requested changes.\n".to_owned();
    };
    let regular = fs::symlink_metadata(path).is_ok_and(|metadata| {
        metadata.is_file() && !metadata.file_type().is_symlink() && metadata.len() <= MANIFEST_LIMIT
    });
    if regular
        && let Ok(text) = fs::read_to_string(path)
        && let Ok(Value::Object(manifest)) = serde_json::from_str::<Value>(&text)
        && let Some(Value::Array(items)) = manifest.get("summary_bullets")
        && !items.is_empty()
    {
        return format!(
            "{}\n",
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|item| format!("- {item}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
    "- Implement requested changes.\n".to_owned()
}

fn github_head(context: &ShipPrContext) -> Option<String> {
    if !context.forked {
        return Some(context.branch.clone());
    }
    let origin = remote_slug("origin")?;
    let owner = origin.split_once('/')?.0;
    Some(format!("{owner}:{}", context.branch))
}

fn github_error(error: &GitHubOperationError) -> String {
    match error {
        GitHubOperationError::Unreachable(_)
        | GitHubOperationError::RateLimited
        | GitHubOperationError::DeadlineExceeded => format!("transient:{error}"),
        _ => error.to_string(),
    }
}

fn normalize_optional_bool(arguments: &[OsString]) -> Vec<OsString> {
    let mut normalized = Vec::with_capacity(arguments.len() + 1);
    for (index, argument) in arguments.iter().enumerate() {
        normalized.push(argument.clone());
        if argument == "--no-logs-commit"
            && arguments
                .get(index + 1)
                .is_none_or(|next| next.to_string_lossy().starts_with('-'))
        {
            normalized.push(OsString::from("true"));
        }
    }
    normalized
}

fn emit(result: &ShipResult, sink: Option<&Path>, tmpdir: Option<&Path>) -> ExitCode {
    let json = match result.driver_json() {
        Ok(json) => json,
        Err(error) => {
            eprintln!("ship pr: result emit failed: {error}");
            return ExitCode::from(1);
        }
    };
    if let (Some(path), Some(tmpdir)) = (sink, tmpdir)
        && let Err(error) = ShipResult::from_json(&json)
            .and_then(|redacted| redacted.write_result_env(path, tmpdir))
    {
        eprintln!("ship pr: result-env emit failed: {error}");
        return ExitCode::from(1);
    }
    println!("{json}");
    ExitCode::from(u8::try_from(result.outcome.exit_code().value()).unwrap_or(1))
}

fn stalled(detail: impl Into<String>) -> Box<ShipResult> {
    Box::new(ShipResult {
        outcome: ShipOutcome::Stalled,
        detail: detail.into(),
        ..ShipResult::default()
    })
}

fn transient(detail: impl Into<String>) -> Box<ShipResult> {
    Box::new(ShipResult {
        outcome: ShipOutcome::Transient,
        detail: detail.into(),
        ..ShipResult::default()
    })
}

fn internal(detail: impl Into<String>) -> Box<ShipResult> {
    Box::new(ShipResult {
        outcome: ShipOutcome::InternalError,
        detail: detail.into(),
        ..ShipResult::default()
    })
}

fn truthy(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn valid_oid(value: &str) -> bool {
    let supported_width = value.len() == 40 || value.len() == 64;
    supported_width
        && value
            .as_bytes()
            .iter()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn slug(detail: &str) -> String {
    let mut slug = redact_outbound(detail)
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>();
    while slug.contains("--") {
        slug = slug.replace("--", "-");
    }
    let slug = slug.trim_matches('-');
    let slug = slug.chars().take(80).collect::<String>();
    if slug.is_empty() {
        "stalled".to_owned()
    } else {
        slug
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        github_service::with_test_github_service,
        implement_child_seam::{clear_hooks, install_larch},
        ship_checks::{
            owe_check,
            tests::{commit, made_up, ran, value},
        },
    };
    use larch_adapters::github::OctocrabGitHubService;
    use larch_core::{ProcessOutput, ProcessStatus};
    use larch_test_support::{IssueServiceExchange, IssueServiceStub, git};
    use serde_json::json;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    use tempfile::TempDir;

    fn output(code: i32, stdout: &str) -> ProcessOutput {
        ProcessOutput::new(
            ProcessStatus::new(code == 0, Some(code)),
            stdout.as_bytes().to_vec(),
            Vec::new(),
            false,
            false,
        )
    }

    #[rustfmt::skip]
    fn fixture() -> (TempDir, ShipPrContext) {
        let root = TempDir::new().expect("fixture");
        let tmpdir = root.path().join("claude-implement-ship-unit");
        fs::create_dir(&tmpdir).expect("tmpdir");
        let state_file = tmpdir.join("ship-pr-state.sh");
        fs::write(&state_file, concat!(
            "BRANCH_NAME=feature/ship\nISSUE_NUMBER=12\nREPO=owner/repo\nRUN_ID=run-a\n",
            "PR_NUMBER=\nPR_TITLE=Ship\nPR_URL=\nDEFERRED=false\nPR_CLOSED=false\n",
            "DESIGN_ONLY_DONE=false\nBAIL_NEEDS_USER_INPUT=false\nSTALL_TRACKING=false\n",
            "DONE_RENAME_APPLIED=false\n",
            "MERGE=true\nDRAFT=false\nFORKED_TARGET=false\nREPO_UNAVAILABLE=false\n",
            "ITERATION=0\nREBASE_COUNT=0\nFIX_ATTEMPTS=0\nTRANSIENT_RETRIES=0\n",
        )).expect("state");
        let context = ShipPrContext {
            branch: "feature/ship".to_owned(), issue: 12, repo: "owner/repo".to_owned(),
            run_id: "run-a".to_owned(), tmpdir, state_file, manifest: None, merge: true,
            draft: false, forked: false, repo_unavailable: false, no_admin_fallback: false,
            no_logs_commit: false, pr_title: String::new(), summary: String::new(),
            mermaid: String::new(), test_plan: DEFAULT_TEST_PLAN.to_owned(), result_env: None,
            resume: ResumeState::default(),
        };
        (root, context)
    }

    fn pull_request(number: u64, state: &str, merged: bool, body: &str) -> String {
        json!({
            "number": number, "state": state, "title": "Ship", "body": body,
            "head": { "ref": "feature/ship", "label": "owner:feature/ship" },
            "base": { "ref": "main" }, "draft": false, "merged": merged,
            "merge_commit_sha": merged.then_some("1111111111111111111111111111111111111111"),
        })
        .to_string()
    }

    fn service(
        responses: impl IntoIterator<Item = (u16, String)>,
    ) -> (
        Arc<dyn Fn() -> OctocrabGitHubService + Send + Sync>,
        IssueServiceStub,
    ) {
        let exchanges = responses
            .into_iter()
            .map(|(status, body)| {
                IssueServiceExchange::any_json(status, body.into_bytes()).expect("response")
            })
            .collect::<Vec<_>>();
        let server = IssueServiceStub::start(exchanges).expect("stub");
        let base = server.base_url().to_owned();
        let factory: Arc<dyn Fn() -> OctocrabGitHubService + Send + Sync> =
            Arc::new(move || OctocrabGitHubService::with_test_base(&base));
        (factory, server)
    }

    fn result(error: DriverFailure) -> Box<ShipResult> {
        match error {
            DriverFailure::Result(result) => result,
            DriverFailure::Conflict { .. } => panic!("unexpected conflict"),
        }
    }

    #[test]
    fn merge_results_preserve_retry_handoff_and_failure_classes() {
        let fields = |result: &str, error: &str| {
            BTreeMap::from([
                ("MERGE_RESULT".to_owned(), result.to_owned()),
                ("ERROR".to_owned(), error.to_owned()),
            ])
        };
        assert_eq!(
            classify_merge(&fields("queued", "")),
            Ok(MergeDisposition::Queued)
        );
        assert_eq!(
            classify_merge(&fields("main_advanced", "")),
            Ok(MergeDisposition::Rebase)
        );
        assert_eq!(
            classify_merge(&fields("review_required", "approval missing")),
            Ok(MergeDisposition::NeedsReview("approval missing".to_owned()))
        );
        assert_eq!(
            classify_merge(&fields("version_already_published", "release exists")),
            Ok(MergeDisposition::Stalled(
                "release exists".to_owned(),
                "version_already_published".to_owned()
            ))
        );
        assert_eq!(
            classify_merge(&fields("ci_not_ready", "")),
            Ok(MergeDisposition::Retry)
        );
        assert_eq!(
            classify_merge(&fields("review_required", "")),
            Ok(MergeDisposition::NeedsReview(
                "PR requires approving review".to_owned()
            ))
        );
        assert_eq!(
            classify_merge(&fields("other", "")),
            Ok(MergeDisposition::Stalled(
                "merge did not complete: other".to_owned(),
                "other".to_owned()
            ))
        );
        assert!(classify_merge(&BTreeMap::new()).is_err());
    }

    #[test]
    fn terminal_stalls_retain_only_live_queue_and_postmerge_resume_points() {
        assert!(preserves_resume_phase("merge", "queued"));
        assert!(preserves_resume_phase("postmerge", "merged"));
        assert!(preserves_resume_phase(
            "postmerge-push-watch",
            "admin_merged"
        ));
        assert!(!preserves_resume_phase("merge", "error"));
        assert!(!preserves_resume_phase("ci-initial", ""));
    }

    #[test]
    fn durable_context_and_wire_helpers_fail_closed() {
        let (_root, context) = fixture();
        let arguments = normalize_optional_bool(&[
            "--tmpdir".into(),
            context.tmpdir.as_os_str().into(),
            "--state-file".into(),
            context.state_file.as_os_str().into(),
            "--no-logs-commit".into(),
        ]);
        let parsed = parse_required_with_help(&arguments, PROGRAM, USAGE, HELP, OPTIONS, &[], &[])
            .expect("arguments");
        let loaded = ShipPrContext::load(&parsed).expect("durable context");
        assert_eq!(loaded.branch, "feature/ship");
        assert!(loaded.merge && loaded.no_logs_commit);

        patch_state(
            &context,
            &[
                ("PR_NUMBER", "12".to_owned()),
                ("PR_URL", "https://github.com/owner/repo/pull/12".to_owned()),
                ("MERGE_RESULT", "queued".to_owned()),
                ("CONFLICT_FILES", String::new()),
                (GOVERNANCE_REASONS_KEY, "stale-plan-body".to_owned()),
                (GOVERNANCE_RECEIPT_BASE_KEY, "a".repeat(40)),
                (GOVERNANCE_TARGET_BASE_KEY, "b".repeat(40)),
            ],
        )
        .expect("patch");
        assert_eq!(state_counter(&context, "PR_NUMBER", 0), 12);
        let mut hydrated = ShipResult::default();
        hydrate_result_identity(&context, &mut hydrated);
        assert_eq!(hydrated.pr_number, Some(12));
        assert_eq!(hydrated.merge_result, "queued");
        patch_needs_user(&context, "review-required", "line\nbreak", "merge").expect("needs user");
        assert_eq!(
            state_value(&context, "BAIL_FAILURE_DETAIL_LOG"),
            "line break"
        );
        patch_done(&context).expect("done");
        assert_eq!(state_value(&context, "PHASE"), "done");
        assert_eq!(state_value(&context, "BAIL_REASON"), "");
        assert_eq!(state_value(&context, GOVERNANCE_REASONS_KEY), "");
        assert_eq!(state_value(&context, GOVERNANCE_RECEIPT_BASE_KEY), "");
        assert_eq!(state_value(&context, GOVERNANCE_TARGET_BASE_KEY), "");

        let fields = output_fields(b"A=first\nA=last\n").expect("wire");
        assert_eq!(required_field(&fields, "A").expect("field"), "last");
        assert!(required_field(&fields, "MISSING").is_err());
        assert_eq!(result_number(7).expect("number"), Some(7));
        assert!(result_number(u64::MAX).is_err());
        assert!(truthy(" YES ") && !truthy("no"));
        assert!(valid_oid(&"a".repeat(40)) && !valid_oid(&"A".repeat(40)));
        assert_eq!(slug("***"), "stalled");
        assert_eq!(safe_detail("a\rb\nc"), "a b c");
        assert_eq!(github_head(&context).as_deref(), Some("feature/ship"));
        assert_eq!(summary(&context), "- Implement requested changes.\n");

        let mut escalated = escalation_handoff(ShipResult::default(), "trigger", "phase");
        assert!(escalated.ledger_ready);
        assert_eq!(escalated.ledger_trigger, "trigger");
        escalated.pr_number = None;
        assert_eq!(effective_merge_result(&context), "merged");
    }

    #[test]
    fn typed_pull_request_boundaries_validate_identity_and_body() {
        let (_root, context) = fixture();
        let open = pull_request(12, "open", false, "Body");
        let (factory, server) = service([
            (200, format!("[{open}]")),
            (200, pull_request(12, "open", false, "Body")),
        ]);
        let ensured =
            with_test_github_service(factory, || ensure_pull_request(&context, "Title", "Body"))
                .unwrap_or_else(|error| {
                    panic!("ensure failed: {error:?}; requests={:?}", server.requests())
                });
        assert_eq!(ensured, (12, false));
        server.join().expect("stub completed");

        let (factory, server) = service([(200, pull_request(13, "open", false, ""))]);
        let mismatch = with_test_github_service(factory, || read_pull_request(&context, 12))
            .expect_err("identity mismatch");
        assert_eq!(result(mismatch).outcome, ShipOutcome::Stalled);
        server.join().expect("stub completed");
    }

    #[test]
    fn resumed_pull_requests_classify_terminal_identity_before_mutation() {
        let (_root, mut context) = fixture();
        context.merge = false;
        context.resume.phase = "done".to_owned();
        context.resume.pr_number = Some(12);
        let (factory, server) = service([(200, pull_request(12, "closed", true, ""))]);
        let complete =
            with_test_github_service(factory, || run_resume(&context, &context.tmpdir, 12))
                .expect("already complete");
        assert_eq!(complete.detail, "already-complete");
        server.join().expect("stub completed");

        let (factory, server) = service([(200, pull_request(12, "closed", false, ""))]);
        let closed =
            with_test_github_service(factory, || run_resume(&context, &context.tmpdir, 12))
                .expect_err("closed without merge");
        assert_eq!(result(closed).outcome, ShipOutcome::Stalled);
        server.join().expect("stub completed");

        let wrong_head = pull_request(12, "open", false, "").replace("feature/ship", "other");
        let (factory, server) = service([(200, wrong_head)]);
        let mismatch =
            with_test_github_service(factory, || run_resume(&context, &context.tmpdir, 12))
                .expect_err("wrong head");
        assert_eq!(result(mismatch).needs_user_reason, "checkout-mismatch");
        server.join().expect("stub completed");
    }

    #[test]
    fn ci_failure_and_main_health_publish_typed_handoffs() {
        let (_root, context) = fixture();
        // Two runs failed, and the log of the second can't be read.
        install_larch(|arguments, _environment| {
            let command = arguments
                .iter()
                .map(|value| value.to_string_lossy())
                .collect::<Vec<_>>();
            let path = &**command.last().expect("a path");
            if command.get(1).is_some_and(|value| value == "wait") {
                fs::write(path, "every failure\n").expect("failures");
                let fields = concat!(
                    "ACTION=evaluate_failure\nCI_STATUS=fail\nBEHIND_COUNT=0\nCONFLICTED=false\n",
                    "FAILED_RUN_ID=123\nBAIL_REASON=\nITERATION=0\nELAPSED=1\nFAILED_RUN_IDS=123,456\n",
                );
                Ok(output(0, &format!("{fields}FAILURES_FILE={path}\n")))
            } else if command[3] == "123" {
                fs::write(path, "digest of 123\n").expect("digest");
                Ok(output(0, "FAILED_JOBS_COUNT=2\nSTATUS=ok\n"))
            } else {
                Ok(output(
                    1,
                    "FAILED_JOBS_COUNT=1\nBAIL_CLASS=github-log-failure\n",
                ))
            }
        });
        let fields = wait_for_ci(&context, 12, 0, 0, 0).expect("CI verdict");
        assert_eq!(
            fields.get("ACTION").map(String::as_str),
            Some("evaluate_failure")
        );
        let failure = ci_failure(&context, 12, "url".to_owned(), &fields, None).expect("handoff");
        assert_eq!(failure.failed_jobs_count, 3);
        assert_eq!(failure.failed_run_id, "123");
        let evidence = fs::read_to_string(&failure.ci_errors_file).expect("evidence");
        assert_eq!(
            evidence,
            "every failure\n\ndigest of 123\n\nThe logs of run 456 gave no digest: github-log-failure\n"
        );
        // Without any evidence the handoff says why.
        let mut unread = fields;
        // A list that this wait didn't write is none of its own.
        unread.insert("FAILURES_FILE".to_owned(), String::new());
        unread.insert("FAILED_RUN_IDS".to_owned(), "456".to_owned());
        let failure = ci_failure(&context, 12, "url".to_owned(), &unread, None).expect("handoff");
        assert_eq!(failure.ci_errors_file, "");
        assert_eq!(failure.ci_errors_distill_class, "github-log-failure");
        assert!(failure.ledger_ready);

        install_larch(|arguments, _environment| {
            assert_eq!(arguments[1], "main-health");
            Ok(output(
                0,
                concat!(
                    "MAIN_CI_STATUS=fail\nMAIN_FAILED_RUN_ID=456\n",
                    "MAIN_HEALTH_HEAD_SHA=1111111111111111111111111111111111111111\n",
                    "MAIN_HEALTH_DETAIL=main failed\n",
                ),
            ))
        });
        let premerge = main_health_gate(
            &context,
            Some("1111111111111111111111111111111111111111"),
            false,
        )
        .expect("classified")
        .expect("failure result");
        assert_eq!(premerge.needs_user_reason, "main-ci-fail");
        let postmerge = main_health_gate(
            &context,
            Some("1111111111111111111111111111111111111111"),
            true,
        )
        .expect("classified")
        .expect("failure result");
        assert_eq!(postmerge.needs_user_reason, "postmerge-main-ci-fail");
        assert_eq!(state_value(&context, "PHASE"), "emergency-repair");
        clear_hooks();
    }

    const CI_FIELDS: &str = "CI_STATUS=x\nBEHIND_COUNT=0\nCONFLICTED=false\nFAILED_RUN_ID=\nBAIL_REASON=no-ci-checks-observed\nITERATION=0\nELAPSED=1\n";

    /// The driver in a made-up repository whose `ci wait` answers `action`, and whose check
    /// beside CI ends with `check`, after that answer if it `is_slow`. The end has the
    /// commands that ran too, and whether the check is still owed.
    fn beside_ci(action: &'static str, check: i32, is_slow: bool) -> (ShipResult, String, bool) {
        run_beside_ci(action, check, is_slow, "")
    }

    /// The same with `merge_list` as the list of what is due before the merge.
    fn run_beside_ci(
        action: &'static str,
        check: i32,
        is_slow: bool,
        merge_list: &str,
    ) -> (ShipResult, String, bool) {
        let (root, context) = fixture();
        if !merge_list.is_empty() {
            fs::write(context.tmpdir.join("demanded-merge.json"), merge_list).expect("list");
        }
        let repo = made_up(root.path(), None);
        owe_check(&context.tmpdir).expect("owed");
        fs::create_dir(context.tmpdir.join("bgjob")).expect("jobs");
        fs::write(context.tmpdir.join(STEP6_RESULT), "").expect("result");
        let asked = Arc::new(Mutex::new(String::new()));
        let log = Arc::clone(&asked);
        let (answered, answer) = std::sync::mpsc::channel();
        let answer = Mutex::new(answer);
        install_larch(move |arguments, _| {
            let verb = arguments[1].to_string_lossy().into_owned();
            log.lock().expect("log").extend([verb.as_str(), " "]);
            Ok(match verb.as_str() {
                "run-relevant" => {
                    if is_slow {
                        let answer = answer.lock().expect("answer");
                        answer.recv_timeout(Duration::from_mins(1)).expect("CI");
                    }
                    output(check, "STATUS=fail a fault\n")
                }
                "run" => {
                    ran(&value(arguments, "--tmpdir"), 2);
                    output(2, "1 failed\n")
                }
                "wait" => {
                    answered.send(()).expect("the check");
                    output(0, &format!("ACTION={action}\n{CI_FIELDS}"))
                }
                _ => output(1, "MAIN_CI_STATUS=error\n"),
            })
        });
        MAIN_HEADS.set(vec!['a']);
        let end = run_merge_loop(&context, &repo, 12, "url".to_owned()).expect_err("no merge");
        clear_hooks();
        let end = *result(end);
        assert_eq!(state_value(&context, "BAIL_REASON"), end.needs_user_reason);
        let is_kept = context.tmpdir.join(STEP6_RESULT).exists();
        assert_eq!(is_kept, end.needs_user_reason != CHECK_REASON);
        let asked = asked.lock().expect("log").clone();
        (end, asked, check_is_owed(&context.tmpdir, &repo))
    }

    #[test]
    fn a_quick_fault_beside_ci_waits_for_no_ci() {
        let (end, asked, is_owed) = beside_ci("merge", 1, false);
        assert_eq!(end.needs_user_reason, CHECK_REASON);
        assert_eq!(asked, "run-relevant ");
        assert!(is_owed);
    }

    #[test]
    fn nothing_merges_or_ends_before_the_check_beside_ci_has_passed() {
        // A repository without CI ends with `bail`.
        for action in ["merge", "bail"] {
            let (end, asked, is_owed) = beside_ci(action, 1, true);
            assert_eq!(end.needs_user_reason, CHECK_REASON);
            assert_eq!(asked, "run-relevant wait ");
            assert!(is_owed);
        }
        let (end, asked, is_owed) = beside_ci("merge", 0, false);
        assert_eq!(end.needs_user_reason, "");
        assert_eq!(asked, "run-relevant wait main-health ");
        assert!(!is_owed);
    }

    #[test]
    fn what_is_due_before_the_merge_runs_with_ci_and_without() {
        for action in ["merge", "bail"] {
            let list = r#"{"read": ["AGENTS.md"], "checks": [{"rule": "AGENTS.md:1", "words": ["make", "test"]}]}"#;
            let (end, asked, _) = run_beside_ci(action, 0, false, list);
            assert_eq!(end.needs_user_reason, DEMANDED_FAILED_REASON);
            assert_eq!(asked, "run-relevant wait run ");
        }
    }

    #[test]
    fn a_red_ci_run_takes_the_fault_of_the_check_beside_it_along() {
        let (_root, context) = fixture();
        install_larch(|_, _| Ok(output(1, "")));
        let fields = BTreeMap::from([("FAILED_RUN_IDS".to_owned(), "7".to_owned())]);
        let end = ci_failure(
            &context,
            12,
            "url".to_owned(),
            &fields,
            Some("code.py:1: bad\n"),
        )
        .expect("handoff");
        let evidence = fs::read_to_string(end.ci_errors_file).expect("evidence");
        assert!(
            evidence.ends_with("no fault of the change.\ncode.py:1: bad\n"),
            "{evidence}"
        );
        clear_hooks();
    }

    #[test]
    fn a_failed_demanded_check_keeps_the_branch_at_home() {
        let (root, context) = fixture();
        let repo = made_up(root.path(), Some("Before each push run `make test`.\n"));
        let on_origin = || {
            let runtime = GitCommandRuntime::for_repository(&repo).expect("runtime");
            remote_head(&context, &runtime).expect("remote")
        };
        let push = |code: i32| {
            install_larch(move |arguments, _| {
                assert_eq!(arguments[..2], ["checks", "run"]);
                ran(&value(arguments, "--tmpdir"), code);
                Ok(output(code, "1 failed\n"))
            });
            let end = push_branch(&context, &repo);
            clear_hooks();
            end
        };
        let unread = result(push(0).expect_err("no list"));
        assert_eq!(unread.needs_user_reason, DEMANDED_LIST_REASON);
        fs::write(
            context.tmpdir.join("demanded.json"),
            r#"{"read": ["AGENTS.md"], "checks": [{"rule": "AGENTS.md:1", "words": ["make", "test"]}]}"#,
        )
        .expect("list");
        let failed = result(push(2).expect_err("the check failed"));
        assert_eq!(failed.needs_user_reason, DEMANDED_FAILED_REASON);
        assert_eq!(
            fs::read_to_string(failed.ci_errors_file).expect("evidence"),
            "1 failed\n"
        );
        assert_eq!(on_origin(), None);
        push(0).expect("pushed");
        let first = on_origin().expect("the branch");

        // A repair that breaks it stays at home too. One that passes goes on top.
        commit(&repo, "broken\n");
        install_larch(|arguments, _| {
            assert_eq!(arguments[0], "checks");
            ran(&value(arguments, "--tmpdir"), 2);
            Ok(output(2, "1 failed\n"))
        });
        let broken = result(push_repairs(&context, &repo).expect_err("the check failed"));
        assert_eq!(broken.needs_user_reason, DEMANDED_FAILED_REASON);
        assert_eq!(on_origin().as_ref(), Some(&first));
        git(&repo, &["reset", "--quiet", "--hard", &first]);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&asked);
        install_larch(move |arguments, _| {
            log.lock().expect("log").push(arguments[0].clone());
            if arguments[0] == "checks" {
                ran(&value(arguments, "--tmpdir"), 0);
            }
            Ok(output(0, ""))
        });
        push_repairs(&context, &repo).expect("nothing to push");
        assert!(asked.lock().expect("log").is_empty());
        commit(&repo, "three\n");
        push_repairs(&context, &repo).expect("pushed");
        assert_eq!(*asked.lock().expect("log"), ["checks", "push"]);
        // Another's commit on the branch stays as it is.
        git(&repo, &["push", "--quiet", "origin", "HEAD:feature/ship"]);
        git(&repo, &["reset", "--quiet", "--hard", &first]);
        push_repairs(&context, &repo).expect("nothing of ours");
        assert_eq!(asked.lock().expect("log").len(), 2);
        // A rebased branch whose check fails stays at home, and the next run starts there.
        let there = on_origin();
        commit(&repo, "rebased\n");
        install_larch(|arguments, _| {
            if arguments[0] == "checks" {
                ran(&value(arguments, "--tmpdir"), 2);
            }
            Ok(output(2, "1 failed\n"))
        });
        let held = rebase_for_merge(&context, &repo, 12, 0).expect_err("the check failed");
        assert_eq!(result(held).needs_user_reason, DEMANDED_FAILED_REASON);
        assert_eq!(on_origin(), there);
        assert!(safe_regular(&context.tmpdir.join(PHASE14_FLAG)));
        // A lost list demands no less.
        fs::remove_file(context.tmpdir.join("demanded.json")).expect("no list");
        patch_state(&context, &[("PR_NUMBER", "12".to_owned())]).expect("state");
        let lost = demanded_before_push(&context, &repo).expect_err("no list");
        assert_eq!(result(lost).needs_user_reason, DEMANDED_LIST_REASON);
        clear_hooks();
    }

    #[test]
    fn a_push_replaces_nothing_that_others_pushed() {
        let (root, context) = fixture();
        let repo = made_up(root.path(), None);
        let on_origin = || {
            let runtime = GitCommandRuntime::for_repository(&repo).expect("runtime");
            remote_head(&context, &runtime).expect("remote")
        };
        let head = || Some(git(&repo, &["rev-parse", "HEAD"]));
        let rebased = |code: &str| {
            git(&repo, &["reset", "--quiet", "--hard", "main"]);
            commit(&repo, code);
        };
        install_larch(|arguments, _| panic!("nothing is demanded: {arguments:?}"));
        push_branch(&context, &repo).expect("the first push");
        // A run that ended between its rebase and its push.
        rebased("rebased\n");
        push_repairs(&context, &repo).expect("its own commits");
        assert_eq!(on_origin(), head());

        git(&repo, &["checkout", "--quiet", "-b", "others"]);
        commit(&repo, "theirs\n");
        git(&repo, &["push", "--quiet", "origin", "others:feature/ship"]);
        let theirs = head();
        git(&repo, &["checkout", "--quiet", "feature/ship"]);
        push_repairs(&context, &repo).expect("nothing to push");
        commit(&repo, "a repair\n");
        for push in [push_repairs, push_branch] {
            // The second time is that of a resumed run.
            for _ in 0..2 {
                let end = result(push(&context, &repo).expect_err("others' commit"));
                assert_eq!(end.needs_user_reason, REMOTE_MOVED_REASON);
                let named = &theirs.as_deref().expect("a commit")[..12];
                assert!(end.detail.contains(named), "{}", end.detail);
                assert_eq!(on_origin(), theirs);
            }
            rebased("rebased again\n");
        }
        // Once taken in, it may be rebased with the rest.
        git(&repo, &["reset", "--quiet", "--hard", "others"]);
        rebased("theirs too\n");
        push_branch(&context, &repo).expect("pushed");
        assert_eq!(on_origin(), head());
        clear_hooks();
    }

    #[test]
    fn nothing_is_pushed_once_the_pull_request_is_merged_or_closed() {
        for merged in [true, false] {
            let (root, context) = fixture();
            let repo = made_up(root.path(), None);
            install_larch(|arguments, _| panic!("{arguments:?}"));
            push_branch(&context, &repo).expect("the first push");
            let there = git(&repo, &["rev-parse", "HEAD"]);
            patch_state(&context, &[("PR_NUMBER", "12".to_owned())]).expect("state");
            let pushes = [push_repairs, push_branch];
            let ends = pushes.map(|_| (200, pull_request(12, "closed", merged, "")));
            let (factory, server) = service(ends);
            commit(&repo, "a repair\n");
            with_test_github_service(factory, || {
                for push in pushes {
                    let end = result(push(&context, &repo).expect_err("too late"));
                    let expected = if merged {
                        ShipOutcome::Transient
                    } else {
                        ShipOutcome::Stalled
                    };
                    assert_eq!(end.outcome, expected);
                }
            });
            // The rebase before a relaunch stays away from a merged one.
            assert_eq!(state_value(&context, "PR_CLOSED"), merged.to_string());
            let runtime = GitCommandRuntime::for_repository(&repo).expect("runtime");
            assert_eq!(
                remote_head(&context, &runtime).expect("remote"),
                Some(there)
            );
            server.join().expect("stub completed");
            clear_hooks();
        }
    }

    #[test]
    fn a_run_that_merges_nothing_runs_what_is_due_before_the_merge() {
        let (root, context) = fixture();
        let repo = made_up(root.path(), None);
        end_unmerged(&context, &repo).expect("nothing is due");
        let by_hand = context.tmpdir.join("demanded-merge-by-hand.txt");
        fs::write(&by_hand, "cd api && make test\n").expect("list");
        let end = result(end_unmerged(&context, &repo).expect_err("by hand"));
        assert_eq!(end.needs_user_reason, DEMANDED_LIST_REASON);
        assert!(end.detail.contains("cd api && make test"), "{}", end.detail);
        fs::remove_file(by_hand).expect("list");
        fs::write(
            context.tmpdir.join("demanded-merge.json"),
            r#"{"read": ["AGENTS.md"], "checks": [{"rule": "AGENTS.md:1", "words": ["make", "test"]}]}"#,
        )
        .expect("list");
        install_larch(|arguments, _| {
            ran(&value(arguments, "--tmpdir"), 2);
            Ok(output(2, "1 failed\n"))
        });
        let end = result(end_unmerged(&context, &repo).expect_err("it failed"));
        assert_eq!(end.needs_user_reason, DEMANDED_FAILED_REASON);
        clear_hooks();
    }

    #[test]
    fn another_commit_before_the_merge_starts_the_check_beside_ci_anew() {
        // It may come during the very wait that ends with the merge, or after that.
        for (during, answers) in [
            ("wait", vec!["merge", "wait"]),
            ("wait", vec!["merge"]),
            ("main-health", vec!["merge", "merge"]),
        ] {
            let (root, context) = fixture();
            let repo = made_up(root.path(), None);
            owe_check(&context.tmpdir).expect("owed");
            let checked = Arc::new(Mutex::new(Vec::new()));
            let log = Arc::clone(&checked);
            install_main_heads("a");
            let (at, waits) = (repo.clone(), Mutex::new(answers));
            let is_moved = AtomicBool::new(false);
            install_larch(move |arguments, _| {
                let verb = arguments[1].to_string_lossy().into_owned();
                if verb == during && !is_moved.swap(true, Ordering::Relaxed) {
                    commit(&at, "rebased\n");
                }
                Ok(match verb.as_str() {
                    "run-relevant" => {
                        let code = value(arguments, "--repo-root").join("code.py");
                        let code = fs::read_to_string(code).expect("code");
                        let fails = code == "rebased\n";
                        log.lock().expect("log").push(code);
                        output(i32::from(fails), "STATUS=fail a fault\n")
                    }
                    "wait" => {
                        let action = waits.lock().expect("waits").pop().expect("an action");
                        output(0, &format!("ACTION={action}\n{CI_FIELDS}"))
                    }
                    "main-health" => output(0, "MAIN_CI_STATUS=pass\n"),
                    _ => panic!("{arguments:?}"),
                })
            });
            let end = run_merge_loop(&context, &repo, 12, "url".to_owned());
            let end = result(end.expect_err("the check holds the merge"));
            assert_eq!(end.needs_user_reason, CHECK_REASON);
            assert_eq!(*checked.lock().expect("log"), ["two\n", "rebased\n"]);
            assert!(check_is_owed(&context.tmpdir, &repo));
            clear_hooks();
        }
    }

    #[test]
    fn only_the_commit_that_was_checked_is_pushed() {
        let (root, context) = fixture();
        let repo = made_up(root.path(), None);
        install_larch(|arguments, _| panic!("{arguments:?}"));
        push_branch(&context, &repo).expect("the first push");
        let there = git(&repo, &["rev-parse", "HEAD"]);
        patch_state(&context, &[("PR_NUMBER", "12".to_owned())]).expect("state");
        let pushes = [push_repairs, push_branch];
        let (factory, server) = service(pushes.map(|_| (200, pull_request(12, "open", false, ""))));
        // Somebody commits while the driver asks for the pull request.
        let at = repo.clone();
        let factory = Arc::new(move || {
            commit(&at, &format!("{} more\n", git(&at, &["rev-parse", "HEAD"])));
            factory()
        });
        commit(&repo, "a repair\n");
        with_test_github_service(factory, || {
            for push in pushes {
                let end = result(push(&context, &repo).expect_err("another commit"));
                assert_eq!(end.outcome, ShipOutcome::Transient, "{}", end.detail);
            }
        });
        server.join().expect("stub completed");
        // A state that can't be read tells of no pull request, and not that there is none.
        fs::write(&context.state_file, [0xff]).expect("broken");
        let end = result(push_repairs(&context, &repo).expect_err("unread"));
        assert_eq!(end.outcome, ShipOutcome::Stalled);
        let runtime = GitCommandRuntime::for_repository(&repo).expect("runtime");
        let on_origin = remote_head(&context, &runtime).expect("remote");
        assert_eq!(on_origin, Some(there));
        clear_hooks();
    }

    std::thread_local! {
        static MAIN_HEADS: std::cell::RefCell<Vec<char>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// Let main be at the commit of each letter in turn, and stay at the last.
    fn install_main_heads(letters: &str) {
        MAIN_HEADS.with_borrow_mut(|heads| *heads = letters.chars().rev().collect());
    }

    pub(super) fn next_main_head() -> Option<String> {
        MAIN_HEADS.with_borrow_mut(|heads| {
            let letter = if heads.len() > 1 {
                heads.pop()
            } else {
                heads.first().copied()
            };
            letter.map(|letter| letter.to_string().repeat(40))
        })
    }

    #[test]
    fn the_newest_commit_of_main_decides_even_if_it_moves() {
        let asked = Arc::new(Mutex::new(String::new()));
        for (heads, red, expected, looks) in [
            ("a", 'z', "", "a"),
            // It moved while its run was waited for, to a red commit.
            ("ab", 'b', "main-ci-fail", "ab"),
            ("abcdefg", 'z', "stalled", "abcde"),
        ] {
            let (_root, context) = fixture();
            install_main_heads(heads);
            asked.lock().expect("asked").clear();
            let log = Arc::clone(&asked);
            install_larch(move |arguments, _environment| {
                let at = arguments.iter().position(|value| value == "--commit");
                let commit = arguments[at.expect("commit") + 1].to_string_lossy();
                let letter = commit.chars().next().expect("commit");
                log.lock().expect("asked").push(letter);
                let status = if letter == red { "fail" } else { "pass" };
                Ok(output(0, &format!("MAIN_CI_STATUS={status}\n")))
            });
            let reason = main_health_gate(&context, None, false).map_or_else(
                |_| "stalled".to_owned(),
                |red| red.map_or_else(String::new, |red| red.needs_user_reason),
            );
            assert_eq!(reason, expected, "{heads}");
            assert_eq!(*asked.lock().expect("asked"), looks, "{heads}");
            clear_hooks();
        }
    }

    #[test]
    fn a_run_whose_merge_was_red_ends_once_main_is_green() {
        for (status, phase) in [("fail", "emergency-repair"), ("pass", "done")] {
            let (_root, mut context) = fixture();
            context.resume.phase = "emergency-repair".to_owned();
            // An older larch wrote the branch of its own repair.
            #[rustfmt::skip]
            let state = [
                ("DRAFT", "true".to_owned()), ("PHASE", "emergency-repair".to_owned()),
                ("EMERGENCY_REPAIR_BRANCH", "fix".to_owned()),
            ];
            patch_state(&context, &state).expect("state");
            install_main_heads("a");
            install_larch(move |arguments, _environment| {
                let is_health = arguments[1] == "main-health";
                // The merge commit stays red, main's newest one decides.
                let is_newest = arguments.contains(&"a".repeat(40).into());
                let status = if is_newest { status } else { "fail" };
                let answer = format!("MAIN_CI_STATUS={status}\n");
                Ok(output(0, if is_health { &answer } else { "" }))
            });
            let (factory, server) = service([(200, pull_request(12, "closed", true, ""))]);
            let resumed =
                with_test_github_service(factory, || run_resume(&context, &context.tmpdir, 12));
            assert_eq!(resumed.is_ok(), status == "pass");
            assert_eq!(state_value(&context, "PHASE"), phase);
            server.join().expect("stub completed");
            clear_hooks();
        }
    }

    #[test]
    fn merge_loop_completes_direct_and_queued_merges() {
        for disposition in ["merged", "queued"] {
            let (_root, context) = fixture();
            // This unit owns merge classification, not local checkout and branch deletion.
            // Exercise the in-process finalizer through its side-effect-free draft path.
            patch_state(&context, &[("DRAFT", "true".to_owned())]).expect("draft state");
            let selected = disposition.to_owned();
            install_main_heads("a");
            install_larch(move |arguments, _environment| {
                let command = arguments
                    .iter()
                    .map(|value| value.to_string_lossy())
                    .collect::<Vec<_>>();
                match command
                    .iter()
                    .map(AsRef::as_ref)
                    .take(2)
                    .collect::<Vec<_>>()
                    .as_slice()
                {
                    ["ci", "wait"] => Ok(output(
                        0,
                        concat!(
                            "ACTION=merge\nCI_STATUS=pass\nBEHIND_COUNT=0\nCONFLICTED=false\n",
                            "FAILED_RUN_ID=\nBAIL_REASON=\nITERATION=0\nELAPSED=1\n",
                        ),
                    )),
                    ["ci", "main-health"] => Ok(output(0, "MAIN_CI_STATUS=pass\n")),
                    ["merge", "pr"] => Ok(output(0, &format!("MERGE_RESULT={selected}\n"))),
                    ["merge", "wait"] => Ok(output(0, "MERGE_RESULT=merged\n")),
                    ["run-log", "refresh"] => Ok(output(0, "")),
                    other => panic!("unexpected larch child: {other:?}"),
                }
            });
            let (factory, server) = service([(200, pull_request(12, "closed", true, ""))]);
            let completed = with_test_github_service(factory, || {
                run_merge_loop(
                    &context,
                    &context.tmpdir,
                    12,
                    "https://github.com/owner/repo/pull/12".to_owned(),
                )
            })
            .expect("merge completion");
            assert_eq!(completed.pr_number, Some(12));
            assert_eq!(completed.merge_result, "merged");
            assert_eq!(state_value(&context, "PHASE"), "done");
            server.join().expect("stub completed");
            clear_hooks();
        }
    }

    #[test]
    fn merge_loop_classifies_bails_retries_and_unknown_actions() {
        for (action, bail_reason, merge_result, expected) in [
            ("evaluate_failure", "", "", ShipOutcome::NeedsUserInput),
            (
                "bail",
                "fix-attempts-exhausted",
                "",
                ShipOutcome::NeedsUserInput,
            ),
            ("unknown", "", "", ShipOutcome::InternalError),
            ("merge", "", "review_required", ShipOutcome::NeedsUserInput),
            ("merge", "", "other", ShipOutcome::Stalled),
            ("merge", "", "ci_not_ready", ShipOutcome::Stalled),
        ] {
            let (_root, context) = fixture();
            let selected_action = action.to_owned();
            let selected_bail = bail_reason.to_owned();
            let selected_merge = merge_result.to_owned();
            install_main_heads("a");
            install_larch(move |arguments, _environment| {
                match arguments
                    .iter()
                    .filter_map(|value| value.to_str())
                    .take(2)
                    .collect::<Vec<_>>()
                    .as_slice()
                {
                    ["ci", "wait"] => Ok(output(
                        0,
                        &format!(
                            "ACTION={selected_action}\nCI_STATUS=fail\nBEHIND_COUNT=0\nCONFLICTED=false\nFAILED_RUN_ID=not-numeric\nBAIL_REASON={selected_bail}\nITERATION=0\nELAPSED=1\n"
                        ),
                    )),
                    ["ci", "main-health"] => Ok(output(0, "MAIN_CI_STATUS=pass\n")),
                    ["merge", "pr"] => Ok(output(0, &format!("MERGE_RESULT={selected_merge}\n"))),
                    other => panic!("unexpected larch child: {other:?}"),
                }
            });
            let classified = run_merge_loop(
                &context,
                &context.tmpdir,
                12,
                "https://github.com/owner/repo/pull/12".to_owned(),
            );
            let outcome = match classified {
                Ok(result) => result.outcome,
                Err(error) => result(error).outcome,
            };
            assert_eq!(outcome, expected, "{action}/{merge_result}");
            if merge_result == "other" {
                assert_eq!(state_value(&context, "MERGE_RESULT"), "error");
            }
            clear_hooks();
        }

        let (_root, context) = fixture();
        patch_state(&context, &[("ITERATION", "51".to_owned())]).expect("iteration");
        let capped = run_merge_loop(
            &context,
            &context.tmpdir,
            12,
            "https://github.com/owner/repo/pull/12".to_owned(),
        )
        .expect_err("iteration cap");
        assert_eq!(result(capped).outcome, ShipOutcome::Stalled);
    }

    #[test]
    fn governance_gate_names_its_reasons_and_routes_a_sole_stale_scope_to_refresh() {
        let (_root, context) = fixture();
        let receipt = "a".repeat(40);
        let target = "b".repeat(40);
        let stale = GovernanceGateOutcome::Blocked(vec!["stale-plan-base-scope".to_owned()]);
        let routed = result(
            route_governance_outcome(&context, &stale, &receipt, &target).expect_err("refresh"),
        );
        assert_eq!(routed.outcome, ShipOutcome::NeedsUserInput);
        assert_eq!(routed.needs_user_reason, GOVERNANCE_STALE_SCOPE_REASON);
        assert_eq!(
            routed.detail,
            "migration governance blocked: stale-plan-base-scope"
        );
        assert_eq!(
            state_value(&context, GOVERNANCE_REASONS_KEY),
            "stale-plan-base-scope"
        );
        assert_eq!(state_value(&context, GOVERNANCE_RECEIPT_BASE_KEY), receipt);
        assert_eq!(state_value(&context, GOVERNANCE_TARGET_BASE_KEY), target);

        // Without a parseable receipt there is nothing to refresh: hard stop.
        let stalled_scope =
            result(route_governance_outcome(&context, &stale, "", &target).expect_err("stall"));
        assert_eq!(stalled_scope.outcome, ShipOutcome::Stalled);
        assert_eq!(
            slug(&stalled_scope.detail),
            "migration-governance-blocked-stale-plan-base-scope"
        );

        let mixed = GovernanceGateOutcome::Blocked(vec![
            "stale-plan-base-scope".to_owned(),
            "stale-blocker-snapshot".to_owned(),
        ]);
        let stalled = result(
            route_governance_outcome(&context, &mixed, &receipt, &target).expect_err("stall"),
        );
        assert_eq!(stalled.outcome, ShipOutcome::Stalled);
        assert_eq!(
            stalled.detail,
            "migration governance blocked: stale-plan-base-scope,stale-blocker-snapshot"
        );
        assert_eq!(
            state_value(&context, GOVERNANCE_REASONS_KEY),
            "stale-plan-base-scope,stale-blocker-snapshot"
        );

        let unread = result(
            route_governance_outcome(&context, &GovernanceGateOutcome::NoVerdict, "", "")
                .expect_err("stall"),
        );
        assert_eq!(unread.outcome, ShipOutcome::Stalled);
        assert_eq!(
            unread.detail,
            "migration governance could not be evaluated: no verdict envelope"
        );
        assert_eq!(state_value(&context, GOVERNANCE_REASONS_KEY), "no-verdict");
        assert_eq!(state_value(&context, GOVERNANCE_RECEIPT_BASE_KEY), "");

        route_governance_outcome(&context, &GovernanceGateOutcome::Passed, &receipt, &target)
            .expect("passed");
        assert_eq!(state_value(&context, GOVERNANCE_REASONS_KEY), "");
        assert_eq!(state_value(&context, GOVERNANCE_TARGET_BASE_KEY), "");
    }
}
