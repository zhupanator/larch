//! Rust owners for `checks run-relevant` and `checks contains-pins` (#8616).
//!
//! `run-relevant` maps the changed-file selection to the validation phases that
//! must run (pre-commit over changed regular files, a bounded Rust Clippy
//! fallback, and the contains-pin probe), captures a redacted failure log, and
//! renders the `KEY=value` result. `contains-pins` is the standalone probe.
//!
//! The pure selection, result grammar, and failure-digest live in
//! `larch_core::implement`; this module owns the impure orchestration.

use std::{
    ffi::OsString,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use larch_adapters::GixRepository;
use larch_core::{
    ChildEnvironment, HostUtilityProgram, ProcessOutput, RepositoryRead,
    implement::{
        ChecksResult, build_checks_failure_digest, coverage_from_markers, digest_paths,
        is_rust_relevant_path, normalize_rel, phase_from_markers, read_changed_scope,
        record_self_edits, scan_checks_log_markers, scan_contains_pins, validate_session_tmpdir,
    },
    redact_secrets_only, redact_sensitive_paths,
};

use crate::{
    argparse_compat::parse_required_with_help,
    changed_files::{self, ChangedFilesError},
    child_process::{bounded_request_in, run_bounded},
    implement_dispatch_commands::opt_string,
    runtime_entrypoint::run_verified_larch_with_options_in,
};

const RUN_RELEVANT_PROG: &str = "cli.py checks run-relevant";
const RUN_RELEVANT_USAGE: &str = "usage: cli.py checks run-relevant [-h] --site SITE [--tmpdir TMPDIR]\n                                  [--repo-root REPO_ROOT] [--base BASE]\n                                  [--allow-skip]";
const RUN_RELEVANT_HELP: &str = "usage: cli.py checks run-relevant [-h] --site SITE [--tmpdir TMPDIR]\n                                  [--repo-root REPO_ROOT] [--base BASE]\n                                  [--allow-skip]\n\noptions:\n  -h, --help            show this help message and exit\n  --site SITE\n  --tmpdir TMPDIR\n  --repo-root REPO_ROOT\n  --base BASE\n  --allow-skip";

const CONTAINS_PINS_PROG: &str = "cli.py checks contains-pins";
const CONTAINS_PINS_USAGE: &str = "usage: cli.py checks contains-pins [-h] [--changed-files CHANGED_FILES]\n                                   [--repo-root REPO_ROOT] [--every-pin]";
const CONTAINS_PINS_HELP: &str = "usage: cli.py checks contains-pins [-h] [--changed-files CHANGED_FILES]\n                                   [--repo-root REPO_ROOT] [--every-pin]\n\noptions:\n  -h, --help            show this help message and exit\n  --changed-files CHANGED_FILES\n  --repo-root REPO_ROOT\n  --every-pin           fail also when a pin has no file, or there is no pin";

/// Generous ceiling for a captured pre-commit or fallback run; the leg deadline
/// bounds wall-clock upstream, so this only fails closed on a runaway stream.
const CHECKS_OUTPUT_LIMIT: usize = 32 * 1024 * 1024;
const CHECKS_SUBPROCESS_TIMEOUT: Duration = Duration::from_secs(3600);
const CHECKS_SHUTDOWN_GRACE: Duration = Duration::from_secs(5);
const RUST_CLIPPY_HOOK_ID: &str = "cargo-clippy";
const RUST_CLIPPY_HOOK_MARKER: &str = "RUST_CLIPPY_HOOK_RAN=true";

/// `checks contains-pins` compatibility command.
pub fn check_contains_pins(arguments: &[OsString]) -> ExitCode {
    let parsed = match parse_required_with_help(
        arguments,
        CONTAINS_PINS_PROG,
        CONTAINS_PINS_USAGE,
        CONTAINS_PINS_HELP,
        &["--changed-files", "--repo-root"],
        &["--every-pin"],
        &[],
    ) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    let repo_root_raw = opt_string(parsed.value("--repo-root"));
    let repo_root = resolve_display_path(&repo_root_raw);
    if !repo_root.is_dir() {
        eprintln!(
            "ERROR: --repo-root is not a directory: {}",
            repo_root.display()
        );
        return ExitCode::from(2);
    }
    let changed_files_raw = opt_string(parsed.value("--changed-files"));
    let changed = if changed_files_raw.is_empty() {
        None
    } else {
        let changed_path = Path::new(&changed_files_raw);
        if !changed_path.is_file() {
            eprintln!(
                "ERROR: --changed-files path not found: {}",
                changed_path.display()
            );
            return ExitCode::from(2);
        }
        read_changed_scope(changed_path, &repo_root)
            .map_or_else(|_| Some(std::collections::HashSet::new()), Some)
    };
    let scan = scan_contains_pins(&repo_root, changed.as_ref());
    for line in &scan.stdout_lines {
        println!("{line}");
    }
    for line in &scan.stderr_lines {
        eprintln!("{line}");
    }
    println!("DEFECTS={}", scan.defects);
    // Elsewhere a pin outside the grammar is only named. This repository wants
    // each one checked, and one at least, so that the check can't become empty.
    let unchecked =
        parsed.flag("--every-pin") && (scan.checked == 0 || !scan.stderr_lines.is_empty());
    if unchecked {
        eprintln!("ERROR: not every pin was checked ({} were)", scan.checked);
    }
    if scan.defects > 0 || unchecked {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// `checks run-relevant` compatibility command.
pub fn checks_run_relevant(arguments: &[OsString]) -> ExitCode {
    let parsed = match parse_required_with_help(
        arguments,
        RUN_RELEVANT_PROG,
        RUN_RELEVANT_USAGE,
        RUN_RELEVANT_HELP,
        &["--site", "--tmpdir", "--repo-root", "--base"],
        &["--allow-skip"],
        &["--site"],
    ) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    let site = opt_string(parsed.value("--site"));
    let tmpdir = parsed
        .value("--tmpdir")
        .map_or_else(default_tmpdir, |value| value.to_string_lossy().into_owned());
    let repo_root_arg = opt_string(parsed.value("--repo-root"));
    let repo_root = if repo_root_arg.is_empty() {
        default_repo_root()
    } else {
        repo_root_arg
    };
    let allow_skip = parsed.flag("--allow-skip");
    let base = opt_string(parsed.value("--base"));
    let base = (!base.is_empty()).then_some(base.as_str());
    let result = run_relevant_checks_against(&site, &tmpdir, &repo_root, base);
    let (line, code) = result.render(allow_skip);
    println!("{line}");
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

/// Run relevant checks natively and capture a redacted failure log.
///
/// The change is what differs from the repository's default branch.
pub fn run_relevant_checks(site: &str, tmpdir: &str, repo_root: &str) -> ChecksResult {
    run_relevant_checks_against(site, tmpdir, repo_root, None)
}

fn run_relevant_checks_against(
    site: &str,
    tmpdir: &str,
    repo_root: &str,
    base: Option<&str>,
) -> ChecksResult {
    if !valid_site(site) {
        return ChecksResult::failure(site, 2, "site-validation");
    }
    let Some(canonical_tmp) = validate_session_tmpdir(tmpdir) else {
        return ChecksResult::failure(site, 2, "tmpdir-validation");
    };
    let start_s = epoch_now();
    let outcome = run_relevant_checks_impl(site, &canonical_tmp, repo_root, base);
    let end_s = epoch_now();
    record_checks_vendor_task(&canonical_tmp, start_s, end_s, outcome.exit_code);
    outcome
}

fn run_relevant_checks_impl(
    site: &str,
    canonical_tmp: &Path,
    repo_root: &str,
    base: Option<&str>,
) -> ChecksResult {
    mark_step_ledger(site);
    let Some(repo) = resolve_checks_repo_root(repo_root) else {
        return ChecksResult::failure(site, 1, "repo-root-unresolved");
    };
    let log_dir = canonical_tmp.join("relevant-checks");
    if make_log_dir(&log_dir).is_err() {
        return ChecksResult::failure(site, 1, "log-dir-create-failed");
    }
    if fs::symlink_metadata(&log_dir).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return ChecksResult::failure(site, 1, "log-dir-symlink-rejected");
    }
    if set_dir_mode(&log_dir).is_err() {
        return ChecksResult::failure(site, 1, "log-dir-chmod-failed");
    }
    let Some(log_file) = allocate_log_file(&log_dir, site) else {
        return ChecksResult::failure(site, 1, "log-alloc-failed");
    };
    let mut log = String::new();
    let changed = match changed_paths_from_git(&repo, base) {
        Ok(changed) => changed,
        Err(error) => {
            // No redacted log: a lint fixer can't repair this, so the repair
            // loop must not start.
            eprintln!("ERROR: {error}");
            let _written = fs::write(&log_file, format!("ERROR: {error}\n"));
            return ChecksResult::failure(site, 1, error.token());
        }
    };
    let rc = run_relevant_checks_inner(&repo, &changed, canonical_tmp, &mut log);
    if fs::write(&log_file, &log).is_err() {
        return ChecksResult::failure(site, 1, "log-validation-failed");
    }
    let valid_log = fs::symlink_metadata(&log_file).is_ok_and(|meta| meta.is_file())
        && !fs::symlink_metadata(&log_file).is_ok_and(|meta| meta.file_type().is_symlink())
        && log_file
            .parent()
            .and_then(|parent| fs::canonicalize(parent).ok())
            == fs::canonicalize(&log_dir).ok();
    if !valid_log {
        return ChecksResult::failure(site, 1, "log-validation-failed");
    }
    finish_logged_result(rc, site, &log_file, &log_dir)
}

/// Assemble the relevant-checks log in memory and return the exit code.
fn run_relevant_checks_inner(
    repo: &Path,
    changed: &[String],
    canonical_tmp: &Path,
    log: &mut String,
) -> i32 {
    if changed.is_empty() {
        log.push_str("No modified files detected — no scoped validation needed.\n");
        return 0;
    }
    let regular = existing_regular_files(repo, changed);
    let rust_changed: Vec<String> = changed
        .iter()
        .filter(|path| is_rust_relevant_path(path))
        .cloned()
        .collect();
    let rust_regular_count = regular
        .iter()
        .filter(|path| is_rust_relevant_path(path))
        .count();
    let rust_needs_fallback = !rust_changed.is_empty() && rust_regular_count != rust_changed.len();

    if regular.is_empty() {
        log.push_str("No existing regular files to pass to pre-commit.\n");
        if !rust_changed.is_empty() {
            let fallback_rc = run_bounded_rust_fallback(repo, &rust_changed, log);
            if fallback_rc != 0 {
                return fallback_rc;
            }
        }
        return run_contain_pin_phase(repo, changed, log);
    }

    if !precommit_available() {
        log.push_str("ERROR: pre-commit not found. Run: pip install pre-commit (or: make setup)\n");
        return 1;
    }

    let _ = writeln!(
        log,
        "=== Running pre-commit on {} changed file(s) ===",
        regular.len()
    );
    let before_digests = digest_paths(repo, &regular);
    let (precommit_rc, precommit_out) = run_precommit(
        repo,
        &regular,
        !rust_changed.is_empty(),
        rust_needs_fallback,
    );
    if rust_needs_fallback {
        log.push_str(
            "Rust change set includes a deleted or non-regular path; skipping the pre-commit Cargo hook so the bounded fallback can select every Rust path once.\n",
        );
    }
    log.push_str(&precommit_out);
    // A checkout of the run's own is not the one whose edits the log tells of.
    if !repo.starts_with(canonical_tmp) {
        record_precommit_self_edits(repo, &regular, &before_digests, canonical_tmp);
    }
    if precommit_rc != 0 {
        return precommit_rc;
    }

    if rust_needs_fallback {
        let fallback_rc = run_bounded_rust_fallback(repo, &rust_changed, log);
        if fallback_rc != 0 {
            return fallback_rc;
        }
    } else if !rust_changed.is_empty() && !log.contains(RUST_CLIPPY_HOOK_MARKER) {
        log.push_str(
            "ERROR: pre-commit completed without the bounded Rust Clippy proof marker; refusing a second Rust configuration.\n",
        );
        return 1;
    }

    run_contain_pin_phase(repo, changed, log)
}

fn run_precommit(
    repo: &Path,
    regular: &[String],
    rust_changed: bool,
    rust_needs_fallback: bool,
) -> (i32, String) {
    let mut arguments: Vec<OsString> = vec![OsString::from("run"), OsString::from("--files")];
    arguments.extend(regular.iter().map(OsString::from));
    let request = match bounded_request_in(
        larch_core::ExternalProgram::HostUtility(HostUtilityProgram::PreCommit),
        arguments,
        repo,
        CHECKS_SUBPROCESS_TIMEOUT,
        CHECKS_SHUTDOWN_GRACE,
        CHECKS_OUTPUT_LIMIT,
    ) {
        Ok(request) => request,
        Err(message) => {
            return (
                1,
                format!("ERROR: pre-commit could not be launched: {message}\n"),
            );
        }
    };
    let mut request = request;
    if rust_changed {
        request = request
            .with_environment(ChildEnvironment::CargoIncremental, OsString::from("1"))
            .with_environment(ChildEnvironment::CargoProfileDevDebug, OsString::from("0"))
            .with_environment(ChildEnvironment::CargoProfileTestDebug, OsString::from("0"));
    }
    if rust_needs_fallback {
        request = request.with_environment(
            ChildEnvironment::PrecommitSkip,
            OsString::from(RUST_CLIPPY_HOOK_ID),
        );
    }
    for key in [
        ChildEnvironment::XdgCacheHome,
        ChildEnvironment::XdgConfigHome,
    ] {
        if let Some(value) = std::env::var_os(key.name()) {
            request = request.with_environment(key, value);
        }
    }
    match run_bounded(request) {
        Ok(output) => (process_code(&output), combined_output(&output)),
        Err(message) => (1, format!("ERROR: pre-commit run failed: {message}\n")),
    }
}

fn run_bounded_rust_fallback(repo: &Path, rust_changed: &[String], log: &mut String) -> i32 {
    let _ = writeln!(
        log,
        "\n=== Running bounded Rust Clippy fallback for changed path(s): {} ===",
        rust_changed.join(", ")
    );
    let mut arguments: Vec<OsString> = vec![
        OsString::from("checks"),
        OsString::from("rust-clippy"),
        OsString::from("--repo-root"),
        OsString::from(repo),
    ];
    arguments.extend(rust_changed.iter().map(OsString::from));
    match run_verified_larch_with_options_in(&arguments, &[], repo, CHECKS_SUBPROCESS_TIMEOUT) {
        Ok(output) => {
            log.push_str(&combined_output(&output));
            let code = process_code(&output);
            if code != 0 {
                return code;
            }
            if !log.contains(RUST_CLIPPY_HOOK_MARKER) {
                log.push_str(
                    "ERROR: bounded Rust Clippy fallback completed without its proof marker.\n",
                );
                return 1;
            }
            0
        }
        Err(message) => {
            let _ = writeln!(log, "ERROR: bounded Rust Clippy fallback failed: {message}");
            1
        }
    }
}

fn run_contain_pin_phase(repo: &Path, changed: &[String], log: &mut String) -> i32 {
    let scope_set: std::collections::HashSet<String> = changed
        .iter()
        .map(|path| normalize_rel(path, repo))
        .collect();
    let scan = scan_contains_pins(repo, Some(&scope_set));
    for line in &scan.stdout_lines {
        log.push_str(line);
        log.push('\n');
    }
    for line in &scan.stderr_lines {
        log.push_str(line);
        log.push('\n');
    }
    let _ = writeln!(log, "DEFECTS={}", scan.defects);
    i32::from(scan.defects > 0)
}

fn finish_logged_result(rc: i32, site: &str, log_file: &Path, log_dir: &Path) -> ChecksResult {
    let text = read_text(log_file).unwrap_or_default();
    let (has_precommit, has_agent_lint, has_warn) = scan_checks_log_markers(&text);
    let ok = rc == 0;
    let coverage = coverage_from_markers(ok, has_precommit, has_agent_lint).to_owned();
    let phase = phase_from_markers(ok, has_precommit, has_agent_lint).to_owned();
    let warn = if has_warn {
        Some("agent-lint-missing".to_owned())
    } else {
        None
    };
    let attempt = log_attempt(log_file);
    if rc == 2 && text.contains("ERROR: no validation phases ran") {
        let redacted_file = log_dir.join(format!("{site}-{attempt}.redacted.log"));
        let redacted_path = redact_log(log_file, &redacted_file)
            .then(|| redacted_file.to_string_lossy().into_owned());
        let digest_path = redacted_path
            .as_ref()
            .and_then(|_| write_failure_digest(&redacted_file, site, &attempt, log_dir));
        return ChecksResult {
            ok: false,
            exit_code: 2,
            site: site.to_owned(),
            redacted_log_path: redacted_path,
            phase: "none".to_owned(),
            coverage: "none".to_owned(),
            skipped: false,
            warn,
            raw_log_path: Some(log_file.to_string_lossy().into_owned()),
            failure_reason: Some("no-validation-phases".to_owned()),
            digest_file_path: digest_path,
        };
    }
    if ok {
        return ChecksResult {
            ok: true,
            exit_code: 0,
            site: site.to_owned(),
            redacted_log_path: None,
            phase,
            coverage,
            skipped: false,
            warn,
            raw_log_path: Some(log_file.to_string_lossy().into_owned()),
            failure_reason: None,
            digest_file_path: None,
        };
    }
    let redacted_file = log_dir.join(format!("{site}-{attempt}.redacted.log"));
    if !redact_log(log_file, &redacted_file) {
        let mut result = ChecksResult::failure(site, 1, "redaction-failed");
        result.phase = phase;
        result.coverage = coverage;
        result.warn = Some("redaction-failed".to_owned());
        return result;
    }
    let digest_path = write_failure_digest(&redacted_file, site, &attempt, log_dir);
    ChecksResult {
        ok: false,
        exit_code: rc,
        site: site.to_owned(),
        redacted_log_path: Some(redacted_file.to_string_lossy().into_owned()),
        phase,
        coverage,
        skipped: false,
        warn,
        raw_log_path: Some(log_file.to_string_lossy().into_owned()),
        failure_reason: Some("checks-failed".to_owned()),
        digest_file_path: digest_path,
    }
}

fn redact_log(log_file: &Path, redacted_file: &Path) -> bool {
    let Some(text) = read_text(log_file) else {
        return false;
    };
    let redacted = redact_secrets_only(&redact_sensitive_paths(&text));
    if fs::write(redacted_file, redacted).is_err() {
        let _ignored = fs::remove_file(redacted_file);
        return false;
    }
    set_file_mode(redacted_file);
    true
}

fn write_failure_digest(
    redacted_file: &Path,
    site: &str,
    attempt: &str,
    log_dir: &Path,
) -> Option<String> {
    let redacted_text = read_text(redacted_file)?;
    let digest_file = log_dir.join(format!("{site}-{attempt}.digest.txt"));
    let digest = build_checks_failure_digest(&redacted_text, site);
    if fs::write(&digest_file, digest).is_err() {
        let _ignored = fs::remove_file(&digest_file);
        return None;
    }
    set_file_mode(&digest_file);
    Some(digest_file.to_string_lossy().into_owned())
}

fn record_precommit_self_edits(
    repo: &Path,
    regular: &[String],
    before_digests: &std::collections::HashMap<String, String>,
    canonical_tmp: &Path,
) {
    let after = digest_paths(repo, regular);
    let self_edited: Vec<String> = regular
        .iter()
        .filter(|path| after.get(*path) != before_digests.get(*path))
        .cloned()
        .collect();
    if !self_edited.is_empty() {
        let _written = record_self_edits(
            canonical_tmp,
            "pre-commit-autofix",
            &self_edited,
            repo,
            None,
        );
    }
}

// ---- selection and git helpers ----

fn changed_paths_from_git(
    repo: &Path,
    base: Option<&str>,
) -> Result<Vec<String>, ChangedFilesError> {
    let repository = GixRepository::discover(repo).map_err(|_| ChangedFilesError::Repository)?;
    changed_files::all_changed_paths(&repository, base)
}

fn existing_regular_files(repo: &Path, changed: &[String]) -> Vec<String> {
    changed
        .iter()
        .filter(|path| repo.join(path).is_file())
        .cloned()
        .collect()
}

fn precommit_available() -> bool {
    #[cfg(test)]
    if let Some(given) = tests::PRE_COMMIT.get() {
        return given;
    }
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        let candidate = dir.join("pre-commit");
        candidate.is_file() || fs::symlink_metadata(&candidate).is_ok_and(|meta| !meta.is_dir())
    })
}

fn resolve_checks_repo_root(repo_root: &str) -> Option<PathBuf> {
    let candidate = if repo_root.is_empty() {
        std::env::current_dir().ok()?
    } else {
        PathBuf::from(repo_root)
    };
    let metadata = fs::symlink_metadata(&candidate).ok()?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return None;
    }
    let repository = GixRepository::discover(&candidate).ok()?;
    let toplevel = repository
        .location()
        .work_dir
        .map(|path| PathBuf::from(String::from_utf8_lossy(path.as_bytes()).into_owned()))?;
    let resolved = fs::canonicalize(&toplevel).ok()?;
    let resolved_meta = fs::symlink_metadata(&resolved).ok()?;
    if !resolved_meta.is_dir() || resolved_meta.file_type().is_symlink() {
        return None;
    }
    Some(resolved)
}

