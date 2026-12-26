//! One claim on a job's slot, stops of verified work only, and session
//! directories that stay while a job needs them (#9936).

use super::*;
use larch_core::SlotLock;
use std::process::Output;

const FINALIZE_STATE: &str = "BRANCH_NAME=feature\nPR_NUMBER=\nPR_TITLE=T\nPR_URL=\nISSUE_NUMBER=\nREPO=\nDRAFT=false\nMERGE=false\nDEFERRED=false\nREPO_UNAVAILABLE=true\nPR_CLOSED=false\nDESIGN_ONLY_DONE=false\nBAIL_NEEDS_USER_INPUT=false\nSTALL_TRACKING=false\nDONE_RENAME_APPLIED=false\nEXPECTED_SESSION_ID=owned\nEXPECTED_TMPDIR_BASENAME_PREFIX=other-\n";

fn own_pid() -> i32 {
    std::process::id().try_into().expect("pid")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn signal(pid: i32, signal: nix::sys::signal::Signal) {
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), signal).expect("signal");
}

/// `bgjob start` of `script`, whose `$2` is the file `written` in `tmpdir`.
fn start_script(
    sandbox: &Sandbox,
    step: &str,
    tmpdir: &Path,
    budget_s: &str,
    owner_pid: i32,
    script: &str,
) -> Command {
    let mut command = raw_larch(sandbox);
    command
        .args(["bgjob", "start", "--step", step, "--tmpdir"])
        .arg(tmpdir)
        .args(["--budget-s", budget_s, "--owner-pid"])
        .arg(owner_pid.to_string())
        .args(["--", "/bin/sh", "-c", script, "sh", "-"])
        .arg(tmpdir.join("written"));
    command
}

fn assert_started(mut command: Command) {
    let output = command.output().expect("bgjob start");
    assert!(output.status.success(), "{output:?}");
}

/// The row of a dead job that nothing can prove gone: another program has its
/// PID, and it recorded no birth identity.
fn unprovable_row(sandbox: &mut Sandbox, step: &str, tmpdir: &Path) -> (PathBuf, i32) {
    let log_dir = tmpdir.join("bgjob");
    fs::create_dir_all(&log_dir).expect("bgjob dir");
    let live = sandbox.sleeper();
    wait_for_program(live, "sleep");
    let host = SystemProcessIdentityHost::new();
    let mut child = read_process_identity(&host, live, "").expect("identity");
    let daemon = with_another_birth(child.clone());
    child.birth_identity = None;
    "/bin/another program".clone_into(&mut child.command_signature);
    let entry = RegistryEntry {
        step: step.to_owned(),
        run_id: "unprovable".to_owned(),
        tmpdir: tmpdir.to_path_buf(),
        log_dir: log_dir.clone(),
        clone_path: tmpdir.to_path_buf(),
        daemon,
        child,
        child_allows_exec: false,
        owner: None,
        start_epoch: epoch_now() - 10,
        heartbeat_epoch: epoch_now() - 10,
        budget_s: 1,
        teardown_grace_ms: None,
        stdout_log: log_dir.join(format!("{step}.stdout.log")),
        stderr_log: log_dir.join(format!("{step}.stderr.log")),
        result_env: log_dir.join(format!("{step}.result.env")),
        recovery_inputs_recorded: false,
        merge_result_env: None,
        terminal_stdout_key: None,
        sentinel_paths: Vec::new(),
    };
    let row = write_entry_at(&entry, Some(&sandbox.registry())).expect("registry row");
    (row, live)
}

/// A session directory that `implement cleanup` and the teardown may remove.
fn owned_session(sandbox: &Sandbox, name: &str) -> PathBuf {
    let tmpdir = sandbox.session(name);
    fs::write(tmpdir.join("session-id"), "owned\n").expect("session ID");
    fs::write(tmpdir.join("finalize-state.sh"), FINALIZE_STATE).expect("state");
    tmpdir
}

fn implement_cleanup(sandbox: &Sandbox, tmpdir: &Path) -> Output {
    raw_larch(sandbox)
        .args(["implement", "cleanup", "--implement-tmpdir"])
        .arg(tmpdir)
        .output()
        .expect("implement cleanup")
}

