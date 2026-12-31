//! `larch implement-epic record` and `stop-jobs` (#9174) against real
//! `bgjob` jobs: each job left running in the step directory is stopped by
//! its registry entry, one that ignores TERM is killed after the grace, one
//! that ended is left with no line, and another step's job is untouched
//! until the sweep. A refused hand-back stops them too. The step's review
//! files are written first, so the `reviewed` gate (#9191) lets `agreed` in.
#![cfg(unix)]

use crate::implement_epic_installation::hold_run;
use assert_cmd::Command as AssertCommand;
use larch_core::{
    ENV_TEST_PATIENCE_S, ProcessBirthIdentity, RegistryEntry, implement_epic::ledger::LEDGER_HEADER, read_entry,
    write_entry_at,
};
use larch_test_support::write_program;
use std::{
    env, fs,
    io::ErrorKind,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    thread::sleep,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const GRACE: Duration = Duration::from_millis(500);

/// A protocol-2 run with steps `s4` in review at PR 51 and `s5` todo, and a
/// private bgjob registry.
pub struct Sandbox {
    root: TempDir,
}

impl Sandbox {
    pub fn new() -> Self {
        let sandbox = Self {
            root: TempDir::new().expect("sandbox"),
        };
        let run = sandbox.run();
        fs::create_dir_all(run.join("steps/s4")).expect("s4");
        fs::create_dir_all(run.join("steps/s5")).expect("s5");
        fs::create_dir_all(sandbox.path("registry")).expect("registry");
        fs::create_dir_all(sandbox.path("home")).expect("home");
        // `clean` binds the forge, whose login this fake `gh` gives.
        fs::create_dir_all(sandbox.path("bin")).expect("bin");
        write_program(&sandbox.path("bin/gh"), "#!/bin/sh\necho sentinel-token\n");
        fs::write(run.join("epic"), "a/app#1\n").expect("epic");
        fs::write(run.join("session"), "1 20260101T000000Z\n").expect("session");
        fs::write(run.join("protocol"), "2\n").expect("protocol");
        fs::write(run.join("running"), "s4\n").expect("running");
        let header = "step\tkind\tissue\tblocked_by\tmerge_after\tstate\tmr\thead\treview\trounds\tblocking\tother\tcapped\tred_after\tnote\tdecided_alone";
        let state = format!(
            "{header}\ns4\tissue\ta/app#4\t-\t-\treview\ta/app#51\t{HEAD}\t-\t1\t0\t0\t0\t0\t-\t0\ns5\tissue\ta/app#5\t-\t-\ttodo\t-\t-\t-\t0\t0\t0\t0\t0\t-\t0\n"
        );
        fs::write(run.join("state.tsv"), state).expect("state");
        hold_run(sandbox.root.path(), "a/app#1");
        sandbox.keep_session();
        sandbox
    }

    /// Make the run that of its loop's one session, as `start-run` does.
    fn keep_session(&self) {
        let ledger = format!("{LEDGER_HEADER}\n1\t20260101T000000Z\t-\t-\t-\t-\t-\n");
        fs::write(self.path("loop/sessions.tsv"), ledger).expect("ledger");
        let file = self.run().join("run.tsv");
        let looped = fs::read_to_string(&file).expect("run.tsv");
        let pairs = format!("epic\ta/app#1\nsession\t1\nid\t20260101T000000Z\n{looped}");
        fs::write(file, pairs).expect("run.tsv");
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    pub fn run(&self) -> PathBuf {
        self.path("run")
    }

    /// A step directory, resolved as `bgjob start` needs it.
    pub fn step(&self, name: &str) -> PathBuf {
        fs::canonicalize(self.run().join("steps").join(name)).expect("step dir")
    }

    pub fn larch(&self) -> AssertCommand {
        let mut command = AssertCommand::cargo_bin("larch").expect("larch binary");
        let path = env::var("PATH").expect("PATH");
        command
            .env("HOME", self.path("home"))
            .env("PATH", format!("{}:{path}", self.path("bin").display()))
            .env("CLAUDE_PLUGIN_ROOT", self.path("plugin"))
            .env("LARCH_BGJOB_REGISTRY_ROOT", self.path("registry"))
            .env("LARCH_TEST_BGJOB_DAEMON_POLL_INTERVAL_S", "0.1")
            .env("LARCH_TEST_BGJOB_OWNER_GRACE_S", "0.2")
            .env("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", GRACE.as_secs_f64().to_string())
            .env("LARCH_IMPLEMENT_EPIC_PROTOCOL", "2")
            .env_remove("IMPLEMENT_TMPDIR")
            .env_remove("LARCH_BGJOB_OWNER_PID")
            .env_remove("LARCH_CLAUDE_PID")
            .env_remove("CLAUDE_PID")
            .env_remove("LARCH_RUN_ID");
        command
    }

    /// Start `command` as the bgjob `job` under `step`'s directory and give
    /// its worker's process group.
    pub fn start(&self, step: &str, job: &str, command: &[&str]) -> i32 {
        self.start_in(&self.step(step), job, command)
    }

    /// [`Self::start`] under any step directory.
    fn start_in(&self, step_dir: &Path, job: &str, command: &[&str]) -> i32 {
        let output = self
            .larch()
            .args(["bgjob", "start", "--step", job, "--tmpdir"])
            .arg(step_dir)
            .args(["--budget-s", "300", "--owner-pid"])
            .arg(std::process::id().to_string())
            .arg("--")
            .args(command)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        let stdout = String::from_utf8(output).expect("utf8");
        stdout
            .trim()
            .rsplit_once("PGID=")
            .and_then(|(_, pgid)| pgid.parse().ok())
            .unwrap_or_else(|| panic!("no PGID in {stdout:?}"))
    }

    /// The job `job` that ignores TERM, once it does: its group.
    fn start_stubborn(&self, step: &str, job: &str) -> i32 {
        let ready = self.path(&format!("{job}.ready"));
        let path = ready.to_str().expect("utf8 path");
        let script = "trap '' TERM; : > \"$0\"; sleep 120";
        let group = self.start(step, job, &["/bin/sh", "-c", script, path]);
        wait_until("the job's trap", || ready.exists());
        group
    }

    /// The registry row of `job`, and its path.
    fn row(&self, job: &str) -> (PathBuf, RegistryEntry) {
        let path = fs::read_dir(self.path("registry"))
            .expect("registry")
            .map(|entry| entry.expect("row").path())
            .find(|path| path.to_string_lossy().ends_with(&format!("-{job}.env")))
            .expect("registry row");
        let entry = read_entry(&path).expect("row");
        (path, entry)
    }

    fn verb(&self, arguments: &[&str]) -> Vec<String> {
        let output = self
            .larch()
            .args(["implement-epic"])
            .args(arguments)
            .arg("--run")
            .arg(self.run())
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        String::from_utf8(output)
            .expect("utf8")
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// A verb that exits 1: its stdout lines and its stderr.
    fn refused(&self, arguments: &[&str]) -> (Vec<String>, String) {
        let output = self
            .larch()
            .args(["implement-epic"])
            .args(arguments)
            .arg("--run")
            .arg(self.run())
            .assert()
            .code(1)
            .get_output()
            .clone();
        let stdout = String::from_utf8(output.stdout).expect("utf8");
        (
            stdout.lines().map(str::to_owned).collect(),
            String::from_utf8(output.stderr).expect("utf8"),
        )
    }

    /// A review of `step` at [`HEAD`] that the `reviewed` gate (#9191)
    /// passes before `agreed`: codex's first review, which found nothing, its
    /// triage, its session, and the compiled list.
    fn reviewed(&self, step: &str) {
        let dir = self.run().join("steps").join(step);
        for (name, text) in [
            (
                "findings-1-codex.md",
                format!("heads: {HEAD}\n\nresult: none\n"),
            ),
            (
                "triage-1.md",
                format!("heads: {HEAD}\nreviewers: codex\n"),
            ),
            ("findings-1.md", format!("heads: {HEAD}\n")),
            ("session-codex.md", "thread-0123456789\n".to_owned()),
        ] {
            fs::write(dir.join(name), text).expect("review file");
        }
    }

    /// Run `implement-epic <verb>` on `step` as the job `<verb>-1` of its
    /// directory, as the session agent does, and give the lines it printed.
    fn verb_job(&self, step: &str, verb: &str) -> Vec<String> {
        let job = format!("{verb}-1");
        let larch = assert_cmd::cargo::cargo_bin("larch");
        let (larch, run) = (larch.display().to_string(), self.run());
        let run = run.to_str().expect("utf8 path");
        self.start(
            step,
            &job,
            &[&larch, "implement-epic", verb, "--step", step, "--run", run],
        );
        let file = |end: &str| {
            let file = self.step(step).join("bgjob").join(format!("{job}.{end}"));
            fs::read_to_string(file).unwrap_or_default()
        };
        wait_until("the job's result", || file("result.env").contains("BGJOB_RC="));
        assert!(
            file("result.env").lines().any(|line| line == "BGJOB_RC=0"),
            "{}{}",
            file("result.env"),
            file("stderr.log")
        );
        file("stdout.log").lines().map(str::to_owned).collect()
    }

    /// Drop the step `s5`, which needs no merge then, so that its cleaning asks
    /// the forge nothing.
    pub fn drop_s5(&self) {
        let state = self.run().join("state.tsv");
        let text = fs::read_to_string(&state).expect("state");
        fs::write(&state, text.replace("\ttodo\t", "\tdropped\t")).expect("state");
    }

    fn step_log(&self, step: &str) -> String {
        fs::read_to_string(self.run().join("steps").join(step).join("log.md")).unwrap_or_default()
    }
}

/// Whether any process is in group `pgid`.
fn group_alive(pgid: i32) -> bool {
    nix::sys::signal::killpg(nix::unistd::Pid::from_raw(pgid), None).is_ok()
}

/// The signals in the kill log of `job` of the step directory `dir`: each one's
/// name, group and time in seconds.
fn kill_log(dir: &Path, job: &str) -> Vec<(String, i64, f64)> {
    let log = dir.join("bgjob").join(format!("{job}.kill.log.jsonl"));
    let text = match fs::read_to_string(log) {
        // No signal was sent.
        Err(error) if error.kind() == ErrorKind::NotFound => String::new(),
        text => text.expect("kill log"),
    };
    text.lines()
        .map(|line| {
            let row: serde_json::Value = serde_json::from_str(line).expect("a line of JSON");
            let name = row["signal"].as_str().expect("signal").to_owned();
            let group = row["pgid"].as_i64().expect("pgid");
            (name, group, row["ts"].as_f64().expect("ts"))
        })
        .collect()
}

/// Wait for `done`. The limit only bounds a hang: a verb first hashes the whole
/// unoptimized larch, so a job of one can take past 20 s on a loaded CI runner.
/// It is shorter than the 120 s the jobs sleep.
pub fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "{what} never happened");
        sleep(Duration::from_millis(20));
    }
}