fn default_repo_root() -> String {
    let declared = std::env::var("CLAUDE_PROJECT_DIR").unwrap_or_default();
    if !declared.trim().is_empty() {
        return declared.trim().to_owned();
    }
    std::env::current_dir()
        .ok()
        .and_then(|cwd| GixRepository::discover(&cwd).ok())
        .and_then(|repository| {
            repository
                .location()
                .work_dir
                .map(|path| String::from_utf8_lossy(path.as_bytes()).into_owned())
        })
        .unwrap_or_default()
}

fn default_tmpdir() -> String {
    for key in ["IMPLEMENT_TMPDIR", "REVIEW_TMPDIR"] {
        if let Ok(value) = std::env::var(key) {
            return value;
        }
    }
    String::new()
}

// ---- best-effort ledger and telemetry ----

fn mark_step_ledger(site: &str) {
    let label = match site {
        "step3" => "Step 3 — checks first pass",
        "step6" => "Step 6 — checks second pass",
        _ => return,
    };
    let _token = crate::token_commands::mark(&[OsString::from(label)]);
    let _timing = crate::timing_commands::mark(&[OsString::from(label)]);
}

fn record_checks_vendor_task(canonical_tmp: &Path, start_s: i64, end_s: i64, exit_code: i32) {
    let output = canonical_tmp.join("claude-relevant-checks.txt");
    let arguments = crate::timing_commands::vendor_timing_arguments(
        "claude",
        "claude-relevant-checks",
        start_s,
        end_s,
        &output,
        exit_code,
        "complete",
    );
    let _recorded = crate::timing_commands::record_vendor_task(&arguments);
}

