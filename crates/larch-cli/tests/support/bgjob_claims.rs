//! One claim on a job's slot, stops of verified work only, and session
//! directories that stay while a job needs them (#9936).

use super::*;
use larch_core::{LaunchGate, SlotLock};
use larch_test_support::{CLEANUP_TMP_ROOT, assert_cleanup_stays_in};
use std::os::unix::process::CommandExt as _;
use std::process::Output;

const FINALIZE_STATE: &str = "BRANCH_NAME=feature\nPR_NUMBER=\nPR_TITLE=T\nPR_URL=\nISSUE_NUMBER=\nREPO=\nDRAFT=false\nMERGE=false\nDEFERRED=false\nREPO_UNAVAILABLE=true\nPR_CLOSED=false\nDESIGN_ONLY_DONE=false\nBAIL_NEEDS_USER_INPUT=false\nSTALL_TRACKING=false\nDONE_RENAME_APPLIED=false\nEXPECTED_SESSION_ID=owned\nEXPECTED_TMPDIR_BASENAME_PREFIX=other-\n";

pub(super) fn own_pid() -> i32 {
    std::process::id().try_into().expect("pid")
}

pub(super) fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

pub(super) fn signal(pid: i32, signal: nix::sys::signal::Signal) {
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), signal).expect("signal");
}

