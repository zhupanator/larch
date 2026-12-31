//! The steps of `/release` that join several commands.
//!
//! Each step runs in the operator's checkout and calls the other larch commands
//! through that checkout's `scripts/larch.sh`, so the bootstrap checks the
//! driver before every one. A step stops at its first failure.

use crate::child_credentials::{Needs, without_credentials};
use std::{
    env, fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Output},
};

use larch_adapters::{
    AddRequest, CheckoutRequest, CommitMessage, CommitRequest, GitPath, GitRef, GixRepository,
    WorktreePath, WorktreeRequest, runtime::Cancellation,
};
use larch_core::{
    GitHubRepositoryRef, RELEASE_REPOSITORY, RepositoryRead as _, Revision, SafeText,
    redact_secrets_only, redact_sensitive_paths,
};

use crate::{
    git_command_runtime::GitCommandRuntime,
    github_repository_resolution::{ambient_repo, repository_ref},
    oos_commands::atomic_write,
    release_common::{main_fetch_request, release_tag},
    release_mac_tests,
    release_worktree::{has_unchecked, release_cache_root, whole_status},
};

type Step = Result<(), String>;

/// The release that the later steps work on.
pub struct Candidate {
    pub version: String,
    pub repository: String,
    pub pr_list: PathBuf,
}

struct Checkout {
    root: PathBuf,
}

/// Print why a step failed, in the words the skill relays.
pub fn exit(result: Step) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("**❌ /release: {}**", SafeText::from_untrusted(error));
            ExitCode::FAILURE
        }
    }
}

/// The one value of `key`. An absent, empty or repeated one is an error.
fn one_value(text: &str, key: &str) -> Result<String, String> {
    let mut found = text
        .lines()
        .filter_map(|line| line.strip_prefix(key)?.strip_prefix('='));
    match (found.next(), found.next()) {
        (Some(value), None) if !value.trim().is_empty() => Ok(value.to_owned()),
        (Some(_), None) => Err(format!("{key} is empty")),
        (Some(_), Some(_)) => Err(format!("{key} is there more than once")),
        (None, _) => Err(format!("{key} is missing")),
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| format!("{} can't be read: {error}", path.display()))
}

fn write(path: &Path, contents: &str) -> Step {
    atomic_write(path, contents)
        .map_err(|error| format!("{} can't be written: {error}", path.display()))
}

impl Checkout {
    fn current() -> Result<Self, String> {
        let root = env::current_dir()
            .and_then(fs::canonicalize)
            .map_err(|error| error.to_string())?;
        Ok(Self { root })
    }

    /// Run a larch command in `directory` and pass its output on.
    fn run(&self, directory: &Path, arguments: &[&str]) -> Result<Output, String> {
        self.run_with(directory, arguments, &[])
    }

    fn run_with(
        &self,
        directory: &Path,
        arguments: &[&str],
        environment: &[(&str, &Path)],
    ) -> Result<Output, String> {
        let output = without_credentials(
            Command::new(self.root.join("scripts/larch.sh")), // lint-subprocess-via-runner: ok the verified larch bootstrap checks the driver before each command of a step
            Needs::NestedLarch,
        )
        .args(arguments)
        .current_dir(directory)
        .env("CLAUDE_PLUGIN_ROOT", &self.root)
        .env("LARCH_BINARY", self.root.join("target/release/larch"))
        .envs(environment.iter().copied())
        .output()
        .map_err(|error| format!("larch can't be started: {error}"))?;
        // The caller may have closed a stream; the exit status still counts.
        let _closed = std::io::stdout().write_all(&output.stdout);
        let _closed = std::io::stdout().flush();
        let _closed = std::io::stderr().write_all(&output.stderr);
        Ok(output)
    }

    /// As [`Self::run`], with a failure for a command that failed.
    fn succeed(&self, directory: &Path, arguments: &[&str]) -> Result<String, String> {
        let output = self.run(directory, arguments)?;
        if output.status.success() {
            return Ok(text(&output.stdout));
        }
        let name: Vec<&str> = arguments.iter().take(2).copied().collect();
        Err(format!("{} failed ({})", name.join(" "), output.status))
    }