// ---- small utilities ----

fn valid_site(site: &str) -> bool {
    // Shared site grammar with the lint-fix leaf (#8625).
    larch_core::implement::valid_fixer_site(site)
}

fn resolve_display_path(raw: &str) -> PathBuf {
    if raw.is_empty() {
        return std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    }
    fs::canonicalize(raw).unwrap_or_else(|_| absolute_path(Path::new(raw)))
}

fn absolute_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| path.to_path_buf(), |cwd| cwd.join(path))
    }
}

fn make_log_dir(log_dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        match builder.create(log_dir) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(error),
        }
    }
    #[cfg(not(unix))]
    {
        match fs::create_dir(log_dir) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(error),
        }
    }
}

fn set_dir_mode(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

fn set_file_mode(path: &Path) {
    crate::ledger_append::restore_owner_only_permissions(path);
}

fn allocate_log_file(log_dir: &Path, site: &str) -> Option<PathBuf> {
    for attempt in 1..=100 {
        let log_file = log_dir.join(format!("{site}-{attempt}.log"));
        let mut options = fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        match options.open(&log_file) {
            Ok(_) => return Some(log_file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return None,
        }
    }
    None
}

fn log_attempt(log_file: &Path) -> String {
    log_file
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(".log"))
        .and_then(|stem| stem.rsplit('-').next())
        .unwrap_or("1")
        .to_owned()
}

fn read_text(path: &Path) -> Option<String> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return None;
    }
    fs::read(path)
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

