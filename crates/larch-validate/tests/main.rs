//! The commands as they are run, each with a state directory of the test's own.

use std::fs;
use std::io::{BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// What a command of the driver says, and whether it succeeded.
fn larch_validate(home: &Path, arguments: &[&str]) -> (bool, String) {
    let path = std::env::var("PATH").expect("a path");
    let ended = Command::new(env!("CARGO_BIN_EXE_larch-validate"))
        .args(arguments)
        .current_dir(home.join("clone"))
        .env("HOME", home)
        .env("PATH", format!("{}/tools/bin:{path}", home.display()))
        .env("LARCH_VALIDATE_STATE", home.join("state"))
        .env("LARCH_VALIDATE_TOOLS", home.join("tools"))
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

/// Every pinned tool, as far as it tells its version. The scan for secrets keeps what `a`
/// holds where it runs.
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
        fs::write(
            &program,
            format!(
                "#!/bin/sh\n[ \"$1\" != detect ] || cat a >> \"${{0%/*}}/seen\"\necho {version}\n"
            ),
        )
        .expect("tool");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("mode");
    }
}

#[test]
fn a_quick_run_begins_and_a_validation_is_started_and_waited_for() {
    let home = tempfile::tempdir().expect("home");
    let home = home.path();
    tools(&home.join("tools/bin"));
    let clone = home.join("clone");
    let workflows = clone.join(".github/workflows");
    fs::create_dir_all(&workflows).expect("directory");
    fs::create_dir(clone.join("crates")).expect("directory");
    fs::write(clone.join(".gitignore"), "target\n").expect("file");
    fs::write(clone.join("a"), "one\n").expect("file");
    for name in ["lint", "agent-linters"] {
        fs::write(workflows.join(format!("requirements-{name}.txt")), "").expect("file");
    }
    git(&clone, &["init", "--quiet"]);
    // It doesn't exist, so a validation ends before its first check.
    let origin = home.join("origin").display().to_string();
    git(&clone, &["remote", "add", "origin", &origin]);
    git(&clone, &["add", "."]);
    git(&clone, &["commit", "--quiet", "--message", "One"]);
    git(&clone, &["update-ref", "refs/remotes/origin/main", "HEAD"]);

    let (_, quick) = larch_validate(home, &["quick"]);
    assert!(clone.join("target/validate/quick/lock").exists(), "{quick}");

    let (started, text) = larch_validate(home, &["start"]);
    assert!(started, "{text}");
    let (_, result) = larch_validate(home, &["wait"]);
    assert!(result.starts_with("FAIL git ls-remote failed"), "{result}");

    // While an earlier request runs, the clone goes on to a second commit.
    let earlier = home.join("state/requests/000000000002-earlier");
    fs::create_dir(&earlier).expect("directory");
    let alive = fs::File::create(earlier.join("alive")).expect("file");
    alive.lock().expect("a lock");
    let (started, text) = larch_validate(home, &["start"]);
    assert!(started && text.starts_with("started"), "{text}");
    fs::write(clone.join("a"), "two\n").expect("file");
    git(&clone, &["commit", "--quiet", "--all", "--message", "Two"]);
    let (renewed, text) = larch_validate(home, &["start", "--asap"]);
    assert!(renewed && text.starts_with("put in the place"), "{text}");
    let (joined, text) = larch_validate(home, &["start", "--repair"]);
    assert!(joined && text.starts_with("joined"), "{text}");
    // The clone is free: neither an edit nor another commit there changes the result.
    fs::write(clone.join("an-edit"), "").expect("file");
    git(&clone, &["checkout", "--quiet", "--detach", "HEAD~1"]);
    drop(alive);
    let (_, result) = larch_validate(home, &["wait"]);
    git(&clone, &["checkout", "--quiet", "-"]);
    fs::remove_file(clone.join("an-edit")).expect("gone");
    assert!(result.contains("That is no result for"), "{result}");
    let (_, result) = larch_validate(home, &["wait"]);
    assert!(result.starts_with("FAIL git ls-remote failed"), "{result}");
    let trees = fs::read_dir(home.join("state/trees")).expect("folders");
    assert_eq!(trees.count(), 1);
    let progress = text
        .lines()
        .find_map(|line| line.strip_prefix("progress: "));
    let progress = Path::new(progress.expect("its progress"));
    assert!(progress.starts_with(home) && progress.to_string_lossy().contains("/000000000003-"));
    let class = fs::read_to_string(progress.with_file_name("class")).expect("its class");
    assert!(class.starts_with("1 "), "{class}");
    let progress = fs::read_to_string(progress).expect("its progress");
    let went_on = progress.matches("goes on with a later commit").count();
    assert_eq!(went_on, 1, "{progress}");

    // With a receipt only the scans are left. They read the commit, whatever the clone does.
    git(home, &["init", "--quiet", "--bare", "origin"]);
    let push = "git push --quiet origin HEAD:refs/larch-validated/v2-mac/$(git rev-parse HEAD:)";
    let pushed = Command::new("sh")
        .args(["-c", push])
        .current_dir(&clone)
        .status();
    assert!(pushed.expect("git").success());
    let earlier = home.join("state/requests/000000000004-earlier");
    fs::create_dir(&earlier).expect("directory");
    let alive = fs::File::create(earlier.join("alive")).expect("file");
    alive.lock().expect("a lock");
    let (started, text) = larch_validate(home, &["start"]);
    assert!(started, "{text}");
    fs::write(clone.join("a"), "an edit\n").expect("file");
    drop(alive);
    let (passed, result) = larch_validate(home, &["wait"]);
    let folder = fs::read_dir(home.join("state/trees")).expect("folders");
    let folder = folder.map(|one| one.expect("a folder").path()).next();
    let held = fs::read_to_string(folder.expect("one").join("tree/a"));
    assert_eq!(held.expect("a"), "two\n");
    // A validation runs this test in a sandbox, in which the scans can't have their own.
    if !result.contains("Operation not permitted") {
        assert!(passed && result.contains("covers this tree"), "{result}");
        let seen = fs::read_to_string(home.join("tools/bin/seen")).expect("the scans");
        assert_eq!(seen, "two\n".repeat(3));
    }
}

