//! Black-box parity fixtures for migrated Git branch/ref commands.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command as StdCommand,
};

#[cfg(unix)]
use std::{
    io::Read as _,
    process::Stdio,
    thread,
    time::{Duration, Instant},
};
#[cfg(unix)]
use wait_timeout::ChildExt as _;

use assert_cmd::Command;
use larch_test_support::{
    ExecutionSnapshot, ExitClass, GitFixture, GitRepository, RunFolder, SemanticSnapshot, git,
    installed_git, prepared,
};
use predicates::prelude::PredicateBooleanExt as _;

fn larch() -> Command {
    Command::cargo_bin("larch").expect("larch binary should build")
}

/// A repository `repo` with one commit on `main`.
fn repository() -> (RunFolder, PathBuf) {
    let (folder, ()) = prepared("main", init_repo);
    let repo = folder.path().join("repo");
    (folder, repo)
}

/// The same, with `main` published to the bare `origin.git`.
fn published() -> (RunFolder, PathBuf) {
    let (folder, ()) = prepared("published", |root| {
        init_repo(root);
        let repo = root.join("repo");
        let bare = add_bare_origin(root, &repo);
        installed_git(&repo, &["push", "-u", "origin", "main"]);
        installed_git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    });
    let repo = folder.path().join("repo");
    (folder, repo)
}

fn init_repo(root: &Path) {
    let repo = root.join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    installed_git(&repo, &["init", "-b", "main"]);
    installed_git(&repo, &["config", "user.email", "test@example.com"]);
    installed_git(&repo, &["config", "user.name", "Test"]);
    fs::write(repo.join("file.txt"), "base\n").expect("write file");
    installed_git(&repo, &["add", "file.txt"]);
    installed_git(&repo, &["commit", "-m", "init"]);
}

fn add_bare_origin(root: &Path, repo: &Path) -> PathBuf {
    let bare = root.join("origin.git");
    git(root, &["init", "--bare", "origin.git"]);
    git(
        repo,
        &["remote", "add", "origin", bare.to_str().expect("bare path")],
    );
    bare
}

/// Write `file.txt` and commit it.
fn commit_file(repo: &Path, contents: &str, message: &str) {
    fs::write(repo.join("file.txt"), contents).expect("write file");
    git(repo, &["add", "file.txt"]);
    git(repo, &["commit", "-m", message]);
}

#[test]
fn push_branch_uses_an_explicit_destination_and_sets_upstream() {
    let (temp, repo) = repository();
    let bare = add_bare_origin(temp.path(), &repo);
    git(&repo, &["checkout", "-b", "feature/push"]);

    larch()
        .args(["push", "branch"])
        .current_dir(&repo)
        .assert()
        .code(0)
        .stdout("BRANCH=feature/push\n")
        .stderr("");

    let remote = StdCommand::new("git")
        .args([
            "--git-dir",
            bare.to_str().expect("bare path"),
            "rev-parse",
            "refs/heads/feature/push",
        ])
        .output()
        .expect("read remote ref");
    assert!(remote.status.success());
}

#[test]
fn push_branch_refuses_dirty_and_detached_worktrees() {
    let (temp, repo) = repository();
    add_bare_origin(temp.path(), &repo);
    fs::write(repo.join("dirty.txt"), "dirty\n").expect("dirty write");
    larch()
        .args(["push", "branch"])
        .current_dir(&repo)
        .assert()
        .code(1)
        .stderr("uncommitted working-tree changes detected before push\n");
    fs::remove_file(repo.join("dirty.txt")).expect("remove dirty file");
    git(&repo, &["checkout", "--detach", "HEAD"]);
    larch()
        .args(["push", "branch"])
        .current_dir(&repo)
        .assert()
        .code(1)
        .stderr("git-push.sh: not on a named branch\n");
}