fn teardown(sandbox: &Sandbox, tmpdir: &Path) -> Output {
    raw_larch(sandbox)
        .current_dir(sandbox.root.path())
        .args(["implement-finalize", "teardown", "--state-file"])
        .arg(tmpdir.join("finalize-state.sh"))
        .arg("--implement-tmpdir")
        .arg(tmpdir)
        .output()
        .expect("teardown")
}

/// A process of the operator's own whose command line names `file`.
fn operators_tail(sandbox: &mut Sandbox, file: &Path) -> i32 {
    fs::write(file, "").expect("log");
    let child = Command::new("tail")
        .arg("-f")
        .arg(file)
        .stdout(Stdio::null())
        .spawn()
        .expect("tail");
    let pid = i32::try_from(child.id()).expect("pid");
    sandbox.children.push(child);
    wait_for_program(pid, "tail");
    pid
}

/// Whether `pid` still runs. One that has ended is a zombie until its parent
/// reaps it.
fn runs(pid: i32) -> bool {
    let output = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("ps");
    let state = text(&output.stdout);
    !state.trim().is_empty() && !state.trim().starts_with('Z')
}

#[test]
fn a_second_start_leaves_a_live_jobs_slot_alone() {
    let sandbox = Sandbox::new();
    let step = "claimed";
    let tmpdir = sandbox.session(step);
    let script = r#"while [ ! -e "$2" ]; do sleep 0.1; done; echo first"#;
    assert_started(start_script(&sandbox, step, &tmpdir, "60", own_pid(), script));
    let row = registry_row(&sandbox, step);
    let first = read_entry(&row).expect("the first job's row");

    let second = start_script(&sandbox, step, &tmpdir, "60", own_pid(), "echo second")
        .output()
        .expect("second start");
    assert_eq!(second.status.code(), Some(2), "{second:?}");
    assert!(text(&second.stdout).contains("slot-occupied"), "{second:?}");
    let held = read_entry(&row).expect("the first job's row");
    assert_eq!(held.daemon, first.daemon);
    assert_eq!(held.child, first.child);

    fs::write(tmpdir.join("written"), "").expect("end the first job");
    let settled = wait_until_settled(&sandbox, step, &tmpdir);
    assert!(settled.contains("BGJOB_RC=0"), "{settled}");
    let log = tmpdir.join("bgjob").join(format!("{step}.stdout.log"));
    assert_eq!(fs::read_to_string(&log).expect("log"), "first\n");

    // The slot of a job that has ended is free.
    assert_started(start_script(&sandbox, step, &tmpdir, "60", own_pid(), "echo second"));
    let settled = wait_until_settled(&sandbox, step, &tmpdir);
    assert!(settled.contains("BGJOB_RC=0"), "{settled}");
    assert_eq!(fs::read_to_string(&log).expect("log"), "first\nsecond\n");
}

#[test]
fn one_of_two_starts_at_once_gets_the_slot() {
    let sandbox = Sandbox::new();
    let step = "race";
    let tmpdir = sandbox.session(step);
    let start = || {
        start_script(&sandbox, step, &tmpdir, "60", own_pid(), "sleep 3")
            .spawn()
            .expect("bgjob start")
    };
    let outputs = [start(), start()].map(|start| start.wait_with_output().expect("bgjob start"));
    let started = outputs.iter().filter(|output| output.status.success());
    assert_eq!(started.count(), 1, "{outputs:?}");
    let refused = |output: &&Output| text(&output.stdout).contains("slot-occupied");
    assert_eq!(outputs.iter().filter(refused).count(), 1, "{outputs:?}");
    wait_until_settled(&sandbox, step, &tmpdir);
}