/// Acceptance 5 and 6: stopped at the record, killed after the grace, an
/// ended job with no line, another step's job untouched until the sweep,
/// and a sweep with nothing to stop prints nothing.
#[test]
fn jobs_left_running_are_stopped_at_the_record_and_by_the_sweep() {
    let sandbox = Sandbox::new();
    let sleeper = sandbox.start("s4", "sleeper", &["/bin/sleep", "120"]);
    let stubborn = sandbox.start_stubborn("s4", "stubborn");
    let ended = sandbox.start("s4", "ended", &["/bin/sh", "-c", "exit 0"]);
    let other = sandbox.start("s5", "other", &["/bin/sleep", "120"]);
    wait_until("the ended job's end", || !group_alive(ended));

    let handback = format!(
        "step: s4\nverdict: agreed\nmr: a/app#51\nhead: {HEAD}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: moderate the parser\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 1\nblocking: 0\nother: 0\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: -\nleft: none\n"
    );
    fs::write(sandbox.run().join("steps/s4/handback.md"), handback).expect("handback");
    sandbox.reviewed("s4");
    let lines = sandbox.verb(&["record", "--step", "s4"]);
    let signals = kill_log(&sandbox.step("s4"), "stubborn");
    let of = |name: &str| {
        let sent = signals.iter().find(|(signal, ..)| signal == name);
        let (_, group, at) = sent.unwrap_or_else(|| panic!("no {name}: {signals:?}"));
        assert_eq!(*group, i64::from(stubborn), "{signals:?}");
        *at
    };
    let (term, kill) = (of("SIGTERM"), of("SIGKILL"));
    assert!(
        kill - term >= GRACE.as_secs_f64(),
        "the stubborn job was killed before its grace: {signals:?}"
    );
    assert_eq!(lines[0], "next agreed");
    let mut stopped = lines[1..].to_vec();
    stopped.sort();
    assert_eq!(stopped, ["stopped s4 sleeper", "stopped s4 stubborn"]);
    wait_until("the sleeper's end", || !group_alive(sleeper));
    wait_until("the stubborn job's end", || !group_alive(stubborn));
    assert!(group_alive(other), "another step's job was stopped");
    let log = sandbox.step_log("s4");
    for job in ["sleeper", "stubborn"] {
        assert!(
            log.contains(&format!(" note: stopped {job}: left running at the hand-back")),
            "{log}"
        );
    }
    assert!(!log.contains("stopped ended"), "{log}");

    // The replay stops nothing and prints its line alone.
    let replay = sandbox.verb(&["record", "--step", "s4"]);
    assert_eq!(replay.len(), 1, "{replay:?}");

    // The sweep: every step, then nothing left. It logs its own reason,
    // not the hand-back's (#9409).
    assert_eq!(sandbox.verb(&["stop-jobs"]), ["stopped s5 other"]);
    wait_until("the other job's end", || !group_alive(other));
    let swept = sandbox.step_log("s5");
    assert!(
        swept.contains(" note: stopped other: left running when the session ended"),
        "{swept}"
    );
    assert!(!swept.contains("at the hand-back"), "{swept}");
    assert_eq!(sandbox.verb(&["stop-jobs"]), Vec::<String>::new());
    assert_eq!(sandbox.verb(&["stop-jobs", "--step", "s4"]), Vec::<String>::new());
}

