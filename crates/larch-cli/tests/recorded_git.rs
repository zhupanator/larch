//! What the unit tests answer for `git`, given by the installed one.

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use larch_test_support::{GitFixture, GitRepository, RunFolder, git};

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

/// The first line that `line` prints.
fn first(directory: &Path, line: &str) -> String {
    let output = installed(directory, line);
    assert!(output.status.success(), "{line}: {output:?}");
    let text = String::from_utf8(output.stdout).expect("UTF-8");
    text.lines().next().unwrap_or_default().to_owned()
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

/// `forked_repo_commands`: a ref of a remote, one that isn't there, and an update
/// of a submodule that needs none.
#[test]
fn a_remote_lists_a_ref_and_a_submodule_stays() {
    let repository = GitRepository::in_process(GitFixture::Submodule);
    let root = repository.root();
    let head = first(&root.join("submodule"), "rev-parse HEAD");
    let source = repository.workspace_root().join("submodule-source");
    let list = |source: &Path, name: &str| {
        let source = source.to_str().expect("UTF-8");
        let output = installed_with(root, &["ls-remote", source, &format!("refs/heads/{name}")]);
        let text = String::from_utf8(output.stdout).expect("UTF-8");
        (output.status.code(), text)
    };
    let listed = format!("{head}\trefs/heads/main\n");
    assert_eq!(list(&source, "main"), (Some(0), listed));
    assert_eq!(list(&source, "absent"), (Some(0), String::new()));
    let nowhere = source.join("nowhere");
    assert_eq!(list(&nowhere, "main"), (Some(128), String::new()));
    prints(root, "submodule update --init --recursive", "");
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

/// `pr_commands`: a branch without an upstream, and a push with a lease that is
/// refused until the branch is fetched.
#[test]
fn a_push_with_a_lease_needs_the_branch_as_it_was_fetched() {
    let folder = RunFolder::new();
    let path = |name: &str| folder.path().join(name);
    let served = path("served.git");
    let [ours, theirs] = ["ours", "theirs"].map(path);
    git(folder.path(), &["init", "-q", "--bare", "served.git"]);
    git(folder.path(), &["init", "-q", "ours"]);
    git(&ours, &["config", "user.name", "T"]);
    git(&ours, &["config", "user.email", "t@example.invalid"]);
    git(&ours, &["commit", "-q", "--allow-empty", "-m", "base"]);
    let address = served.to_str().expect("UTF-8");
    git(&ours, &["remote", "add", "origin", address]);
    git(&ours, &["push", "-q", "origin", "main"]);
    git(folder.path(), &["clone", "-q", address, "theirs"]);

    prints(&ours, "fetch --quiet origin main", "");
    assert!(
        installed(&ours, "checkout --no-track -b ada/one origin/main")
            .status
            .success()
    );
    fails(&ours, "rev-parse --abbrev-ref @{upstream}", 128, "upstream");
    let first = "push --set-upstream origin HEAD:refs/heads/ada/one";
    assert!(installed(&ours, first).status.success());
    prints(&ours, "rev-parse --abbrev-ref @{upstream}", "origin/ada/one\n");

    git(&theirs, &["commit", "-q", "--allow-empty", "-m", "theirs"]);
    git(&theirs, &["push", "-q", "origin", "HEAD:refs/heads/ada/one"]);
    git(&ours, &["commit", "-q", "--allow-empty", "-m", "ours"]);
    fails(&ours, first, 1, "rejected");
    let lease = "push --force-with-lease origin HEAD:refs/heads/ada/one";
    fails(&ours, lease, 1, "stale info");
    let fetch = "fetch --quiet origin refs/heads/ada/one:refs/remotes/origin/ada/one";
    prints(&ours, fetch, "");
    assert!(installed(&ours, lease).status.success());
    let head = git(&ours, &["rev-parse", "HEAD"]);
    assert_eq!(git(&served, &["rev-parse", "refs/heads/ada/one"]), head);
}

/// `forked_repo_commands`: a mirror's branches and tags take the place of a fork's.
#[test]
fn a_mirror_takes_the_place_of_a_fork() {
    let repository = GitRepository::in_process(GitFixture::Refs);
    let (root, folder) = (repository.root(), repository.workspace_root());
    prints(root, "clone -q --bare . ../fork.git", "");
    git(root, &["commit", "-q", "--allow-empty", "-m", "upstream change"]);
    let clone = |arguments: &[&str]| installed_with(folder, arguments).status.success();
    let source = root.to_str().expect("UTF-8");
    assert!(clone(&["clone", "--mirror", source, "upstream.git"]));
    let [mirror, fork] = ["upstream.git", "fork.git"].map(|name| folder.join(name));
    prints(&fork, "update-ref refs/heads/only-here HEAD", "");
    let fork_address = fork.to_str().expect("UTF-8");
    let heads = "+refs/heads/*:refs/heads/*";
    let pushed = ["push", "--prune", fork_address, heads, "+refs/tags/*:refs/tags/*"];
    assert!(installed_with(&mirror, &pushed).status.success());
    for name in ["refs/heads/main", "refs/tags/v1"] {
        let [there, here] = [&fork, &mirror].map(|side| first(side, &format!("rev-parse {name}")));
        assert_eq!(there, here, "{name}");
    }
    fails(&fork, "rev-parse --verify refs/heads/only-here", 128, "");
}