#[test]
fn a_start_refuses_a_slot_it_cannot_verify() {
    let mut sandbox = Sandbox::new();
    let tmpdir = sandbox.session("unverifiable");
    // A run that has ended tells where the slot's row lies.
    let start = |sandbox: &Sandbox| {
        start_script(sandbox, "unverifiable", &tmpdir, "60", own_pid(), "sleep 2")
    };
    assert_started(start(&sandbox));
    let row = registry_row(&sandbox, "unverifiable");
    let run_id = read_entry(&row).expect("row").run_id;
    wait_until_settled(&sandbox, "unverifiable", &tmpdir);

    let (other, live) = unprovable_row(&mut sandbox, "unverifiable", &tmpdir);
    let mut entry = read_entry(&other).expect("row");
    fs::remove_file(&other).expect("move the row");
    entry.run_id = run_id;
    write_entry_at(&entry, Some(&sandbox.registry())).expect("row");
    for unreadable in [false, true] {
        if unreadable {
            fs::write(&row, "torn").expect("a torn row");
        }
        let before = fs::read(&row).expect("row");
        let refused = start(&sandbox).output().expect("bgjob start");
        assert_eq!(refused.status.code(), Some(2), "{refused:?}");
        assert!(text(&refused.stdout).contains("slot-"), "{refused:?}");
        assert_eq!(fs::read(&row).expect("row"), before);
        assert!(runs(live), "a refused start signaled {live}");
    }
}

/// The slot's row is another job's, torn or gone: the daemon can't show that
/// the slot is its own, so it touches neither the row nor the results.
#[test]
fn a_displaced_daemon_ends_its_job_and_leaves_the_slot_as_it_is() {
    for found in ["another", "torn", "missing"] {
        let mut sandbox = Sandbox::new();
        let tmpdir = sandbox.session(found);
        assert_started(start_script(&sandbox, found, &tmpdir, "60", own_pid(), "sleep 60"));
        let row = registry_row(&sandbox, found);
        let first = read_entry(&row).expect("row");
        let owner = sandbox.sleeper();
        wait_for_program(owner, "sleep");
        let slot = SlotLock::acquire(&row).expect("claim");
        match found {
            "another" => {
                let host = SystemProcessIdentityHost::new();
                let daemon = read_process_identity(&host, owner, "").expect("identity");
                let other = RegistryEntry {
                    daemon,
                    ..first.clone()
                };
                write_entry_at(&other, Some(&sandbox.registry())).expect("another job's row");
            }
            "torn" => fs::write(&row, "torn").expect("a torn row"),
            _ => fs::remove_file(&row).expect("no row"),
        }
        let before = fs::read(&row).ok();
        drop(slot);

        assert_group_gone(first.child.pgid, "a displaced daemon");
        let deadline = Instant::now() + DEADLINE;
        while runs(first.daemon.pid) && Instant::now() < deadline {
            sleep(POLL);
        }
        assert!(!runs(first.daemon.pid), "the displaced daemon runs on");
        assert_eq!(fs::read(&row).ok(), before, "{found}");
        assert!(!first.result_env.exists(), "a displaced daemon published");
    }
}

#[test]
fn an_orphaned_ordinary_job_ends_with_its_separately_grouped_child() {
    let mut sandbox = Sandbox::new();
    let step = "ordinary-orphan";
    let tmpdir = sandbox.session(step);
    let owner = sandbox.sleeper();
    let script = format!("{NESTED} wait");
    assert_started(start_script(&sandbox, step, &tmpdir, "60", owner, &script));
    let row = registry_row(&sandbox, step);
    let nested = written_pid(&tmpdir.join("written"));
    let owner = &mut sandbox.children[0];
    owner.kill().expect("kill owner");
    owner.wait().expect("reap owner");

    assert_no_result_before_the_end_of(&tmpdir, step, nested);
    let settled = wait_until_settled(&sandbox, step, &tmpdir);
    assert!(settled.contains("BGJOB_RC=orphaned"), "{settled}");
    assert!(!row.exists(), "a proven end retained the registry row");
}

