//! Closed typed push commands migrated from the Python runtime.

use std::{
    env, fs,
    io::{self, Write},
    path::Path,
    process::ExitCode,
    thread,
    time::Duration,
};

use larch_adapters::{
    BranchMutationRequest, FetchRequest, ForceWithLease, GitCli, GitCliError, GitCliPolicy, GitRef,
    GitRefspec, GitRemote, GixRepository, LsRemoteRequest, PushRequest,
    runtime::{Cancellation, LarchRuntime},
};
use larch_core::{Head, ProcessError, ProcessOutput, RefName, RepositoryRead, SafeText, emit_kv};

use crate::{git_command_runtime::GitCommandRuntime, programs::programs, push_guard::own_tip};

const REMOTE: &str = "origin";
const MAX_ATTEMPTS: u32 = 3;
/// Before the last push of a recovery by force.
const RECOVERY_DELAY: Duration = Duration::from_secs(5);
const BRANCH_DETACHED: &str = "git-push.sh: not on a named branch";

pub fn branch(args: &[String]) -> ExitCode {
    if let Some(argument) = args.first() {
        let _ = writeln!(io::stderr(), "git-push.sh: unknown argument: {argument}");
        return ExitCode::from(1);
    }
    let Some(branch) = current_branch() else {
        let _ = writeln!(io::stderr(), "{BRANCH_DETACHED}");
        return ExitCode::from(1);
    };
    if original_branch_forbidden(&branch) {
        let _ = writeln!(
            io::stderr(),
            "refusing commit or push on forbidden original branch: {branch}"
        );
        return ExitCode::from(1);
    }
    if !clean_tree() {
        let _ = writeln!(
            io::stderr(),
            "uncommitted working-tree changes detected before push"
        );
        return ExitCode::from(1);
    }

    let request = match push_request(&branch, None, true) {
        Ok(request) => request,
        Err(error) => return input_failure(&error),
    };
    let mut diagnostics = Vec::new();
    let mut last_code = 1;
    for attempt in 1..=MAX_ATTEMPTS {
        if current_branch().as_deref() != Some(branch.as_str()) {
            let _ = writeln!(
                io::stderr(),
                "git-push.sh: not on a named branch before attempt {attempt}"
            );
            return ExitCode::from(1);
        }
        match run_push(request.clone()) {
            Ok(()) => {
                emit_kv("BRANCH", &branch);
                return ExitCode::SUCCESS;
            }
            Err(error) => {
                last_code = error.code;
                diagnostics.push(error.diagnostic);
            }
        }
        if attempt < MAX_ATTEMPTS {
            thread::sleep(pause(attempt_delay(attempt)));
        }
    }
    emit_kv("BRANCH", &branch);
    write_deduplicated(&diagnostics);
    ExitCode::from(last_code)
}

/// One second after the first failed attempt, then twice as long each time.
const fn attempt_delay(attempt: u32) -> Duration {
    Duration::from_secs(1_u64 << (attempt - 1))
}

/// `delay`, which a test may leave out, in debug builds only.
fn pause(delay: Duration) -> Duration {
    #[cfg(debug_assertions)]
    if env::var_os("LARCH_TEST_PUSH_WITHOUT_PAUSE").is_some() {
        return Duration::ZERO;
    }
    delay
}

pub fn force(expected_remote_oid: Option<&str>) -> ExitCode {
    let result = force_recovery(None, expected_remote_oid);
    if !result.branch.is_empty() {
        emit_kv("BRANCH", &result.branch);
    }
    if !result.detail.is_empty() {
        let _ = writeln!(
            io::stderr(),
            "{}",
            SafeText::from_untrusted(&result.detail).as_str()
        );
    }
    emit_kv("PUSHED", if result.pushed { "true" } else { "false" });
    emit_kv("STATUS", result.status);
    ExitCode::from(result.code)
}

/// Result from the shared clean-tree, exact-lease force-push recovery owner.
pub struct ForcePushOutcome {
    pub pushed: bool,
    pub status: &'static str,
    branch: String,
    code: u8,
    detail: String,
}