/// `bgjob start` of `script`, whose `$2` is the file `written` in `tmpdir`.
pub(super) fn start_script(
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

/// A job that runs until its test makes `written` in its session directory.
const UNTIL_WRITTEN: &str = r#"until [ -e "$2" ]; do sleep 0.02; done"#;

pub(super) fn assert_started(mut command: Command) {
    let output = command.output().expect("bgjob start");
    assert!(output.status.success(), "{output:?}");
}

/// The row of a dead job that nothing can prove gone: another program has its
/// PID, and it recorded no birth identity.
fn unprovable_row(sandbox: &mut Sandbox, step: &str, tmpdir: &Path) -> (PathBuf, i32) {
    let log_dir = tmpdir.join("bgjob");
    fs::create_dir_all(&log_dir).expect("bgjob dir");
    // Like a daemon, it leads its group. In the group of the test run it would
    // name the session too of a run that leads one, whose members are alive.
    let sleeper = Command::new("/bin/sleep")
        .arg("600")
        .process_group(0)
        .stdout(Stdio::null())
        .spawn()
        .expect("sleeper");
    let live = i32::try_from(sleeper.id()).expect("pid");
    sandbox.children.push(sleeper);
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

fn teardown_command(sandbox: &Sandbox, tmpdir: &Path) -> Command {
    let mut command = raw_larch(sandbox);
    command
        .current_dir(sandbox.root.path())
        .args(["implement-finalize", "teardown", "--state-file"])
        .arg(tmpdir.join("finalize-state.sh"))
        .arg("--implement-tmpdir")
        .arg(tmpdir);
    command
}

fn teardown(sandbox: &Sandbox, tmpdir: &Path) -> Output {
    teardown_command(sandbox, tmpdir).output().expect("teardown")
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
pub(super) fn runs(pid: i32) -> bool {
    let output = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("ps");
    let state = text(&output.stdout);
    !state.trim().is_empty() && !state.trim().starts_with('Z')
}

/// What is left of [`HANGS`] since `began`. Waits that share it are over before
/// a job of ten minutes, started after `began`, ends by itself.
fn left_since(began: Instant) -> Duration {
    HANGS.saturating_sub(began.elapsed())
}

fn wait_until_ended(pid: i32) {
    wait_until_ended_within(DEADLINE, pid);
}

/// `limit` must be over before `pid` would end by itself.
fn wait_until_ended_within(limit: Duration, pid: i32) {
    let deadline = Instant::now() + limit;
    while runs(pid) && Instant::now() < deadline {
        sleep(POLL);
    }
    assert!(!runs(pid), "{pid} runs on");
}

/// Store that an earlier stop was about to ask `pgid`, as that stop would.
fn write_stop_journal(row: &Path, entry: &RegistryEntry, pgid: i32) -> PathBuf {
    let name = row.file_name().expect("row").to_string_lossy();
    let journal = row.with_file_name(format!(".{name}.stop.jsonl"));
    let daemon = &entry.daemon;
    let birth = daemon.birth_identity.as_ref().expect("birth").wire_value();
    let line = format!(
        "{{\"daemon\":\"{} {} {birth}\",\"record\":\"asking\",\"pgid\":{pgid}}}\n",
        daemon.pid, daemon.start_time
    );
    fs::write(&journal, line).expect("stop journal");
    fs::set_permissions(&journal, fs::Permissions::from_mode(0o600)).expect("mode");
    journal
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
    assert_eq!(fs::read_to_string(&log).expect("log"), "second\n");
}

#[test]
fn one_of_two_starts_at_once_gets_the_slot() {
    let sandbox = Sandbox::new();
    let step = "race";
    let tmpdir = sandbox.session(step);
    let start = || {
        start_script(&sandbox, step, &tmpdir, "60", own_pid(), UNTIL_WRITTEN)
            .spawn()
            .expect("bgjob start")
    };
    let outputs = [start(), start()].map(|start| start.wait_with_output().expect("bgjob start"));
    let started = outputs.iter().filter(|output| output.status.success());
    assert_eq!(started.count(), 1, "{outputs:?}");
    let refused = |output: &&Output| text(&output.stdout).contains("slot-occupied");
    assert_eq!(outputs.iter().filter(refused).count(), 1, "{outputs:?}");
    fs::write(tmpdir.join("written"), "").expect("end the job");
    wait_until_settled(&sandbox, step, &tmpdir);
}

#[test]
fn a_start_refuses_a_slot_it_cannot_verify() {
    let mut sandbox = Sandbox::new();
    let tmpdir = sandbox.session("unverifiable");
    // A run that has ended tells where the slot's row lies.
    let start = |sandbox: &Sandbox| {
        start_script(sandbox, "unverifiable", &tmpdir, "60", own_pid(), UNTIL_WRITTEN)
    };
    assert_started(start(&sandbox));
    let row = registry_row(&sandbox, "unverifiable");
    let run_id = read_entry(&row).expect("row").run_id;
    fs::write(tmpdir.join("written"), "").expect("end the job");
    wait_until_settled(&sandbox, "unverifiable", &tmpdir);
    assert_row_goes(&row, "the ended run kept its row");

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
    let check = |found: &str| {
        let mut sandbox = Sandbox::new();
        let tmpdir = sandbox.session(found);
        let began = Instant::now();
        let job = start_script(&sandbox, found, &tmpdir, AMPLE_BUDGET_S, own_pid(), "sleep 600");
        assert_started(job);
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

        assert_group_gone_within(left_since(began), first.child.pgid, "a displaced daemon");
        wait_until_ended_within(left_since(began), first.daemon.pid);
        assert_eq!(fs::read(&row).ok(), before, "{found}");
        assert!(!first.result_env.exists(), "a displaced daemon published");
    };
    std::thread::scope(|scope| {
        for found in ["another", "torn", "missing"] {
            scope.spawn(move || check(found));
        }
    });
}

#[test]
fn a_job_whose_registry_is_gone_ends_with_its_daemon() {
    // Where the daemon stands when the registry goes, whether its session goes
    // too, and the job's budget.
    let check = |phase: &str, session_too: bool, budget_s: &str| {
        let sandbox = Sandbox::new();
        let step = "no-registry";
        let tmpdir = sandbox.session(step);
        let barriers = sandbox.session("barriers");
        fs::write(barriers.join(format!("{phase}.armed")), "").expect("arm barrier");
        // This one holds nothing: it tells who the supervisor is.
        for end in ["armed", "release"] {
            let barrier = barriers.join(format!("before-daemon-termination.{end}"));
            fs::write(barrier, "").expect("open barrier");
        }
        // A child whose file went with the session would end by itself.
        let written = sandbox.root.path().join("written");
        let script = format!("shift; {NESTED} sleep 600");
        let began = Instant::now();
        let mut start = start_script(&sandbox, step, &tmpdir, budget_s, own_pid(), &script);
        start.arg(&written);
        start.env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, &barriers);
        if budget_s == "1" {
            start.env(ENV_TEST_BGJOB_BUDGET_S, LITTLE_BUDGET_S);
        }
        assert_started(start);
        let entry = read_entry(&registry_row(&sandbox, step)).expect("row");
        let nested = written_pid(&written);
        wait_for_file(&barriers.join(format!("{phase}.reached")), phase);
        let gone = sandbox.root.path().join("gone");
        fs::rename(sandbox.root.path().join("registry"), &gone).expect("no registry");
        if session_too {
            fs::rename(&tmpdir, sandbox.root.path().join("no-session")).expect("no session");
        }
        fs::write(barriers.join(format!("{phase}.release")), "").expect("release barrier");

        wait_until_ended_within(left_since(began), nested);
        assert_group_gone_within(left_since(began), entry.child.pgid, "a daemon without its registry");
        wait_until_ended_within(left_since(began), entry.daemon.pid);
        let reached = barriers.join("before-daemon-termination.reached");
        wait_for_file(&reached, "the supervisor's end");
        wait_until_ended_within(left_since(began), phase_process_pid(&reached));
        assert!(!entry.result_env.exists(), "a job without its row published");
        assert_eq!(tmpdir.exists(), !session_too, "the session came back");
    };
    std::thread::scope(|scope| {
        for (phase, session_too, budget_s) in [
            ("heartbeat-claimed", false, AMPLE_BUDGET_S),
            ("heartbeat-checked", false, AMPLE_BUDGET_S),
            ("before-worker-reap", false, AMPLE_BUDGET_S),
            ("before-worker-reap", true, AMPLE_BUDGET_S),
            // A stop for the budget, after its look at the registry.
            ("before-stop", false, "1"),
            ("before-stop", true, "1"),
        ] {
            scope.spawn(move || check(phase, session_too, budget_s));
        }
    });
}

/// The registry is replaced between a heartbeat's look at its row and the
/// write. The daemon's claim is on the old one, so another job's row in the new
/// one stays as it is.
#[test]
fn a_heartbeat_writes_nothing_into_a_registry_that_replaced_its_own() {
    let mut sandbox = Sandbox::new();
    let step = "replaced";
    let tmpdir = sandbox.session(step);
    let barriers = sandbox.session("barriers");
    fs::write(barriers.join("heartbeat-checked.armed"), "").expect("arm barrier");
    let began = Instant::now();
    let mut start = start_script(&sandbox, step, &tmpdir, "600", own_pid(), "sleep 600");
    start.env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, &barriers);
    assert_started(start);
    let row = registry_row(&sandbox, step);
    let first = read_entry(&row).expect("row");
    wait_for_file(&barriers.join("heartbeat-checked.reached"), "a heartbeat");
    fs::rename(sandbox.registry(), sandbox.root.path().join("gone")).expect("no registry");

    let owner = sandbox.sleeper();
    wait_for_program(owner, "sleep");
    let daemon = read_process_identity(&SystemProcessIdentityHost::new(), owner, "");
    let other = RegistryEntry {
        daemon: daemon.expect("identity"),
        ..first.clone()
    };
    let registry = sandbox.registry();
    drop(SlotLock::acquire(&row).expect("a claim in the new registry"));
    write_entry_at(&other, Some(&registry)).expect("another job's row");
    let before = fs::read(&row).expect("row");
    fs::write(barriers.join("heartbeat-checked.release"), "").expect("release barrier");

    assert_group_gone_within(left_since(began), first.child.pgid, "a daemon whose registry was replaced");
    wait_until_ended_within(left_since(began), first.daemon.pid);
    assert_eq!(fs::read(&row).expect("row"), before);
    assert!(!first.result_env.exists(), "a displaced daemon published");
}

#[test]
fn an_orphaned_ordinary_job_ends_with_its_separately_grouped_child() {
    let mut sandbox = Sandbox::new();
    let step = "ordinary-orphan";
    let tmpdir = sandbox.session(step);
    let owner = sandbox.sleeper();
    let script = format!("{NESTED} wait");
    assert_started(start_script(&sandbox, step, &tmpdir, AMPLE_BUDGET_S, owner, &script));
    let row = registry_row(&sandbox, step);
    let nested = written_pid(&tmpdir.join("written"));
    let owner = &mut sandbox.children[0];
    owner.kill().expect("kill owner");
    owner.wait().expect("reap owner");

    assert_no_result_before_the_end_of(&tmpdir, step, nested);
    let settled = wait_until_settled(&sandbox, step, &tmpdir);
    assert!(settled.contains("BGJOB_RC=orphaned"), "{settled}");
    assert_row_goes(&row, "a proven end retained the registry row");
}

#[test]
fn a_terminated_launcher_ends_the_agent_it_runs() {
    let sandbox = Sandbox::new();
    let tmpdir = sandbox.session("launcher");
    let bin = sandbox.session("bin");
    let written = tmpdir.join("written");
    let vendor = bin.join("claude");
    larch_test_support::write_program(&vendor, "#!/bin/sh\necho $$ >\"$1\"\nexec sleep 60\n");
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
        let barriers = sandbox.session(&format!("barriers-{direct}"));
        fs::write(barriers.join("after-term.armed"), "").expect("arm barrier");
        let script = format!("{NESTED} until [ -e \"$2.go\" ]; do sleep 0.02; done");
        let mut start = start_script(&sandbox, &step, &tmpdir, AMPLE_BUDGET_S, own_pid(), &script);
        start.env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, &barriers);
        assert_started(start);
        let nested = written_pid(&tmpdir.join("written"));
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
        for state in ["running", "ending"] {
            if state == "ending" {
                // The job's own process ends, and its daemon is held before it
                // kills the child that is left.
                fs::write(tmpdir.join("written.go"), "").expect("end the leader");
                wait_for_file(&barriers.join("after-term.reached"), "the daemon's stop");
            }
            let kept = clean();
            assert!(!kept.status.success(), "{state}: {kept:?}");
            assert!(text(&kept.stderr).contains("still registered"), "{state}: {kept:?}");
            assert!(tmpdir.join("session-id").is_file(), "{direct} removed it");
            assert!(read_entry(&row).is_some(), "{direct} left an unreadable row");
            assert!(runs(nested), "{direct} ended the job: {state}");
        }

        fs::remove_file(tmpdir.join("written")).expect("end the job");
        fs::write(barriers.join("after-term.release"), "").expect("release barrier");
        let settled = wait_until_settled(&sandbox, &step, &tmpdir);
        assert!(settled.contains("BGJOB_RC=0"), "{settled}");
        let deadline = Instant::now() + DEADLINE;
        while row.exists() && Instant::now() < deadline {
            sleep(QUICK_POLL);
        }
        let removed = clean();
        assert!(removed.status.success(), "{removed:?}");
        assert!(!tmpdir.exists(), "{direct} kept a directory without a job");
    }
}