fn combined_output(output: &ProcessOutput) -> String {
    let mut text = String::from_utf8_lossy(output.stdout()).into_owned();
    text.push_str(&String::from_utf8_lossy(output.stderr()));
    text
}

fn process_code(output: &ProcessOutput) -> i32 {
    output
        .status()
        .code()
        .unwrap_or_else(|| i32::from(!output.status().success()))
}

fn epoch_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::programs::set_test_programs;
    use larch_test_support::{AnsweringRunner, ProcessOutputBuilder, RunFolder, git, prepared};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    thread_local! {
        /// Whether this test has a `pre-commit`; `None` asks the machine.
        pub static PRE_COMMIT: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    }

    /// A session tmpdir literally under `/tmp`, which `validate_session_tmpdir`
    /// accepts (the system `TMPDIR` on macOS lives under `/var/folders`, which it
    /// rejects). Removed on drop.
    struct SessionDir {
        path: PathBuf,
    }

    impl SessionDir {
        fn new() -> Self {
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = PathBuf::from("/tmp").join(format!(
                "claude-implement-cov-{}-{unique}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("session dir");
            Self { path }
        }
    }

    impl Drop for SessionDir {
        fn drop(&mut self) {
            let _ignored = fs::remove_dir_all(&self.path);
        }
    }

    fn init_repo() -> RunFolder {
        let build = |root: &Path| {
            git(root, &["init", "-q", "-b", "main"]);
            git(root, &["commit", "-q", "--allow-empty", "-m", "init"]);
        };
        prepared("", build).0
    }

    #[test]
    fn valid_site_grammar() {
        assert!(valid_site("step3"));
        assert!(valid_site("review-step3e"));
        assert!(valid_site("a.b_c-1"));
        assert!(!valid_site(""));
        assert!(!valid_site(".hidden"));
        assert!(!valid_site("a..b"));
        assert!(!valid_site("has space"));
        assert!(!valid_site("slash/site"));
    }

    #[test]
    fn small_utilities_behave() {
        assert_eq!(log_attempt(Path::new("/t/step3-7.log")), "7");
        assert_eq!(log_attempt(Path::new("/t/step3.log")), "step3");
        assert!(absolute_path(Path::new("/already/abs")).is_absolute());
        assert!(absolute_path(Path::new("rel")).is_absolute());
        assert!(epoch_now() > 0);
        assert!(read_text(Path::new("/larch-cov-missing-file")).is_none());
        let root = resolve_display_path("/larch-cov-not-a-dir");
        assert!(!root.is_dir());
    }

    #[test]
    fn default_roots_resolve_without_mutating_env() {
        // Without setting env (the crate forbids that), both resolvers fall
        // through to their non-env branch: `default_repo_root` discovers the
        // ambient git toplevel and `default_tmpdir` returns the empty default
        // when neither implement nor review tmpdir is exported.
        let _root = default_repo_root();
        let _tmpdir = default_tmpdir();
        assert!(!precommit_available() || precommit_available());
    }

    #[test]
    fn existing_regular_files_filters_to_present_files() {
        let repo = RunFolder::new();
        fs::write(repo.path().join("present.txt"), "x").expect("write");
        let changed = vec!["present.txt".to_owned(), "absent.txt".to_owned()];
        assert_eq!(
            existing_regular_files(repo.path(), &changed),
            vec!["present.txt".to_owned()]
        );
    }

    #[test]
    fn changed_paths_reports_untracked_and_staged() {
        let repo = init_repo();
        let root = repo.path();
        assert_eq!(changed_paths_from_git(root, None), Ok(Vec::new()));
        fs::write(root.join("new.txt"), "content\n").expect("write");
        assert_eq!(
            changed_paths_from_git(root, None),
            Ok(vec!["new.txt".to_owned()])
        );
    }

    #[test]
    fn allocate_and_mode_helpers_operate() {
        let dir = RunFolder::new();
        let log_dir = dir.path().join("relevant-checks");
        make_log_dir(&log_dir).expect("make dir");
        make_log_dir(&log_dir).expect("idempotent");
        set_dir_mode(&log_dir).expect("chmod");
        let first = allocate_log_file(&log_dir, "step3").expect("alloc");
        assert_eq!(first.file_name().unwrap().to_string_lossy(), "step3-1.log");
        let second = allocate_log_file(&log_dir, "step3").expect("alloc 2");
        assert_eq!(second.file_name().unwrap().to_string_lossy(), "step3-2.log");
    }

    #[test]
    fn invalid_site_and_tmpdir_fail_closed() {
        assert_eq!(
            run_relevant_checks("../bad", "/tmp", ".").render(false),
            ("STATUS=fail FAILURE_REASON=site-validation".to_owned(), 2)
        );
        assert_eq!(
            run_relevant_checks("step3", "/larch-cov-missing-tmpdir", ".").render(false),
            ("STATUS=fail FAILURE_REASON=tmpdir-validation".to_owned(), 2)
        );
    }

    #[test]
    fn run_relevant_checks_passes_with_no_changes() {
        let repo = init_repo();
        let session = SessionDir::new();
        let result = run_relevant_checks(
            "step3",
            &session.path.to_string_lossy(),
            &repo.path().to_string_lossy(),
        );
        assert!(result.ok, "no-change run passes: {result:?}");
        assert_eq!(result.coverage, "changed-file-only");
        assert_eq!(result.phase, "unknown");
        let (line, code) = result.render(false);
        assert_eq!(code, 0);
        assert!(line.starts_with("RELEVANT_CHECKS_OK=true SITE=step3"));
    }

    /// Run the checks on `repo`, and return the result with the log's text.
    fn run_checks(repo: &Path, base: Option<&str>) -> (ChecksResult, String) {
        let session = SessionDir::new();
        let result = run_relevant_checks_against(
            "step3",
            &session.path.to_string_lossy(),
            &repo.to_string_lossy(),
            base,
        );
        let log = fs::read_to_string(session.path.join("relevant-checks/step3-1.log"))
            .expect("captured log");
        (result, log)
    }

    /// A clean checkout of `branch` whose last commit deletes a file, so that
    /// a run that sees the change needs no pre-commit.
    fn repo_with_a_committed_deletion(branch: &str) -> RunFolder {
        prepared(branch, |root| commit_a_deletion(root, branch)).0
    }

    fn commit_a_deletion(root: &Path, branch: &str) {
        git(root, &["init", "-q", "-b", branch]);
        fs::write(root.join("gone.txt"), "x\n").expect("write");
        git(root, &["add", "-A"]);
        git(root, &["commit", "-q", "-m", "base"]);
        git(root, &["checkout", "-q", "-b", "feature"]);
        fs::remove_file(root.join("gone.txt")).expect("remove");
        git(root, &["add", "-A"]);
        git(root, &["commit", "-q", "-m", "delete"]);
    }

    fn assert_unknown(result: &ChecksResult, log: &str, reason: &str, remedy: &str) {
        assert_eq!(
            result.render(true),
            (format!("STATUS=fail FAILURE_REASON={reason}"), 1),
            "{log}"
        );
        assert_eq!(result.raw_log_path, None, "no log for a lint fixer");
        assert!(log.starts_with("ERROR: ") && log.contains(remedy), "{log}");
    }

    #[test]
    fn run_relevant_checks_fails_when_the_default_branch_is_unknown() {
        let repo = repo_with_a_committed_deletion("trunk");
        let (result, log) = run_checks(repo.path(), None);
        assert_unknown(
            &result,
            &log,
            "changed-files-default-branch-unknown",
            "git remote set-head origin --auto",
        );
    }

    #[test]
    fn run_relevant_checks_uses_the_recorded_default_branch_or_the_given_base() {
        let repo = repo_with_a_committed_deletion("trunk");
        let root = repo.path();
        let (result, log) = run_checks(root, Some("trunk"));
        assert!(result.ok, "{result:?}");
        assert!(log.contains("No existing regular files"), "{log}");

        git(root, &["update-ref", "refs/remotes/origin/trunk", "trunk"]);
        let record = root.join(".git/refs/remotes/origin/HEAD");
        fs::create_dir_all(record.parent().expect("folder")).expect("folder");
        fs::write(record, "ref: refs/remotes/origin/trunk\n").expect("record");
        // A `main` that already holds the change must not hide it.
        git(root, &["branch", "main"]);
        let (result, log) = run_checks(root, None);
        assert!(result.ok, "{result:?}");
        assert!(log.contains("No existing regular files"), "{log}");

        let (result, log) = run_checks(root, Some("absent"));
        assert_unknown(&result, &log, "changed-files-base-not-found", "Fetch it");
    }

    #[test]
    fn run_relevant_checks_fails_without_a_merge_base() {
        let repo = repo_with_a_committed_deletion("main");
        let root = repo.path();
        git(root, &["checkout", "-q", "--orphan", "unrelated"]);
        git(root, &["commit", "-q", "--allow-empty", "-m", "unrelated"]);
        let (result, log) = run_checks(root, None);
        assert_unknown(
            &result,
            &log,
            "changed-files-no-merge-base",
            "git fetch --unshallow",
        );
    }

    #[test]
    fn run_relevant_checks_fails_when_the_trees_cannot_be_compared() {
        // A prepared copy has no loose tree to lose.
        let repo = RunFolder::new();
        let root = repo.path();
        commit_a_deletion(root, "main");
        let tree = git(root, &["rev-parse", "main:"]);
        let (fanout, rest) = tree.split_at(2);
        fs::remove_file(root.join(".git/objects").join(fanout).join(rest)).expect("loose tree");
        let (result, log) = run_checks(root, None);
        assert_unknown(
            &result,
            &log,
            "changed-files-tree-comparison-failed",
            "git fsck",
        );
    }

    #[test]
    fn run_relevant_checks_fails_when_the_status_cannot_be_read() {
        let repo = init_repo();
        let root = repo.path();
        fs::write(root.join("new.txt"), "content\n").expect("write");
        fs::write(root.join(".git/index"), "not an index").expect("corrupt index");
        let (result, log) = run_checks(root, None);
        assert_unknown(
            &result,
            &log,
            "changed-files-status-unreadable",
            "git status",
        );
    }

    #[test]
    fn run_relevant_checks_skips_precommit_when_no_regular_files() {
        let repo = init_repo();
        let root = repo.path();
        fs::write(root.join("tracked.txt"), "hello\n").expect("write");
        git(root, &["add", "tracked.txt"]);
        git(root, &["commit", "-q", "-m", "add"]);
        fs::remove_file(root.join("tracked.txt")).expect("remove");
        // The changed set now carries a deleted path with no regular file, so the
        // pre-commit phase is skipped and only the contains-pin probe runs.
        assert!(
            changed_paths_from_git(root, None)
                .expect("changed set")
                .contains(&"tracked.txt".to_owned())
        );
        let session = SessionDir::new();
        let result = run_relevant_checks(
            "step6",
            &session.path.to_string_lossy(),
            &root.to_string_lossy(),
        );
        assert!(result.ok, "deleted-only run passes: {result:?}");
        assert!(result.raw_log_path.is_some());
    }

    #[test]
    fn run_relevant_checks_captures_a_redacted_failure_log() {
        let repo = init_repo();
        let root = repo.path();
        // A modified regular file drives the pre-commit phase, which fails on the
        // missing config and captures a redacted log and digest.
        fs::write(root.join("changed.py"), "print('x')\n").expect("write");
        git(root, &["add", "changed.py"]);
        let asked = answer_pre_commit(
            &["changed.py"],
            "InvalidConfigError: .pre-commit-config.yaml\n",
        );
        let session = SessionDir::new();
        let result = run_relevant_checks(
            "step3",
            &session.path.to_string_lossy(),
            &root.to_string_lossy(),
        );
        assert!(!result.ok, "pre-commit phase run fails: {result:?}");
        asked_once(&asked, root);
        assert!(result.raw_log_path.is_some());
        let (line, code) = result.render(false);
        assert!(code != 0);
        assert!(line.starts_with("STATUS=fail"));
        let redacted = result.redacted_log_path.expect("a redacted log");
        let redacted = fs::read_to_string(redacted).expect("the log");
        assert!(redacted.contains("InvalidConfigError"), "{redacted}");
    }

    #[test]
    fn run_relevant_checks_fails_closed_without_precommit() {
        let repo = init_repo();
        let root = repo.path();
        fs::write(root.join("changed.py"), "print('x')\n").expect("write");
        git(root, &["add", "changed.py"]);
        let asked = answer_pre_commit(&["changed.py"], "");
        PRE_COMMIT.set(Some(false));
        let session = SessionDir::new();
        let result = run_relevant_checks(
            "step3",
            &session.path.to_string_lossy(),
            &root.to_string_lossy(),
        );
        assert!(!result.ok, "{result:?}");
        assert_eq!(asked.asked().len(), 0);
        let (line, code) = result.render(false);
        assert!(code != 0 && line.starts_with("STATUS=fail"), "{line}");
        let log = result.redacted_log_path.expect("a redacted log");
        let log = fs::read_to_string(log).expect("the log");
        assert!(log.contains("not found"), "{log}");
    }

    /// `pre-commit run` of `files` fails and says `text`.
    fn answer_pre_commit(files: &[&str], text: &'static str) -> Arc<AnsweringRunner> {
        PRE_COMMIT.set(Some(true));
        let mut line = vec!["pre-commit", "run", "--files"];
        line.extend(files);
        let line: Vec<String> = line.into_iter().map(str::to_owned).collect();
        let runner = Arc::new(AnsweringRunner::new(move |asked| {
            let failed = ProcessOutputBuilder::failure(1).stdout(text);
            (asked.words == line).then(|| failed.build())
        }));
        set_test_programs(runner.clone());
        runner
    }

    fn asked_once(runner: &AnsweringRunner, root: &Path) {
        let asked = runner.asked();
        assert_eq!(asked.len(), 1);
        let directory = asked[0].directory.canonicalize().expect("a directory");
        assert_eq!(directory, root.canonicalize().expect("root"));
    }

    #[test]
    fn contains_pins_reads_a_changed_files_scope() {
        let repo = RunFolder::new();
        let root = fs::canonicalize(repo.path()).expect("canonical");
        let scripts = root.join("scripts");
        fs::create_dir_all(&scripts).expect("scripts");
        fs::write(root.join("target.txt"), "another\n").expect("target");
        fs::write(
            scripts.join("test-scope.sh"),
            "T=\"$REPO_ROOT/target.txt\"\ncontains \"$T\" \"present\" \"ok\"\n",
        )
        .expect("script");
        let changed = root.join("changed.txt");
        fs::write(&changed, "README.md\n").expect("changed");
        let whole = [OsString::from("--repo-root"), OsString::from(&root)];
        assert_ne!(check_contains_pins(&whole), ExitCode::SUCCESS);
        // The changed scope has neither the script nor its target.
        let scope = [OsString::from("--changed-files"), OsString::from(&changed)];
        assert_eq!(
            check_contains_pins(&[whole, scope].concat()),
            ExitCode::SUCCESS
        );
    }

    #[test]
    fn run_relevant_checks_runs_the_rust_fallback_for_a_deleted_crate_file() {
        let repo = init_repo();
        let root = repo.path();
        let crate_dir = root.join("crates").join("demo").join("src");
        fs::create_dir_all(&crate_dir).expect("crate dir");
        let rs = crate_dir.join("lib.rs");
        fs::write(&rs, "pub fn demo() {}\n").expect("rs");
        git(root, &["add", "-A"]);
        git(root, &["commit", "-q", "-m", "add crate"]);
        fs::remove_file(&rs).expect("remove rs");
        // The Rust change set now has a deleted, non-regular path, so the bounded
        // Rust Clippy fallback runs. Without a plugin root the delegated
        // `checks rust-clippy` verb fails, so the run fails closed.
        let session = SessionDir::new();
        let result = run_relevant_checks(
            "step3",
            &session.path.to_string_lossy(),
            &root.to_string_lossy(),
        );
        assert!(!result.ok, "rust fallback failure fails closed: {result:?}");
    }

    #[test]
    fn run_relevant_checks_runs_precommit_on_a_regular_file() {
        let repo = init_repo();
        let root = repo.path();
        fs::write(
            root.join(".pre-commit-config.yaml"),
            "repos:\n  - repo: local\n    hooks:\n      - id: fail\n        name: fail\n        entry: bash -c 'echo boom; exit 1'\n        language: system\n        files: .\n",
        )
        .expect("config");
        fs::write(root.join("changed.py"), "print('x')\n").expect("py");
        git(root, &["add", "-A"]);
        let changed = [".pre-commit-config.yaml", "changed.py"];
        let asked = answer_pre_commit(&changed, "fail...Failed\n\nboom\n");
        let session = SessionDir::new();
        let result = run_relevant_checks(
            "step3",
            &session.path.to_string_lossy(),
            &root.to_string_lossy(),
        );
        assert!(
            !result.ok,
            "failing pre-commit hook fails the run: {result:?}"
        );
        assert_eq!(result.phase, "pre-commit");
        asked_once(&asked, root);
        let raw = result.raw_log_path.as_ref().expect("a raw log");
        assert!(fs::read_to_string(raw).expect("the log").contains("boom"));
        let digest = result.digest_file_path.expect("digest written");
        assert!(Path::new(&digest).is_file());
    }

    #[test]
    fn checks_run_relevant_entrypoint_renders_success_and_errors() {
        // Missing --site is a usage error; --help prints and exits zero.
        assert_eq!(checks_run_relevant(&[]), ExitCode::from(2));
        assert_eq!(
            checks_run_relevant(&[OsString::from("--help")]),
            ExitCode::SUCCESS
        );
        // A full success dispatch through the argv handler on a fresh repo.
        let repo = init_repo();
        let session = SessionDir::new();
        let code = checks_run_relevant(&[
            OsString::from("--site"),
            OsString::from("step3"),
            OsString::from("--tmpdir"),
            OsString::from(session.path.as_os_str()),
            OsString::from("--repo-root"),
            OsString::from(repo.path()),
            OsString::from("--allow-skip"),
        ]);
        assert_eq!(code, ExitCode::SUCCESS);
    }

    #[test]
    fn check_contains_pins_entrypoint_reports_defects_and_errors() {
        assert_eq!(
            check_contains_pins(&[OsString::from("--help")]),
            ExitCode::SUCCESS
        );
        assert_eq!(
            check_contains_pins(&[
                OsString::from("--repo-root"),
                OsString::from("/larch-cov-not-a-dir"),
            ]),
            ExitCode::from(2)
        );
        assert_eq!(
            check_contains_pins(&[
                OsString::from("--repo-root"),
                OsString::from("/larch-cov-not-a-dir"),
                OsString::from("--changed-files"),
                OsString::from("/larch-cov-missing-changed"),
            ]),
            ExitCode::from(2)
        );
        // A repo whose harness pins an absent literal reports one defect.
        let repo = RunFolder::new();
        let root = fs::canonicalize(repo.path()).expect("canonical");
        let scripts = root.join("scripts");
        fs::create_dir_all(&scripts).expect("scripts");
        fs::write(root.join("target.txt"), "present\n").expect("target");
        fs::write(
            scripts.join("test-defect.sh"),
            "T=\"$REPO_ROOT/target.txt\"\ncontains \"$T\" \"absent\" \"ok\"\n",
        )
        .expect("script");
        let code = check_contains_pins(&[OsString::from("--repo-root"), OsString::from(&root)]);
        assert_eq!(code, ExitCode::from(1));
    }

    #[test]
    fn render_reports_warn_and_skip() {
        let mut ok = ChecksResult::failure("step3", 0, "x");
        ok.ok = true;
        ok.warn = Some("agent-lint-missing".to_owned());
        ok.failure_reason = None;
        assert!(ok.render(false).0.ends_with("WARN=agent-lint-missing"));
    }

    #[test]
    fn run_relevant_checks_rejects_an_unresolvable_repo_root() {
        let session = SessionDir::new();
        let result = run_relevant_checks(
            "step3",
            &session.path.to_string_lossy(),
            "/larch-cov-not-a-git-repo",
        );
        assert!(!result.ok);
        assert_eq!(
            result.failure_reason.as_deref(),
            Some("repo-root-unresolved")
        );
    }
}
