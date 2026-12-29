//! `implement kill-active-leg` on a process that is gone, asked of the machine.
#![cfg(unix)]

use assert_cmd::Command;
use larch_core::implement::{ACTIVE_LEG_IDENTITY_FILE, ACTIVE_LEG_KILL_LOG_FILE};
use serde_json::json;
use std::fs;

#[test]
fn a_stale_record_whose_group_is_gone_is_refused_and_left_in_place() {
    let temporary = tempfile::tempdir().expect("temporary dir");
    let record = temporary.path().join(ACTIVE_LEG_IDENTITY_FILE);
    // PID 2^31-1 cannot be live on any supported host, so validation reports
    // `missing-pid` with no surviving group member to signal. The retired
    // owner logs that refusal and keeps the sidecar rather than unlinking a
    // record it could not prove it had finished with.
    let identity = json!({
        "pid": 2_147_483_647_i64,
        "pgid": 2_147_483_647_i64,
        "start_time": "Fri Jul 3 17:01:02 2026",
        "command_signature": "python cli.py checks run-relevant",
        "expected_signature": "python cli.py checks run-relevant",
        "owner_token": "owner-1",
        "writer_pid": 7,
    });
    fs::write(&record, identity.to_string()).expect("write record");
    Command::cargo_bin("larch")
        .expect("larch")
        .args(["implement", "kill-active-leg", "--implement-tmpdir"])
        .arg(temporary.path())
        .args(["--owner-token", "owner-1"])
        .assert()
        .success();
    assert!(record.exists(), "the sidecar outlives an unprovable kill");
    let log = fs::read_to_string(temporary.path().join(ACTIVE_LEG_KILL_LOG_FILE)).expect("the log");
    assert!(log.contains("missing-pid"), "{log}");
    assert!(log.contains("\"event\":\"refusal\""), "{log}");
}
