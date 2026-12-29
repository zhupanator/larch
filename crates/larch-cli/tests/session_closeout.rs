//! Executable-boundary coverage for Rust-owned session closeout commands.

#![cfg(unix)]

use assert_cmd::Command as AssertCommand;
use larch_test_support::{RunFolder, git, installed_git, prepared};
use predicates::prelude::*;
use std::{
    fs,
    path::{Path, PathBuf},
};

fn larch() -> AssertCommand {
    AssertCommand::cargo_bin("larch").expect("larch binary should build")
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn configure_identity(repository: &Path) {
    git(repository, &["config", "user.email", "ci@example.test"]);
    git(repository, &["config", "user.name", "Larch CI"]);
}

fn commit(repository: &Path, path: &str, contents: &str, subject: &str) {
    let target = repository.join(path);
    fs::create_dir_all(target.parent().expect("file parent")).expect("create file parent");
    fs::write(target, format!("{contents}\n")).expect("write fixture file");
    git(repository, &["add", "--", path]);
    git(repository, &["commit", "-q", "-m", subject]);
}

/// A clone with a branch `feature`, on the `main` of the bare `origin.git`
/// beside it.
fn cloned_repository() -> (RunFolder, PathBuf) {
    let (folder, ()) = prepared("", |root| {
        let seed = root.join("seed");
        let clone = root.join("clone");
        fs::create_dir(&seed).expect("create seed repository");
        installed_git(root, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
        installed_git(&seed, &["init", "-q", "-b", "main"]);
        configure_identity(&seed);
        commit(&seed, "README.md", "initial", "init");
        let origin = root.join("origin.git");
        let origin = origin.to_str().expect("origin UTF-8");
        installed_git(&seed, &["push", "-q", origin, "main"]);
        installed_git(root, &["clone", "-q", origin, "clone"]);
        configure_identity(&clone);
        installed_git(&clone, &["branch", "feature"]);
    });
    let clone = folder.path().join("clone");
    (folder, clone)
}

#[test]
fn local_cleanup_rejects_main_without_mutating_a_repository() {
    larch()
        .args(["session", "local-cleanup", "--branch", "main"])
        .assert()
        .code(1)
        .stdout("")
        .stderr(predicate::str::contains("--branch must not be 'main'"));
}

#[test]
fn local_cleanup_fast_forwards_main_and_removes_the_feature_branch() {
    let (_temporary, repository) = cloned_repository();
    commit(
        &repository,
        "operator-note.txt",
        "keep me",
        "operator local note",
    );
    let ahead = installed_git(&repository, &["rev-parse", "HEAD"]);

    larch()
        .current_dir(&repository)
        .args(["session", "local-cleanup", "--branch", "feature"])
        .assert()
        .success()
        .stdout(predicate::str::contains("CLEANUP_SUCCESS=true"))
        .stdout(predicate::str::contains("CURRENT_BRANCH=main"))
        .stdout(predicate::str::contains("BRANCH_DELETED=true"));

    assert_eq!(installed_git(&repository, &["rev-parse", "HEAD"]), ahead);
    assert!(repository.join("operator-note.txt").is_file());
    assert_eq!(installed_git(&repository, &["branch", "--list", "--format=%(refname:short)", "feature"]), "");
}

#[test]
fn local_cleanup_preserves_an_ahead_main_when_origin_has_diverged() {
    let (temporary, repository) = cloned_repository();
    commit(&repository, "local-only.txt", "local", "local-only commit");
    let local_head = installed_git(&repository, &["rev-parse", "HEAD"]);
    let remote_url = installed_git(&repository, &["remote", "get-url", "origin"]);
    let pusher = temporary.path().join("diverged-pusher");
    git(
        temporary.path(),
        &[
            "clone",
            "-q",
            &remote_url,
            pusher.to_str().expect("pusher UTF-8"),
        ],
    );
    configure_identity(&pusher);
    commit(&pusher, "remote-only.txt", "remote", "remote-only commit");
    git(&pusher, &["push", "-q", "origin", "main"]);

    larch()
        .current_dir(&repository)
        .args(["session", "local-cleanup", "--branch", "feature"])
        .assert()
        .success()
        .stdout(predicate::str::contains("CLEANUP_SUCCESS=false"))
        .stdout(predicate::str::contains("BRANCH_DELETED=false"))
        .stderr(predicate::str::contains(
            "local main is ahead of origin/main by 1 commit(s)",
        ));

    assert_eq!(installed_git(&repository, &["rev-parse", "HEAD"]), local_head);
    assert_eq!(
        installed_git(&repository, &["branch", "--show-current"]),
        "main"
    );
    assert_eq!(
        installed_git(&repository, &["branch", "--list", "--format=%(refname:short)", "feature"]),
        "feature"
    );
}

#[test]
fn local_cleanup_reports_a_branch_checked_out_in_another_worktree() {
    let (temporary, repository) = cloned_repository();
    let worktree = temporary.path().join("feature-worktree");
    installed_git(
        &repository,
        &[
            "worktree",
            "add",
            "-q",
            worktree.to_str().expect("worktree UTF-8"),
            "feature",
        ],
    );

    larch()
        .current_dir(&repository)
        .args(["session", "local-cleanup", "--branch", "feature"])
        .assert()
        .success()
        .stdout(predicate::str::contains("CLEANUP_SUCCESS=false"))
        .stdout(predicate::str::contains("BRANCH_DELETED=false"))
        .stderr(predicate::str::contains(
            "Failed to delete local branch feature",
        ));

    assert_eq!(
        installed_git(&worktree, &["branch", "--show-current"]),
        "feature"
    );
}

#[test]
fn stall_recovery_lint_uses_the_rust_owned_contract_check() {
    larch()
        .args(["stall-recovery", "lint"])
        .assert()
        .success()
        .stdout("LINT_OK=true\n")
        .stderr("");
}

#[test]
fn stall_recovery_lint_reads_the_contract_from_the_plugin_root() {
    let temporary = RunFolder::new();

    larch()
        .current_dir(temporary.path())
        .env("CLAUDE_PLUGIN_ROOT", workspace_root())
        .args(["stall-recovery", "lint"])
        .assert()
        .success()
        .stdout("LINT_OK=true\n")
        .stderr("");
}
