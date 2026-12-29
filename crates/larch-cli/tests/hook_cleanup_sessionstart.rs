//! `hook cleanup-sessionstart` starts larch's own launcher twice, the second time to
//! outlive the hook. A stand-in for the launcher tells what it was given.
#![cfg(unix)]

use std::{
    fs,
    os::unix::fs::PermissionsExt as _,
    time::{Duration, Instant},
};

use assert_cmd::Command;
use larch_test_support::write_program;

#[test]
fn cleanup_sessionstart_reaps_before_detached_cleanup() {
    let temporary = tempfile::tempdir().expect("temporary root");
    let root = temporary.path();
    fs::create_dir(root.join("scripts")).expect("scripts directory");
    let calls = root.join("calls.txt");
    write_program(
        &root.join("scripts/larch.sh"),
        &format!(
            "#!/bin/sh\nprintf '%s\\t%s\\n' \"$*\" \"${{LARCH_BOOTSTRAP_NO_INSTALL:-}}\" >> '{}'\n",
            calls.display()
        ),
    );

    Command::cargo_bin("larch")
        .expect("larch")
        .args(["hook", "cleanup-sessionstart"])
        .env("CLAUDE_PLUGIN_ROOT", root)
        .env("TMPDIR", root)
        .env_remove("LARCH_BOOTSTRAP_NO_INSTALL")
        .assert()
        .success();
    // The limit only ends a hang.
    let start = Instant::now();
    let lines = loop {
        let lines = fs::read_to_string(&calls).unwrap_or_default();
        if lines.lines().count() >= 2 || start.elapsed() > Duration::from_mins(1) {
            break lines;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(lines, "bgjob reap --max-s 3\t1\ncleanup run\t1\n");
    let logs: Vec<_> = fs::read_dir(root)
        .expect("temporary root")
        .map(|entry| entry.expect("an entry"))
        .filter(|entry| {
            let name = entry.file_name().into_string().expect("text");
            name.strip_prefix("larch-cleanup-sessionstart-")
                .and_then(|rest| rest.strip_suffix(".log"))
                .is_some_and(|pid| pid.parse::<u32>().is_ok())
        })
        .collect();
    assert_eq!(logs.len(), 1, "one log, named by the hook's process");
    let mode = logs[0].metadata().expect("metadata").permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}
