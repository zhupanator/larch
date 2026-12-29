//! What the release and patch commands build on: the installed `git` makes a
//! linked worktree, runs the hooks of its checkout and removes it again. The unit
//! tests of `release_worktree`, `release_stage` and `patch_commands` start no
//! `git`; they send the same requests to the tests' `git` in process.

use std::{
    fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
};

use larch_adapters::{
    AddRequest, CheckoutRequest, CommitMessage, CommitRequest, GitCli, GitCliError, GitCliPolicy,
    GitCliResult, GitPath, GitRef, MergeRequest, TokioProcessRunner, WorktreePath, WorktreeRequest,
    runtime::{Cancellation, LarchRuntime},
};
use larch_test_support::{RunFolder, git, prepared};

struct Repository {
    folder: RunFolder,
    first: String,
    second: String,
    runtime: LarchRuntime,
    runner: TokioProcessRunner,
}

impl Repository {
    /// Two commits on `main`, and `other` that parted from it after the first.
    fn new() -> Self {
        let (folder, (first, second)) = prepared("", |at| {
            let repo = at.join("repo");
            fs::create_dir(&repo).expect("repo");
            git(&repo, &["init", "-q"]);
            git(&repo, &["config", "user.name", "Larch Test"]);
            git(&repo, &["config", "user.email", "test@example.invalid"]);
            fs::write(repo.join(".gitignore"), "/plugin/\n/target/\n").expect("ignore file");
            fs::write(repo.join("LICENSE"), "license\n").expect("license");
            git(&repo, &["add", "-A"]);
            git(&repo, &["commit", "-q", "-m", "first"]);
            let first = git(&repo, &["rev-parse", "HEAD"]);
            git(&repo, &["checkout", "-q", "-b", "other"]);
            git(&repo, &["commit", "-q", "--allow-empty", "-m", "other"]);
            git(&repo, &["checkout", "-q", "main"]);
            fs::create_dir(repo.join("plugin")).expect("folder");
            fs::write(repo.join("plugin/plugin.json"), "{}\n").expect("projection");
            git(&repo, &["add", "-f", "plugin"]);
            git(&repo, &["commit", "-q", "-m", "second"]);
            (first, git(&repo, &["rev-parse", "HEAD"]))
        });
        Self {
            folder,
            first,
            second,
            runtime: LarchRuntime::new().expect("runtime"),
            runner: TokioProcessRunner::default(),
        }
    }

    fn repo(&self) -> PathBuf {
        self.folder.path().join("repo")
    }

    fn worktree(&self) -> PathBuf {
        self.folder.path().join("worktree")
    }

    /// Let the installed `git` do what `ask` asks for in `directory`.
    fn does<'a, F: Future<Output = Result<GitCliResult, GitCliError>>>(
        &'a self,
        directory: &Path,
        ask: impl FnOnce(GitCli<'a, TokioProcessRunner>, Cancellation) -> F,
    ) -> Result<GitCliResult, GitCliError> {
        let policy = GitCliPolicy::new(directory.to_owned()).expect("policy");
        self.runtime
            .block_on(ask(GitCli::new(&self.runner, policy), Cancellation::new()))
    }

    fn worktree_does(&self, request: WorktreeRequest) -> Result<GitCliResult, GitCliError> {
        self.does(&self.repo(), async |git, stop| git.worktree(request, &stop).await)
    }

    fn add(&self) -> Result<GitCliResult, GitCliError> {
        self.worktree_does(WorktreeRequest::Add {
            branch: None,
            detach: true,
            path: WorktreePath::new(self.worktree()).expect("path"),
            start_point: Some(GitRef::new(&self.first).expect("commit")),
        })
    }

    fn remove(&self) {
        self.worktree_does(WorktreeRequest::Remove {
            force: true,
            path: WorktreePath::new(self.worktree()).expect("path"),
        })
        .expect("removed");
        assert_eq!(self.count(), 1);
        assert!(!self.worktree().exists());
    }