/// #10074: a `record` whose stop failed after the hand-back was saved stops
/// the jobs when it is made again, but not those of a successor.
#[test]
fn a_record_made_again_stops_the_jobs_its_failed_stop_left() {
    let sandbox = Sandbox::new();
    let sleeper = sandbox.start("s4", "sleeper", &["/bin/sleep", "120"]);
    let dir = sandbox.run().join("steps/s4");
    fs::write(dir.join("brief-own.md"), "brief\n").expect("brief");
    sleep(Duration::from_millis(20));
    let handback = format!(
        "step: s4\nverdict: agreed\nmr: a/app#51\nhead: {HEAD}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: moderate the parser\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 1\nblocking: 0\nother: 0\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: the parser drops a tab\nnext: -\nleft: none\n"
    );
    fs::write(dir.join("handback.md"), handback).expect("handback");
    sandbox.reviewed("s4");
    let failed = |grace: &str, reason: &str| {
        let output = sandbox
            .larch()
            .env("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", grace)
            .args(["implement-epic", "record", "--step", "s4", "--run"])
            .arg(sandbox.run())
            .assert()
            .code(1)
            .get_output()
            .clone();
        let why = String::from_utf8(output.stderr).expect("utf8");
        assert!(why.contains("the lines on stdout stand: "), "{why}");
        assert!(why.contains(reason), "{why}");
        let stdout = String::from_utf8(output.stdout).expect("utf8");
        stdout.lines().map(str::to_owned).collect::<Vec<_>>()
    };
    let again = "make the same record again";
    // What the session acts on is printed all the same.
    let lines = failed("soon", again);
    assert_eq!(lines, ["found the parser drops a tab", "next agreed"]);
    assert!(dir.join("recorded.tsv").exists(), "the hand-back was not saved");
    // A replay whose stop fails too keeps the jobs to be stopped.
    let lines = failed("soon", again);
    assert!(lines[0].starts_with("replay s4: "), "{lines:?}");
    assert!(group_alive(sleeper));

    sleep(Duration::from_millis(20));
    let successor = dir.join("brief-own-2.md");
    fs::write(&successor, "brief\n").expect("brief");
    assert_eq!(sandbox.verb(&["record", "--step", "s4"]).len(), 1);
    assert!(group_alive(sleeper), "a successor's job was stopped");
    // A brief whose time can't be told is no reason to skip the stop in
    // silence, nor to stop what may be a successor's.
    fs::remove_file(&successor).expect("no successor");
    symlink(dir.join("brief-own.md"), &successor).expect("link");
    let unowned = "the jobs left may be a successor's, so none was stopped";
    assert!(failed("2", unowned)[0].starts_with("replay s4: "));
    assert!(group_alive(sleeper));
    fs::remove_file(successor).expect("no successor");

    let lines = sandbox.verb(&["record", "--step", "s4"]);
    assert!(lines[0].starts_with("replay s4: "), "{lines:?}");
    assert_eq!(lines[1..], ["stopped s4 sleeper"]);
    wait_until("the sleeper's end", || !group_alive(sleeper));

    // Stopped once: a job started since is not the owner's.
    let landing = sandbox.start("s4", "landing", &["/bin/sleep", "120"]);
    assert_eq!(sandbox.verb(&["record", "--step", "s4"]).len(), 1);
    assert!(group_alive(landing), "a job started later was stopped");
    assert_eq!(sandbox.verb(&["stop-jobs"]), ["stopped s4 landing"]);
}

