//! `GitRepository::in_process` leaves what the installed `git` leaves.

use std::{collections::BTreeSet, path::Path, process::Command};

use larch_test_support::{GitFixture, GitRepository, listed_tests, wrong_marks};

/// What the installed `git` says at `directory`, whether it succeeds or not.
fn said(directory: &Path, arguments: &[&str]) -> String {
    let output = Command::new("git")
        .args(arguments)
        .current_dir(directory)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git");
    let text = [output.stdout, output.stderr].concat();
    format!("{}\n{}", output.status, String::from_utf8_lossy(&text))
}

/// What a reader finds in a fixture, with its folder named.
fn state(repository: &GitRepository) -> Vec<(String, BTreeSet<String>)> {
    let root = repository.root();
    let folder = repository.workspace_root().canonicalize().expect("folder");
    // `.gitmodules` has the folder's name in it, and so other ids. The ids of a
    // fixture without one are compared as they are.
    let named = ["HEAD:.gitmodules", "HEAD"].map(|name| {
        let id = said(root, &["rev-parse", name]);
        (id.lines().nth(1).unwrap_or_default().to_owned(), name)
    });
    let has_modules = root.join(".gitmodules").exists();
    [
        &["for-each-ref"][..],
        &["symbolic-ref", "HEAD"],
        &["ls-files", "--stage", "-t"],
        &["status", "--porcelain", "--ignored"],
        &["stash", "list"],
        &["config", "--local", "--list"],
        &["config", "--worktree", "--list"],
        &["sparse-checkout", "list"],
        &["submodule", "status"],
        &["-C", "submodule", "status", "--branch", "--porcelain"],
        &["-C", "submodule", "rev-parse", "--git-dir"],
        &[
            "-C",
            "submodule",
            "rev-parse",
            "--show-superproject-working-tree",
        ],
    ]
    .iter()
    .map(|arguments| {
        let mut text = said(root, arguments)
            .replace(&folder.display().to_string(), "<folder>")
            .replace(
                &repository.workspace_root().display().to_string(),
                "<folder>",
            );
        for (id, name) in named.iter().filter(|(id, _)| has_modules && id.len() == 40) {
            text = text.replace(id, name);
        }
        // The stored repository of `Refs` is without what a file system decides.
        let kept = |line: &&str| {
            !["core.ignorecase=", "core.precomposeunicode="]
                .iter()
                .any(|name| line.starts_with(name))
        };
        let lines = text.lines().filter(kept).map(str::to_owned).collect();
        (arguments.join(" "), lines)
    })
    .collect()
}

#[test]
fn a_fixture_made_in_process_is_the_one_that_git_makes() {
    for fixture in [
        GitFixture::Unborn,
        GitFixture::Detached,
        GitFixture::Refs,
        GitFixture::Changes,
        GitFixture::SparseCheckout,
        GitFixture::Submodule,
    ] {
        let real = GitRepository::builder(fixture).build().expect("a fixture");
        let ours = GitRepository::in_process(fixture);
        for (real, ours) in state(&real).into_iter().zip(state(&ours)) {
            assert_eq!(real, ours, "{fixture:?}");
        }
    }
}

/// `docs/validate.md`, "Which tests run where".
#[test]
fn each_marked_test_is_one_of_this_executable() {
    let wrong = wrong_marks("larch-test-support/in_process_fixtures", &listed_tests(&[]));
    assert_eq!(wrong, [""; 0], "test-sets.tsv: ignored, or no test");
}