    fn git(&self) -> Result<GitCommandRuntime, String> {
        GitCommandRuntime::for_repository(&self.root)
    }
}

/// `${XDG_CACHE_HOME:-$HOME/.cache}/larch/<name>`.
fn cache(name: &str) -> PathBuf {
    release_cache_root().with_file_name(name)
}

/// The candidate's own worktree.
fn release_worktree(version: &str) -> PathBuf {
    cache("release-worktree").join(format!("v{version}"))
}

/// The files of one release, beside its PR list.
struct Notes {
    directory: PathBuf,
}

impl Notes {
    fn beside(pr_list: &Path) -> Result<Self, String> {
        let list = fs::canonicalize(pr_list)
            .map_err(|error| format!("the PR list {} can't be read: {error}", pr_list.display()))?;
        let directory = list.parent().ok_or("the PR list has no directory")?;
        Ok(Self {
            directory: directory.to_path_buf(),
        })
    }

    /// The directory that `pr_list` names, whether or not the list is there.
    fn in_directory_of(pr_list: &Path) -> Result<Self, String> {
        let directory = pr_list.parent().ok_or("the PR list has no directory")?;
        let directory = if directory.as_os_str().is_empty() {
            Path::new(".")
        } else {
            directory
        };
        fs::canonicalize(directory)
            .map(|directory| Self { directory })
            .map_err(|error| format!("{} can't be read: {error}", directory.display()))
    }

    fn file(&self, name: &str) -> PathBuf {
        self.directory.join(name)
    }

    fn redacted(&self) -> PathBuf {
        self.file("notes.redacted.md")
    }

    fn require_redacted(&self) -> Result<String, String> {
        let notes = read(&self.redacted())?;
        if notes.is_empty() {
            return Err("redacted release notes are empty.".to_owned());
        }
        Ok(notes)
    }

    /// Redact `notes.md`, the temporary paths first and then the secrets.
    fn redact(&self) -> Step {
        let notes = read(&self.file("notes.md"))?;
        let redacted = redact_secrets_only(&redact_sensitive_paths(&notes));
        if redacted.is_empty() {
            return Err("redacted release notes are empty.".to_owned());
        }
        write(&self.redacted(), &redacted)
    }
}

fn checked_version(version: &str) -> Step {
    release_tag(version)
        .map(|_| ())
        .ok_or_else(|| "the version is not MAJOR.MINOR.PATCH".to_owned())
}

fn required(name: &str, value: &str) -> Step {
    if value.trim().is_empty() {
        return Err(format!("the {name} is empty."));
    }
    Ok(())
}

/// What `/release` was asked for, when every word is one it takes.
#[derive(Debug, Default, Eq, PartialEq)]
struct Flags {
    dry_run: bool,
    skip_approve: bool,
}

fn flags(arguments: &str) -> Result<Flags, String> {
    let mut found = Flags::default();
    let mut seen = Vec::new();
    let mut words = arguments.split_whitespace();
    while let Some(word) = words.next() {
        let (name, given) = ["--bump", "--repo"]
            .into_iter()
            .find_map(|name| Some((name, word.strip_prefix(name)?.strip_prefix('=')?)))
            .map_or((word, None), |(name, value)| (name, Some(value)));
        let option = match name {
            "--dry-run" => {
                found.dry_run = true;
                name
            }
            "--skip-approve" | "-s" => {
                found.skip_approve = true;
                "--skip-approve"
            }
            "--approve" | "-a" => {
                return Err("--approve and -a are retired. Use --skip-approve or -s.".to_owned());
            }
            "--bump" | "--repo" => {
                let value = given.or_else(|| words.next()).unwrap_or_default();
                // The words are the operator's text, so empty quotes stay in it.
                if value.trim_matches(['"', '\'']).is_empty() || value.starts_with('-') {
                    return Err(format!("{name} needs a value."));
                }
                if name == "--bump" && !matches!(value, "major" | "minor" | "patch") {
                    return Err("--bump takes major, minor or patch.".to_owned());
                }
                name
            }
            _ if word.starts_with("--lifecycle-parent-context") => {
                return Err("--lifecycle-parent-context must be the one leading pair.".to_owned());
            }
            _ => return Err(format!("{word} is not a flag of this skill.")),
        };
        if seen.contains(&option) {
            return Err(format!("{option} is there more than once."));
        }
        seen.push(option);
    }
    Ok(found)
}