#[test]
fn push_commands_preserve_the_original_branch_guard_and_force_failure_envelopes() {
    let (temp, repo) = repository();
    add_bare_origin(temp.path(), &repo);
    let state = temp.path().join("ship-pr-state.sh");
    fs::write(&state, "BRANCH_NAME=main\nORIGINAL_BRANCH_FORBIDDEN=true\n").expect("write state");

    larch()
        .args(["push", "branch"])
        .env("SHIP_PR_STATE_FILE", &state)
        .current_dir(&repo)
        .assert()
        .code(1)
        .stderr("refusing commit or push on forbidden original branch: main\n");
    larch()
        .args(["push", "force"])
        .env("SHIP_PR_STATE_FILE", &state)
        .current_dir(&repo)
        .assert()
        .code(2)
        .stdout("BRANCH=main\nPUSHED=false\nSTATUS=branch_mismatch\n")
        .stderr("");

    git(&repo, &["checkout", "--detach", "HEAD"]);
    larch()
        .args(["push", "force"])
        .current_dir(&repo)
        .assert()
        .code(2)
        .stdout("PUSHED=false\nSTATUS=detached_head\n")
        .stderr("git-force-push.sh: not on a named branch\n");
}

#[test]
fn force_push_reports_a_successful_leased_update() {
    let (temp, repo) = repository();
    add_bare_origin(temp.path(), &repo);
    larch()
        .args(["push", "branch"])
        .current_dir(&repo)
        .assert()
        .success();
    let expected_remote_oid = StdCommand::new("git")
        .args(["rev-parse", "origin/main"])
        .current_dir(&repo)
        .output()
        .expect("read remote oid");
    assert!(expected_remote_oid.status.success());
    let expected_remote_oid = String::from_utf8(expected_remote_oid.stdout)
        .expect("remote oid is utf-8")
        .trim()
        .to_owned();
    commit_file(&repo, "changed\n", "changed");
    larch()
        .args([
            "push",
            "force",
            "--expected-remote-oid",
            expected_remote_oid.as_str(),
        ])
        .current_dir(&repo)
        .assert()
        .code(0)
        .stdout("BRANCH=main\nPUSHED=true\nSTATUS=pushed\n")
        .stderr("");
}

#[test]
fn push_network_failures_preserve_the_command_contracts() {
    let (_temp, repo) = repository();

    larch()
        .args(["push", "branch", "--unexpected"])
        .current_dir(&repo)
        .assert()
        .code(1)
        .stderr("git-push.sh: unknown argument: --unexpected\n");
    larch()
        .args(["push", "force", "--expected-remote-oid", "bad oid"])
        .current_dir(&repo)
        .assert()
        .code(2)
        .stdout("BRANCH=main\nPUSHED=false\nSTATUS=invalid_expected_remote_oid\n");

    fs::write(repo.join("dirty.txt"), "dirty\n").expect("dirty write");
    larch()
        .args(["push", "force"])
        .current_dir(&repo)
        .assert()
        .code(1)
        .stdout("BRANCH=main\nPUSHED=false\nSTATUS=dirty_worktree\n")
        .stderr("");
    fs::remove_file(repo.join("dirty.txt")).expect("remove dirty file");

    larch()
        .env("LARCH_TEST_PUSH_WITHOUT_PAUSE", "1")
        .args(["push", "branch"])
        .current_dir(&repo)
        .assert()
        .code(128)
        .stdout("BRANCH=main\n");
    larch()
        .env("LARCH_TEST_PUSH_WITHOUT_PAUSE", "1")
        .args(["push", "force"])
        .current_dir(&repo)
        .assert()
        .code(1)
        .stdout("BRANCH=main\nPUSHED=false\nSTATUS=diverged_retry_failed\n");
}

#[test]
fn current_branch_emits_branch_on_named_head() {
    let (_temp, repo) = repository();
    git(&repo, &["checkout", "-b", "feature/x"]);

    larch()
        .args(["git", "current-branch"])
        .current_dir(&repo)
        .assert()
        .code(0)
        .stdout("BRANCH=feature/x\n")
        .stderr("");
}

#[test]
fn current_branch_fails_when_detached() {
    let (_temp, repo) = repository();
    git(&repo, &["checkout", "--detach", "HEAD"]);

    larch()
        .args(["git", "current-branch"])
        .current_dir(&repo)
        .assert()
        .code(1)
        .stdout("")
        .stderr("git-current-branch.sh: not on a named branch (detached HEAD or not a git repo)\n");
}

#[test]
fn current_branch_emits_branch_when_unborn() {
    let temp = RunFolder::new();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    git(&repo, &["init", "-b", "unborn-topic"]);

    larch()
        .args(["git", "current-branch"])
        .current_dir(&repo)
        .assert()
        .code(0)
        .stdout("BRANCH=unborn-topic\n")
        .stderr("");
}