#[test]
fn a_terminated_launcher_ends_the_agent_it_runs() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("launcher");
    let bin = sandbox.session("bin");
    let written = tmpdir.join("written");
    let vendor = bin.join("claude");
    fs::write(&vendor, "#!/bin/sh\necho $$ >\"$1\"\nexec sleep 60\n").expect("vendor");
    fs::set_permissions(&vendor, fs::Permissions::from_mode(0o755)).expect("executable");
    let path = std::env::var("PATH").expect("PATH");
    let mut launcher = raw_larch(&sandbox)
        .env("PATH", format!("{}:{path}", bin.display()))
        .args(["agent", "run-external-agent", "--tool", "claude", "--output"])
        .arg(tmpdir.join("agent.out"))
        .args(["--timeout", "60", "--capture-stdout-only", "--", "claude"])
        .arg(&written)
        .spawn()
        .expect("launcher");
    let agent = written_pid(&written);
    signal(
        i32::try_from(launcher.id()).expect("pid"),
        nix::sys::signal::Signal::SIGTERM,
    );
    let status = launcher.wait().expect("launcher");
    let left = runs(agent);
    if left {
        signal(agent, nix::sys::signal::Signal::SIGKILL);
    }
    assert!(!left, "the launcher ended before its agent: {status}");
}

#[test]
fn every_direct_cleanup_keeps_the_directory_of_a_registered_job() {
    let sandbox = Sandbox::new();
    for direct in ["implement", "session"] {
        let step = format!("cleanup-{direct}");
        let tmpdir = owned_session(&sandbox, &step);
        assert_started(start_script(&sandbox, &step, &tmpdir, "60", own_pid(), NESTED));
        written_pid(&tmpdir.join("written"));
        let row = registry_row(&sandbox, &step);
        let clean = || {
            if direct == "implement" {
                return implement_cleanup(&sandbox, &tmpdir);
            }
            raw_larch(&sandbox)
                .env("HOME", sandbox.session("home"))
                .args(["session", "cleanup-tmpdir", "--dir"])
                .arg(&tmpdir)
                .output()
                .expect("cleanup-tmpdir")
        };
        let kept = clean();
        assert!(!kept.status.success(), "{kept:?}");
        assert!(text(&kept.stderr).contains("still registered"), "{kept:?}");
        assert!(tmpdir.join("session-id").is_file(), "{direct} removed it");
        assert!(read_entry(&row).is_some(), "{direct} left an unreadable row");

        fs::remove_file(tmpdir.join("written")).expect("end the job");
        let settled = wait_until_settled(&sandbox, &step, &tmpdir);
        assert!(settled.contains("BGJOB_RC=0"), "{settled}");
        let deadline = Instant::now() + DEADLINE;
        while row.exists() && Instant::now() < deadline {
            sleep(POLL);
        }
        let removed = clean();
        assert!(removed.status.success(), "{removed:?}");
        assert!(!tmpdir.exists(), "{direct} kept a directory without a job");
    }
}

#[test]
fn teardown_ends_the_sessions_job_and_leaves_the_operators_process() {
    let mut sandbox = Sandbox::new();
    let tmpdir = owned_session(&sandbox, "teardown-live");
    let tail = operators_tail(&mut sandbox, &tmpdir.join("x.log"));
    let script = format!("{NESTED} wait");
    assert_started(start_script(&sandbox, "live", &tmpdir, "60", own_pid(), &script));
    let nested = written_pid(&tmpdir.join("written"));
    let row = registry_row(&sandbox, "live");

    let output = teardown(&sandbox, &tmpdir);
    let stderr = text(&output.stderr);
    assert!(output.status.success(), "{output:?}");
    assert!(runs(tail), "teardown signaled the operator's process");
    assert!(stderr.contains(&tail.to_string()), "{stderr}");
    assert!(!stderr.contains("x.log"), "arguments were shown: {stderr}");
    assert!(!group_is_live(nested), "teardown left {nested} running");
    assert!(!row.exists(), "{stderr}");
    assert!(!tmpdir.exists(), "{output:?}");
}

#[test]
fn teardown_keeps_the_directory_of_a_job_it_cannot_prove_gone() {
    let mut sandbox = Sandbox::new();
    let tmpdir = owned_session(&sandbox, "teardown-unproven");
    let (row, live) = unprovable_row(&mut sandbox, "unproven", &tmpdir);

    let output = teardown(&sandbox, &tmpdir);
    assert!(tmpdir.join("session-id").is_file(), "{output:?}");
    assert!(text(&output.stdout).contains("cleanup-skipped"), "{output:?}");
    assert!(read_entry(&row).is_some(), "the row became unreadable");
    assert!(runs(live), "teardown signaled an unproven process");
}