/// Check the flags and start the lifecycle. A refused flag starts none.
pub fn begin(arguments: &str, parent_context: Option<&str>) -> ExitCode {
    let found = match flags(arguments) {
        Ok(found) => found,
        Err(error) => {
            let _shown = exit(Err(error));
            return ExitCode::from(2);
        }
    };
    println!("DRY_RUN={}", found.dry_run);
    println!("SKIP_APPROVE={}", found.skip_approve);
    exit(start_lifecycle(parent_context))
}

fn start_lifecycle(parent_context: Option<&str>) -> Step {
    let checkout = Checkout::current()?;
    let project = env::var("CLAUDE_PROJECT_DIR").unwrap_or_default();
    let root = if project.is_empty() {
        checkout.root.to_string_lossy().into_owned()
    } else {
        project
    };
    let mut command = vec!["run-log", "lifecycle-start", "--repo-root", &root];
    command.extend(["--skill", "release"]);
    if let Some(context) = parent_context.filter(|context| !context.is_empty()) {
        command.extend(["--lifecycle-parent-context", context]);
    }
    checkout.succeed(&checkout.root, &command).map(|_| ())
}

/// Put the checkout at `commit` and build the driver there.
///
/// The running driver goes first, so a refusal leaves none to run.
pub fn driver_source(commit: &str) -> Step {
    let checkout = Checkout::current()?;
    let driver = checkout.root.join("target/release/larch");
    if let Err(error) = fs::remove_file(&driver)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        return Err(format!("the old driver can't be removed: {error}"));
    }
    let git = checkout.git()?;
    git.runtime
        .block_on(
            git.git_cli()
                .fetch(main_fetch_request()?, &git.cancellation),
        )
        .map_err(|error| error.to_string())?;
    let repository = GixRepository::open(&checkout.root).map_err(|error| error.to_string())?;
    let resolve = |name: &str| {
        repository
            .resolve_revision(&Revision::new(name.as_bytes()))
            .map_err(|error| error.to_string())
    };
    let merged = resolve(&format!("{commit}^{{commit}}"))
        .ok()
        .filter(|commit| {
            resolve("refs/remotes/origin/main")
                .is_ok_and(|main| repository.is_ancestor(commit, &main).unwrap_or(false))
        });
    let Some(source) = merged.map(|commit| commit.to_hex()) else {
        return Err("the driver source is not a commit of origin/main.".to_owned());
    };
    let target = GitRef::new(&source).map_err(|error| error.to_string())?;
    git.runtime
        .block_on(git.git_cli().checkout(
            CheckoutRequest::DetachKeepingIgnored { target },
            &git.cancellation,
        ))
        .map_err(|error| {
            // What Git printed isn't repeated: a hook can print there too.
            format!("{error}. `git checkout --no-overwrite-ignore --detach {source}` shows the reason, such as a file in the way.")
        })?;
    require_committed_source(&checkout.root)?;
    let built = without_credentials(Command::new("make"), Needs::Nothing) // lint-subprocess-via-runner: ok the Makefile owns how the driver is built
        .args(["--silent", "release-driver"])
        .current_dir(&checkout.root)
        .status()
        .map_err(|error| format!("make can't be started: {error}"))?;
    if !built.success() || !driver.is_file() {
        return Err("the driver was not built.".to_owned());
    }
    println!("DRIVER_READY={commit}");
    Ok(())
}

/// Refuse a checkout whose files differ from its commit. Git reports neither an
/// ignored source file nor a change in a file that is assume-unchanged or
/// skip-worktree.
fn require_committed_source(root: &Path) -> Step {
    let status = whole_status(root)?;
    let ignored = status
        .ignored
        .iter()
        .any(|entry| entry.path.as_bytes().starts_with(b"crates/"));
    if status.is_dirty() || ignored {
        return Err(
            "the checkout has uncommitted changes, so its driver would not match the release."
                .to_owned(),
        );
    }
    if has_unchecked(&status) {
        return Err(
            "Git does not check every file for changes (git ls-files -v), so the driver might not match the release."
                .to_owned(),
        );
    }
    Ok(())
}