/// #10074: a step directory with no owner brief has no successor whose jobs
/// the stop could reach.
#[test]
fn a_record_made_again_with_no_owner_brief_stops_the_jobs_left() {
    let sandbox = Sandbox::new();
    let sleeper = sandbox.start("s4", "sleeper", &["/bin/sleep", "120"]);
    let dir = sandbox.run().join("steps/s4");
    let handback = format!(
        "step: s4\nverdict: agreed\nmr: a/app#51\nhead: {HEAD}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: moderate the parser\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 1\nblocking: 0\nother: 0\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: -\nleft: none\n"
    );
    fs::write(dir.join("handback.md"), handback).expect("handback");
    sandbox.reviewed("s4");
    sandbox
        .larch()
        .env("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", "soon")
        .args(["implement-epic", "record", "--step", "s4", "--run"])
        .arg(sandbox.run())
        .assert()
        .code(1);
    assert!(group_alive(sleeper));
    let lines = sandbox.verb(&["record", "--step", "s4"]);
    assert!(lines[0].starts_with("replay s4: "), "{lines:?}");
    assert_eq!(lines[1..], ["stopped s4 sleeper"]);
    wait_until("the sleeper's end", || !group_alive(sleeper));
}

/// #10045: a `record` and a `clean` run as jobs of their own step's directory
/// stop what was left there, not themselves.
#[test]
fn a_record_and_a_clean_run_as_jobs_of_the_step_stop_the_others_alone() {
    let sandbox = Sandbox::new();
    let sleeper = sandbox.start("s4", "sleeper", &["/bin/sleep", "120"]);
    let handback = format!(
        "step: s4\nverdict: agreed\nmr: a/app#51\nhead: {HEAD}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: moderate the parser\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 1\nblocking: 0\nother: 0\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: -\nleft: none\n"
    );
    fs::write(sandbox.run().join("steps/s4/handback.md"), handback).expect("handback");
    sandbox.reviewed("s4");
    assert_eq!(
        sandbox.verb_job("s4", "record"),
        ["next agreed", "stopped s4 sleeper"]
    );
    wait_until("the sleeper's end", || !group_alive(sleeper));

    sandbox.drop_s5();
    let clone = sandbox.step("s5").join("clones/s5-1");
    fs::create_dir_all(&clone).expect("clone");
    let worker = sandbox.start(
        "s5",
        "worker",
        &[
            "/bin/sh",
            "-c",
            "cd \"$0\" && : > ../../inside && exec /bin/sleep 120",
            clone.to_str().expect("utf8 path"),
        ],
    );
    // `clean` stops the step's jobs only when a process works in the clone. One
    // that comes there later finds the clone gone.
    wait_until("the worker in its clone", || {
        sandbox.step("s5").join("inside").exists()
    });
    let cleaned = sandbox.verb_job("s5", "clean");
    assert_eq!(cleaned[0], "stopped s5 worker", "{cleaned:?}");
    assert!(!cleaned.iter().any(|line| line.contains("clean-1")), "{cleaned:?}");
    assert!(!group_alive(worker));
    assert!(!clone.exists(), "{cleaned:?}");
}

