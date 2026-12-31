//! Jobs tracked from their registration to their result (#9940).

use super::claims::{assert_started, own_pid, runs, signal, start_script, text};
use super::*;
use nix::sys::signal::Signal;
use std::os::unix::process::CommandExt as _;
use std::process::Output;

/// Ends what is left of a job, its daemon first, when its test ends or fails.
struct EndOf(RegistryEntry);

impl Drop for EndOf {
    fn drop(&mut self) {
        let host = SystemProcessIdentityHost::new();
        let end = |pid: i32, group: bool| {
            let pid = nix::unistd::Pid::from_raw(pid);
            let _ = if group {
                nix::sys::signal::killpg(pid, Signal::SIGKILL)
            } else {
                nix::sys::signal::kill(pid, Signal::SIGKILL)
            };
        };
        if larch_core::daemon_liveness(&host, &self.0).live {
            end(self.0.daemon.pid, false);
        }
        if larch_core::child_liveness(&host, &self.0).live {
            end(self.0.child.pgid, true);
        }
    }
}

/// Let the daemons that look at `barriers` stop at `phase`.
fn arm(barriers: &Path, phase: &str) {
    fs::write(barriers.join(format!("{phase}.armed")), "").expect("arm barrier");
}

fn release(barriers: &Path, phase: &str) {
    fs::write(barriers.join(format!("{phase}.release")), "").expect("release barrier");
}

/// A reboot took the session directory away. Its row goes once the job is proven
/// gone, and until then a reap says which row it keeps, why, and what helps.
#[test]
fn reap_removes_a_row_without_its_session_only_once_its_job_is_gone() {
    let mut sandbox = Sandbox::new();
    let tmpdir = sandbox.session("stranded");
    let worker = Command::new("/bin/sleep")
        .arg("600")
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("worker");
    let pid = i32::try_from(worker.id()).expect("pid");
    // The sandbox ends it, also when this test fails.
    sandbox.children.push(worker);
    wait_for_program(pid, "sleep");
    let child = read_process_identity(&SystemProcessIdentityHost::new(), pid, "");
    let child = child.expect("identity");
    let entry = RegistryEntry {
        daemon: with_another_birth(child.clone()),
        child,
        ..larch_test_support::fake_registry_entry(&tmpdir, "run-1", "stranded")
    };
    let row = write_entry_at(&entry, Some(&sandbox.registry())).expect("row");
    fs::remove_dir_all(&tmpdir).expect("no session");
    let reap = |sandbox: &Sandbox| {
        let output = raw_larch(sandbox)
            .args(["bgjob", "reap"])
            .env(ENV_TEST_PATIENCE_S, LITTLE_PATIENCE_S)
            .output();
        output.expect("bgjob reap")
    };

    let kept = reap(&sandbox);
    let alive = runs(pid);
    assert_eq!(kept.status.code(), Some(2), "{kept:?}");
    let said = text(&kept.stdout);
    let told = said.lines().find_map(|line| line.strip_prefix("BGJOB_KEPT="));
    let told = told.unwrap_or_else(|| panic!("no kept row in {said:?}"));
    for part in [&*row.to_string_lossy(), "session directory is gone", "bgjob reap"] {
        assert!(told.contains(part), "{part} is not in {told:?}");
    }
    assert!(alive && row.exists(), "{kept:?}");

    let mut worker = sandbox.children.pop().expect("the worker");
    worker.kill().expect("end the worker");
    worker.wait().expect("the worker's end");
    let reaped = reap(&sandbox);
    assert_eq!(text(&reaped.stdout), "BGJOB_REAPED=1\n", "{reaped:?}");
    assert!(reaped.status.success() && !row.exists());
}

fn adapt(sandbox: &Sandbox, step: &str, fingerprint: &str, barriers: &Path, script: &str) -> Output {
    let plugin_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let tmpdir = sandbox.session(step);
    raw_larch(sandbox)
        .args(["bgjob", "adapt", "--step", step, "--tmpdir"])
        .arg(&tmpdir)
        .args(["--budget-s", AMPLE_BUDGET_S, "--owner-pid"])
        .arg(own_pid().to_string())
        .args(["--input-fingerprint", fingerprint])
        .args(["--", "/bin/sh", "-c", script, "sh"])
        .arg(tmpdir.join("runs"))
        .arg(tmpdir.join("written"))
        .env("CLAUDE_PLUGIN_ROOT", plugin_root.canonicalize().expect("root"))
        .env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, barriers)
        .output()
        .expect("bgjob adapt")
}