/// The repository and directory of `release prepare`, for the values not given.
/// A new directory is printed with the repository.
pub fn prepare_defaults(
    repository: Option<GitHubRepositoryRef>,
    out_dir: Option<PathBuf>,
) -> Result<(GitHubRepositoryRef, PathBuf), String> {
    let repository = if let Some(given) = repository {
        given
    } else {
        let slug = ambient_repo().unwrap_or_else(|| RELEASE_REPOSITORY.to_owned());
        repository_ref(&slug).map_err(|()| format!("{slug} is not a repository"))?
    };
    if let Some(out_dir) = out_dir {
        return Ok((repository, out_dir));
    }
    let directory = tempfile::Builder::new()
        .prefix("larch-release-")
        .tempdir()
        .map_err(|error| format!("the notes directory can't be made: {error}"))?
        .keep();
    let directory = fs::canonicalize(directory).map_err(|error| error.to_string())?;
    println!("REPO={}/{}", repository.owner(), repository.name());
    println!("NOTES_DIR={}", directory.display());
    Ok((repository, directory))
}

/// Redact the composed notes.
pub fn redact_notes(pr_list: &Path) -> Step {
    Notes::beside(pr_list)?.redact()
}

/// Commit the candidate in a worktree of its own, record it, and start the tests
/// on this Mac and the early build.
pub fn cut(candidate: &Candidate, baseline_tag: &str, release_sha: &str) -> Step {
    let version = &candidate.version;
    checked_version(version)?;
    required("baseline tag", baseline_tag)?;
    required("release SHA", release_sha)?;
    let checkout = Checkout::current()?;
    let notes = Notes::beside(&candidate.pr_list)?;
    let redacted = notes.require_redacted()?;
    let policy = ["release", "ensure-policy", "--repo", &candidate.repository];
    checkout.succeed(&checkout.root, &policy)?;

    let worktree = release_worktree(version);
    let git = checkout.git()?;
    let as_ref = |name: &str| GitRef::new(name).map_err(|error| error.to_string());
    let add = WorktreeRequest::Add {
        branch: Some(as_ref(&format!("release/v{version}"))?),
        detach: false,
        path: WorktreePath::new(worktree.clone()).map_err(|error| error.to_string())?,
        start_point: Some(as_ref(release_sha)?),
    };
    git.runtime
        .block_on(git.git_cli().worktree(add, &git.cancellation))
        .map_err(|error| error.to_string())?;
    println!("CANDIDATE_BRANCH_CREATED=true");

    // The record is complete only with its `.env` file, so that comes last.
    let record = cache("release-notes");
    let part = |suffix: &str| record.join(format!("v{version}{suffix}"));
    fs::create_dir_all(&record).map_err(|error| error.to_string())?;
    match fs::remove_file(part(".env")) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!("the old recovery record can't be removed: {error}"));
        }
        _ => {}
    }
    write(&part("-notes.redacted.md"), &redacted)?;
    write(&part("-prs.tsv"), &read(&candidate.pr_list)?)?;
    let source = format!("BASELINE_TAG={baseline_tag}\nRELEASE_SHA={release_sha}\n");
    write(&part(".env"), &source)?;

    checkout.succeed(&worktree, &["release", "set-version", version])?;
    let commit = commit_version(&worktree, version)?;
    println!("CANDIDATE_COMMITTED=true");

    let directory = notes.directory.to_string_lossy();
    let larch = checkout.root.join("scripts/larch.sh");
    let larch = larch.to_string_lossy();
    let start = |step: &str, budget: &str, verb: &str| {
        let job = ["bgjob", "start", "--step", step, "--tmpdir", &directory];
        let command = ["--budget-s", budget, "--", &larch, "release", verb];
        let words = [&job[..], &command, &["--commit", &commit]].concat();
        checkout.succeed(&checkout.root, &words)
    };
    if start("release-mac-tests", "7200", "mac-tests").is_err() {
        eprintln!(
            "**⚠ /release: the Mac tests did not start; run the start fence of `## Mac tests` with MAC_TESTS_COMMIT={commit}.**"
        );
    }
    if start("release-prebuild", "3600", "prebuild").is_err() {
        eprintln!(
            "**⚠ /release: the early build did not start; the asset build will start from scratch.**"
        );
    }
    Ok(())
}

