#![cfg(any(target_os = "macos", target_os = "linux"))]

use larch_adapters::{
    SystemProcessIdentityHost,
    progress_state::{activate_run, append_breadcrumb, progress_paths, read_active_run_id},
    statusline::{StatuslineEnvironment, render, session_reset},
};
use larch_core::{ProcessBirthIdentity, RegistryEntry, read_process_identity, write_entry_at};
use larch_test_support::fake_registry_entry;
use std::{fs, os::unix::fs::PermissionsExt as _};

/// A daemon removes its result when it starts, so a running job has none.
#[test]
fn a_running_job_without_a_result_keeps_its_step_visible_and_its_run_active() {
    let sandbox = tempfile::tempdir().expect("sandbox");
    let clone = sandbox.path().join("clone");
    let session = sandbox.path().join("session");
    let registry = sandbox.path().join("registry");
    for directory in [&clone, &session, &registry] {
        fs::create_dir(directory).expect("directory");
    }
    fs::set_permissions(&registry, fs::Permissions::from_mode(0o700)).expect("mode");
    let paths = progress_paths(sandbox.path(), &clone);
    activate_run(&paths, "run-1").expect("activate");
    assert!(append_breadcrumb(&paths, "implement", "5", "review started"));

    let pid = i32::try_from(std::process::id()).expect("PID");
    let this = read_process_identity(&SystemProcessIdentityHost::new(), pid, "");
    let this = this.expect("identity");
    let mut job = RegistryEntry {
        clone_path: fs::canonicalize(&clone).expect("clone"),
        daemon: this.clone(),
        child: this,
        ..fake_registry_entry(&session, "run-1", "review")
    };
    let row = write_entry_at(&job, Some(&registry)).expect("row");
    assert!(!job.result_env.exists());

    let environment = StatuslineEnvironment {
        cache_home: sandbox.path().to_path_buf(),
        bgjob_registry_root: Some(registry.clone()),
        lines: None,
        stale_after_s: None,
        hide_after_s: None,
        columns: None,
        // Long after any breadcrumb of this test is hidden.
        now_override: Some("99999999999".to_owned()),
    };
    let payload = serde_json::json!({
        "workspace": {"current_dir": clone.to_string_lossy()},
        "source": "startup",
    })
    .to_string();
    let assert_live = || {
        let line = render(&payload, &environment);
        assert!(line.contains("review started") && !line.contains("stale"), "{line:?}");
        assert!(!session_reset(&payload, &environment));
        assert_eq!(read_active_run_id(&paths).as_deref(), Some("run-1"));
    };
    assert_live();
    // The job goes on while its heartbeat can't be written.
    job.heartbeat_epoch -= 3_600;
    write_entry_at(&job, Some(&registry)).expect("row");
    assert_live();

    // Once the job is over, nothing keeps either, with its row left or not.
    let earlier = ProcessBirthIdentity::Darwin {
        seconds: 1,
        microseconds: 0,
    };
    job.daemon.birth_identity = Some(earlier.clone());
    job.child.birth_identity = Some(earlier);
    write_entry_at(&job, Some(&registry)).expect("row");
    assert_eq!(render(&payload, &environment), "");
    fs::remove_file(row).expect("no row");
    assert_eq!(render(&payload, &environment), "");
    assert!(session_reset(&payload, &environment));
    assert_eq!(read_active_run_id(&paths), None);
}