/// The daemon was killed, its worker then recorded its exit, and the heartbeat is
/// old by now. The work is done, so it isn't done again; and nothing starts while
/// a process of it is left.
#[test]
fn adapt_publishes_the_finished_work_of_a_dead_daemon_and_never_repeats_it() {
    let sandbox = Sandbox::new();
    let step = "adapt-abandoned";
    let tmpdir = sandbox.session(step);
    let barriers = sandbox.session("barriers");
    arm(&barriers, "before-worker-reap");
    let script = format!(r#"echo run >>"$1"; {NESTED} until [ -s "$2" ]; do sleep 0.02; done"#);
    let ask = || adapt(&sandbox, step, "same", &barriers, &script);
    let started = ask();
    assert!(started.status.success(), "{started:?}");
    let row = registry_row(&sandbox, step);
    let _end = EndOf(read_entry(&row).expect("row"));
    let nested = written_pid(&tmpdir.join("written"));
    wait_for_file(&barriers.join("before-worker-reap.reached"), "the daemon");
    let status = tmpdir.join(format!("bgjob/{step}.worker-status.env"));
    wait_for_file(&status, "the worker's exit");
    let mut entry = read_entry(&row).expect("row");
    kill_daemon(&entry);
    assert_group_gone(entry.child.pgid, "the worker");
    entry.heartbeat_epoch = 1;
    write_entry_at(&entry, Some(&sandbox.registry())).expect("old heartbeat");

    let refused = ask();
    let alive = runs(nested);
    signal(nested, Signal::SIGKILL);
    assert_eq!(text(&refused.stdout), "BGJOB_ERROR=registry-identity-unverifiable\n");
    assert!(alive && row.exists(), "{refused:?}");
    assert_group_gone(nested, "the nested child");

    let done = text(&ask().stdout);
    assert!(done.starts_with("BGJOB_STATUS=DONE\nBGJOB_RC=0\n"), "{done:?}");
    let runs = fs::read_to_string(tmpdir.join("runs")).expect("runs");
    assert_eq!(runs, "run\n");
    assert!(!row.exists());
}

/// Start `script` in `step` with `NEXT_ACTION` as its terminal row.
fn start_with_ledger(sandbox: &Sandbox, step: &str, barriers: &Path, script: &str) {
    let mut command = raw_larch(sandbox);
    command
        .args(["bgjob", "start", "--step", step, "--tmpdir"])
        .arg(sandbox.session(step))
        .args(["--budget-s", AMPLE_BUDGET_S, "--owner-pid"])
        .arg(own_pid().to_string())
        .args(["--terminal-stdout-key", "NEXT_ACTION", "--"])
        .args(["/bin/sh", "-c", script])
        .env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, barriers);
    assert_started(command);
}

/// The first attempt's daemon ended well, the second's died after its worker's
/// exit. What is recovered is the second's alone, also when that printed nothing.
#[test]
fn a_recovered_result_has_no_row_of_an_earlier_attempt() {
    for (step, second) in [("fewer-rows", "NEXT_ACTION=second"), ("no-rows", "")] {
        let sandbox = Sandbox::new();
        let tmpdir = sandbox.session(step);
        let barriers = sandbox.session("barriers");
        let first = "printf 'LEDGER_1=first\\nLEDGER_2=first\\nNEXT_ACTION=first\\n'";
        start_with_ledger(&sandbox, step, &barriers, first);
        wait_until_settled(&sandbox, step, &tmpdir);
        assert_no_job_row(&sandbox);

        arm(&barriers, "before-worker-reap");
        start_with_ledger(&sandbox, step, &barriers, &format!("echo '{second}'"));
        let entry = read_entry(&registry_row(&sandbox, step)).expect("row");
        let _end = EndOf(entry.clone());
        let status = tmpdir.join(format!("bgjob/{step}.worker-status.env"));
        wait_for_file(&barriers.join("before-worker-reap.reached"), "the daemon");
        wait_for_file(&status, "the worker's exit");
        kill_daemon(&entry);

        let result = result_env_path(&tmpdir, step).expect("result path");
        if second.is_empty() {
            // Without its marker the result can't be told, so none is published.
            let deadline = Instant::now() + HANGS;
            while !wait_once(&sandbox, step, &tmpdir, "1").contains("terminal-stdout-marker-missing") {
                assert!(Instant::now() < deadline, "the recovery never ended");
            }
            assert!(!result.exists());
            continue;
        }
        let settled = wait_until_settled(&sandbox, step, &tmpdir);
        assert!(settled.contains("NEXT_ACTION=second\n"), "{settled:?}");
        let published = fs::read_to_string(result).expect("result");
        for text in [&settled, &published] {
            assert!(!text.contains("first") && !text.contains("LEDGER_"), "{text:?}");
        }
    }
}