#[test]
fn branch_info_emits_head_and_branch() {
    let (_temp, repo) = repository();
    git(&repo, &["checkout", "-b", "topic"]);

    let output = larch()
        .args(["git", "branch-info"])
        .current_dir(&repo)
        .output()
        .expect("branch-info should run");
    assert!(output.status.success());
    assert_eq!(output.stderr, [] as [u8; 0]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("HEAD_SHA="));
    assert!(stdout.contains("CURRENT_BRANCH=topic\n"));
}

#[test]
fn branch_info_allows_detached_with_empty_branch() {
    let (_temp, repo) = repository();
    git(&repo, &["checkout", "--detach", "HEAD"]);

    let output = larch()
        .args(["git", "branch-info"])
        .current_dir(&repo)
        .output()
        .expect("branch-info should run");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("HEAD_SHA="));
    assert!(stdout.contains("CURRENT_BRANCH=\n"));
}

#[test]
fn count_commits_reports_zero_on_main_without_origin() {
    let (_temp, repo) = repository();

    larch()
        .args(["git", "count-commits"])
        .current_dir(&repo)
        .assert()
        .code(0)
        .stdout("0\n")
        .stderr("");
}

#[test]
fn count_commits_missing_main_ref_warns_and_writes_status() {
    let temp = RunFolder::new();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    git(&repo, &["init", "-b", "topic"]);
    commit_file(&repo, "base\n", "init");
    let status = temp.path().join("status.txt");

    larch()
        .args(["git", "count-commits"])
        .current_dir(&repo)
        .env("COUNT_COMMITS_STATUS_FILE", &status)
        .assert()
        .code(0)
        .stdout("0\n")
        .stderr(
            "WARN: lib-count-commits.sh: neither local 'main' nor 'origin/main' exists; cannot determine commit base. Returning 0.\n",
        );
    assert_eq!(
        fs::read_to_string(status).expect("status"),
        "missing_main_ref\n"
    );
}

#[test]
fn count_commits_counts_commits_ahead_of_main() {
    let (_temp, repo) = repository();
    git(&repo, &["checkout", "-b", "feature"]);
    commit_file(&repo, "change\n", "change");

    larch()
        .args(["git", "count-commits"])
        .current_dir(&repo)
        .assert()
        .code(0)
        .stdout("1\n")
        .stderr("");
}

#[test]
fn count_commits_writes_status_file_when_configured() {
    let (temp, repo) = repository();
    let status = temp.path().join("status.txt");

    larch()
        .args(["git", "count-commits"])
        .current_dir(&repo)
        .env("COUNT_COMMITS_STATUS_FILE", &status)
        .assert()
        .code(0)
        .stdout("0\n");
    assert_eq!(fs::read_to_string(status).expect("status"), "ok\n");
}

#[test]
fn show_stage_reads_conflict_ours_blob() {
    let (_temp, repo) = repository();
    git(&repo, &["checkout", "-b", "feature"]);
    commit_file(&repo, "feature\n", "feature");
    git(&repo, &["checkout", "main"]);
    commit_file(&repo, "main\n", "main");
    let merge = StdCommand::new("git")
        .args(["merge", "feature"])
        .current_dir(&repo)
        .status()
        .expect("merge");
    assert!(!merge.success(), "merge should conflict");

    larch()
        .args(["git", "show-stage", "--stage", "2", "--file", "file.txt"])
        .current_dir(&repo)
        .assert()
        .code(0)
        .stdout("main\n")
        .stderr("");

    larch()
        .args(["git", "show-stage", "--stage", "3", "--file", "file.txt"])
        .current_dir(&repo)
        .assert()
        .code(0)
        .stdout("feature\n")
        .stderr("");
}

#[test]
fn show_stage_missing_stage_exits_nonzero() {
    let (_temp, repo) = repository();

    larch()
        .args(["git", "show-stage", "--stage", "2", "--file", "file.txt"])
        .current_dir(&repo)
        .assert()
        .code(128)
        .stdout("");
}

#[test]
fn check_remote_branch_reports_present_for_local_path_remote() {
    let (_temp, repo) = published();
    git(&repo, &["checkout", "-b", "feat"]);
    commit_file(&repo, "feat\n", "feat");
    git(&repo, &["push", "-u", "origin", "feat"]);

    larch()
        .args(["git", "check-remote-branch", "--branch", "feat"])
        .current_dir(&repo)
        .assert()
        .code(0)
        .stdout("STATE=present\nRC=0\n")
        .stderr("");

    larch()
        .args(["git", "check-remote-branch", "--branch", "missing"])
        .current_dir(&repo)
        .assert()
        .code(0)
        .stdout("STATE=absent\nRC=2\n")
        .stderr("");
}