impl ForcePushOutcome {
    const fn success(status: &'static str, branch: String) -> Self {
        Self {
            pushed: true,
            status,
            branch,
            code: 0,
            detail: String::new(),
        }
    }

    const fn failure(status: &'static str, branch: String, code: u8, detail: String) -> Self {
        Self {
            pushed: false,
            status,
            branch,
            code,
            detail,
        }
    }
}

/// Run force-push recovery without emitting the public command envelope.
pub fn force_recovery(
    expected_branch: Option<&str>,
    expected_remote_oid: Option<&str>,
) -> ForcePushOutcome {
    let Some(branch) = current_branch() else {
        return ForcePushOutcome::failure(
            "detached_head",
            String::new(),
            2,
            "git-force-push.sh: not on a named branch".to_owned(),
        );
    };
    if expected_branch.is_none() && original_branch_forbidden(&branch)
        || expected_branch.is_some_and(|expected| expected != branch)
    {
        return ForcePushOutcome::failure("branch_mismatch", branch, 2, String::new());
    }
    if !clean_tree() {
        return ForcePushOutcome::failure("dirty_worktree", branch, 1, String::new());
    }
    if let Some(Err(error)) = expected_remote_oid.map(GitRef::new) {
        return ForcePushOutcome::failure(
            "invalid_expected_remote_oid",
            branch,
            2,
            error.to_string(),
        );
    }
    let _ = fetch_branch(&branch);
    let lease = expected_remote_oid
        .map_or_else(|| remote_tip(&branch), |oid| Ok(Some(oid.to_owned())))
        .and_then(|tip| own_lease(&branch, tip));
    let request = match lease.and_then(|lease| push_request(&branch, Some(lease), false)) {
        Ok(request) => request,
        Err(error) => {
            return ForcePushOutcome::failure("diverged_retry_failed", branch, 1, error);
        }
    };
    let first = match run_push(request.clone()) {
        Ok(()) => return ForcePushOutcome::success("pushed", branch),
        Err(error) => error,
    };
    // A failed network write has an ambiguous outcome. Read the remote before
    // deciding whether a retry could overwrite a later tip.
    if remote_matches_head(&branch) {
        return ForcePushOutcome::success("noop_same_ref", branch);
    }
    let _ = fetch_branch(&branch);
    thread::sleep(pause(RECOVERY_DELAY));
    match run_push(request) {
        Ok(()) => ForcePushOutcome::success("pushed", branch),
        Err(second) => ForcePushOutcome::failure(
            "diverged_retry_failed",
            branch,
            1,
            format!("{}\n{}", first.diagnostic, second.diagnostic),
        ),
    }
}

/// Push the current branch for `pr create`, optionally applying the legacy
/// force-with-lease recovery used when an open PR already exists.
///
/// On failure, returns the sanitized diagnostic of the last attempt.
pub fn push_for_pr(branch: &str, recover_existing: bool) -> Result<(), String> {
    if current_branch().as_deref() != Some(branch) {
        return Err(format!("not on branch {branch}"));
    }
    if !clean_tree() {
        return Err("the worktree has uncommitted changes".to_owned());
    }
    let request = push_request(branch, None, true).map_err(safe_input)?;
    let first = match run_push(request) {
        Ok(()) => return Ok(()),
        Err(failure) => failure,
    };
    if !recover_existing {
        return Err(first.diagnostic);
    }
    let _ignored = fetch_branch(branch);
    let _ignored = set_upstream(branch);
    let lease = remote_tip(branch).and_then(|tip| own_lease(branch, tip))?;
    let force_request = push_request(branch, Some(lease), false).map_err(safe_input)?;
    if run_push(force_request.clone()).is_ok() {
        return Ok(());
    }
    let _ignored = fetch_branch(branch);
    if remote_matches_head(branch) {
        return Ok(());
    }
    thread::sleep(pause(RECOVERY_DELAY));
    run_push(force_request).map_err(|failure| failure.diagnostic)
}