/// A refused hand-back still means the owner has returned: its jobs are
/// stopped, their lines on stdout before the refusal on stderr.
#[test]
fn jobs_left_running_are_stopped_at_a_refused_record() {
    let sandbox = Sandbox::new();
    let sleeper = sandbox.start("s5", "sleeper", &["/bin/sleep", "120"]);
    let handback = format!(
        "step: s5\nverdict: agreed\nmr: a/app#52\nhead: {HEAD}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: moderate the parser\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 1\nblocking: 0\nother: 0\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: -\nleft: none\n"
    );
    fs::write(sandbox.run().join("steps/s5/handback.md"), handback).expect("handback");
    let (stopped, refusal) = sandbox.refused(&["record", "--step", "s5"]);
    assert_eq!(stopped, ["stopped s5 sleeper"]);
    assert_eq!(refusal.trim(), "refused `s5` cannot review from todo");
    wait_until("the sleeper's end", || !group_alive(sleeper));
    assert!(
        sandbox
            .step_log("s5")
            .contains(" note: stopped sleeper: left running at the hand-back")
    );
    assert_eq!(sandbox.verb(&["stop-jobs"]), Vec::<String>::new());
}

/// The sweep accounts for a reviewer's CLI in a process group of its own
/// (#9775), also by a row that records no stop grace, as an older larch wrote
/// it: the wrapper ends at the TERM, the CLI at the KILL.
#[test]
fn the_sweep_ends_a_group_the_wrapper_left_behind() {
    let sandbox = Sandbox::new();
    let file = sandbox.path("nested");
    let script = r#"perl -e 'setpgrp(0, 0); $SIG{TERM} = "IGNORE"; open(F, ">", $ARGV[0]); print F "$$\n"; close(F); sleep 120' "$0" & wait"#;
    let path = file.to_str().expect("utf8 path");
    let worker = sandbox.start("s4", "cli", &["/bin/sh", "-c", script, path]);
    let read = || fs::read_to_string(&file).unwrap_or_default();
    wait_until("the nested child", || read().ends_with('\n'));
    let nested: i32 = read().trim().parse().expect("PID");
    assert_ne!(nested, worker);
    let row = fs::read_dir(sandbox.path("registry"))
        .expect("registry")
        .filter_map(Result::ok)
        .find(|entry| entry.file_name().to_string_lossy().ends_with("-cli.env"))
        .expect("registry row");
    let row = fs::read_to_string(row.path()).expect("row");
    assert!(!row.contains("TEARDOWN_GRACE_MS"), "{row}");

    let started = Instant::now();
    assert_eq!(sandbox.verb(&["stop-jobs"]), ["stopped s4 cli"]);
    assert!(started.elapsed() >= GRACE);
    assert!(!group_alive(nested) && !group_alive(worker));
}

