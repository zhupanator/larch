//! The comparison of two heads by `/implement-epic`, with the installed `git`, in the
//! bare clone that larch makes for it. The user has a hook that refuses every ref
//! update and a Git that may discover no bare repository, and the caller's
//! environment names another worktree, index and object directory: it passes only
//! if no temporary repository turns to any of them.
//!
//! Only a forge makes larch fetch, so the fetch is repeated here, by the commands
//! and settings that a unit test holds larch to
//! (`a_bare_clone_has_no_hooks_before_its_fetch_with_the_users_settings`).

#![cfg(unix)]

use std::{env, fs, path::Path, process::Command};

use larch_adapters::{
    ConfigMutationRequest, FetchMode, FetchRequest, GitCli, GitCliPolicy, GitConfigKey, GitPath,
    GitRefspec, GitRemote, GitUrl, InitRequest, RemoteMutationRequest, TokioProcessRunner,
    runtime::LarchRuntime,
};
use larch_test_support::{NeverCancelled, StoredGit};

/// Set in the process of the test below, to the folder that it may use.
const APART: &str = "LARCH_TEST_CHECKS_SAME";

/// A bare clone in `folder` of the project at `from`, with each of `refs` fetched to
/// the name after it.
fn fetch(folder: &Path, from: &Path, refs: &[(&str, &str)]) {
    let runtime = LarchRuntime::new().expect("runtime");
    let runner = TokioProcessRunner::default();
    let empty = folder.join("empty");
    fs::create_dir_all(&empty).expect("an empty home");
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
    let users = GitCliPolicy::new(&bare).expect("policy");
    let users = GitCli::new(&runner, users.with_git_dir(&bare));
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
        for (name, into) in refs {
            let request = FetchRequest {
                remote: origin(),
                refspec: Some(GitRefspec::new(format!("+{name}:{into}")).expect("refspec")),
                quiet: true,
                no_tags: true,
                mode: FetchMode::Standard,
            };
            users.fetch(request, stop).await.expect(name);
        }
    });
}

/// `checks same` in `clone` says that the two heads make the same change.
fn same(clone: &Path, target: &str, before: &str, head: &str) {
    let output = Command::new(env!("CARGO_BIN_EXE_larch"))
        .args(["implement-epic", "checks", "same", "--clone"])
        .arg(clone)
        .args(["--target", target, "--before", before, "--head", head])
        .output()
        .expect("larch");
    let said = String::from_utf8_lossy(&output.stdout);
    assert_eq!(said, format!("same {before} {head}\n"), "{output:?}");
    assert!(output.status.success(), "{output:?}");
}

/// A conflict of table rows alone, whose target is an open PR's branch, and a merged
/// PR, which is compared from its recorded base, on both forges.
fn compare(root: &Path) {
    let from = root.join("from");
    let unpacked = StoredGit::Changes.unpack("repo", &from, root);
    unpacked.expect("the project");
    let [github, gitlab] = ["refs/pull/7/head", "refs/merge-requests/7/head"];
    for (number, (case, target, served)) in [
        ("rows", "main", github),
        ("merged-pr", "base", github),
        ("merged-pr", "base", gitlab),
    ]
    .into_iter()
    .enumerate()
    {
        let [main, target_id, before, head] = ["main", target, "reviewed", "head"].map(|name| {
            let key = format!("ref {case}/{name} ");
            let mut lines = StoredGit::Changes.answers().lines();
            lines.find_map(|line| line.strip_prefix(&key)).expect(name)
        });
        for (name, id) in [("refs/heads/main", main), (served, head)] {
            let file = from.join(".git").join(name);
            fs::create_dir_all(file.parent().expect("folder")).expect("folder");
            fs::write(file, format!("{id}\n")).expect("ref");
        }
        let folder = root.join(number.to_string());
        fs::create_dir(&folder).expect("folder");
        // The head's history has the reviewed one and the merged PR's base.
        let mut refs = vec![(served, "refs/larch/head")];
        if target == "main" {
            refs.push(("refs/heads/main", "refs/larch/target"));
        }
        fetch(&folder, &from, &refs);
        same(&folder.join("carry.git"), target_id, before, head);
        if case == "rows" {
            // The owner compares in the clone that they work in.
            same(&from, "rows/main", before, head);
        }
    }
    fs::write(root.join("compared"), "").expect("mark");
}

#[test]
fn a_comparison_heeds_no_hook_or_variable_of_the_caller() {
    if let Some(root) = env::var_os(APART) {
        compare(Path::new(&root));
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
    let root = tempfile::tempdir().expect("root");
    let name = std::thread::current().name().expect("name").to_owned();
    let output = Command::new(env::current_exe().expect("test program"))
        .args(["--exact", &name])
        .env(APART, root.path())
        .env("HOME", home)
        .env("GIT_WORK_TREE", home.join("other"))
        .env("GIT_INDEX_FILE", home.join("other/.git/index"))
        .env("GIT_OBJECT_DIRECTORY", home.join("other/.git/objects"))
        .output()
        .expect("a process of its own");
    assert!(output.status.success(), "{output:?}");
    assert!(root.path().join("compared").exists(), "{output:?}");
    assert!(!home.join("ran").exists(), "a hook ran");
}
