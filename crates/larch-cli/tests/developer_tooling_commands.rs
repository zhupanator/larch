//! Black-box contracts for the small developer-tooling Rust selectors.

use std::{fs, path::Path, process::Command as StdCommand};

use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::{Builder, TempDir};

fn larch() -> Command {
    Command::cargo_bin("larch").expect("larch binary should build")
}

fn git(root: &Path, arguments: &[&str]) {
    let status = StdCommand::new("git")
        .args(arguments)
        .current_dir(root)
        .status()
        .expect("git should run");
    assert!(status.success(), "git {arguments:?} failed");
}

fn repository() -> TempDir {
    repository_named("larch-developer-tooling-")
}

fn repository_named(prefix: &str) -> TempDir {
    let directory = Builder::new()
        .prefix(prefix)
        .tempdir()
        .expect("temporary repository");
    git(directory.path(), &["init", "-q", "-b", "main"]);
    directory
}

fn write(root: &Path, relative: &str, contents: &[u8]) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("fixture parent")).expect("create fixture parent");
    fs::write(path, contents).expect("write fixture");
}

#[test]
fn retired_alias_generator_is_not_a_command() {
    larch()
        .args(["alias", "generate", "--name", "q", "--target", "implement"])
        .assert()
        .failure()
        .stdout("")
        .stderr(predicate::str::contains("unrecognized subcommand"));
}

#[test]
fn residual_bash_paths_preserve_manifest_order_and_git_intersection() {
    let repository = repository_named("residual root $() ");
    let root = repository.path();
    write(
        root,
        "scripts/residual-bash-paths.txt",
        b"# retained shell entrypoints\n\nscripts/tracked.sh\n scripts/space $(meta).sh \nscripts/untracked.sh\n",
    );
    write(root, "scripts/tracked.sh", b"#!/usr/bin/env bash\n");
    write(root, "scripts/space $(meta).sh", b"#!/usr/bin/env bash\n");
    write(root, "scripts/untracked.sh", b"#!/usr/bin/env bash\n");
    git(
        root,
        &[
            "add",
            "scripts/residual-bash-paths.txt",
            "scripts/tracked.sh",
            "scripts/space $(meta).sh",
        ],
    );

    larch()
        .args([
            "residual-bash",
            "paths",
            "--root",
            &root.display().to_string(),
            "--check-exists",
        ])
        .assert()
        .success()
        .stdout("scripts/tracked.sh\nscripts/space $(meta).sh\nscripts/untracked.sh\n");
    larch()
        .args([
            "residual-bash",
            "paths",
            "--root",
            &root.display().to_string(),
            "--intersect-git",
            "--null-delimited",
        ])
        .assert()
        .success()
        .stdout(b"scripts/tracked.sh\0scripts/space $(meta).sh\0scripts/untracked.sh\0" as &[u8]);
}

#[test]
fn residual_bash_paths_reject_invalid_and_duplicate_manifest_rows() {
    let directory = TempDir::new().expect("temporary manifest root");
    let root = directory.path();
    write(
        root,
        "scripts/residual-bash-paths.txt",
        b"scripts/kept.sh\nscripts/kept.sh\n",
    );
    write(root, "scripts/kept.sh", b"#!/usr/bin/env bash\n");
    larch()
        .args([
            "residual-bash",
            "paths",
            "--root",
            &root.display().to_string(),
        ])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("duplicate residual bash path"));

    write(
        root,
        "scripts/residual-bash-paths.txt",
        b"node_modules/vendor.sh\n",
    );
    larch()
        .args([
            "residual-bash",
            "paths",
            "--root",
            &root.display().to_string(),
        ])
        .assert()
        .code(2)
        .stderr("ERROR: excluded residual bash path: 'node_modules/vendor.sh'\n");

    write(
        root,
        "scripts/residual-bash-paths.txt",
        b"scripts/../escape.sh\n",
    );
    larch()
        .args([
            "residual-bash",
            "paths",
            "--root",
            &root.display().to_string(),
        ])
        .assert()
        .code(2)
        .stderr("ERROR: invalid residual bash path: 'scripts/../escape.sh'\n");

    write(
        root,
        "scripts/residual-bash-paths.txt",
        b"scripts/missing.sh\n",
    );
    larch()
        .args([
            "residual-bash",
            "paths",
            "--root",
            &root.display().to_string(),
            "--check-exists",
        ])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("missing residual bash path under"));
}