/// A sweep signals no process that is not the recorded one: the recorded
/// number now belongs to a process born at another time, so the job is named
/// as unanswered. Under its true row the same process is stopped.
#[test]
fn the_sweep_signals_no_process_that_took_a_jobs_number() {
    let sandbox = Sandbox::new();
    let group = sandbox.start_stubborn("s4", "reused");
    let (path, mut entry) = sandbox.row("reused");
    // The daemon would keep its own row, and prove the session the job's.
    let daemon = nix::unistd::Pid::from_raw(entry.daemon.pid);
    nix::sys::signal::kill(daemon, nix::sys::signal::Signal::SIGKILL).expect("kill the daemon");
    wait_until("the daemon's end", || {
        nix::sys::signal::kill(daemon, None).is_err()
    });
    let real = entry.child.clone();
    let mut other = real.clone();
    match other.birth_identity.as_mut().expect("birth") {
        ProcessBirthIdentity::Darwin { microseconds, .. } => {
            *microseconds = (*microseconds + 1) % 1_000_000;
        }
        ProcessBirthIdentity::Linux { start_ticks, .. } => *start_ticks += 1,
    }
    entry.child = other;
    write_entry_at(&entry, path.parent()).expect("reused row");

    let unanswered = format!("unanswered s4 reused {group}");
    let mut sweep = sandbox.larch();
    sweep.env(ENV_TEST_PATIENCE_S, "0");
    let sweep = sweep.args(["implement-epic", "stop-jobs", "--run"]);
    sweep
        .arg(sandbox.run())
        .assert()
        .success()
        .stdout(format!("{unanswered}\n"));
    assert_eq!(kill_log(&sandbox.step("s4"), "reused"), []);
    assert!(group_alive(group), "it was signaled");

    entry.child = real;
    write_entry_at(&entry, path.parent()).expect("true row");
    assert_eq!(sandbox.verb(&["stop-jobs"]), ["stopped s4 reused"]);
    assert!(!group_alive(group));
    let signals = kill_log(&sandbox.step("s4"), "reused");
    let mut sent: Vec<_> = signals.iter().map(|(name, to, _)| (name.as_str(), *to)).collect();
    // A signal is logged before the last look at its target, and again when that
    // look failed and the stop is tried again.
    sent.dedup();
    assert_eq!(sent, [("SIGTERM", i64::from(group)), ("SIGKILL", i64::from(group))]);
}