#[test]
fn check_main_sync_covers_in_sync_non_main_and_missing_remote_ref() {
    let (temp, repo) = published();

    larch()
        .args(["git", "check-main-sync"])
        .current_dir(&repo)
        .assert()
        .code(0)
        .stdout("SYNC_STATUS=ok\nAHEAD_COUNT=0\n")
        .stderr("");

    larch()
        .args(["git", "sync-local-main"])
        .current_dir(&repo)
        .assert()
        .code(1)
        .stdout("")
        .stderr("cli.py git sync-local-main: refusing to update local 'main' while checked out on main\n");

    git(&repo, &["checkout", "-b", "feature"]);
    larch()
        .args(["git", "check-main-sync"])
        .current_dir(&repo)
        .assert()
        .code(0)
        .stdout("SYNC_STATUS=not-main\n")
        .stderr("");

    let linked = temp.path().join("linked");
    installed_git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "linked-feature",
            linked.to_str().expect("linked path"),
        ],
    );
    larch()
        .args(["git", "check-main-sync"])
        .current_dir(&linked)
        .assert()
        .code(0)
        .stdout("SYNC_STATUS=not-main\n")
        .stderr("");

    let (_no_remote, no_remote) = repository();
    larch()
        .args(["git", "check-main-sync"])
        .current_dir(&no_remote)
        .assert()
        .code(2)
        .stdout("SYNC_STATUS=probe-error\nERROR=git rev-list failed or produced empty output (exit 128)\n")
        .stderr("");
}

#[test]
fn check_main_sync_blocks_all_ahead_commits() {
    let (_temp, repo) = published();
    commit_file(&repo, "real change\n", "feat: real change");

    larch()
        .args(["git", "check-main-sync"])
        .current_dir(&repo)
        .assert()
        .code(1)
        .stdout(predicates::str::contains(
            "SYNC_STATUS=blocked\nAHEAD_COUNT=1\n",
        ))
        .stderr("");
}

#[test]
fn sync_local_main_updates_a_feature_checkout() {
    let (temp, repo) = published();
    let updater = temp.path().join("updater");
    git(
        temp.path(),
        &[
            "clone",
            temp.path().join("origin.git").to_str().expect("bare path"),
            updater.to_str().expect("updater path"),
        ],
    );
    commit_file(&updater, "advanced\n", "advance main");
    git(&updater, &["push", "origin", "main"]);
    git(
        &repo,
        &[
            "fetch",
            "origin",
            "+refs/heads/main:refs/remotes/origin/main",
        ],
    );
    git(&repo, &["checkout", "-b", "feature"]);

    larch()
        .args(["git", "sync-local-main"])
        .current_dir(&repo)
        .assert()
        .code(0)
        .stdout("RESULT=updated\n")
        .stderr("");
    assert_eq!(
        StdCommand::new("git")
            .args(["rev-parse", "main"])
            .current_dir(&repo)
            .output()
            .expect("local main")
            .stdout,
        StdCommand::new("git")
            .args(["rev-parse", "origin/main"])
            .current_dir(&repo)
            .output()
            .expect("remote main")
            .stdout
    );
    installed_git(&repo, &["fsck", "--full", "--no-dangling"]);
}

#[test]
fn sync_local_main_reports_noop_absence_and_argument_failures() {
    let (temp, repo) = published();
    git(&repo, &["checkout", "-b", "feature"]);

    larch()
        .args(["git", "sync-local-main"])
        .current_dir(&repo)
        .assert()
        .success()
        .stdout("RESULT=already_current\n")
        .stderr("");
    larch()
        .args(["git", "sync-local-main", "--unknown"])
        .current_dir(&repo)
        .assert()
        .code(1)
        .stdout("")
        .stderr("cli.py git sync-local-main: unknown argument\n");
    larch()
        .args(["git", "sync-local-main"])
        .current_dir(temp.path())
        .assert()
        .success()
        .stdout("RESULT=absent\n")
        .stderr("");
}

