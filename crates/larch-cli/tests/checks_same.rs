//! `implement-epic checks same` with the installed `git`, for a user with a hook that
//! refuses every ref update and a caller whose environment names another
//! worktree, index and object directory: its temporary repository heeds none.

#![cfg(unix)]

use std::{fs, process::Command};

use larch_test_support::StoredGit;

#[test]
fn a_replay_that_merges_table_rows_heeds_no_hook_or_variable_of_the_caller() {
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
    let clone = home.join("clone");
    let unpacked = StoredGit::Changes.unpack("repo", &clone, home);
    unpacked.expect("the owner's clone");
    let [before, head] = ["reviewed", "head"].map(|name| {
        let key = format!("ref rows/{name} ");
        let mut lines = StoredGit::Changes.answers().lines();
        lines.find_map(|line| line.strip_prefix(&key)).expect(name)
    });
    let output = Command::new(env!("CARGO_BIN_EXE_larch"))
        .args(["implement-epic", "checks", "same", "--clone"])
        .arg(&clone)
        .args(["--target", "rows/main", "--before", before, "--head", head])
        .env("HOME", home)
        .env("GIT_WORK_TREE", home.join("other"))
        .env("GIT_INDEX_FILE", home.join("other/.git/index"))
        .env("GIT_OBJECT_DIRECTORY", home.join("other/.git/objects"))
        .output()
        .expect("larch");
    let said = String::from_utf8_lossy(&output.stdout);
    assert_eq!(said, format!("same {before} {head}\n"), "{output:?}");
    assert!(output.status.success(), "{output:?}");
    assert!(!home.join("ran").exists(), "a hook ran");
}
