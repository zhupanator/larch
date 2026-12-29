//! The session-start hook and admission look for a stash in `refs/stash` and its
//! log. Their unit tests write both; here the installed `git` does.

use std::{fs, path::Path, process::Command};

use larch_test_support::{GitFixture, GitRepository};

fn git(repository: &Path, arguments: &[&str]) {
    let done = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(arguments)
        .current_dir(repository)
        .output()
        .expect("git");
    assert!(done.status.success(), "{arguments:?}: {done:?}");
}

#[test]
fn a_stash_is_a_ref_whose_log_ends_with_its_message() {
    let repository = GitRepository::in_process(GitFixture::Refs);
    let root = repository.root();
    fs::write(root.join("tracked.txt"), "stash me\n").expect("change");
    fs::write(root.join("stray.txt"), "stray\n").expect("change");
    git(root, &["stash", "push", "-u", "-m", "larch-managed"]);

    git(root, &["show-ref", "--verify", "--quiet", "refs/stash"]);
    let log = fs::read_to_string(root.join(".git/logs/refs/stash")).expect("log");
    assert!(log.ends_with("\tOn main: larch-managed\n"), "{log}");
    let kept = fs::read_to_string(root.join("tracked.txt")).expect("tracked");
    assert_eq!(kept, "base\n");
    assert!(!root.join("stray.txt").exists());
}