fn safe_input(error: String) -> String {
    SafeText::from_untrusted(error).as_str().to_owned()
}

fn push_request(
    branch: &str,
    force_with_lease: Option<ForceWithLease>,
    set_upstream: bool,
) -> Result<PushRequest, String> {
    let remote = GitRemote::new(REMOTE).map_err(|error| error.to_string())?;
    let destination = format!("refs/heads/{branch}");
    let refspec =
        GitRefspec::new(format!("HEAD:{destination}")).map_err(|error| error.to_string())?;
    Ok(PushRequest {
        remote: larch_adapters::GitPushTarget::Configured(remote),
        refspecs: vec![refspec],
        force_with_lease,
        set_upstream,
        prune: false,
    })
}

struct PushFailure {
    code: u8,
    diagnostic: String,
}

fn run_push(request: PushRequest) -> Result<(), PushFailure> {
    let cwd = env::current_dir().map_err(|error| PushFailure {
        code: 1,
        diagnostic: SafeText::from_untrusted(error.to_string())
            .as_str()
            .to_owned(),
    })?;
    let policy = GitCliPolicy::new(cwd).map_err(|error| git_failure(&error))?;
    let runtime = LarchRuntime::new().map_err(|error| PushFailure {
        code: 1,
        diagnostic: SafeText::from_untrusted(error.to_string())
            .as_str()
            .to_owned(),
    })?;
    let runner = programs();
    let cancellation = Cancellation::new();
    runtime
        .block_on(GitCli::new(&runner, policy).push(request, &cancellation))
        .map(|_| ())
        .map_err(|error| git_failure(&error))
}

fn fetch_branch(branch: &str) -> Result<(), PushFailure> {
    let remote = GitRemote::new(REMOTE).map_err(|error| input_failure_result(&error))?;
    let refspec = GitRefspec::new(format!(
        "refs/heads/{branch}:refs/remotes/{REMOTE}/{branch}"
    ))
    .map_err(|error| input_failure_result(&error))?;
    let cwd = env::current_dir().map_err(|error| PushFailure {
        code: 1,
        diagnostic: SafeText::from_untrusted(error.to_string())
            .as_str()
            .to_owned(),
    })?;
    let policy = GitCliPolicy::new(cwd).map_err(|error| git_failure(&error))?;
    let runtime = LarchRuntime::new().map_err(|error| PushFailure {
        code: 1,
        diagnostic: SafeText::from_untrusted(error.to_string())
            .as_str()
            .to_owned(),
    })?;
    let runner = programs();
    let cancellation = Cancellation::new();
    runtime
        .block_on(GitCli::new(&runner, policy).fetch(
            FetchRequest {
                remote,
                refspec: Some(refspec),
                quiet: true,
                no_tags: false,
                mode: larch_adapters::FetchMode::Standard,
            },
            &cancellation,
        ))
        .map(|_| ())
        .map_err(|error| git_failure(&error))
}

fn set_upstream(branch: &str) -> Result<(), PushFailure> {
    let name = GitRef::new(branch).map_err(|error| input_failure_result(&error))?;
    let upstream =
        GitRef::new(format!("{REMOTE}/{branch}")).map_err(|error| input_failure_result(&error))?;
    let cwd = env::current_dir().map_err(|error| PushFailure {
        code: 1,
        diagnostic: SafeText::from_untrusted(error.to_string())
            .as_str()
            .to_owned(),
    })?;
    let policy = GitCliPolicy::new(cwd).map_err(|error| git_failure(&error))?;
    let runtime = LarchRuntime::new().map_err(|error| PushFailure {
        code: 1,
        diagnostic: SafeText::from_untrusted(error.to_string())
            .as_str()
            .to_owned(),
    })?;
    let runner = programs();
    let cancellation = Cancellation::new();
    runtime
        .block_on(GitCli::new(&runner, policy).branch_mutation(
            BranchMutationRequest::SetUpstream { name, upstream },
            &cancellation,
        ))
        .map(|_| ())
        .map_err(|error| git_failure(&error))
}