/// The job's row is gone and its supervisor has yet to write how the daemon
/// ended (#10010).
#[test]
fn a_supervisors_last_write_and_a_removal_exclude_each_other() {
    for under_way in [false, true] {
        let sandbox = Sandbox::new();
        let step = "last-write";
        let tmpdir = owned_session(&sandbox, "claude-implement-last-write");
        let barriers = sandbox.session("barriers");
        for phase in ["before-daemon-termination", "before-termination-gate"] {
            fs::write(barriers.join(format!("{phase}.armed")), "").expect("arm barrier");
        }
        let mut start = start_script(&sandbox, step, &tmpdir, "60", own_pid(), "exit 0");
        start.env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, &barriers);
        assert_started(start);
        let reached = barriers.join("before-daemon-termination.reached");
        wait_for_file(&reached, "the supervisor's last write");
        let supervisor = phase_process_pid(&reached);
        assert!(!has_job_row(&sandbox.registry()), "the job still has its row");
        let release = |phase: &str| {
            fs::write(barriers.join(format!("{phase}.release")), "").expect("release barrier");
        };
        release("before-termination-gate");
        if under_way {
            // A removal that has made its checks and begins to delete.
            let removal = LaunchGate::removal(&sandbox.registry(), DEADLINE)
                .expect("gate")
                .expect("no launch");
            release("before-daemon-termination");
            // It has seen the directory, and only the gate holds it.
            let gate = barriers.join("before-termination-gate.reached");
            wait_for_file(&gate, "the supervisor at the gate");
            sleep(Duration::from_millis(300));
            let status = tmpdir.join(format!("bgjob/{step}.daemon-status.env"));
            let status = fs::read_to_string(status).expect("daemon status");
            assert!(status.contains("DAEMON_STATE=PENDING"), "{status}");
            assert!(runs(supervisor), "the supervisor did not wait");
            fs::remove_dir_all(&tmpdir).expect("remove the session");
            drop(removal);
        } else {
            let removed = raw_larch(&sandbox)
                .env("HOME", sandbox.session("home"))
                .args(["session", "cleanup-tmpdir", "--dir"])
                .arg(&tmpdir)
                .output()
                .expect("cleanup-tmpdir");
            assert!(removed.status.success(), "{removed:?}");
            release("before-daemon-termination");
        }
        wait_until_ended(supervisor);
        assert!(!tmpdir.exists(), "a file was written back");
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
    larch_test_support::write_program(&entry_point, &format!("#!/bin/sh\nshift\n{NESTED} wait\n"));
    let written = tmpdir.join("written");
    let launcher = raw_larch(&sandbox)
        .env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, &barriers)
        .env("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", "0.3")
        .args(["bgjob", "start", "--step", step, "--tmpdir"])
        .arg(&tmpdir)
        .args(["--budget-s", AMPLE_BUDGET_S, "--owner-pid"])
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

    let deadline = Instant::now() + HANGS;
    while row.exists() && Instant::now() < deadline {
        sleep(QUICK_POLL);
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
    // One in the temporary root, whose names are told (#10567).
    let temporary = sandbox.session("tmp").join("larch-needed");
    unprovable_row(&mut sandbox, "temporary", &temporary);
    let below = [needed.join("bgjob"), temporary.join("bgjob")];
    for directory in [&below[0], &below[1], &needed, &temporary, &unneeded] {
        fs::File::open(directory)
            .and_then(|file| file.set_times(fs::FileTimes::new().set_modified(old)))
            .expect("age the session");
    }
    let mut cleanup = raw_larch(&sandbox);
    cleanup
        .env("XDG_CACHE_HOME", sandbox.root.path().join("cache"))
        .env("HOME", sandbox.session("home"))
        .env("TMPDIR", sandbox.session("tmp"))
        .env(CLEANUP_TMP_ROOT, sandbox.session("tmp"))
        .env("LARCH_CLEANUP_RETENTION_DAYS", "1")
        .args(["cleanup", "run"]);
    assert_cleanup_stays_in(&cleanup, sandbox.root.path());
    let output = cleanup.output().expect("cleanup run");
    assert!(below.iter().all(|below| below.is_dir()), "{output:?}");
    let told = text(&output.stderr);
    for (step, directory) in [("unresolved", &needed), ("temporary", &temporary)] {
        let name = directory.file_name().expect("name").to_string_lossy();
        assert!(
            told.lines().any(|line| line.contains(&format!("{name}': "))
                && line.contains(&format!("background job {step} "))
                && line.contains("is still registered")),
            "{told}"
        );
    }
    assert!(read_entry(&row).is_some(), "the row became unreadable");
    assert!(runs(live));
    assert!(!unneeded.exists(), "{output:?}");
}

