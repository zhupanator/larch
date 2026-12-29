//! `hook cleanup-sessionstart` starts larch's own launcher twice, the second time to
//! outlive the hook. A stand-in for the launcher tells what it was given.
#![cfg(unix)]

use std::{
    fs,
    os::unix::fs::PermissionsExt as _,
    process::Command,
    time::{Duration, Instant},
};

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

    let mut hook = Command::new(env!("CARGO_BIN_EXE_larch"))
        .args(["hook", "cleanup-sessionstart"])
        .env("CLAUDE_PLUGIN_ROOT", root)
        .env("TMPDIR", root)
        .env_remove("LARCH_BOOTSTRAP_NO_INSTALL")
        .spawn()
        .expect("larch");
    let log = root.join(format!("larch-cleanup-sessionstart-{}.log", hook.id()));
    assert!(hook.wait().expect("its end").success());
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
    let logs = fs::read_dir(root)
        .expect("temporary root")
        .map(|entry| entry.expect("an entry").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "log"));
    assert_eq!(logs.collect::<Vec<_>>(), [log.as_path()], "one log");
    let log = fs::metadata(log).expect("the log");
    assert!(log.is_file());
    assert_eq!(log.permissions().mode() & 0o777, 0o600);
}