/// The lease of a push by force over `tip`, which has to be this checkout's own.
fn own_lease(branch: &str, tip: Option<String>) -> Result<ForceWithLease, String> {
    let reference =
        GitRef::new(format!("refs/heads/{branch}")).map_err(|error| error.to_string())?;
    own_tip(Path::new("."), REMOTE, branch, tip.as_deref())?;
    let Some(tip) = tip else {
        return Ok(ForceWithLease::ExpectingAbsent { reference });
    };
    let oid = GitRef::new(tip).map_err(|error| error.to_string())?;
    Ok(ForceWithLease::Expecting { reference, oid })
}

fn remote_matches_head(branch: &str) -> bool {
    local_head().is_some_and(|local| remote_tip(branch).is_ok_and(|tip| tip == Some(local)))
}

/// The commit that `branch` has on the remote, if it is there.
fn remote_tip(branch: &str) -> Result<Option<String>, String> {
    let git = GitCommandRuntime::for_repository(&env::current_dir().map_err(|e| e.to_string())?)?;
    let request = LsRemoteRequest {
        remote: larch_adapters::GitLsRemoteTarget::Configured(
            GitRemote::new(REMOTE).map_err(|error| error.to_string())?,
        ),
        patterns: vec![
            GitRef::new(format!("refs/heads/{branch}")).map_err(|error| error.to_string())?,
        ],
        heads: true,
        exit_code: false,
    };
    let answer = git
        .runtime
        .block_on(git.git_cli().ls_remote(request, &git.cancellation))
        .map_err(|error| diagnostic(&error))?;
    let answer = String::from_utf8_lossy(answer.output().stdout()).into_owned();
    Ok(answer.split_whitespace().next().map(ToOwned::to_owned))
}

pub fn current_branch() -> Option<String> {
    let cwd = env::current_dir().ok()?;
    current_branch_from(&cwd)
}

/// Read the named branch for a caller-supplied repository root.
///
/// Callers with durable run state should use this instead of deriving a root
/// from their ambient working directory.
pub fn current_branch_from(root: &Path) -> Option<String> {
    let repo = GixRepository::discover(root).ok()?;
    match repo.head().ok()? {
        Head::Symbolic { name, .. } | Head::Unborn { name } => short_branch_name(&name),
        Head::Detached { .. } => None,
    }
}

fn local_head() -> Option<String> {
    let cwd = env::current_dir().ok()?;
    let repo = GixRepository::discover(cwd).ok()?;
    let head = repo.head().ok()?;
    match head {
        Head::Symbolic { target, .. } | Head::Detached { target } => Some(target.to_hex()),
        Head::Unborn { .. } => None,
    }
}

fn short_branch_name(name: &RefName) -> Option<String> {
    std::str::from_utf8(
        name.as_bytes()
            .strip_prefix(b"refs/heads/")
            .unwrap_or(name.as_bytes()),
    )
    .ok()
    .filter(|branch| !branch.is_empty())
    .map(ToOwned::to_owned)
}

fn clean_tree() -> bool {
    GixRepository::discover(".")
        .and_then(|repo| repo.local_status(&larch_core::StatusOptions::default()))
        .is_ok_and(|status| !status.is_dirty())
}

fn original_branch_forbidden(branch: &str) -> bool {
    let path = env::var_os("SHIP_PR_STATE_FILE")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            env::var_os("IMPLEMENT_TMPDIR").map(|root| Path::new(&root).join("ship-pr-state.sh"))
        });
    let Some(path) = path else {
        return false;
    };
    if fs::symlink_metadata(&path)
        .ok()
        .is_none_or(|metadata| !metadata.is_file() || metadata.file_type().is_symlink())
    {
        return false;
    }
    let Ok(contents) = fs::read_to_string(path) else {
        return false;
    };
    let mut forbidden = false;
    let mut saved_branch = "";
    for line in contents.lines() {
        if let Some(value) = line.strip_prefix("ORIGINAL_BRANCH_FORBIDDEN=") {
            forbidden = value.trim().eq_ignore_ascii_case("true");
        } else if let Some(value) = line.strip_prefix("BRANCH_NAME=") {
            saved_branch = value;
        }
    }
    forbidden && saved_branch == branch
}

