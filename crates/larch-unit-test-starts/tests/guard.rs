//! What the guard sees and what it leaves alone. Each `probe_*` runs in a process
//! of its own, since a violation fails the process.

use std::{
    os::unix::process::CommandExt,
    process::{Command, Output},
    sync::mpsc,
    thread,
};

use larch_unit_test_starts::starting_programs;

/// How each line of the guard begins.
const GUARD: &str = "larch-unit-test-starts: ";

/// The probe, whether it ends well, and what the guard says.
const PROBES: [(&str, bool, &[&str]); 15] = [
    ("probe_nothing", true, &[]),
    ("probe_listed", true, &[]),
    ("probe_failed_launches", true, &[]),
    ("probe_inherited", true, &[]),
    ("probe_missing_unlisted", true, &[]),
    (
        "probe_swallowed",
        false,
        &["started true, which isn't on its list"],
    ),
    (
        "probe_forked",
        false,
        &["started true, which isn't on its list"],
    ),
    (
        "probe_descendant",
        false,
        &["started true, which isn't on its list"],
    ),
    (
        "probe_other_program",
        false,
        &["probe_other_program started false, which isn't on its list"],
    ),
    (
        "probe_budget",
        false,
        &["probe_budget started true 3 times, at most 1 are on its list"],
    ),
    (
        "probe_ended",
        false,
        &["started true, which isn't on its list"],
    ),
    (
        "probe_reopened",
        false,
        &["started true, which isn't on its list"],
    ),
    (
        "probe_replaced",
        false,
        &["a test replaces its own process by true"],
    ),
    ("probe_many", false, &["and 4 more starts"]),
    ("probe_panics", false, &["the test's own words"]),
];

fn probe(name: &str) -> Output {
    Command::new(std::env::current_exe().expect("this executable"))
        .args(["--exact", name, "--ignored", "--nocapture"])
        .output()
        .expect("start the probe")
}

fn start(program: &str) {
    assert!(Command::new(program).status().is_ok(), "{program}");
}

/// By fork and exec: std takes this way for a user id.
fn fork_and_start(program: &str) -> std::io::Result<std::process::ExitStatus> {
    let own = std::fs::metadata(".").map(|here| std::os::unix::fs::MetadataExt::uid(&here));
    Command::new(program).uid(own?).status()
}

#[test]
fn each_probe_ends_as_it_should() {
    let _starts = starting_programs();
    let ends = PROBES.map(|(name, ..)| probe(name));
    for ((name, well, says), end) in PROBES.iter().zip(ends) {
        let said = String::from_utf8_lossy(&end.stderr).into_owned()
            + &String::from_utf8_lossy(&end.stdout);
        assert_eq!(end.status.success(), *well, "{name}: {said}");
        assert_eq!(
            said.contains(GUARD),
            !well && *name != "probe_panics",
            "{name}: {said}"
        );
        for words in *says {
            assert!(said.contains(words), "{name}: {said}");
        }
        // Only the process failed: the test itself saw nothing.
        if !well && !["probe_replaced", "probe_panics"].contains(name) {
            assert_eq!(end.status.code(), Some(101), "{name}");
            assert!(said.contains("1 passed"), "{name}: {said}");
        }
    }
}

#[test]
#[ignore = "a probe"]
fn probe_nothing() {}

#[test]
#[ignore = "a probe"]
fn probe_listed() {
    let _starts = starting_programs();
    start("true");
    assert!(fork_and_start("true").is_ok());
    let own = std::env::current_exe().expect("this executable");
    assert!(Command::new(own).arg("--list").output().is_ok());
}

#[test]
#[ignore = "a probe"]
fn probe_failed_launches() {
    let _starts = starting_programs();
    for _ in 0..3 {
        let error = Command::new("no-such-program")
            .status()
            .expect_err("no program");
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }
    // At the same time: none of those that fail takes the place of the one that starts.
    thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let error = fork_and_start("/no/such/folder/true").expect_err("no program");
                assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
            });
        }
        scope.spawn(|| assert!(fork_and_start("true").is_ok()));
    });
}

#[test]
#[ignore = "a probe"]
fn probe_missing_unlisted() {
    for error in [
        Command::new("no-such-program")
            .status()
            .expect_err("no program"),
        fork_and_start("no-such-program").expect_err("no program"),
    ] {
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }
}

#[test]
#[ignore = "a probe"]
fn probe_inherited() {
    let _starts = starting_programs();
    thread::spawn(|| thread::spawn(|| start("true")).join())
        .join()
        .expect("a thread")
        .expect("a thread");
    for name in ["another", "tests::other"] {
        let named = thread::Builder::new().name(name.to_owned());
        let made = named.spawn(|| start("true")).expect("a thread");
        made.join().expect("a thread");
    }
}

#[test]
#[ignore = "a probe"]
fn probe_swallowed() {
    let _ = Command::new("true").status();
}

#[test]
#[ignore = "a probe"]
fn probe_forked() {
    let _ = fork_and_start("true");
}

#[test]
#[ignore = "a probe"]
fn probe_descendant() {
    let made = thread::spawn(|| thread::spawn(|| start("true")).join());
    assert!(made.join().is_ok());
}

#[test]
#[ignore = "a probe"]
fn probe_budget() {
    let first = starting_programs();
    start("true");
    drop(first);
    let _starts = starting_programs();
    thread::scope(|scope| {
        scope.spawn(|| start("true"));
        scope.spawn(|| assert!(fork_and_start("true").is_ok()));
    });
}

#[test]
#[ignore = "a probe"]
fn probe_other_program() {
    let _starts = starting_programs();
    start("false");
}

/// The test goes on after its allowance.
#[test]
#[ignore = "a probe"]
fn probe_ended() {
    drop(starting_programs());
    start("true");
}

/// A worker of the first allowance starts a program during the second.
#[test]
#[ignore = "a probe"]
fn probe_reopened() {
    let (go, wait) = mpsc::channel::<()>();
    let first = starting_programs();
    let worker = thread::spawn(move || {
        wait.recv().expect("the second allowance");
        start("true");
    });
    drop(first);
    let _second = starting_programs();
    go.send(()).expect("the worker");
    worker.join().expect("the worker");
}

#[test]
#[ignore = "a probe"]
fn probe_replaced() {
    let _ = Command::new("true").exec();
}

/// More than the guard has room for.
#[test]
#[ignore = "a probe"]
fn probe_many() {
    for _ in 0..68 {
        start("true");
    }
}

#[test]
#[ignore = "a probe"]
fn probe_panics() {
    let _starts = starting_programs();
    start("true");
    panic!("the test's own words");
}