/// Commit the version files of the release worktree. Returns the commit.
fn commit_version(worktree: &Path, version: &str) -> Result<String, String> {
    let git = GitCommandRuntime::for_repository(worktree)?;
    let cli = larch_adapters::GitCli::new(
        &git.runner,
        // The commit changes only version strings, and the PR's CI runs Clippy.
        git.policy.clone().with_skipped_hooks("cargo-clippy"),
    );
    let paths = [".claude-plugin/plugin.json", "Cargo.toml", "Cargo.lock"]
        .into_iter()
        .map(GitPath::new)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    let add = AddRequest {
        all: false,
        force: false,
        pathspec_from_file: None,
        pathspec_file_nul: false,
        paths,
    };
    let commit = CommitRequest {
        message: Some(CommitMessage::Literal(format!("Release v{version}").into())),
        amend: false,
        no_edit: false,
        allow_empty: false,
        only: false,
        pathspec_from_file: None,
        pathspec_file_nul: false,
        paths: Vec::new(),
    };
    git.runtime
        .block_on(async {
            cli.add(add, &git.cancellation).await?;
            cli.commit(commit, &git.cancellation).await
        })
        .map_err(|error| error.to_string())?;
    GixRepository::open(worktree)
        .and_then(|repository| repository.resolve_revision(&Revision::new("HEAD")))
        .map(|commit| commit.to_hex())
        .map_err(|error| error.to_string())
}

/// Open the candidate's PR, or find the one that is open.
pub fn open_pr(candidate: &Candidate) -> Step {
    checked_version(&candidate.version)?;
    let checkout = Checkout::current()?;
    let notes = Notes::beside(&candidate.pr_list)?;
    notes.require_redacted()?;
    let title = format!("Release v{}", candidate.version);
    let body = notes.redacted();
    let command = [
        "pr",
        "create",
        "--title",
        &title,
        "--body-file",
        &body.to_string_lossy(),
        "--repo",
        &candidate.repository,
    ];
    let worktree = release_worktree(&candidate.version);
    checkout.succeed(&worktree, &command).map(|_| ())
}

/// Merge the candidate once the tests on this Mac and its CI passed, never with the
/// admin bypass.
pub fn merge_candidate(candidate: &Candidate, pr: &str) -> Step {
    checked_version(&candidate.version)?;
    let checkout = Checkout::current()?;
    let notes = Notes::beside(&candidate.pr_list)?;
    let worktree = release_worktree(&candidate.version);
    release_mac_tests::require(
        &GixRepository::open(&worktree).map_err(|error| error.to_string())?,
        "HEAD",
    )?;
    let of_pr = ["--pr", pr, "--repo", &candidate.repository];
    let waited = checkout.succeed(&checkout.root, &[&["ci", "wait"], &of_pr[..]].concat())?;
    write(&notes.file("ci-wait.env"), &waited)?;
    let action = one_value(&waited, "ACTION")?;
    if !matches!(action.as_str(), "merge" | "already_merged") {
        return Err(format!(
            "the candidate's CI did not pass (ACTION={action})."
        ));
    }
    let merge = [&["merge", "pr"], &of_pr[..], &["--no-admin-fallback"]].concat();
    checkout.succeed(&worktree, &merge).map(|_| ())
}