#[test]
fn git_command_argument_and_remote_probe_failures_are_stable() {
    let (_temp, repo) = repository();

    larch()
        .args(["git", "check-main-sync", "--unexpected"])
        .current_dir(&repo)
        .assert()
        .code(2)
        .stdout("")
        .stderr("check-main-sync.sh: unknown flag: --unexpected\n");
    larch()
        .args(["git", "current-branch", "--unexpected"])
        .current_dir(&repo)
        .assert()
        .code(1)
        .stdout("")
        .stderr("git-current-branch.sh: unknown argument: --unexpected\n");
    larch()
        .args(["git", "branch-info", "--unexpected"])
        .current_dir(&repo)
        .assert()
        .code(1)
        .stdout("")
        .stderr("git-branch-info.sh: unknown argument: --unexpected\n");
    larch()
        .args(["git", "show-stage", "--stage", "4", "--file", "file.txt"])
        .current_dir(&repo)
        .assert()
        .code(1)
        .stdout("")
        .stderr("git-show-stage.sh: --stage must be 1, 2, or 3 (got: 4)\n");
    larch()
        .args(["git", "check-remote-branch", "--branch"])
        .current_dir(&repo)
        .assert()
        .success()
        .stdout("STATE=error\nRC=1\nERROR=--branch is required\n")
        .stderr("");
    larch()
        .args([
            "git",
            "check-remote-branch",
            "--branch",
            "main",
            "--remote",
            "origin:x",
        ])
        .current_dir(&repo)
        .assert()
        .success()
        .stdout("STATE=error\nRC=1\nERROR=invalid remote name\n")
        .stderr("");
}

fn git_stdout(cwd: &Path, args: &[&str]) -> String {
    let output = StdCommand::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git should run");
    assert!(output.status.success(), "git {args:?} failed");
    String::from_utf8(output.stdout).expect("git stdout should be UTF-8")
}

#[test]
fn stage_requires_at_least_one_path() {
    larch()
        .args(["git", "stage"])
        .assert()
        .code(1)
        .stdout("")
        .stderr(
            "git-stage.sh: at least one file argument is required\nusage: git-stage.sh <file> [<file> ...]\n",
        );
}

#[test]
fn commit_requires_a_nonempty_message() {
    larch()
        .args(["git", "commit", "-m", "  "])
        .assert()
        .code(1)
        .stdout("")
        .stderr("git-commit.sh: commit message must be non-empty\n");
}

#[test]
fn missing_git_preserves_command_not_found_exit_class() {
    let (_temp, repo) = repository();
    fs::write(repo.join("file.txt"), "changed\n").expect("write");

    larch()
        .args(["git", "stage", "file.txt"])
        .env("PATH", "")
        .current_dir(&repo)
        .assert()
        .code(127)
        .stderr(predicates::str::contains("cannot spawn external process"));
}

#[test]
fn stage_commit_and_amend_add_preserve_public_behavior() {
    let (_temp, repo) = repository();
    let spaced = repo.join("space name.txt");
    fs::write(&spaced, "first\n").expect("write spaced path");

    larch()
        .args(["git", "stage", "space name.txt"])
        .current_dir(&repo)
        .assert()
        .success();
    larch()
        .args(["git", "commit", "-m", "add spaced path"])
        .current_dir(&repo)
        .assert()
        .success();

    let message = git_stdout(&repo, &["log", "-1", "--format=%B"]);
    assert!(message.starts_with("add spaced path\n"));
    assert!(message.contains("Co-Authored-By: Claude Code <noreply@anthropic.com>"));
    let before = git_stdout(&repo, &["rev-list", "--count", "HEAD"]);

    fs::write(&spaced, "amended\n").expect("rewrite spaced path");
    larch()
        .args(["git", "amend-add", "space name.txt"])
        .current_dir(&repo)
        .assert()
        .success();

    assert_eq!(git_stdout(&repo, &["rev-list", "--count", "HEAD"]), before);
    assert_eq!(
        git_stdout(&repo, &["show", "HEAD:space name.txt"]),
        "amended\n"
    );
}

