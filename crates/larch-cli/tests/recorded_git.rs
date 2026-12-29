//! What the unit tests answer for `git`, given by the installed one.

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use larch_test_support::{GitFixture, GitRepository, git};

/// `line`, run by the installed `git` in `directory`.
fn installed(directory: &Path, line: &str) -> Output {
    installed_with(directory, &line.split(' ').collect::<Vec<_>>())
}

fn installed_with(directory: &Path, arguments: &[&str]) -> Output {
    Command::new("git")
        .args(arguments)
        .current_dir(directory)
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git")
}

/// `line` succeeds and prints `text`.
fn prints(directory: &Path, line: &str, text: &str) {
    let output = installed(directory, line);
    assert!(output.status.success(), "{line}: {output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), text, "{line}");
}

/// `line` fails with `code`, and says `why`.
fn fails(directory: &Path, line: &str, code: i32, why: &str) {
    let output = installed(directory, line);
    assert_eq!(output.status.code(), Some(code), "{line}: {output:?}");
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains(why), "{line}: {said}");
}

fn commit(repository: &GitRepository, message: &str) -> String {
    git(repository.root(), &["add", "-A"]);
    git(repository.root(), &["commit", "-q", "-m", message]);
    git(repository.root(), &["rev-parse", "HEAD"])
}

/// `checks_identity_commands`: the diffs of a tree with an untracked file alone.
#[test]
fn an_unchanged_tree_has_no_diff() {
    let repository = GitRepository::in_process(GitFixture::Refs);
    repository.write("new.txt", b"new\n").expect("new");
    for line in [
        "diff --binary --no-ext-diff",
        "diff --cached --binary --no-ext-diff",
    ] {
        prints(repository.root(), line, "");
    }
}

/// `checks_lint_fix_commands`, `migration_governance_commands`, `pr_commands`.
#[test]
fn the_paths_of_a_range_are_listed_by_name() {
    let repository = GitRepository::in_process(GitFixture::Refs);
    let root = repository.root();
    let base = git(root, &["rev-parse", "HEAD"]);
    repository.write("b.txt", b"b\n").expect("b");
    let added = commit(&repository, "add b");
    fs::rename(root.join("tracked.txt"), root.join("renamed.txt")).expect("rename");
    let renamed = commit(&repository, "rename");

    let names = "diff --no-ext-diff --name-only";
    prints(root, &format!("{names} {base} {added}"), "b.txt\n");
    // A rename shows only its new name.
    prints(root, &format!("{names} {added} {renamed}"), "renamed.txt\n");
    prints(
        root,
        &format!("diff --name-only {base} HEAD"),
        "b.txt\nrenamed.txt\n",
    );
    let status = "diff --no-ext-diff --name-status";
    prints(
        root,
        &format!("{status} {base} {added} -- tracked.txt"),
        "",
    );
    prints(
        root,
        &format!("{status} {base} {added} -- b.txt"),
        "A\tb.txt\n",
    );
    fails(root, &format!("{names} not-a-ref also-not-a-ref"), 128, "");
}

/// `checks_lint_fix_commands`: a restore takes an edit back, and what isn't there
/// is refused.
#[test]
fn a_restore_and_a_reset_need_what_they_name() {
    let repository = GitRepository::in_process(GitFixture::Refs);
    let root = repository.root();
    repository.write("tracked.txt", b"dirty\n").expect("edit");
    prints(root, "restore -- tracked.txt", "");
    let text = fs::read_to_string(root.join("tracked.txt")).expect("tracked");
    assert_eq!(text, "base\n");
    fails(root, "restore -- missing/path.txt", 1, "did not match");
    let absent = "0".repeat(40);
    fails(root, &format!("reset --hard {absent}"), 128, "");
}

/// `implement_step2_commands_impl`: everything is committed with the message of a
/// file outside the repository, and without a change there is no commit.
#[test]
fn a_commit_takes_its_message_from_a_file() {
    let repository = GitRepository::in_process(GitFixture::Refs);
    let root = repository.root();
    git(root, &["config", "user.name", "T"]);
    git(root, &["config", "user.email", "t@example.invalid"]);
    let file = repository.workspace_root().join("message.txt");
    fs::write(&file, "a subject\n\nand a body\n").expect("message");
    let commit = ["commit", "--file", file.to_str().expect("UTF-8")];
    repository.write("new.txt", b"new\n").expect("new");
    prints(root, "add --all", "");
    assert!(installed_with(root, &commit).status.success());
    prints(root, "log -1 --format=%B", "a subject\n\nand a body\n\n");
    prints(root, "show --format= --name-only HEAD", "new.txt\n");
    prints(root, "add --all", "");
    let refused = installed_with(root, &commit);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
}

/// `admission_commands`: none of it is a fault of the network.
#[test]
fn a_repository_without_an_origin_answers_the_preflight() {
    let repository = GitRepository::in_process(GitFixture::Refs);
    let root = repository.root();
    fails(
        root,
        "fetch --quiet origin main",
        128,
        "fatal: 'origin' does not appear to be a git repository",
    );
    prints(
        root,
        "rebase origin/main",
        "Current branch main is up to date.\n",
    );
    // Older ones say "No rebase in progress?".
    fails(root, "rebase --abort", 128, "o rebase in progress");
}

/// `audit_epic_commands`: a repository that is its own `origin`.
#[test]
fn a_fetch_from_the_repository_itself_changes_nothing() {
    let repository = GitRepository::in_process(GitFixture::Refs);
    let root = repository.root();
    git(root, &["remote", "add", "origin", root.to_str().expect("root")]);
    let before = git(root, &["rev-parse", "origin/main"]);
    prints(
        root,
        "fetch --no-tags --quiet origin refs/heads/main:refs/remotes/origin/main",
        "",
    );
    assert_eq!(git(root, &["rev-parse", "origin/main"]), before);
}