/// A caller that reads nothing must not keep the turn from the others.
#[test]
fn a_command_gives_its_turn_away_though_its_output_is_stuck() {
    let home = tempfile::tempdir().expect("home");
    let home = home.path();
    fs::create_dir(home.join("clone")).expect("directory");
    let (reader, writer) = std::io::pipe().expect("a pipe");
    let mut fills = writer.try_clone().expect("the pipe");
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = Arc::clone(&stop);
    let full = std::thread::spawn(move || {
        while !stopped.load(Ordering::Acquire) {
            fills.write_all(&[b'x'; 4096]).expect("the pipe");
        }
    });
    std::thread::sleep(Duration::from_millis(500));
    let mut driver = Command::new(env!("CARGO_BIN_EXE_larch-validate"))
        .args(["shared", "--", "echo", "kept to the end"])
        .current_dir(home.join("clone"))
        .env("HOME", home)
        .env("LARCH_VALIDATE_STATE", home.join("state"))
        .stdout(writer)
        .spawn()
        .expect("the driver");
    let ended = || {
        let requests = fs::read_dir(home.join("state/requests")).ok()?;
        let mut requests = requests.filter_map(|entry| Some(entry.ok()?.path()));
        requests.find_map(|one| fs::read_to_string(one.join("status")).ok())
    };
    let result = (0..300).find_map(|_| {
        std::thread::sleep(Duration::from_millis(100));
        ended()
    });
    let still_there = driver.try_wait().expect("the driver").is_none();
    // The next request removes what an ended quick run left.
    let shows = "echo ${LARCH_VALIDATE_STATE+kept} $LARCH_TURN";
    let (passed, text) = larch_validate(home, &["shared", "--", "sh", "-c", shows]);
    assert!(passed && text.contains("kept held\n"), "{text}");
    stop.store(true, Ordering::Release);
    let mut told = String::new();
    BufReader::new(reader)
        .read_to_string(&mut told)
        .expect("text");
    full.join().expect("the pipe");
    driver.wait().expect("the driver");
    assert!(told.contains("kept to the end\n"), "{told}");
    assert_eq!(result.as_deref(), Some("a quick run ended\n"));
    assert!(still_there, "its output was not stuck");
}

/// Run a shell with the name `name`, in which `HOME` is a directory that has a
/// driver. It asks for the target that ends an old supervisor, and then goes on.
/// `ps` shows its words as those of a program.
fn asked_by(name: &str, verb: &str) -> Output {
    let home = tempfile::Builder::new().prefix("a b").tempdir();
    let home = home.expect("home");
    let watch = home.path().join("watch");
    fs::create_dir(&watch).expect("directory");
    fs::write(watch.join("larch-validate"), "").expect("a driver");
    let script = "make -C \"$1\" validate-watch-worker\necho goes on\n";
    fs::write(home.path().join(verb), script).expect("a script");
    Command::new("/bin/sh")
        .arg0(name.replace("HOME", &home.path().display().to_string()))
        .arg(verb)
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .current_dir(&home)
        .env_remove("MAKEFLAGS")
        .env_remove("MAKELEVEL")
        .output()
        .expect("a shell")
}

#[test]
fn the_supervisor_of_an_older_branch_is_ended_and_nothing_else() {
    let ended = asked_by("HOME/watch/larch-validate", "supervise");
    assert_eq!(ended.status.signal(), Some(15), "{ended:?}");
    for (name, verb) in [
        ("HOME/watch/larch-validate", "start"),
        ("/bin/sh", "supervise"),
        ("/bin/sh", "larch-validate supervise x"),
        ("/bin/sh HOME/watch/larch-validate", "supervise"),
    ] {
        let other = asked_by(name, verb);
        assert!(other.status.success(), "{name} {verb}: {other:?}");
        assert!(other.stdout.ends_with(b"goes on\n"), "{other:?}");
    }
}
