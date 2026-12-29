//! The `cargo` call of a release build, with a script for `cargo`: what it sees, how
//! it ends, and that a stop reaches all that it started.

#![cfg(unix)]

use std::{
    ffi::OsString,
    fs,
    os::unix::process::ExitStatusExt as _,
    path::Path,
    time::{Duration, Instant},
};

use larch_adapters::{
    ReleaseCargoEnd, run_release_cargo,
    runtime::{Cancellation, LarchRuntime},
};

/// Run `script` for `cargo` in `directory`, whose `PATH` is all that it is given.
fn cargo(directory: &Path, script: &str, cancellation: &Cancellation) -> ReleaseCargoEnd {
    let program = directory.join("cargo");
    larch_test_support::write_program(&program, &format!("#!/bin/bash\n{script}\n"));
    let mut path = directory.as_os_str().to_owned();
    path.push(":/usr/bin:/bin");
    let environment = [(OsString::from("PATH"), path)];
    let grace = Duration::from_millis(500);
    LarchRuntime::current_thread()
        .expect("runtime")
        .block_on(run_release_cargo(
            directory,
            &["build", "two words"],
            &environment,
            grace,
            cancellation,
        ))
        .expect("started")
}

#[test]
fn a_release_cargo_call_sees_only_its_own_environment_and_tells_its_end() {
    let directory = tempfile::tempdir().expect("directory");
    for (end, code, signal) in [
        ("exit 0", Some(0), None),
        ("exit 3", Some(3), None),
        ("exit 101", Some(101), None),
        ("kill -KILL $$", None, Some(9)),
    ] {
        let script = format!("printf '%s|' \"$@\" > words; /usr/bin/env > seen; {end}");
        let ended = cargo(directory.path(), &script, &Cancellation::new());
        let status = ended.status.expect("waited").expect("a status");
        assert_eq!((status.code(), status.signal()), (code, signal), "{end}");
        ended.stopped.expect("stopped");
        let read = |name| fs::read_to_string(directory.path().join(name)).expect(name);
        assert_eq!(read("words"), "build|two words|");
        let names = read("seen");
        assert!(names.contains("PATH=") && !names.contains("HOME="));
    }
}

#[test]
fn a_cancelled_release_cargo_call_stops_with_every_process_below_it() {
    let directory = tempfile::tempdir().expect("directory");
    let children = directory.path().join("children");
    // One child in the call's process group and one in its own group. Both
    // end by themselves, so a failed test leaves nothing behind for long.
    let script = "sleep 120 & a=$!; set -m; sleep 120 & \
         ps -o pgid= -p $a > groups; ps -o pgid= -p $! >> groups; \
         echo \"$a $!\" > new; mv new children; wait";
    let cancellation = Cancellation::new();
    let (ended, ready) = std::thread::scope(|scope| {
        let ready = scope.spawn(|| {
            let deadline = Instant::now() + Duration::from_mins(1);
            while !children.exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            cancellation.cancel();
            children.exists()
        });
        let ended = cargo(directory.path(), script, &cancellation);
        (ended, ready.join().expect("a waiter"))
    });
    assert!(ready, "the call never started its children");
    assert_eq!(ended.status.expect("waited"), None);
    ended.stopped.expect("stopped");
    let groups = fs::read_to_string(directory.path().join("groups")).expect("groups");
    let groups: Vec<_> = groups.split_whitespace().collect();
    assert!(groups.len() == 2 && groups[0] != groups[1], "{groups:?}");
    let children = fs::read_to_string(&children).expect("children");
    assert_eq!(children.split_whitespace().count(), 2);
    for child in children.split_whitespace() {
        let child = nix::unistd::Pid::from_raw(child.parse().expect("process id"));
        let deadline = Instant::now() + Duration::from_secs(20);
        while nix::sys::signal::kill(child, None).is_ok() {
            assert!(Instant::now() < deadline, "{child} outlived its call");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