#[test]
fn commit_matches_the_shared_semantic_snapshot_oracle() {
    let baseline = GitRepository::builder(GitFixture::Changes)
        .build()
        .expect("baseline fixture");
    let candidate = GitRepository::builder(GitFixture::Changes)
        .build()
        .expect("candidate fixture");
    git(candidate.root(), &["config", "user.name", "Larch Fixture"]);
    git(
        candidate.root(),
        &["config", "user.email", "fixture@example.invalid"],
    );
    git(candidate.root(), &["config", "commit.gpgSign", "false"]);
    let baseline_result = baseline
        .git(["commit", "--no-gpg-sign", "-m", "semantic parity"])
        .expect("baseline commit");
    assert!(baseline_result.success());

    larch()
        .args(["git", "commit", "--no-trailer", "-m", "semantic parity"])
        .current_dir(candidate.root())
        .assert()
        .success();

    let baseline_snapshot = SemanticSnapshot::capture(&baseline, ExecutionSnapshot::success())
        .expect("baseline snapshot");
    let candidate_snapshot = SemanticSnapshot::capture(&candidate, ExecutionSnapshot::success())
        .expect("candidate snapshot");
    assert_eq!(candidate_snapshot.index, baseline_snapshot.index);
    assert_eq!(
        candidate_snapshot.index_flags,
        baseline_snapshot.index_flags
    );
    assert_eq!(candidate_snapshot.untracked, baseline_snapshot.untracked);
    assert_eq!(candidate_snapshot.ignored, baseline_snapshot.ignored);
    assert_eq!(candidate_snapshot.worktree, baseline_snapshot.worktree);
    assert_eq!(
        candidate_snapshot.operation_state,
        baseline_snapshot.operation_state
    );
    assert_eq!(
        candidate_snapshot.transcripts,
        baseline_snapshot.transcripts
    );
    assert_eq!(candidate_snapshot.fsck, baseline_snapshot.fsck);
    assert_eq!(candidate_snapshot.refs.exit_class, ExitClass::Success);
    assert_eq!(candidate_snapshot.reflogs.exit_class, ExitClass::Success);
}

#[test]
fn commit_no_trailer_does_not_add_the_default_trailer() {
    let (_temp, repo) = repository();
    fs::write(repo.join("file.txt"), "changed\n").expect("write");

    larch()
        .args(["git", "commit", "--no-trailer", "-m", "plain", "file.txt"])
        .current_dir(&repo)
        .assert()
        .success();

    assert_eq!(
        git_stdout(&repo, &["log", "-1", "--format=%B"]),
        "plain\n\n"
    );
}

#[test]
fn pathspec_file_nul_without_a_pathspec_file_remains_a_noop_flag() {
    let (_temp, repo) = repository();
    fs::write(repo.join("file.txt"), "changed\n").expect("write");

    larch()
        .args([
            "git",
            "commit",
            "--pathspec-file-nul",
            "-m",
            "compatible",
            "file.txt",
        ])
        .current_dir(&repo)
        .assert()
        .success();

    assert_eq!(
        git_stdout(&repo, &["log", "-1", "--format=%s"]),
        "compatible\n"
    );
}

#[test]
fn nul_pathspec_only_commit_preserves_unrelated_staged_content() {
    let (temp, repo) = repository();
    fs::write(repo.join("staged.txt"), "base\n").expect("write");
    fs::create_dir(repo.join("dir with space")).expect("mkdir");
    fs::write(repo.join("dir with space/new file.txt"), "base\n").expect("write");
    git(&repo, &["add", "staged.txt", "dir with space/new file.txt"]);
    git(&repo, &["commit", "-m", "more base"]);

    fs::write(repo.join("staged.txt"), "unrelated staged\n").expect("write");
    git(&repo, &["add", "staged.txt"]);
    fs::write(repo.join("dir with space/new file.txt"), "selected\n").expect("write");
    let pathspec = temp.path().join("paths.nul");
    fs::write(&pathspec, b"dir with space/new file.txt\0").expect("pathspec");

    larch()
        .args([
            "git",
            "commit",
            "--only",
            "--pathspec-from-file",
            pathspec.to_str().expect("UTF-8 pathspec"),
            "--pathspec-file-nul",
            "-m",
            "selected only",
        ])
        .current_dir(&repo)
        .assert()
        .success();

    assert_eq!(
        git_stdout(&repo, &["show", "--name-only", "--format=", "HEAD"]),
        "dir with space/new file.txt\n"
    );
    assert_eq!(
        git_stdout(&repo, &["diff", "--cached", "--name-only"]),
        "staged.txt\n"
    );
}