/// #9940: a registration that can't be read, and a registry that can't, may hold
/// a job of the owner's. The stop names it, and no successor starts until it is
/// settled. A row that shows another step's directory holds nobody up.
#[test]
fn a_registration_that_cannot_be_read_holds_the_successor_back() {
    let sandbox = Sandbox::new();
    let reply = sandbox.path("reply");
    fs::write(&reply, "I ran out of room.\n").expect("reply");
    let reply = reply.to_str().expect("utf8 path");
    for step in ["s4", "s5"] {
        fs::write(sandbox.step(step).join("brief-own.md"), "# Step owner\n").expect("brief");
    }
    let replied = |step: &str| sandbox.verb(&["record", "--step", step, "--reply", reply]);
    let held = |lines: &[String], unread: &str| {
        assert!(lines[0].starts_with("no-handback s4: "), "{lines:?}");
        assert_eq!(lines[lines.len() - 2], unread);
        assert!(lines[lines.len() - 1].starts_with("no-successor s4: "), "{lines:?}");
    };

    // The row of a larch whose recovery inputs this one doesn't know.
    sandbox.start("s4", "sleeper", &["/bin/sleep", "120"]);
    let (row, _) = sandbox.row("sleeper");
    let text = fs::read_to_string(&row).expect("row");
    let newer = text.replace("RECOVERY_INPUTS_VERSION=1\n", "RECOVERY_INPUTS_VERSION=2\n");
    assert_ne!(newer, text);
    let hidden = row.with_file_name("newer.env");
    fs::write(&hidden, newer).expect("newer row");
    let unread = format!("unanswered s4 unread {}: not a job's registration", hidden.display());
    let lines = replied("s4");
    assert_eq!(lines[1], "stopped s4 sleeper", "{lines:?}");
    held(&lines, &unread);
    assert_eq!(sandbox.verb(&["stop-jobs"]), [unread]);
    assert_eq!(replied("s5")[1..], ["successor s5 why=stale"]);
    fs::remove_file(&hidden).expect("the row's end");
    assert_eq!(replied("s4")[1..], ["successor s4 why=stale"]);

    let registry = sandbox.path("registry");
    fs::rename(&registry, sandbox.path("moved")).expect("move");
    fs::write(&registry, "").expect("no directory");
    let unread = format!(
        "unanswered s4 unread {}: Not a directory (os error 20)",
        registry.display()
    );
    held(&replied("s4"), &unread);
    assert_eq!(sandbox.verb(&["stop-jobs", "--step", "s4"]), [unread]);
}