/// Tag the merged commit's projection with a draft, and list the PRs that
/// merged during the run.
pub fn stage_candidate(candidate: &Candidate, pr: &str, baseline_tag: &str) -> Step {
    let checkout = Checkout::current()?;
    let notes = Notes::beside(&candidate.pr_list)?;
    notes.require_redacted()?;
    // A failed step leaves nothing that the asset step could take for its own.
    for name in ["stage.env", "reconcile-notes.env"] {
        write(&notes.file(name), "")?;
    }
    required("baseline tag", baseline_tag)?;
    let staged = stage(&checkout, &notes, candidate, pr)?;
    let source = one_value(&staged, "SOURCE_COMMIT")?;
    let list = candidate.pr_list.to_string_lossy();
    let directory = notes.directory.to_string_lossy();
    let reconciled = checkout.succeed(
        &checkout.root,
        &[
            "release",
            "reconcile-notes",
            "--repo",
            &candidate.repository,
            "--baseline-tag",
            baseline_tag,
            "--source-commit",
            &source,
            "--pr-list",
            &list,
            "--exclude-pr",
            pr,
            "--out-dir",
            &directory,
        ],
    )?;
    write(&notes.file("reconcile-notes.env"), &reconciled)
}

fn stage(
    checkout: &Checkout,
    notes: &Notes,
    candidate: &Candidate,
    pr: &str,
) -> Result<String, String> {
    let body = notes.redacted();
    let staged = checkout.succeed(
        &checkout.root,
        &[
            "release",
            "stage",
            "--version",
            &candidate.version,
            "--notes-file",
            &body.to_string_lossy(),
            "--repo",
            &candidate.repository,
            "--pr",
            pr,
        ],
    )?;
    one_value(&staged, "RELEASE_COMMIT")?;
    write(&notes.file("stage.env"), &staged)?;
    Ok(staged)
}

/// Take in the notes of PRs that merged during the run, then start the asset
/// build.
pub fn start_assets(candidate: &Candidate, pr: &str) -> Step {
    let version = &candidate.version;
    checked_version(version)?;
    let checkout = Checkout::current()?;
    let notes = Notes::beside(&candidate.pr_list)?;
    let mut commit = one_value(&read(&notes.file("stage.env"))?, "RELEASE_COMMIT")?;
    let reconciled = read(&notes.file("reconcile-notes.env"))?;
    let added: u64 = one_value(&reconciled, "ADDED_PR_COUNT")?
        .parse()
        .map_err(|_| "ADDED_PR_COUNT is not a number".to_owned())?;
    if added > 0 {
        let list = read(Path::new(&one_value(&reconciled, "PR_LIST_FILE")?))?;
        notes.redact()?;
        // The notes go first: after a failure in between, reconciliation lists
        // the PRs again.
        let record = cache("release-notes");
        fs::create_dir_all(&record).map_err(|error| error.to_string())?;
        let part = |suffix: &str| record.join(format!("v{version}{suffix}"));
        write(&part("-notes.redacted.md"), &notes.require_redacted()?)?;
        write(&part("-prs.tsv"), &list)?;
        commit = one_value(&stage(&checkout, &notes, candidate, pr)?, "RELEASE_COMMIT")?;
    }
    let directory = notes.directory.to_string_lossy();
    let larch = checkout.root.join("scripts/larch.sh");
    checkout
        .succeed(
            &checkout.root,
            &[
                "bgjob",
                "start",
                "--step",
                "release-assets",
                "--tmpdir",
                &directory,
                "--budget-s",
                "10800",
                "--",
                &larch.to_string_lossy(),
                "release",
                "build-assets",
                "--version",
                version,
                "--repo",
                &candidate.repository,
                "--source-commit",
                &commit,
            ],
        )
        .map(|_| ())
}

const RESTART_KEYS: [&str; 3] = [
    "MARKETPLACE_RECONCILED",
    "NEW_VERSION_INSTALLED",
    "RESTART_REQUIRED",
];