/// A planted row, in a registry that others can write or in place of one that
/// they can, has the real identity of a process group of the user's.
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

    // So may a file of a private registry that others can write.
    mode(0o700);
    let journal = write_stop_journal(&row, &entry, entry.child.pgid);
    for planted in [&row, &journal] {
        fs::set_permissions(planted, fs::Permissions::from_mode(0o666)).expect("mode");
        let refused = reap_process(&sandbox)
            .env(ENV_TEST_PATIENCE_S, "1")
            .output()
            .expect("reap");
        assert!(!refused.status.success(), "{refused:?}");
        assert!(group_is_live(entry.child.pgid), "a planted file was obeyed");
        assert!(row.exists() && journal.exists());
        fs::set_permissions(planted, fs::Permissions::from_mode(0o600)).expect("mode");
    }

    // The same files, once no other account can write them, are used.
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
    let barriers = sandbox.session("barriers");
    // The first keeps the budget from ending the job before its child runs.
    for phase in ["before-worker-reap", "after-term"] {
        fs::write(barriers.join(format!("{phase}.armed")), "").expect("arm barrier");
    }
    let mut start = start_script(&sandbox, step, &tmpdir, "1", own_pid(), &script);
    start
        .env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, &barriers)
        .env(ENV_TEST_BGJOB_BUDGET_S, LITTLE_BUDGET_S);
    assert_started(start);
    let row = registry_row(&sandbox, step);
    let entry = read_entry(&row).expect("row");
    let survivor = written_pid(&tmpdir.join("written"));
    assert_eq!(
        SystemProcessIdentityHost::new().get_pgid(survivor),
        Some(entry.child.pgid)
    );
    fs::write(barriers.join("before-worker-reap.release"), "").expect("release barrier");
    let reached = barriers.join("after-term.reached");
    wait_for_file(&reached, "the daemon's TERM");
    assert_eq!(phase_process_pid(&reached), entry.daemon.pid);
    // The daemon stands between its TERM and its KILL.
    wait_until_ended(entry.child.pid);
    assert!(runs(survivor), "{survivor} did not ignore the TERM");
    signal(entry.daemon.pid, nix::sys::signal::Signal::SIGKILL);
    wait_until_ended(entry.daemon.pid);
    assert!(runs(survivor) && row.exists());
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