#[test]
fn zero_byte_index_lock_is_removed_and_the_stage_retries_once() {
    let (_temp, repo) = repository();
    fs::write(repo.join("file.txt"), "changed\n").expect("write");
    let lock = repo.join(".git/index.lock");
    fs::write(&lock, b"").expect("stale lock");

    larch()
        .args(["git", "stage", "file.txt"])
        .current_dir(&repo)
        .assert()
        .success()
        .stderr(
            predicates::str::contains("removed stale .git/index.lock")
                .and(predicates::str::contains("retrying git command once")),
        );

    assert!(!lock.exists());
    assert_eq!(
        git_stdout(&repo, &["diff", "--cached", "--name-only"]),
        "file.txt\n"
    );
}

/// On a loaded Mac `lsof` ran past its time limit, so the stale lock stayed
/// (#10028).
#[test]
#[cfg(target_os = "macos")]
fn a_stale_index_lock_is_removed_without_lsof() {

    let (temp, repo) = repository();
    fs::write(repo.join("file.txt"), "changed\n").expect("write");
    let lock = repo.join(".git/index.lock");
    fs::write(&lock, b"").expect("stale lock");
    let bin = temp.path().join("bin");
    fs::create_dir(&bin).expect("bin");
    let lsof = bin.join("lsof");
    larch_test_support::write_program(&lsof, "#!/bin/sh\necho 'no answer' >&2\nexit 1\n");
    let path = std::env::var("PATH").expect("PATH");

    larch()
        .args(["git", "stage", "file.txt"])
        .env("PATH", format!("{}:{path}", bin.display()))
        .current_dir(&repo)
        .assert()
        .success()
        .stderr(predicates::str::contains("removed stale .git/index.lock"));

    assert!(!lock.exists());
}

#[test]
fn nonempty_index_lock_is_never_removed() {
    let (_temp, repo) = repository();
    fs::write(repo.join("file.txt"), "changed\n").expect("write");
    let lock = repo.join(".git/index.lock");
    fs::write(&lock, b"owned").expect("live-shaped lock");

    larch()
        .args(["git", "stage", "file.txt"])
        .current_dir(&repo)
        .assert()
        .failure()
        .stderr(predicates::str::contains("non-empty lock"));

    assert_eq!(fs::read(&lock).expect("lock retained"), b"owned");
}

#[test]
#[cfg(unix)]
fn live_zero_byte_index_lock_is_never_removed() {
    let (_temp, repo) = repository();
    fs::write(repo.join("file.txt"), "changed\n").expect("write");
    let lock = repo.join(".git/index.lock");
    let mut holder = StdCommand::new("sh")
        .args(["-c", "exec 3>\"$1\"; printf x; read _", "holder"])
        .arg(&lock)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("lock holder");
    let mut ready = [0_u8; 1];
    holder
        .stdout
        .as_mut()
        .expect("holder stdout")
        .read_exact(&mut ready)
        .expect("holder ready");

    larch()
        .args(["git", "stage", "file.txt"])
        .current_dir(&repo)
        .assert()
        .failure()
        .stderr(predicates::str::contains("lock held by process"));

    assert!(lock.exists());
    holder.kill().expect("stop holder");
    holder.wait().expect("reap holder");
}

#[test]
fn protected_original_branch_refuses_staging() {
    let (temp, repo) = repository();
    fs::write(repo.join("file.txt"), "changed\n").expect("write");
    let state = temp.path().join("ship-pr-state.sh");
    fs::write(&state, "ORIGINAL_BRANCH_FORBIDDEN=true\nBRANCH_NAME=main\n").expect("state");

    larch()
        .args(["git", "stage", "file.txt"])
        .env("SHIP_PR_STATE_FILE", &state)
        .current_dir(&repo)
        .assert()
        .code(1)
        .stderr("refusing commit or push on forbidden original branch: main\n");

    assert_eq!(git_stdout(&repo, &["diff", "--cached", "--name-only"]), "");
}

#[test]
#[cfg(unix)]
fn rejected_pre_commit_hook_preserves_git_stderr_and_exit() {

    let (_temp, repo) = repository();
    fs::write(repo.join("file.txt"), "changed\n").expect("write");
    let hook = repo.join(".git/hooks/pre-commit");
    fs::create_dir_all(repo.join(".git/hooks")).expect("hooks");
    larch_test_support::write_program(&hook, "#!/bin/sh\necho hook-rejected >&2\nexit 1\n");

    larch()
        .args(["git", "commit", "-m", "blocked", "file.txt"])
        .current_dir(&repo)
        .assert()
        .code(1)
        .stderr(predicates::str::contains("hook-rejected"));

    assert_eq!(git_stdout(&repo, &["log", "-1", "--format=%s"]), "init\n");
}

