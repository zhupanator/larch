//! The bare clone that `/implement-epic` compares trees in, made with the installed
//! `git` by the commands that a unit test of `larch-cli` holds it to
//! (`a_bare_clone_has_no_hooks_before_its_fetch_with_the_users_settings`).

#![cfg(unix)]

use std::{env, fs, path::Path, process::Command};

use larch_adapters::{
    ConfigMutationRequest, FetchMode, FetchRequest, GitCli, GitCliPolicy, GitConfigKey, GitPath,
    GitRefspec, GitRemote, GitUrl, GixRepository, InitRequest, RemoteMutationRequest,
    TokioProcessRunner, runtime::LarchRuntime,
};
use larch_core::{RepositoryRead as _, Revision};
use larch_test_support::{NeverCancelled, StoredGit};

/// Set in the process of the test below, to the folder that it may use.
const APART: &str = "LARCH_TEST_GIT_HYGIENE";

/// Fetch the stored repository's `main` as larch does.
fn fetch(folder: &Path) {
    let from = folder.join("from");
    let unpacked = StoredGit::Refs.unpack("repo", &from, folder);
    unpacked.expect("a repository");
    let runtime = LarchRuntime::new().expect("runtime");
    let runner = TokioProcessRunner::default();
    let empty = folder.join("empty");
    fs::create_dir(&empty).expect("an empty home");
    let alone = |directory: &Path| {
        let policy = GitCliPolicy::new(directory).expect("policy");
        GitCli::new(&runner, policy.with_isolated_config(&empty))
    };
    let bare = folder.join("carry.git");
    let init = InitRequest {
        directory: Some(GitPath::new("carry.git").expect("path")),
        initial_branch: None,
        bare: true,
    };
    let hooks = ConfigMutationRequest::Set {
        key: GitConfigKey::new("core.hooksPath").expect("key"),
        value: "/dev/null".into(),
    };
    let origin = || GitRemote::new("origin").expect("remote");
    let add = RemoteMutationRequest::Add {
        name: origin(),
        url: GitUrl::new(from.as_os_str()).expect("url"),
    };
    let main = FetchRequest {
        remote: origin(),
        refspec: Some(GitRefspec::new("+refs/heads/main:refs/larch/head").expect("refspec")),
        quiet: true,
        no_tags: true,
        mode: FetchMode::Standard,
    };
    let users = GitCliPolicy::new(&bare)
        .expect("policy")
        .with_git_dir(&bare);
    runtime.block_on(async {
        let stop = &NeverCancelled;
        alone(folder).init(init, stop).await.expect("init");
        alone(&bare)
            .config_mutation(hooks, stop)
            .await
            .expect("hooks");
        alone(&bare)
            .remote_mutation(add, stop)
            .await
            .expect("remote");
        let users = GitCli::new(&runner, users);
        users.fetch(main, stop).await.expect("fetch");
    });
    let read = |repository: &Path, name: &str| {
        let repository = GixRepository::open_ignoring_environment(repository).expect("open");
        repository
            .resolve_revision(&Revision::new(name))
            .expect(name)
    };
    let fetched = read(&bare, "refs/larch/head^{commit}");
    assert_eq!(fetched, read(&from, "refs/heads/main"));
}

/// The user has a hook that refuses every ref update, and a Git that may discover
/// no bare repository. The caller's environment names another worktree, index and
/// object directory. The fetch passes only if it turns to none of them.
#[test]
fn a_fetch_into_a_bare_clone_heeds_no_hook_or_variable_of_the_caller() {
    if let Some(folder) = env::var_os(APART) {
        fetch(Path::new(&folder));
        return;
    }
    let other = tempfile::tempdir().expect("home");
    let home = other.path();
    let unpacked = StoredGit::Refs.unpack("repo", &home.join("other"), home);
    unpacked.expect("another repository");
    let hook = home.join("hooks/reference-transaction");
    fs::create_dir(home.join("hooks")).expect("hooks");
    larch_test_support::write_program(&hook, "#!/bin/sh\n: >\"$HOME/ran\"\nexit 1\n");
    let config = format!(
        "[core]\n\thooksPath = {}\n[safe]\n\tbareRepository = explicit\n",
        home.join("hooks").display()
    );
    fs::write(home.join(".gitconfig"), config).expect("config");
    let folder = tempfile::tempdir().expect("folder");
    let name = std::thread::current().name().expect("name").to_owned();
    let output = Command::new(env::current_exe().expect("test program"))
        .args(["--exact", &name])
        .env(APART, folder.path())
        .env("HOME", home)
        .env("GIT_WORK_TREE", home.join("other"))
        .env("GIT_INDEX_FILE", home.join("other/.git/index"))
        .env("GIT_OBJECT_DIRECTORY", home.join("other/.git/objects"))
        .output()
        .expect("a process of its own");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{output:?}");
    assert!(text.contains(" 1 passed"), "{text}");
    assert!(folder.path().join("carry.git").exists(), "no fetch");
    assert!(!home.join("ran").exists(), "a hook ran");
}