#[test]
fn verify_skill_called_covers_sentinel_stdout_and_malformed_modes() {
    let directory = TempDir::new().expect("temporary verification root");
    let root = directory.path();
    write(root, "sentinel", b"ok\n");
    write(root, "empty-sentinel", b"");
    write(root, "stdout.txt", b"alpha\nrelease-42\n");
    larch()
        .args([
            "verify",
            "skill-called",
            "--sentinel-file",
            &root.join("sentinel").display().to_string(),
        ])
        .assert()
        .success()
        .stdout("VERIFIED=true\nREASON=ok\n");
    larch()
        .args([
            "verify",
            "skill-called",
            "--sentinel-file",
            &root.join("missing").display().to_string(),
        ])
        .assert()
        .success()
        .stdout("VERIFIED=false\nREASON=missing_path\n");
    larch()
        .args([
            "verify",
            "skill-called",
            "--sentinel-file",
            &root.join("empty-sentinel").display().to_string(),
        ])
        .assert()
        .success()
        .stdout("VERIFIED=false\nREASON=empty_file\n");
    larch()
        .args([
            "verify",
            "skill-called",
            "--stdout-line",
            "^release-[0-9]+$",
            "--stdout-file",
            &root.join("stdout.txt").display().to_string(),
        ])
        .assert()
        .success()
        .stdout("VERIFIED=true\nREASON=ok\n");
    larch()
        .args([
            "verify",
            "skill-called",
            "--stdout-line",
            "^absent$",
            "--stdout-file",
            &root.join("stdout.txt").display().to_string(),
        ])
        .assert()
        .success()
        .stdout("VERIFIED=false\nREASON=no_match\n");
    larch()
        .args([
            "verify",
            "skill-called",
            "--stdout-line",
            "[",
            "--stdout-file",
            &root.join("stdout.txt").display().to_string(),
        ])
        .assert()
        .failure()
        .stderr("ERROR: grep failed (exit 2) - regex may be malformed or file unreadable\n");
    larch()
        .args([
            "verify",
            "skill-called",
            "--stdout-line",
            "release",
            "--stdout-file",
            &root.join("missing-stdout.txt").display().to_string(),
        ])
        .assert()
        .success()
        .stdout("VERIFIED=false\nREASON=missing_stdout_file\n");
    larch()
        .args(["verify", "skill-called", "--commit-delta"])
        .assert()
        .failure()
        .stderr(
            "Usage: verify skill-called (--sentinel-file PATH | --stdout-line RE --stdout-file PATH | --commit-delta N --before-count N)\n",
        );
}

#[test]
fn verify_skill_called_covers_commit_delta_mode() {
    let repository = repository();
    let repository_root = repository.path();
    write(repository_root, "tracked.txt", b"one\n");
    git(repository_root, &["add", "tracked.txt"]);
    git(
        repository_root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "base",
        ],
    );
    git(repository_root, &["switch", "-q", "-c", "feature"]);
    write(repository_root, "tracked.txt", b"two\n");
    git(repository_root, &["add", "tracked.txt"]);
    git(
        repository_root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "change",
        ],
    );
    larch()
        .args([
            "verify",
            "skill-called",
            "--commit-delta",
            "1",
            "--before-count",
            "0",
        ])
        .current_dir(repository_root)
        .assert()
        .success()
        .stdout("VERIFIED=true\nREASON=ok\n");
    larch()
        .args([
            "verify",
            "skill-called",
            "--commit-delta",
            "0",
            "--before-count",
            "2",
        ])
        .current_dir(repository_root)
        .assert()
        .success()
        .stdout("VERIFIED=false\nREASON=commit_delta_mismatch\n");
}

/// #10074: a pre-commit hook that can't read the inventory fails; it never
/// passes with no file checked. What the reader refuses is tested beside it, in
/// `larch-harness-mark`; each run here builds it anew.
#[test]
fn inventory_hooks_fail_without_their_inventory() {
    let repository = repository();
    let root = repository.path();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let hooks = [
        "scripts/pre-commit-bash-syntax.sh",
        "scripts/pre-commit-shellcheck.sh",
    ];
    let reader = "crates/larch-harness-mark/src/residual_bash_main.rs";
    for file in [
        hooks[0],
        hooks[1],
        reader,
        "crates/larch-harness-mark/src/residual_bash.rs",
    ] {
        write(root, file, &fs::read(source.join(file)).expect("source"));
    }
    let inventory = "scripts/residual-bash-paths.txt";
    write(root, inventory, b"scripts/good.sh\n");
    write(root, "scripts/good.sh", b"#!/usr/bin/env bash\ntrue\n");
    write(root, "scripts/bad.sh", b"#!/usr/bin/env bash\nif\n");
    let run = |hook: &str, files: &[&str]| {
        let mut command = Command::new("bash");
        command.arg(root.join(hook)).args(files).current_dir(root);
        command.assert()
    };

    // Both hooks build and run the reader by the same lines under `set -e`, so
    // each way it can fail is shown on one of them.
    let [syntax, shellcheck] = hooks.map(|hook| {
        let text = fs::read_to_string(root.join(hook)).expect("hook");
        let (before, reading) = text.split_once("\nscratch=").expect("the reader's lines");
        assert!(before.contains("\nset -euo pipefail\n"), "{hook}");
        let (reading, _) = reading
            .split_once("\nselected=()\n")
            .expect("the end of the reader's lines");
        reading.to_owned()
    });
    assert_eq!(syntax, shellcheck);

    // The listed file is checked, and a file off the inventory is not, alone
    // or beside it.
    run(hooks[0], &["scripts/bad.sh"]).success();
    run(hooks[0], &["scripts/good.sh", "scripts/bad.sh"]).success();
    write(root, inventory, b"scripts/good.sh\nscripts/bad.sh\n");
    run(hooks[0], &["scripts/bad.sh"]).failure();

    write(root, inventory, b"scripts/good.sh\nscripts/good.sh\n");
    run(hooks[1], &["scripts/good.sh"])
        .failure()
        .stderr(predicate::str::contains("duplicate residual bash path"));
    write(root, inventory, b"scripts/good.sh\n");
    write(root, reader, b"no Rust\n");
    run(hooks[0], &["scripts/good.sh"])
        .failure()
        .stderr(predicate::str::contains("error"));
}