fn git_failure(error: &GitCliError) -> PushFailure {
    PushFailure {
        code: exit_code(error),
        diagnostic: diagnostic(error),
    }
}

fn input_failure_result(error: &larch_adapters::GitCliInputError) -> PushFailure {
    PushFailure {
        code: 1,
        diagnostic: SafeText::from_untrusted(error.to_string())
            .as_str()
            .to_owned(),
    }
}

fn diagnostic(error: &GitCliError) -> String {
    match error {
        GitCliError::Failed(result) => result.safe_stderr().as_str().to_owned(),
        GitCliError::Process(error) => interrupted(error),
        _ => SafeText::from_untrusted(error.to_string())
            .as_str()
            .to_owned(),
    }
}

/// Why git was stopped before its end, as at its time limit, then all that it had said:
/// what it printed can name another reason, or none.
pub fn interrupted(error: &ProcessError) -> String {
    let reason = SafeText::from_untrusted(error.to_string());
    let said = error.output().map(ProcessOutput::safe_stderr);
    let said = said.iter().map(|said| said.as_str().trim_end());
    let lines = std::iter::once(reason.as_str()).chain(said.filter(|said| !said.is_empty()));
    lines.collect::<Vec<_>>().join("\n")
}

fn exit_code(error: &GitCliError) -> u8 {
    match error {
        GitCliError::Failed(result) => result
            .output()
            .status()
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .unwrap_or(1),
        _ => 1,
    }
}

fn input_failure(error: &str) -> ExitCode {
    let _ = writeln!(io::stderr(), "{}", SafeText::from_untrusted(error).as_str());
    ExitCode::from(1)
}

fn write_deduplicated(blocks: &[String]) {
    let mut prior = None;
    let mut repeats = 0;
    for block in blocks {
        if prior.as_ref() == Some(block) {
            repeats += 1;
            continue;
        }
        if let Some(previous) = prior.replace(block.clone()) {
            let _ = write!(io::stderr(), "{previous}");
            if repeats != 0 {
                let _ = writeln!(io::stderr(), "(repeated {} times)", repeats + 1);
            }
        }
        repeats = 0;
    }
    if let Some(previous) = prior {
        let _ = write!(io::stderr(), "{previous}");
    }
    if repeats != 0 {
        let _ = writeln!(io::stderr(), "(repeated {} times)", repeats + 1);
    }
}

#[cfg(test)]
mod pause_tests {
    use super::{
        Duration, GitCliError, MAX_ATTEMPTS, ProcessError, RECOVERY_DELAY, attempt_delay,
        diagnostic, pause,
    };
    use larch_core::ProcessErrorKind;
    use larch_test_support::ProcessOutputBuilder;

    #[test]
    fn a_push_past_its_time_says_so_before_what_git_printed() {
        let late = |stderr: &[u8]| {
            let output = ProcessOutputBuilder::failure(1).stderr(stderr).build();
            let kind = ProcessErrorKind::TimedOut;
            let late = ProcessError::new(kind, "process timed out", Some(output));
            diagnostic(&GitCliError::Process(late))
        };
        assert_eq!(late(b""), "process timed out");
        assert_eq!(
            late(b"Writing objects: 7%\n"),
            "process timed out\nWriting objects: 7%"
        );
    }

    #[test]
    fn a_failed_push_waits_longer_each_time() {
        let waits: Vec<Duration> = (1..MAX_ATTEMPTS)
            .map(|attempt| pause(attempt_delay(attempt)))
            .collect();
        assert_eq!(waits, [1, 2].map(Duration::from_secs));
        assert_eq!(pause(RECOVERY_DELAY), Duration::from_secs(5));
    }
}