    /// How many worktrees the repository has a record of.
    fn count(&self) -> usize {
        git(&self.repo(), &["worktree", "list", "--porcelain"])
            .matches("worktree ")
            .count()
    }

    fn after_a_checkout(&self, script: &str) {
        let hook = self.repo().join(".git/hooks/post-checkout");
        fs::create_dir_all(hook.parent().expect("folder")).expect("folder");
        fs::write(&hook, format!("#!/bin/sh\n{script}\n")).expect("hook");
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("mode");
    }
}

#[test]
fn a_failed_hook_leaves_a_worktree_that_can_be_removed() {
    let repository = Repository::new();
    repository.after_a_checkout("exit 1");
    repository.add().expect_err("the hook failed");
    assert_eq!(repository.count(), 2);
    assert!(repository.worktree().is_dir());
    repository.remove();
}

#[test]
fn a_hook_can_change_a_file_of_a_new_worktree() {
    let repository = Repository::new();
    repository.after_a_checkout("echo changed >LICENSE");
    repository.add().expect("added");
    let license = fs::read_to_string(repository.worktree().join("LICENSE"));
    assert_eq!(license.expect("license"), "changed\n");
    repository.remove();
}

/// The requests of a release's projection, each once.
#[test]
fn a_worktree_moves_merges_and_commits_what_is_ignored() {
    let repository = Repository::new();
    repository.add().expect("added");
    let worktree = repository.worktree();
    let head = |revision: &str| git(&worktree, &["rev-parse", revision]);
    assert_eq!(head("HEAD"), repository.first);
    let modified = || {
        fs::metadata(worktree.join("LICENSE"))
            .and_then(|file| file.modified())
            .expect("modification time")
    };
    let before = modified();
    let compiled = worktree.join("target/release/library");
    fs::create_dir_all(compiled.parent().expect("folder")).expect("folder");
    fs::write(&compiled, "compiled").expect("library");
    let target = GitRef::new(&repository.second).expect("commit");
    repository
        .does(&worktree, async |git, stop| {
            git.checkout(CheckoutRequest::Detach { target }, &stop).await
        })
        .expect("moved");
    assert!(worktree.join("plugin/plugin.json").is_file());
    assert!(compiled.is_file(), "what is ignored stays");
    // Cargo compares modification times, so an unchanged source must keep its own.
    assert_eq!(modified(), before);
    let merge = MergeRequest::Commit {
        theirs: GitRef::new("other").expect("branch"),
        no_edit: true,
        strategy_ours: true,
    };
    repository
        .does(&worktree, async |git, stop| git.merge(merge, &stop).await)
        .expect("merged");
    assert_eq!(head("HEAD^1"), repository.second);
    assert_eq!(head("HEAD^2"), head("other"));

    fs::write(worktree.join("plugin/new"), "generated\n").expect("file");
    let add = AddRequest {
        all: false,
        force: true,
        pathspec_from_file: None,
        pathspec_file_nul: false,
        paths: vec![GitPath::new("plugin").expect("path")],
    };
    repository
        .does(&worktree, async |git, stop| git.add(add, &stop).await)
        .expect("staged");
    let commit = CommitRequest {
        message: Some(CommitMessage::Literal("projection".into())),
        amend: true,
        no_edit: false,
        allow_empty: false,
        only: false,
        pathspec_from_file: None,
        pathspec_file_nul: false,
        paths: Vec::new(),
    };
    repository
        .does(&worktree, async |git, stop| git.commit(commit, &stop).await)
        .expect("committed");
    assert_eq!(head("HEAD^1"), repository.second, "an amended merge stays one");
    assert_eq!(head("HEAD^2"), head("other"));
    let files = git(&worktree, &["ls-files"]);
    assert!(files.lines().any(|name| name == "plugin/new"), "{files}");
    repository.remove();
}