/// A job that a session which broke off left holds its step while its process
/// lives, and no longer: `next` only looks, and signals nothing.
#[test]
fn a_job_of_a_broken_session_holds_its_step_while_it_lives() {
    let sandbox = Sandbox::new();
    let ledger = format!(
        "{LEDGER_HEADER}\n1\t20251231T000000Z\t-\t-\t-\tbroken\t-\n2\t20260101T000000Z\t-\t-\t-\t-\t-\n"
    );
    fs::write(sandbox.path("loop/sessions.tsv"), ledger).expect("ledger");
    let old = sandbox.path("old");
    fs::create_dir_all(old.join("steps/s5")).expect("the old run");
    for name in ["epic", "protocol", "state.tsv", "installation.tsv"] {
        fs::copy(sandbox.run().join(name), old.join(name)).expect(name);
    }
    fs::write(old.join("session"), "1 20251231T000000Z\n").expect("session");
    fs::write(sandbox.run().join("session"), "2 20260101T000000Z\n").expect("session");
    let pairs = fs::read_to_string(sandbox.run().join("run.tsv")).expect("run.tsv");
    fs::write(
        old.join("run.tsv"),
        pairs.replace("20260101T000000Z", "20251231T000000Z"),
    )
    .expect("run.tsv");
    fs::write(
        sandbox.run().join("run.tsv"),
        pairs.replace("session\t1\n", "session\t2\n"),
    )
    .expect("run.tsv");
    let old_step = fs::canonicalize(old.join("steps/s5")).expect("step");
    let group = sandbox.start_in(&old_step, "landing-1", &["/bin/sleep", "120"]);
    let held = || {
        let lines = sandbox.verb(&["next"]);
        // Its agent is not read either: that session was looked at.
        let agent = "recovering s4,s5 session 1 unsure session-1: ";
        assert!(lines.iter().any(|line| line.starts_with(agent)), "{lines:?}");
        let job = "recovering s5 session 1 job landing-1: ";
        lines.iter().any(|line| line.starts_with(job))
    };
    assert!(held(), "a live job holds nothing");
    assert!(group_alive(group), "it was signaled");
    assert_eq!(kill_log(&old_step, "landing-1"), []);
    nix::sys::signal::killpg(
        nix::unistd::Pid::from_raw(group),
        nix::sys::signal::Signal::SIGKILL,
    )
    .expect("the job's end");
    wait_until("the job's end", || !group_alive(group));
    assert!(!held(), "an ended job holds its step");
}