fn assert_no_job_row(sandbox: &Sandbox) {
    let deadline = Instant::now() + DEADLINE;
    while has_job_row(&sandbox.registry()) {
        assert!(Instant::now() < deadline, "the first attempt's row stays");
        sleep(QUICK_POLL);
    }
}

/// The registry in which nothing can be written, until this is dropped, also by a
/// test that failed: its job could not be ended, nor its folder removed, else.
struct ReadOnly(PathBuf);

impl ReadOnly {
    fn new(registry: PathBuf) -> Self {
        fs::set_permissions(&registry, fs::Permissions::from_mode(0o500)).expect("mode");
        Self(registry)
    }
}

impl Drop for ReadOnly {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
    }
}

/// Wait for the mark of the next look of the job's daemon. A daemon that ended
/// makes none, so this fails as soon as it is gone.
fn wait_for_look(mark: &Path, entry: &RegistryEntry) {
    let deadline = Instant::now() + DEADLINE;
    while !mark.is_file() {
        assert!(runs(entry.daemon.pid), "the daemon ended before its next look");
        assert!(Instant::now() < deadline, "no look of the daemon in time");
        sleep(QUICK_POLL);
    }
}

/// The worktree that the job was started in is removed while it runs (#9944). Its
/// daemon still tells its worker by `ps`, ends it at its budget and proves the end.
#[test]
fn a_job_whose_worktree_is_gone_is_still_ended_at_its_budget() {
    let sandbox = Sandbox::new();
    let step = "worktree-gone";
    let tmpdir = sandbox.session(step);
    let barriers = sandbox.session("barriers");
    let worktree = sandbox.session("worktree");
    arm(&barriers, "before-worker-reap");
    let mut start = start_script(&sandbox, step, &tmpdir, "1", own_pid(), "sleep 600");
    start
        .current_dir(&worktree)
        .env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, &barriers)
        .env(ENV_TEST_BGJOB_BUDGET_S, LITTLE_BUDGET_S);
    assert_started(start);
    let entry = read_entry(&registry_row(&sandbox, step)).expect("row");
    let _end = EndOf(entry.clone());
    wait_for_look(&barriers.join("before-worker-reap.reached"), &entry);
    fs::remove_dir_all(&worktree).expect("the worktree's end");
    release(&barriers, "before-worker-reap");
    let ended = wait_until_settled(&sandbox, step, &tmpdir);
    assert!(ended.contains("BGJOB_RC=timeout\n"), "{ended:?}");
    assert_group_gone(entry.child.pgid, "a job past its budget");
}

/// The disk of the registry takes no write for a while. The job goes on under its
/// daemon, which says so once, renews its row when it can again, and still ends
/// the job at its budget.
#[test]
fn a_job_whose_heartbeat_cannot_be_written_stays_supervised_and_in_its_budget() {
    let sandbox = Sandbox::new();
    let step = "unwritten-heartbeat";
    let tmpdir = sandbox.session(step);
    let barriers = sandbox.session("barriers");
    for phase in ["heartbeat-checked", "before-worker-reap"] {
        arm(&barriers, phase);
    }
    let mut start = start_script(&sandbox, step, &tmpdir, "1", own_pid(), "sleep 600");
    start
        .env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, &barriers)
        .env(ENV_TEST_BGJOB_BUDGET_S, LITTLE_BUDGET_S);
    assert_started(start);
    let entry = read_entry(&registry_row(&sandbox, step)).expect("row");
    let _end = EndOf(entry.clone());
    wait_for_look(&barriers.join("heartbeat-checked.reached"), &entry);
    let read_only = ReadOnly::new(sandbox.registry());
    release(&barriers, "heartbeat-checked");
    // Past the write that failed, the daemon goes on to look at its worker.
    wait_for_look(&barriers.join("before-worker-reap.reached"), &entry);
    assert!(runs(entry.child.pid));
    drop(read_only);
    release(&barriers, "before-worker-reap");
    let log = fs::read_to_string(&entry.stderr_log).expect("log");
    let ended = wait_until_settled(&sandbox, step, &tmpdir);
    let notes = log.matches("BGJOB_TEARDOWN_CONTEXT=heartbeat-failed\n").count();
    assert_eq!(notes, 1, "{log}");
    assert!(ended.contains("BGJOB_RC=timeout\n"), "{ended:?}");
    assert_group_gone(entry.child.pgid, "a job past its budget");
}