#[test]
#[cfg(unix)]
fn interrupted_commit_cleans_up_children_and_temporary_message() {

    let (temp, repo) = repository();
    fs::write(repo.join("file.txt"), "changed\n").expect("write");
    let messages = temp.path().join("messages");
    fs::create_dir(&messages).expect("message directory");
    let marker = repo.join(".git/hook-started");
    let hook = repo.join(".git/hooks/pre-commit");
    fs::create_dir_all(repo.join(".git/hooks")).expect("hooks");
    larch_test_support::write_program(&hook, "#!/bin/sh\nprintf started > .git/hook-started\nkill -STOP $$\n");

    let mut child = StdCommand::new(assert_cmd::cargo::cargo_bin!("larch"))
        .args(["git", "commit", "-m", "interrupted", "file.txt"])
        .current_dir(&repo)
        .env("TMPDIR", &messages)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("larch commit");
    let deadline = Instant::now() + Duration::from_secs(60);
    while !marker.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(marker.exists(), "pre-commit hook did not start");
    let signal = StdCommand::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("send interrupt");
    assert!(signal.success());
    let status = child
        .wait_timeout(Duration::from_secs(10))
        .expect("wait for interrupted command")
        .expect("interrupted command should exit");

    assert_eq!(status.code(), Some(130));
    assert_eq!(git_stdout(&repo, &["log", "-1", "--format=%s"]), "init\n");
    assert!(fs::read_dir(&messages).expect("messages").next().is_none());
    installed_git(&repo, &["fsck", "--no-dangling"]);
}

#[test]
#[cfg(unix)]
fn required_clean_filter_failure_stops_staging() {
    let (_temp, repo) = repository();
    fs::write(repo.join(".gitattributes"), "filtered.txt filter=fail\n").expect("attributes");
    git(&repo, &["config", "filter.fail.clean", "false"]);
    git(&repo, &["config", "filter.fail.required", "true"]);
    fs::write(repo.join("filtered.txt"), "content\n").expect("filtered file");

    larch()
        .args(["git", "stage", "filtered.txt"])
        .current_dir(&repo)
        .assert()
        .failure()
        .stderr(predicates::str::contains("clean filter 'fail' failed"));

    assert!(!repo.join(".git/index.lock").exists());
}

#[test]
#[cfg(target_os = "linux")]
fn stage_preserves_non_utf8_path_bytes() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt as _;

    let (_temp, repo) = repository();
    let name = OsString::from_vec(b"non-utf8-\xff.txt".to_vec());
    fs::write(repo.join(&name), b"bytes\n").expect("non-UTF-8 path");

    larch()
        .args(["git", "stage"])
        .arg(&name)
        .current_dir(&repo)
        .assert()
        .success();

    let output = StdCommand::new("git")
        .args(["diff", "--cached", "--name-only", "-z"])
        .current_dir(&repo)
        .output()
        .expect("git diff");
    assert!(output.status.success());
    assert_eq!(output.stdout, [name.as_encoded_bytes(), b"\0"].concat());
}

#[test]
#[cfg(unix)]
fn signing_failure_preserves_git_failure_and_repository_state() {

    let (temp, repo) = repository();
    let signer = temp.path().join("reject-signing");
    larch_test_support::write_program(&signer, "#!/bin/sh\necho signing-rejected >&2\nexit 1\n");
    git(&repo, &["config", "commit.gpgSign", "true"]);
    git(
        &repo,
        &[
            "config",
            "gpg.program",
            signer.to_str().expect("signer path"),
        ],
    );
    fs::write(repo.join("file.txt"), "signed change\n").expect("write");

    larch()
        .args(["git", "commit", "--no-trailer", "-m", "signed", "file.txt"])
        .current_dir(&repo)
        .assert()
        .failure()
        .stderr(predicates::str::contains("failed to sign"));

    assert_eq!(git_stdout(&repo, &["log", "-1", "--format=%s"]), "init\n");
    assert_eq!(
        git_stdout(&repo, &["diff", "--cached", "--name-only"]),
        "file.txt\n"
    );
}