/// `TMPDIR` stands in for the `/tmp` of the report: it is an allowed root too,
/// and should the refusal fail, only this test's processes name it.
#[test]
fn session_cleanup_refuses_a_shared_root_and_an_unmarked_directory() {
    let mut sandbox = Sandbox::new();
    let root = sandbox.root.path().canonicalize().expect("root");
    let unmarked = root.join("claude-implement-unmarked");
    fs::create_dir(&unmarked).expect("directory");
    let tail = operators_tail(&mut sandbox, &unmarked.join("x.log"));
    for (target, why) in [(&root, "shared root"), (&unmarked, "marker")] {
        let output = raw_larch(&sandbox)
            .env("TMPDIR", &root)
            .args(["session", "kill-background-processes", "--implement-tmpdir"])
            .arg(target)
            .output()
            .expect("kill-background-processes");
        assert!(!output.status.success(), "{output:?}");
        assert!(text(&output.stderr).contains(why), "{output:?}");
        assert!(runs(tail), "the sweep of {} signaled", target.display());
    }
}

/// The caller dies before the daemon's answer, when the released job already
/// runs a CLI in a process group of its own.
#[test]
fn an_unacknowledged_epic_start_ends_a_separately_grouped_child() {
    let mut sandbox = Sandbox::new();
    let step = "epic-unacknowledged";
    let tmpdir = sandbox.session(step);
    let barriers = sandbox.session("barriers");
    fs::write(barriers.join("before-acknowledgement.armed"), "").expect("arm barrier");
    let entry_point = tmpdir.join("larch.sh");
    fs::write(&entry_point, format!("#!/bin/sh\nshift\n{NESTED} wait\n")).expect("entry point");
    fs::set_permissions(&entry_point, fs::Permissions::from_mode(0o755)).expect("executable");
    let written = tmpdir.join("written");
    let launcher = raw_larch(&sandbox)
        .env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, &barriers)
        .env("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", "1")
        .args(["bgjob", "start", "--step", step, "--tmpdir"])
        .arg(&tmpdir)
        .args(["--budget-s", "60", "--owner-pid"])
        .arg(own_pid().to_string())
        .arg("--")
        .arg(&entry_point)
        .args(["implement-epic", "land"])
        .arg(&written)
        .spawn()
        .expect("bgjob start");
    sandbox.children.push(launcher);
    let row = registry_row(&sandbox, step);
    let nested = written_pid(&written);
    let launcher = &mut sandbox.children[0];
    launcher.kill().expect("kill the caller");
    launcher.wait().expect("reap the caller");
    fs::write(barriers.join("before-acknowledgement.release"), "").expect("release barrier");

    let deadline = Instant::now() + DEADLINE;
    while row.exists() && Instant::now() < deadline {
        sleep(POLL);
    }
    assert!(!row.exists(), "the row of an unacknowledged start stayed");
    assert!(!group_is_live(nested), "{nested} runs on without a row");
}

#[test]
fn the_age_sweep_keeps_a_directory_that_an_unresolved_row_needs() {
    let mut sandbox = Sandbox::new();
    let sessions = sandbox.root.path().join("cache/larch/sessions");
    let old = SystemTime::now() - Duration::from_hours(240);
    let needed = sessions.join("claude-implement-needed");
    let unneeded = sessions.join("claude-implement-unneeded");
    fs::create_dir_all(&unneeded).expect("session");
    let (row, live) = unprovable_row(&mut sandbox, "unresolved", &needed);
    for directory in [&needed.join("bgjob"), &needed, &unneeded] {
        fs::File::open(directory)
            .and_then(|file| file.set_times(fs::FileTimes::new().set_modified(old)))
            .expect("age the session");
    }
    let output = raw_larch(&sandbox)
        .env("XDG_CACHE_HOME", sandbox.root.path().join("cache"))
        .env("HOME", sandbox.session("home"))
        .env("TMPDIR", sandbox.session("tmp"))
        .env("LARCH_CLEANUP_RETENTION_DAYS", "1")
        .args(["cleanup", "run"])
        .output()
        .expect("cleanup run");
    assert!(needed.join("bgjob").is_dir(), "{output:?}");
    assert!(read_entry(&row).is_some(), "the row became unreadable");
    assert!(runs(live));
    assert!(!unneeded.exists(), "{output:?}");
}