/// The registry still takes no write when the budget is over. Nothing is signaled
/// without its evidence, and the daemon stays until it can store that.
#[test]
fn a_budget_that_ends_while_nothing_can_be_written_is_enforced_once_it_can() {
    let sandbox = Sandbox::new();
    let step = "unstored-evidence";
    let tmpdir = sandbox.session(step);
    let barriers = sandbox.session("barriers");
    arm(&barriers, "before-worker-reap");
    let mut start = start_script(&sandbox, step, &tmpdir, "1", own_pid(), "sleep 600");
    start
        .env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, &barriers)
        .env(ENV_TEST_BGJOB_BUDGET_S, LITTLE_BUDGET_S);
    assert_started(start);
    let entry = read_entry(&registry_row(&sandbox, step)).expect("row");
    let _end = EndOf(entry.clone());
    wait_for_look(&barriers.join("before-worker-reap.reached"), &entry);
    let read_only = ReadOnly::new(sandbox.registry());
    release(&barriers, "before-worker-reap");
    let note = "BGJOB_TEARDOWN_CONTEXT=timeout\nBGJOB_TEARDOWN_REASON=stop-evidence-not-stored\n";
    let deadline = Instant::now() + DEADLINE;
    let log = || fs::read_to_string(&entry.stderr_log).expect("log");
    while !log().contains(note) {
        assert!(runs(entry.daemon.pid), "the daemon ended before its job: {}", log());
        assert!(Instant::now() < deadline, "the budget never ended: {}", log());
        sleep(QUICK_POLL);
    }
    // Long enough for a daemon that gives up to be gone.
    sleep(Duration::from_secs(1));
    assert!(runs(entry.daemon.pid) && runs(entry.child.pid), "{}", log());
    drop(read_only);
    let ended = wait_until_settled(&sandbox, step, &tmpdir);
    assert!(ended.contains("BGJOB_RC=timeout\n"), "{ended:?}");
    assert_group_gone(entry.child.pgid, "a job past its budget");
    assert_eq!(log().matches(note).count(), 1, "{}", log());
}

/// A longer failure is noted once, and the next write renews the row.
#[test]
fn a_row_that_can_be_written_again_is_renewed_after_one_note() {
    let sandbox = Sandbox::new();
    let step = "renewed-heartbeat";
    let tmpdir = sandbox.session(step);
    let barriers = sandbox.session("barriers");
    // It holds nothing: each look of the daemon writes its mark again.
    arm(&barriers, "before-worker-reap");
    release(&barriers, "before-worker-reap");
    let mut start = start_script(&sandbox, step, &tmpdir, AMPLE_BUDGET_S, own_pid(), "sleep 600");
    start.env(ENV_TEST_BGJOB_PHASE_BARRIER_DIR, &barriers);
    assert_started(start);
    let row = registry_row(&sandbox, step);
    let entry = read_entry(&row).expect("row");
    let written = || {
        let row = fs::metadata(&row).expect("row");
        row.modified().expect("time of the row")
    };
    let _end = EndOf(entry.clone());
    let look = |count: u32| {
        let mark = barriers.join("before-worker-reap.reached");
        for _ in 0..count {
            let _ = fs::remove_file(&mark);
            wait_for_look(&mark, &entry);
        }
    };
    let read_only = ReadOnly::new(sandbox.registry());
    look(2);
    let old = written();
    look(3);
    let still = written();
    drop(read_only);
    look(2);
    let new = written();
    let log = fs::read_to_string(&entry.stderr_log).expect("log");
    let stopped = stop(&sandbox, step, &tmpdir).output().expect("bgjob stop");
    assert!(stopped.status.success(), "{stopped:?}");
    assert_eq!(old, still);
    assert!(new > still, "the row is not renewed");
    assert_eq!(log.matches("BGJOB_TEARDOWN_CONTEXT=heartbeat-failed\n").count(), 1, "{log}");
}
