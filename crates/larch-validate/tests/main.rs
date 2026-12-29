//! The commands as they are run, each with a state directory of the test's own.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

/// What a command of the driver says, and whether it succeeded.
fn larch_validate(home: &Path, arguments: &[&str]) -> (bool, String) {
    let ended = Command::new(env!("CARGO_BIN_EXE_larch-validate"))
        .args(arguments)
        .current_dir(home.join("clone"))
        .env("HOME", home)
        .env("LARCH_VALIDATE_STATE", home.join("state"))
        .env("LARCH_VALIDATE_TOOLS", home.join("tools"))
        .env_remove("LARCH_VALIDATE_WATCH")
        .output()
        .expect("the driver");
    let text = String::from_utf8_lossy(&ended.stdout).into_owned();
    (ended.status.success(), text)
}

fn git(clone: &Path, arguments: &[&str]) {
    let status = Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(arguments)
        .current_dir(clone)
        .status()
        .expect("git");
    assert!(status.success(), "git {arguments:?}");
}

/// Every pinned tool with its version. `gitleaks` finds something, so that a
/// validation ends with its first check.
fn tools(bin: &Path) {
    fs::create_dir_all(bin).expect("directory");
    let pins = include_str!("../src/pins.rs");
    let values = |field: &str| -> Vec<String> {
        pins.lines()
            .filter_map(|line| line.trim().strip_prefix(field)?.strip_suffix("\","))
            .map(ToOwned::to_owned)
            .collect()
    };
    for (name, version) in values("name: \"").iter().zip(values("version: \"")) {
        let program = bin.join(name);
        let script =
            format!("#!/bin/sh\ncase \"$*\" in *version) echo {version} ;; *) exit 1 ;; esac\n");
        fs::write(&program, script).expect("tool");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("mode");
    }
}

#[test]
fn only_the_command_for_it_starts_the_worker_for_open_pull_requests() {
    let home = tempfile::tempdir().expect("home");
    let home = home.path();
    tools(&home.join("tools/bin"));
    let clone = home.join("clone");
    let workflows = clone.join(".github/workflows");
    fs::create_dir_all(&workflows).expect("directory");
    fs::create_dir(clone.join("crates")).expect("directory");
    fs::write(clone.join(".gitignore"), "target\n").expect("file");
    for name in ["lint", "agent-linters"] {
        fs::write(workflows.join(format!("requirements-{name}.txt")), "").expect("file");
    }
    git(&clone, &["init", "--quiet"]);
    git(
        &clone,
        &["remote", "add", "origin", &clone.display().to_string()],
    );
    git(&clone, &["add", "."]);
    git(&clone, &["commit", "--quiet", "--message", "One"]);
    git(&clone, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    // The supervisor's program can't take the place of this directory, so an
    // attempt to start one leaves its lock file and starts nothing.
    let watch = home.join("state/watch");
    fs::create_dir_all(watch.join("larch-validate/full")).expect("directory");
    let supervisor = watch.join("supervisor");

    let (_, quick) = larch_validate(home, &["quick"]);
    assert!(clone.join("target/validate/quick/lock").exists(), "{quick}");
    assert!(!supervisor.exists(), "quick: {quick}");

    let (started, text) = larch_validate(home, &["start"]);
    assert!(started, "{text}");
    let (_, result) = larch_validate(home, &["wait"]);
    assert!(result.starts_with("FAIL "), "{result}");
    assert!(!supervisor.exists(), "start: {text}");

    let (started, text) = larch_validate(home, &["watch"]);
    assert!(!started, "{text}");
    assert!(supervisor.exists(), "{text}");
}