/// Refresh the local install. A failure is a warning, because the release is
/// out; only restart state that can't be recorded fails the step.
pub fn install_local(version: &str, current: &str, pr_list: Option<&Path>) -> Step {
    checked_version(version)?;
    let checkout = Checkout::current()?;
    let state = if let Some(Ok(notes)) = pr_list.map(Notes::in_directory_of) {
        Some(notes.file("release-step7.env"))
    } else {
        println!(
            "Warning: the directory of PR_LIST_FILE is unavailable; cannot write release-step7 restart state."
        );
        None
    };
    let find = [
        "upgrade-larch",
        "release-step7-root",
        "--current-version",
        current,
    ];
    let root = checkout
        .succeed(&checkout.root, &find)
        .and_then(|found| one_value(&found, "RESOLVED_ROOT"))
        .unwrap_or_default();
    let mut said = String::new();
    let mut upgraded = false;
    if root.is_empty() {
        println!(
            "Warning: no unambiguous installed larch cache root found; skipping the working-tree upgrade. Restart state remains all-false."
        );
    } else {
        println!(
            "Applying the just-released larch marketplace source through the working-tree upgrade driver..."
        );
        match upgrade(&checkout, version, &root) {
            Ok(output) => {
                said = text(&output.stdout) + &text(&output.stderr);
                upgraded = output.status.success();
            }
            Err(error) => println!("{}", SafeText::from_untrusted(error)),
        }
        if !upgraded {
            println!(
                "Warning: working-tree upgrade-larch failed during local install refresh; continuing to cleanup."
            );
        }
    }
    let [reconciled, installed, restart] = restart_values(&said, upgraded);
    let rows = format!(
        "{}={reconciled}\n{}={installed}\n{}={restart}\nRESOLVED_ROOT={root}\n",
        RESTART_KEYS[0], RESTART_KEYS[1], RESTART_KEYS[2],
    );
    state.map_or(Ok(()), |state| write(&state, &rows))
}

fn restart_values(said: &str, upgraded: bool) -> [bool; 3] {
    // A directory that is named in the output can hold any text.
    let says = |marker: &str| said.lines().any(|line| line == marker);
    let migrates = |line: &str| {
        line.starts_with("Already at latest stable larch release (")
            && line.contains("Migrating it to the runtime-only source and reinstalling")
    };
    let reconciled =
        says("LARCH_MARKETPLACE_RECONCILED=true") || (upgraded && said.lines().any(migrates));
    let installed = says("LARCH_NEW_VERSION_INSTALLED=true");
    let restart = reconciled || installed || says("LARCH_RESTART_REQUIRED=true");
    [reconciled, installed, restart]
}

fn upgrade(checkout: &Checkout, version: &str, root: &str) -> Result<Output, String> {
    // The bootstrap rejects a data path with a symlinked ancestor, as macOS's
    // `/var` and `/tmp` are.
    let temporary = env::var_os("TMPDIR").unwrap_or_else(|| "/tmp".into());
    let temporary = PathBuf::from(temporary);
    let data = Some(&temporary)
        .filter(|path| path.is_absolute())
        .and_then(|path| fs::canonicalize(path).ok())
        .filter(|path| path.is_dir())
        .ok_or_else(|| {
            format!(
                "TMPDIR ({}) is not an accessible absolute directory; cannot compose CLAUDE_PLUGIN_DATA for the upgrade driver.",
                temporary.display()
            )
        })?;
    checkout.run_with(
        &checkout.root,
        &["upgrade-larch", "run", "--plugin-root", root],
        &[
            ("LARCH_EXPECTED_STABLE_VERSION", Path::new(version)),
            ("CLAUDE_PLUGIN_DATA", &data.join("larch-plugin-data")),
        ],
    )
}

/// The commit that the release's local tag names, when the caller gave none.
pub fn tagged_commit(version: &str, given: Option<String>) -> Result<String, String> {
    if let Some(commit) = given {
        return Ok(commit);
    }
    let tag = release_tag(version).ok_or("the version is not MAJOR.MINOR.PATCH")?;
    let checkout = Checkout::current()?;
    GixRepository::open(&checkout.root)
        .and_then(|repository| {
            repository.resolve_revision(&Revision::new(
                format!("refs/tags/{tag}^{{commit}}").into_bytes(),
            ))
        })
        .map(|commit| commit.to_hex())
        .map_err(|error| format!("the tag {tag} can't be resolved: {error}"))
}

