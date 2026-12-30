//! What the guard sees and what it leaves alone. Each `probe_*` runs in a process
//! of its own, since a violation fails the process.

use std::{
    os::unix::process::CommandExt,
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

use larch_unit_test_starts::starting_programs;

/// How each line of the guard begins.
const GUARD: &str = "larch-unit-test-starts: ";

/// The probe, whether it ends well, and what the guard says.
const PROBES: [(&str, bool, &[&str]); 25] = [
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
    (
        "probe_fewer",
        false,
        &["probe_fewer started true 1 times, at least 2 are on its list: lower it"],
    ),
    (
        "probe_neighbour",
        false,
        &["started true, which isn't on its list"],
    ),
    (
        "probe_left_open",
        false,
        &[
            "a test ended without the end of its allowance",
            "started true, which isn't on its list",
        ],
    ),
    (
        "probe_starts_at_the_end",
        false,
        &["started true, which isn't on its list"],
    ),
    ("probe_failures_at_the_end", true, &[]),
    (
        "probe_named_self",
        false,
        &["started another program named self, which isn't on its list"],
    ),
    ("probe_many", false, &["and 4 more starts"]),
    (
        "probe_no_room",
        false,
        &["there was no room for 2 more starts"],
    ),
    ("probe_reused_threads", true, &[]),
    ("probe_writes_a_script", true, &[]),
    (
        "probe_copies",
        false,
        &["started cp, which isn't on its list"],
    ),
    ("probe_panics", false, &["the test's own words"]),
];

fn probe(name: &str) -> Command {
    let mut probe = Command::new(std::env::current_exe().expect("this executable"));
    probe.args(["--exact", name, "--ignored", "--nocapture"]);
    probe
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
    let ends = PROBES.map(|(name, ..)| probe(name).output().expect("start the probe"));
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

/// Such a run compares stored answers with the installed `git`.
#[test]
fn a_run_that_collects_answers_of_git_may_start_programs() {
    let _starts = starting_programs();
    let mut run = probe("probe_swallowed_git");
    let end = run.env("LARCH_COLLECT_GIT", "/no/such/file").output();
    assert!(end.expect("start the probe").status.success());
    // Neither an empty name nor another program is one of such a run.
    let mut run = probe("probe_swallowed_git");
    let end = run.env("LARCH_COLLECT_GIT", "").output();
    assert_eq!(end.expect("start the probe").status.code(), Some(101));
    let mut run = probe("probe_swallowed");
    let end = run.env("LARCH_COLLECT_GIT", "/no/such/file").output();
    assert_eq!(end.expect("start the probe").status.code(), Some(101));
}

/// What `files.c` writes for a probe that nextest would start as a test of larch-cli.
#[cfg(target_os = "linux")]
#[test]
fn the_file_calls_of_a_test_are_counted() {
    let _starts = starting_programs();
    let counts = ["probe_nothing", "probe_file_calls"].map(|name| {
        let file = std::env::temp_dir().join(format!("larch-{name}-{}", std::process::id()));
        let end = probe(name)
            .env("LARCH_FILE_COUNTS", &file)
            .env("NEXTEST_BINARY_ID", "larch-cli::bin/larch")
            .env("NEXTEST_TEST_NAME", name)
            .output();
        assert!(end.expect("start the probe").status.success());
        let line = std::fs::read_to_string(&file).expect("the counts");
        std::fs::remove_file(&file).expect("remove the counts");
        let columns: Vec<_> = line.trim_end().split('\t').collect();
        assert_eq!((columns.len(), columns[0]), (4, name), "{line}");
        [columns[1], columns[2]].map(|count| count.parse::<u32>().expect("a count"))
    });
    let [nothing, calls] = counts;
    assert_eq!([calls[0] - nothing[0], calls[1] - nothing[1]], [4, 5]);
    // Nobody would miss the line of a child, so one that can't be written fails.
    let end = probe("probe_nothing")
        .env("LARCH_FILE_COUNTS", "/dev/full")
        .env("NEXTEST_BINARY_ID", "larch-cli::bin/larch")
        .env("NEXTEST_TEST_NAME", "probe_nothing")
        .output();
    assert_eq!(end.expect("start the probe").status.code(), Some(101));
}

/// Four opens and five changes.
#[test]
#[ignore = "a probe"]
fn probe_file_calls() {
    let folder = std::env::temp_dir().join(format!("larch-probe-files-{}", std::process::id()));
    std::fs::create_dir(&folder).expect("a folder");
    let (one, two) = (folder.join("one"), folder.join("two"));
    drop(std::fs::File::create(&one).expect("a file"));
    std::fs::rename(&one, &two).expect("another name");
    let reader = thread::spawn(move || {
        for _ in 0..2 {
            drop(std::fs::File::open(&two).expect("the file"));
        }
        assert!(std::fs::File::open(&one).is_err());
        assert_eq!(std::fs::read_dir(&folder).expect("the folder").count(), 1);
        std::fs::remove_file(two).expect("remove the file");
        std::fs::remove_dir(folder).expect("remove the folder");
    });
    reader.join().expect("the thread");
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
fn probe_swallowed_git() {
    let folder = std::env::temp_dir().join(format!("starts-{}", std::process::id()));
    std::fs::create_dir(&folder).expect("a folder");
    std::os::unix::fs::symlink("/usr/bin/true", folder.join("git")).expect("a link");
    let _ = Command::new(folder.join("git")).status();
    std::fs::remove_dir_all(&folder).expect("removed");
}

/// Starts go on while the process ends.
#[test]
#[ignore = "a probe"]
fn probe_starts_at_the_end() {
    let (go, wait) = mpsc::channel::<()>();
    thread::spawn(move || {
        loop {
            let _ = Command::new("true").status();
            let _ = fork_and_start("true");
            let _ = go.send(());
        }
    });
    wait.recv().expect("the first two");
}

/// As above, with launches that fail: none of them counts.
#[test]
#[ignore = "a probe"]
fn probe_failures_at_the_end() {
    let (go, wait) = mpsc::channel::<()>();
    for _ in 0..4 {
        let go = go.clone();
        thread::spawn(move || {
            loop {
                assert!(fork_and_start("no-such-program").is_err());
                let _ = go.send(());
            }
        });
    }
    wait.recv().expect("the first");
}

/// Another executable of this name isn't the test executable.
#[test]
#[ignore = "a probe"]
fn probe_named_self() {
    let _starts = starting_programs();
    let own = std::env::current_exe().expect("this executable");
    assert!(Command::new(own).arg("--list").output().is_ok());
    let folder = std::env::temp_dir().join(format!("starts-{}", std::process::id()));
    std::fs::create_dir(&folder).expect("a folder");
    std::os::unix::fs::symlink("/usr/bin/true", folder.join("self")).expect("a link");
    assert!(Command::new(folder.join("self")).status().is_ok());
    std::fs::remove_dir_all(&folder).expect("removed");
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
    start("true");
    start("false");
}

/// The test goes on after its allowance.
#[test]
#[ignore = "a probe"]
fn probe_ended() {
    let starts = starting_programs();
    start("true");
    drop(starts);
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
    start("true");
    drop(first);
    let _second = starting_programs();
    go.send(()).expect("the worker");
    worker.join().expect("the worker");
}

#[test]
#[ignore = "a probe"]
fn probe_fewer() {
    let _starts = starting_programs();
    start("true");
}

/// A thread that was there before, as that of another test is, has nothing of this
/// test's allowance.
#[test]
#[ignore = "a probe"]
fn probe_neighbour() {
    let (go, wait) = mpsc::channel::<()>();
    let neighbour = thread::spawn(move || {
        wait.recv().expect("the allowance");
        start("true");
    });
    let _starts = starting_programs();
    start("true");
    go.send(()).expect("the neighbour");
    neighbour.join().expect("the neighbour");
}

/// The allowance ends with the thread it was given to, also for the threads that
/// this one made.
#[test]
#[ignore = "a probe"]
fn probe_left_open() {
    let (go, wait) = mpsc::channel::<()>();
    let test = thread::Builder::new().name("probe_left_open".to_owned());
    let test = test.spawn(move || {
        std::mem::forget(starting_programs());
        start("true");
        thread::spawn(move || {
            wait.recv().expect("the end of the test");
            start("true");
        })
    });
    let worker = test.expect("a thread").join().expect("the test");
    go.send(()).expect("the worker");
    worker.join().expect("the worker");
}

#[test]
#[ignore = "a probe"]
fn probe_replaced() {
    let _ = Command::new("true").exec();
}

/// More violations than are told one by one.
#[test]
#[ignore = "a probe"]
fn probe_many() {
    for _ in 0..68 {
        start("true");
    }
}

/// More launches than the guard has records for. Those that fail count for nothing.
#[test]
#[ignore = "a probe"]
fn probe_no_room() {
    for _ in 0..32_768 {
        assert!(Command::new("/no/such/program").spawn().is_err());
    }
    start("true");
    assert!(fork_and_start("true").is_ok());
}

/// Written by another process on Linux, which the guard knows.
#[test]
#[ignore = "a probe"]
fn probe_writes_a_script() {
    let folder = larch_test_support::TestWorkspace::new().expect("a folder");
    let script = folder.path("script").expect("a path");
    // A new file each time, unlike `write_program`.
    larch_test_support::replace_program(&script, "#!/bin/sh\nexit 7\n");
    assert!(script.is_file());
}

/// The same program for anything else.
#[test]
#[ignore = "a probe"]
fn probe_copies() {
    start("/bin/cp");
}

/// The number of a joined thread comes again at once in another one, while the
/// allowance opens and closes.
#[test]
#[ignore = "a probe"]
fn probe_reused_threads() {
    /// Ends the others whatever fails here.
    struct End<'a>(&'a AtomicBool);
    impl Drop for End<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    let ended = AtomicBool::new(false);
    thread::scope(|scope| {
        let _end = End(&ended);
        for _ in 0..4 {
            scope.spawn(|| {
                while !ended.load(Ordering::Relaxed) {
                    drop(thread::spawn(|| ()));
                    thread::spawn(|| ()).join().expect("a thread");
                }
            });
        }
        let open_and_close = thread::Builder::new().name("probe_reused_threads".to_owned());
        let done = open_and_close.spawn(|| {
            for _ in 0..2_000 {
                drop(starting_programs());
            }
            let _starts = starting_programs();
            start("true");
        });
        let done = done.expect("a thread").join();
        done.expect("the allowances");
    });
}

#[test]
#[ignore = "a probe"]
fn probe_panics() {
    let _starts = starting_programs();
    start("true");
    panic!("the test's own words");
}