/// Step 6 finds the job's daemon and worker gone while a process group of the
/// job runs on, which the removal of the directory can't prove gone either.
#[test]
fn design_cleanup_keeps_a_job_whose_nested_group_is_left() {
    let sandbox = Sandbox::new();
    let root = sandbox.root.path().canonicalize().expect("root");
    let design = root.join("claude-design-nested");
    fs::create_dir(&design).expect("session");
    fs::write(
        design.join(".design-step5c-status.env"),
        "PLAN_WRITE_OK=true\nPUBLISH_OK=true\nSESSION_ID=\nCLEANUP_ELIGIBLE=true\n",
    )
    .expect("status");
    let plugin = root.join("plugin");
    fs::create_dir_all(plugin.join("scripts")).expect("plugin");
    let larch = assert_cmd::cargo::cargo_bin("larch");
    let entry_point = plugin.join("scripts/larch.sh");
    larch_test_support::write_program(&entry_point, &format!("#!/bin/sh\nexec '{}' \"$@\"\n", larch.display()));

    let step = "design-step5c";
    let script = format!("{NESTED} wait");
    assert_started(start_script(&sandbox, step, &design, "60", own_pid(), &script));
    let nested = written_pid(&design.join("written"));
    let row = registry_row(&sandbox, step);
    let entry = read_entry(&row).expect("row");
    kill_daemon(&entry);
    signal(-entry.child.pgid, nix::sys::signal::Signal::SIGKILL);
    assert_group_gone(entry.child.pgid, "the worker");
    let journal = write_stop_journal(&row, &entry, nested);

    let clean = |patience_s: &str| {
        raw_larch(&sandbox)
            .env("HOME", &root)
            .env(ENV_TEST_PATIENCE_S, patience_s)
            .env("TMPDIR", &root)
            .env("CLAUDE_PLUGIN_ROOT", &plugin)
            .env("DESIGN_TMPDIR", &design)
            .args(["design", "step6-cleanup", "--claude-pid"])
            .arg(own_pid().to_string())
            .output()
            .expect("step6-cleanup")
    };
    let kept = clean(LITTLE_PATIENCE_S);
    assert!(!kept.status.success(), "{kept:?}");
    assert!(text(&kept.stderr).contains("still registered"), "{kept:?}");
    assert!(row.exists() && journal.exists(), "{kept:?}");
    assert!(design.join("written").exists() && runs(nested), "{kept:?}");

    signal(nested, nix::sys::signal::Signal::SIGKILL);
    assert_group_gone(nested, "the nested child");
    let removed = clean("");
    assert!(removed.status.success(), "{removed:?}");
    assert!(!row.exists() && !journal.exists() && !design.exists());
}