/// Print the restart state of the local install, all false when none was kept.
pub fn restart_state(pr_list: Option<&Path>) -> Step {
    let state = if let Some(Ok(notes)) = pr_list.map(Notes::in_directory_of) {
        notes.file("release-step7.env")
    } else {
        println!(
            "Warning: the directory of PR_LIST_FILE is unavailable; cannot read release-step7 restart state."
        );
        PathBuf::new()
    };
    let kept = if state.is_file() {
        Some(read(&state)?)
    } else {
        None
    };
    for key in RESTART_KEYS {
        let value = kept
            .as_deref()
            .map_or_else(|| Ok("false".to_owned()), |kept| one_value(kept, key))?;
        println!("{key}={value}");
    }
    Ok(())
}

/// Remove the release worktree, then its branch. Either failure is a warning.
pub fn clean_up(version: &str) -> Step {
    checked_version(version)?;
    let checkout = Checkout::current()?;
    let worktree = release_worktree(version);
    let git = checkout.git()?;
    let remove = WorktreeRequest::Remove {
        force: false,
        path: WorktreePath::new(worktree.clone()).map_err(|error| error.to_string())?,
    };
    let removed = git
        .runtime
        .block_on(git.git_cli().worktree(remove, &Cancellation::new()));
    if let Err(error) = removed {
        eprintln!(
            "**⚠ /release: the release worktree {} was not removed: {}**",
            worktree.display(),
            SafeText::from_untrusted(error.to_string())
        );
    }
    let branch = format!("release/v{version}");
    let cleanup = ["session", "local-cleanup", "--branch", &branch];
    let output = checkout.run(&checkout.root, &cleanup)?;
    println!("CLEANUP_RC={}", output.status.code().unwrap_or(1));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Flags, flags, one_value, restart_values};

    #[test]
    fn a_value_is_there_exactly_once() {
        assert_eq!(one_value("A=1\nAB=2\n", "A").as_deref(), Ok("1"));
        for (text, reason) in [
            ("B=1\n", "A is missing"),
            ("A=\n", "A is empty"),
            ("A=1\nA=1\n", "A is there more than once"),
        ] {
            assert_eq!(one_value(text, "A"), Err(reason.to_owned()));
        }
    }

    #[test]
    fn only_known_flags_are_taken() {
        let both = Flags {
            dry_run: true,
            skip_approve: true,
        };
        assert_eq!(flags("--dry-run --bump minor -s --repo a/b"), Ok(both));
        for (given, skip_approve) in [
            ("--skip-approve", true),
            ("--bump minor -s", true),
            ("", false),
        ] {
            let expected = Flags {
                skip_approve,
                ..Flags::default()
            };
            assert_eq!(flags(given), Ok(expected), "{given}");
        }
        for bump in ["major", "minor", "patch"] {
            let given = format!("--bump={bump} --repo=a/b");
            assert_eq!(flags(&given), Ok(Flags::default()));
        }
        for refused in [
            "-a",
            "--approve",
            "--bump",
            "--bump --dry-run",
            "--bump=",
            "--bump \"\"",
            "--bump huge",
            "--bump=huge",
            "--repo",
            "--repo=",
            "--repo ''",
            "--repo=-s",
            "--bump minor --bump=minor",
            "--repo a/b --repo c/d",
            "--repo a/b --repo=c/d",
            "--dry-run --dry-run",
            "--skip-approve -s",
            "--fast",
            "--bump minor --lifecycle-parent-context /tmp/context",
            "now",
        ] {
            assert!(flags(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn a_new_version_or_source_needs_a_restart() {
        let migrated = "Already at latest stable larch release (1.0.0), but the marketplace still uses the legacy source. Migrating it to the runtime-only source and reinstalling...";
        for (said, upgraded, expected) in [
            ("", true, [false, false, false]),
            (migrated, true, [true, false, true]),
            (migrated, false, [false, false, false]),
            (
                "LARCH_MARKETPLACE_RECONCILED=true",
                false,
                [true, false, true],
            ),
            (
                "LARCH_NEW_VERSION_INSTALLED=true",
                false,
                [false, true, true],
            ),
            ("LARCH_RESTART_REQUIRED=true", true, [false, false, true]),
            (
                "  project scope, /Migrating it to the runtime-only source and reinstalling/LARCH_RESTART_REQUIRED=true: 1 -> 1",
                true,
                [false, false, false],
            ),
        ] {
            assert_eq!(restart_values(said, upgraded), expected, "{said}");
        }
    }
}