/// A planted row in a registry that others can write has the real identity of
/// a process group of the user's.
#[test]
fn recovery_trusts_no_registry_that_others_can_write() {
    let sandbox = Sandbox::new();
    let step = "planted";
    let tmpdir = sandbox.session(step);
    assert_started(start_script(&sandbox, step, &tmpdir, "60", own_pid(), "sleep 60"));
    let row = registry_row(&sandbox, step);
    let entry = read_entry(&row).expect("row");
    kill_daemon(&entry);
    let mode = |mode| {
        fs::set_permissions(sandbox.registry(), fs::Permissions::from_mode(mode)).expect("mode");
    };
    mode(0o777);
    let refused = reap_process(&sandbox).output().expect("reap");
    assert!(!refused.status.success(), "{refused:?}");
    assert!(group_is_live(entry.child.pgid), "a planted row was obeyed");
    assert!(row.exists());

    let homeless = reap_process(&sandbox)
        .env_remove("LARCH_BGJOB_REGISTRY_ROOT")
        .env_remove("HOME")
        .output()
        .expect("reap");
    assert!(!homeless.status.success(), "{homeless:?}");

    // The same row in a private registry is recovered.
    mode(0o700);
    let reaped = reap_process(&sandbox).output().expect("reap");
    assert!(reaped.status.success(), "{reaped:?}");
    assert_group_gone(entry.child.pgid, "reap");
}

/// The daemon dies between TERM and KILL, once the worker has exited and while
/// a command in its group ignores TERM.
#[test]
fn a_survivor_of_an_ordinary_stop_is_recovered_after_its_daemon_died() {
    let sandbox = Sandbox::new();
    let step = "survivor";
    let tmpdir = sandbox.session(step);
    let script = NESTED.replace("setpgrp(0, 0); ", "") + " wait";
    assert_ne!(script, format!("{NESTED} wait"));
    assert_started(start_script(&sandbox, step, &tmpdir, "2", own_pid(), &script));
    let row = registry_row(&sandbox, step);
    let entry = read_entry(&row).expect("row");
    let survivor = written_pid(&tmpdir.join("written"));
    assert_eq!(
        SystemProcessIdentityHost::new().get_pgid(survivor),
        Some(entry.child.pgid)
    );
    let deadline = Instant::now() + DEADLINE;
    while runs(entry.child.pid) && Instant::now() < deadline {
        sleep(Duration::from_millis(10));
    }
    // On a loaded machine the KILL can come first, and the daemon end itself.
    let _ = nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(entry.daemon.pid),
        nix::sys::signal::Signal::SIGKILL,
    );
    let settled = wait_until_settled(&sandbox, step, &tmpdir);
    assert!(!runs(survivor), "{settled}");
    assert!(!row.exists(), "{settled}");
}

/// The kernel gives no process a PID that a process group still has, so a PID
/// with another birth identity proves the recorded group gone.
#[test]
fn reap_recovers_a_recycled_pids_row_and_never_signals_its_process() {
    let mut sandbox = Sandbox::new();
    let tmpdir = sandbox.session("recycled");
    let (row, live) = unprovable_row(&mut sandbox, "recycled", &tmpdir);
    let mut entry = read_entry(&row).expect("row");
    let recorded = read_process_identity(&SystemProcessIdentityHost::new(), live, "");
    entry.child = with_another_birth(recorded.expect("identity"));
    write_entry_at(&entry, Some(&sandbox.registry())).expect("row");
    let reaped = reap_process(&sandbox).output().expect("reap");
    assert!(reaped.status.success(), "{reaped:?}");
    assert!(!row.exists(), "{reaped:?}");
    assert!(runs(live), "reap signaled the process that has the PID now");
}