/// `bgjob start` or `bgjob adapt` of a job that ends at once.
fn launch(sandbox: &Sandbox, verb: &str, tmpdir: &Path) -> Command {
    let mut command = raw_larch(sandbox);
    command
        .env(
            "CLAUDE_PLUGIN_ROOT",
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
        )
        .args(["bgjob", verb, "--step", "prepared", "--tmpdir"])
        .arg(tmpdir)
        .args(["--budget-s", "60", "--owner-pid"])
        .arg(own_pid().to_string())
        .arg("--log-dir")
        .arg(tmpdir.join("logs"))
        .args(["--", "/bin/sh", "-c", "exit 0"]);
    command
}

#[test]
fn no_directory_is_removed_during_the_preparation_of_a_launch() {
    let check = |verb: &str| {
        let sandbox = Sandbox::new();
        let tmpdir = owned_session(&sandbox, "claude-implement-prepared");
        let barriers = sandbox.session("barriers");
        fs::write(barriers.join("launch-preparation.armed"), "").expect("arm barrier");
        let launcher = launch(&sandbox, verb, &tmpdir)
            .env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, &barriers)
            .spawn()
            .expect("launch");
        wait_for_file(&barriers.join("launch-preparation.reached"), verb);
        let remove = |patience_s: &str| {
            raw_larch(&sandbox)
                .env("HOME", sandbox.session("home"))
                .env(ENV_TEST_PATIENCE_S, patience_s)
                .args(["session", "cleanup-tmpdir", "--dir"])
                .arg(&tmpdir)
                .output()
                .expect("cleanup-tmpdir")
        };
        let kept = remove(LITTLE_PATIENCE_S);
        assert!(!kept.status.success(), "{verb}: {kept:?}");
        assert!(text(&kept.stderr).contains("being started"), "{kept:?}");
        assert!(tmpdir.join("session-id").is_file(), "{verb}");
        fs::write(barriers.join("launch-preparation.release"), "").expect("release barrier");
        let started = launcher.wait_with_output().expect("launch");
        assert!(started.status.success(), "{verb}: {started:?}");
        let settled = wait_until_settled(&sandbox, "prepared", &tmpdir);
        assert!(settled.contains("BGJOB_RC=0"), "{verb}: {settled}");

        // A launch that comes after the removal makes nothing of it again.
        let deadline = Instant::now() + DEADLINE;
        while has_job_row(&sandbox.registry()) && Instant::now() < deadline {
            sleep(QUICK_POLL);
        }
        let removed = remove("");
        assert!(removed.status.success(), "{verb}: {removed:?}");
        let refused = launch(&sandbox, verb, &tmpdir).output().expect("launch");
        assert_eq!(refused.status.code(), Some(2), "{verb}: {refused:?}");
        assert!(!tmpdir.exists(), "{verb} made a removed session again");
    };
    std::thread::scope(|scope| {
        for verb in ["start", "adapt"] {
            scope.spawn(move || check(verb));
        }
    });
}

/// An older larch published the result of a job whose nested group runs on.
#[test]
fn adapt_neither_returns_nor_clears_a_result_while_its_job_may_run() {
    let sandbox = Sandbox::new();
    let step = "adapt-older-result";
    let (row, file) = start_landing(
        &sandbox,
        step,
        "60",
        "60",
        own_pid(),
        &format!("{NESTED} wait"),
    );
    let mut entry = read_entry(&row).expect("row");
    let nested = written_pid(&file);
    kill_daemon(&entry);
    entry.teardown_grace_ms = None;
    write_entry_at(&entry, Some(&sandbox.registry())).expect("older row");
    signal(-entry.child.pgid, nix::sys::signal::Signal::SIGKILL);
    assert_group_gone(entry.child.pgid, "older worker");
    let published = format!("BGJOB_RC=0\nBGJOB_ELAPSED_S=1\nSTEP={step}\n");
    fs::write(&entry.result_env, &published).expect("older result");
    let adapt = |fingerprint: &[&str]| {
        raw_larch(&sandbox)
            .args(["bgjob", "adapt", "--step", step, "--tmpdir"])
            .arg(sandbox.session(step))
            .args(["--budget-s", "60", "--owner-pid"])
            .arg(own_pid().to_string())
            .args(fingerprint)
            .args(["--", "/bin/sh", "-c", "exit 0"])
            .output()
            .expect("bgjob adapt")
    };
    for fingerprint in [&[][..], &["--input-fingerprint", "another"][..]] {
        let refused = adapt(fingerprint);
        assert_eq!(refused.status.code(), Some(2), "{refused:?}");
        let stdout = text(&refused.stdout);
        assert_eq!(stdout, "BGJOB_ERROR=registry-identity-unverifiable\n");
        let result = fs::read_to_string(&entry.result_env).expect("result");
        assert_eq!(result, published);
        assert!(row.exists() && runs(nested));
    }
    signal(nested, nix::sys::signal::Signal::SIGKILL);
    assert_group_gone(nested, "older child");
    let done = adapt(&[]);
    assert!(text(&done.stdout).starts_with("BGJOB_STATUS=DONE\n"), "{done:?}");
}

/// The row of an older larch records no grace, and an upgrade has removed the
/// plugin, whose path has a space: only the worker's command line shows that
/// the job is an epic's.
#[test]
fn teardown_gives_an_older_epic_job_its_grace() {
    let sandbox = Sandbox::new();
    let tmpdir = owned_session(&sandbox, "teardown-older");
    let plugin = sandbox.session("a plugin");
    let entry_point = plugin.join("larch.sh");
    let script = "#!/bin/sh\nshift\ntrap 'sleep 1; echo cleaned >\"$2\"; exit 0' TERM\n: >\"$2.ready\"\nwhile :; do sleep 0.2; done\n";
    larch_test_support::write_program(&entry_point, script);
    let cleaned = sandbox.root.path().join("cleaned");
    let mut start = raw_larch(&sandbox);
    start
        .args(["bgjob", "start", "--step", "older", "--tmpdir"])
        .arg(&tmpdir)
        .args(["--budget-s", "60", "--owner-pid"])
        .arg(own_pid().to_string())
        .arg("--")
        .arg(&entry_point)
        .args(["implement-epic", "land"])
        .arg(&cleaned);
    assert_started(start);
    wait_for_file(&cleaned.with_extension("ready"), "the landing's trap");
    let row = registry_row(&sandbox, "older");
    let mut entry = read_entry(&row).expect("row");
    kill_daemon(&entry);
    entry.teardown_grace_ms = None;
    write_entry_at(&entry, Some(&sandbox.registry())).expect("older row");
    fs::remove_dir_all(&plugin).expect("remove the plugin");

    let teardown = |grace: &str| {
        teardown_command(&sandbox, &tmpdir)
            .env("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", grace)
            .output()
            .expect("teardown")
    };
    // A grace that can't be told is reported, and nothing is signaled.
    let kept = teardown("malformed");
    assert!(text(&kept.stderr).contains("older: not signaled"), "{kept:?}");
    assert!(tmpdir.join("session-id").is_file(), "{kept:?}");
    assert!(row.exists() && runs(entry.child.pid) && !cleaned.exists());

    let ended = teardown("30");
    assert!(cleaned.is_file(), "its cleanup was cut short: {ended:?}");
    assert!(!runs(entry.child.pid) && !tmpdir.exists(), "{ended:?}");
}

#[test]
fn a_start_that_cannot_write_its_row_ends_its_worker_once() {
    let sandbox = Sandbox::new();
    let step = "unwritten";
    let tmpdir = sandbox.session(step);
    let barriers = sandbox.session("barriers");
    let barrier = |name: &str| barriers.join(name);
    fs::write(barrier("after-identity-capture.armed"), "").expect("arm barrier");
    let launcher = start_script(&sandbox, step, &tmpdir, "60", own_pid(), "sleep 60")
        .env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, &barriers)
        .env(ENV_TEST_BGJOB_STARTUP_ACK_TIMEOUT_S, "60")
        .spawn()
        .expect("bgjob start");
    let reached = barrier("after-identity-capture.reached");
    wait_for_file(&reached, "the identity capture");
    let daemon = phase_process_pid(&reached);
    let worker = direct_child_pid(daemon, "the captured worker");
    let kill = format!("kill-child-group-{worker}");
    fs::write(barrier(&format!("{kill}.armed")), "").expect("arm barrier");
    let mode = |mode| {
        fs::set_permissions(sandbox.registry(), fs::Permissions::from_mode(mode)).expect("mode");
    };
    mode(0o500);
    fs::write(barrier("after-identity-capture.release"), "").expect("release barrier");

    // The barrier marks each cleanup of the worker, also when it is released.
    let cleanup = barrier(&format!("{kill}.reached"));
    wait_for_file(&cleanup, "the cleanup of the worker");
    assert_eq!(phase_process_pid(&cleanup), daemon);
    assert!(runs(worker), "another cleanup came first");
    fs::remove_file(&cleanup).expect("the first mark");
    fs::write(barrier(&format!("{kill}.release")), "").expect("release barrier");
    let output = launcher.wait_with_output().expect("bgjob start");
    mode(0o700);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(output.stdout, b"BGJOB_ERROR=daemon-start-failed\n");
    wait_until_ended(daemon);
    assert!(!cleanup.exists(), "the worker was cleaned up twice");
    assert!(!runs(worker) && !has_job_row(&sandbox.registry()));
}
