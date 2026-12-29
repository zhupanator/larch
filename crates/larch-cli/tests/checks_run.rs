//! `checks run` as an agent calls it, over scripted programs: the exit status,
//! the retained bytes, the typed result and the answer, each on its own, in the
//! foreground and under `bgjob`.

#![cfg(unix)]

use assert_cmd::Command as AssertCommand;
use larch_core::checked_run::{CheckEnd, CheckRecord, Verdict};
use std::{
    fs,
    os::unix::fs::PermissionsExt as _,
    path::PathBuf,
    process::{Command, Output, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const DEADLINE: Duration = Duration::from_secs(20);
const PASS: &str = "printf '\\nrunning 1 test\\ntest a ... ok\\n\\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\\n\\n'\nprintf '    Finished `test` profile [unoptimized] target(s) in 0.50s\\n     Running unittests src/lib.rs (x)\\n' >&2\n";

struct Sandbox(TempDir);

impl Sandbox {
    /// A checkout and a step directory, with `script` for `cargo`.
    fn new(script: &str) -> Self {
        let sandbox = Self(tempfile::tempdir().expect("sandbox"));
        for directory in ["repo/.git/objects", "repo/.git/refs", "step", "bin", "registry"] {
            fs::create_dir_all(sandbox.path(directory)).expect("directory");
        }
        fs::write(sandbox.path("repo/.git/HEAD"), "ref: refs/heads/main\n").expect("HEAD");
        if !script.is_empty() {
            let cargo = sandbox.path("bin/cargo");
            fs::write(&cargo, format!("#!/bin/sh\n{script}")).expect("script");
            fs::set_permissions(&cargo, fs::Permissions::from_mode(0o755)).expect("mode");
        }
        sandbox
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().canonicalize().expect("root").join(name)
    }

    fn command(&self, words: &[&str]) -> Vec<String> {
        let mut command = vec![
            AssertCommand::cargo_bin("larch")
                .expect("larch")
                .get_program()
                .to_string_lossy()
                .into_owned(),
        ];
        command.extend(["checks", "run", "--repo-root"].map(str::to_owned));
        command.push(self.path("repo").display().to_string());
        command.push("--tmpdir".to_owned());
        command.push(self.path("step").display().to_string());
        command.extend(words.iter().map(|word| (*word).to_owned()));
        command
    }

    fn spawnable(&self, words: &[String]) -> Command {
        let mut command = Command::new(&words[0]); // lint-subprocess-via-runner: ok the test runs the larch binary
        command
            .args(&words[1..])
            .env("PATH", format!("{}:/usr/bin:/bin", self.path("bin").display()))
            .env("LARCH_BGJOB_REGISTRY_ROOT", self.path("registry"))
            .env("LARCH_TEST_BGJOB_OWNER_GRACE_S", "0.2")
            .env("LARCH_TEST_BGJOB_DAEMON_POLL_INTERVAL_S", "0.1")
            .env("MAKEFLAGS", "-i")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn run(&self, words: &[&str]) -> (Option<i32>, String) {
        told(&self.spawnable(&self.command(words)).output().expect("larch"))
    }

    fn bytes(&self, name: &str) -> Vec<u8> {
        fs::read(self.path("step/checks/1").join(name)).expect(name)
    }

    fn record(&self) -> CheckRecord {
        serde_json::from_slice(&self.bytes("result.json")).expect("record")
    }

    /// Wait for the pid that the script wrote, and its child's.
    fn pids(&self) -> Vec<i32> {
        let file = self.path("repo/pids");
        let start = Instant::now();
        loop {
            let text = fs::read_to_string(&file).unwrap_or_default();
            if text.ends_with("ready\n") {
                return text.lines().filter_map(|line| line.parse().ok()).collect();
            }
            assert!(start.elapsed() < DEADLINE, "the check never started");
            sleep(Duration::from_millis(20));
        }
    }

    fn assert_gone(pids: &[i32]) {
        let live = |pid: i32| nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok();
        let start = Instant::now();
        while pids.iter().any(|pid| live(*pid)) {
            assert!(start.elapsed() < DEADLINE, "still running: {pids:?}");
            sleep(Duration::from_millis(50));
        }
    }
}

fn told(output: &Output) -> (Option<i32>, String) {
    let text = String::from_utf8([output.stdout.clone(), output.stderr.clone()].concat());
    (output.status.code(), text.expect("UTF-8"))
}

const LINGER: &str = "sleep 300 &\nprintf '%s\\n%s\\nready\\n' $$ $! > pids\nwait\n";

#[test]
fn a_pass_is_one_line_and_its_log_is_whole() {
    let sandbox = Sandbox::new(PASS);
    let (code, answer) = sandbox.run(&["cargo", "test", "-p", "x"]);
    assert_eq!(code, Some(0), "{answer}");
    assert!(answer.starts_with("check passed: cargo test -p x; 1 passed"), "{answer}");
    assert_eq!(answer.lines().count(), 1);
    let record = sandbox.record();
    assert_eq!((record.end, record.verdict), (CheckEnd::Exited(0), Verdict::Passed));
    assert!(record.log_complete);
    assert_eq!(record.stdout_bytes, sandbox.bytes("stdout.log").len() as u64);
    assert!(sandbox.bytes("stderr.log").starts_with(b"    Finished"));
    for name in ["stdout.log", "stderr.log", "redacted.log", "result.json", "start.json"] {
        let data = fs::metadata(sandbox.path("step/checks/1").join(name)).expect(name);
        assert_eq!(data.permissions().mode() & 0o777 & !0o600, 0, "{name}");
    }
}

/// The failures that filters of other tools reported as a success.
#[test]
fn no_failure_reads_as_a_pass() {
    let clean = format!("{PASS}exit 1\n");
    let hidden = format!("{PASS}echo 'error: hidden' >&2; exit 0\n");
    let cases: [(&str, &str, Option<i32>, Verdict, &str); 8] = [
        ("clean output", &clean, Some(1), Verdict::Failed, "test a ... ok"),
        ("only stderr", "echo 'error: lost' >&2; exit 101", Some(101), Verdict::Failed, "error: lost"),
        ("larch's own number", "echo no; exit 80", Some(80), Verdict::Failed, "the check itself exited 80"),
        ("not UTF-8", "printf 'error: \\377 bad\\n' >&2; exit 1", Some(1), Verdict::Failed, "error: \u{fffd} bad"),
        ("exit 0 with an error", &hidden, Some(80), Verdict::Contradictory, "error: hidden"),
        ("unknown", "echo v9", Some(80), Verdict::Unverified, "v9"),
        ("signal", "echo started; kill -9 $$", Some(82), Verdict::Signal, "started"),
        ("missing", "", Some(81), Verdict::NotStarted, "never ran"),
    ];
    for (name, script, status, verdict, shown) in cases {
        let sandbox = Sandbox::new(script);
        let words = sandbox.command(&["cargo", "test"]);
        let mut command = sandbox.spawnable(&words);
        if script.is_empty() {
            command.env("PATH", sandbox.path("bin"));
        }
        let (code, answer) = told(&command.output().expect("larch"));
        assert_eq!(code, status, "{name}: {answer}");
        assert_eq!(sandbox.record().verdict, verdict, "{name}");
        assert!(answer.contains(shown), "{name}: {answer}");
        assert!(!answer.starts_with("check passed"), "{name}");
    }
    let sandbox = Sandbox::new("printf 'error: \\377 bad\\n' >&2; exit 1");
    sandbox.run(&["cargo", "test"]);
    assert_eq!(sandbox.bytes("stderr.log"), b"error: \xff bad\n");
}

/// More than `checks run-relevant` captures, on both streams at once, and the
/// error after it.
#[test]
fn an_error_after_a_flood_on_both_streams_is_kept_and_shown() {
    // Long lines, since the cost of reading a log is by the line.
    let noise = "noise ".repeat(150);
    let sandbox = Sandbox::new(&format!(
        "yes '{noise}' | head -c 2097152 &\nyes '{noise}' | head -c 34603008 >&2\nwait\necho 'error: the last word' >&2\nexit 9\n",
    ));
    let (code, answer) = sandbox.run(&["cargo", "build"]);
    assert_eq!(code, Some(9), "{answer}");
    assert!(answer.contains("error: the last word"), "{answer}");
    assert!(answer.contains("failures not shown: unknown"), "{answer}");
    assert!(answer.len() <= 8_000);
    let record = sandbox.record();
    assert!(record.log_complete);
    assert_eq!(record.stdout_bytes, 2_097_152);
    assert_eq!(sandbox.bytes("stdout.log").len(), 2_097_152);
    assert!(sandbox.bytes("stderr.log").ends_with(b"error: the last word\n"));
    let shown = sandbox
        .spawnable(&[
            sandbox.command(&[])[0].clone(),
            "checks".to_owned(),
            "show".to_owned(),
            "--check".to_owned(),
            sandbox.path("step/checks/1").display().to_string(),
            "--from".to_owned(),
            "30000".to_owned(),
        ])
        .output()
        .expect("show");
    let (code, page) = told(&shown);
    assert_eq!(code, Some(0), "{page}");
    assert!(page.starts_with("lines 30000-") && page.len() <= 8_000, "{page}");
}

/// A log that can't be finished: larch may write no file past the limit.
#[test]
fn a_full_disk_is_no_pass_and_keeps_what_was_written() {
    for (end, status, verdict) in [(0, 80, Verdict::Incomplete), (5, 5, Verdict::Failed)] {
        let sandbox = Sandbox::new(&format!("yes | head -c 400000; exit {end}\n"));
        let mut words = ["/bin/sh", "-c", "trap '' XFSZ; ulimit -f 100; exec \"$@\"", "sh"]
            .map(str::to_owned)
            .to_vec();
        words.extend(sandbox.command(&["cargo", "build"]));
        let (code, answer) = told(&sandbox.spawnable(&words).output().expect("larch"));
        assert_eq!(code, Some(status), "{answer}");
        assert!(answer.contains("the log is incomplete: stdout.log"), "{answer}");
        let record = sandbox.record();
        assert_eq!((record.verdict, record.log_complete), (verdict, false));
        assert_ne!(sandbox.bytes("stdout.log"), b"");
    }
}

#[test]
fn a_secret_is_only_in_the_raw_log() {
    let secret = ["ghp_", &"a1B2".repeat(9)].concat();
    let sandbox = Sandbox::new(&format!("echo 'error: token {secret}' >&2; exit 1\n"));
    let (_, answer) = sandbox.run(&["cargo", "build"]);
    assert!(answer.contains("error: token ") && !answer.contains(&secret), "{answer}");
    let raw = String::from_utf8(sandbox.bytes("stderr.log")).expect("raw");
    assert!(raw.contains(&secret));
}

#[test]
fn a_time_limit_ends_the_check_and_all_it_started() {
    let sandbox = Sandbox::new(&format!("{PASS}{LINGER}"));
    // Long enough for a busy machine to start the script.
    let (code, answer) = sandbox.run(&["--timeout-s", "8", "cargo", "test"]);
    assert_eq!(code, Some(83), "{answer}");
    assert!(answer.starts_with("check timed out: "), "{answer}");
    assert_eq!(sandbox.record().verdict, Verdict::TimedOut);
    Sandbox::assert_gone(&sandbox.pids());
}

/// No summary before the limit, and a check that answers the stop with a
/// status of its own, which stays the failure it is.
#[test]
fn a_time_limit_hides_no_status_and_needs_no_summary() {
    for (script, status, verdict, shown) in [
        ("echo building >&2\nexec sleep 300\n", 83, Verdict::TimedOut, "building"),
        ("trap 'exit 7' TERM\nsleep 300 &\nwait\n", 7, Verdict::Failed, "why: "),
    ] {
        let sandbox = Sandbox::new(script);
        let (code, answer) = sandbox.run(&["--timeout-s", "8", "cargo", "test"]);
        assert_eq!(code, Some(status), "{answer}");
        assert_eq!(sandbox.record().verdict, verdict);
        assert!(answer.contains(shown), "{answer}");
    }
}

/// Each kind's program, started for real: its pass, a failure with a clean
/// output, and output that larch doesn't know.
#[test]
fn each_kind_passes_on_its_own_evidence_alone() {
    let built = "    Finished `dev` profile [unoptimized] target(s) in 0.1s\n";
    let hooks = "a......Passed\nb......(no files to check)Skipped\n";
    for (words, stdout, stderr) in [
        (&["cargo", "clippy"][..], "", built),
        (&["cargo", "check"], "", built),
        (&["cargo", "build"], "", built),
        (&["cargo", "fmt", "--check"], "", ""),
        (&["pre-commit", "run"], hooks, ""),
        (&["agent-lint", "--pedantic"], "Plugin structure OK\n", ""),
    ] {
        for (more, exit, status, verdict) in [
            ("", 0, 0, Verdict::Passed),
            ("", 3, 3, Verdict::Failed),
            ("v9 says so\n", 0, 80, Verdict::Unverified),
        ] {
            let sandbox = Sandbox::new("");
            fs::write(sandbox.path("repo/out"), stdout).expect("out");
            fs::write(sandbox.path("repo/err"), format!("{stderr}{more}")).expect("err");
            let program = sandbox.path("bin").join(words[0]);
            let script = format!("#!/bin/sh\ncat out; cat err >&2\nexit {exit}\n");
            fs::write(&program, script).expect("script");
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("mode");
            let (code, answer) = sandbox.run(words);
            assert_eq!(code, Some(status), "{words:?}: {answer}");
            let record = sandbox.record();
            assert_eq!((record.end, record.verdict), (CheckEnd::Exited(exit), verdict));
            assert_eq!(sandbox.bytes("stdout.log"), stdout.as_bytes());
            assert_eq!(sandbox.bytes("stderr.log"), format!("{stderr}{more}").as_bytes());
            assert!(answer.contains(more.trim_end()), "{answer}");
            if words[0] == "pre-commit" {
                assert!(answer.contains("hooks: 1 passed, 1 skipped"), "{answer}");
            }
        }
    }
}

#[test]
fn a_check_gets_the_callers_caches_and_profile_but_no_wrapper() {
    let sandbox = Sandbox::new("env >&2; exit 1\n");
    let output = sandbox
        .spawnable(&sandbox.command(&["cargo", "build"]))
        .env("XDG_CACHE_HOME", "/kept/cache")
        .env("CARGO_INCREMENTAL", "0")
        .env("RUSTC_WRAPPER", "/dropped/wrapper")
        .output()
        .expect("larch");
    assert_eq!(output.status.code(), Some(1));
    let seen = String::from_utf8(sandbox.bytes("stderr.log")).expect("environment");
    for (word, kept) in [
        ("XDG_CACHE_HOME=/kept/cache", true),
        ("CARGO_INCREMENTAL=0", true),
        ("RUSTC_WRAPPER", false),
        ("MAKEFLAGS", false),
    ] {
        assert_eq!(seen.contains(word), kept, "{word}\n{seen}");
    }
}

#[test]
fn a_signal_to_larch_ends_the_check_and_records_no_pass() {
    let sandbox = Sandbox::new(&format!("{PASS}{LINGER}"));
    let child = sandbox
        .spawnable(&sandbox.command(&["cargo", "test"]))
        .spawn()
        .expect("larch");
    let pids = sandbox.pids();
    let larch = nix::unistd::Pid::from_raw(i32::try_from(child.id()).expect("pid"));
    nix::sys::signal::kill(larch, nix::sys::signal::Signal::SIGTERM).expect("signal");
    let (code, answer) = told(&child.wait_with_output().expect("end"));
    Sandbox::assert_gone(&pids);
    let record = sandbox.record();
    assert_eq!((record.verdict, record.exit), (Verdict::Cancelled, 143));
    assert_eq!(code, Some(143), "{answer}");
}

impl Sandbox {
    fn bgjob(&self, verb: &str, more: &[String]) -> String {
        let mut words = vec![self.command(&[])[0].clone()];
        words.extend(["bgjob", verb, "--step", "check-1", "--tmpdir"].map(str::to_owned));
        words.push(self.path("step").display().to_string());
        words.extend_from_slice(more);
        told(&self.spawnable(&words).output().expect("bgjob")).1
    }

    fn start_job(&self, words: &[&str]) {
        let mut more = vec![
            "--budget-s".to_owned(),
            "60".to_owned(),
            "--owner-pid".to_owned(),
            std::process::id().to_string(),
            "--".to_owned(),
        ];
        more.extend(self.command(words));
        let started = self.bgjob("start", &more);
        assert!(started.contains("BGJOB_STATUS=STARTED"), "{started}");
    }
}

#[test]
fn a_job_ends_with_the_checks_status_and_holds_the_answer() {
    for (script, rc, first) in [
        (PASS, "0", "check passed: "),
        ("echo no; exit 80", "80", "check failed: "),
        ("echo v9", "80", "check unverified: "),
    ] {
        let sandbox = Sandbox::new(script);
        sandbox.start_job(&["cargo", "test"]);
        let wait = ["--max-wait-s", "20", "--poll-interval-s", "0.1"].map(str::to_owned);
        let ended = sandbox.bgjob("wait", &wait);
        assert!(ended.contains(&format!("BGJOB_RC={rc}\n")), "{ended}");
        let answer = fs::read_to_string(sandbox.path("step/bgjob/check-1.stdout.log"));
        assert!(answer.expect("answer").starts_with(first));
    }
}

#[test]
fn a_stopped_job_leaves_no_process_and_no_pass() {
    let sandbox = Sandbox::new(&format!("{PASS}{LINGER}"));
    sandbox.start_job(&["cargo", "test"]);
    let pids = sandbox.pids();
    sandbox.bgjob("stop", &[]);
    Sandbox::assert_gone(&pids);
    let result = sandbox.path("step/checks/1/result.json");
    if result.exists() {
        assert!(!sandbox.record().verdict.is_success());
    }
    let answer = fs::read_to_string(sandbox.path("step/bgjob/check-1.stdout.log"));
    assert!(!answer.unwrap_or_default().contains("check passed"));
}

#[test]
fn a_refused_check_starts_nothing() {
    let sandbox = Sandbox::new("touch started\n");
    for words in [
        &["cargo test | tail"][..],
        &["sh", "-c", "ls"],
        &["cargo", "test", "--config", "build.rustc=\"/x\""],
        &["make", "lint", "SHELL=/x"],
    ] {
        let (code, answer) = sandbox.run(words);
        assert_eq!(code, Some(2), "{answer}");
        assert!(answer.contains("unsupported, nothing was started"), "{answer}");
    }
    let long = format!("--{}", "x".repeat(20_000));
    let (code, answer) = sandbox.run(&["cargo", "test", &long]);
    assert!(code == Some(2) && answer.len() < 1_200, "{answer}");
    // A directory with a `.git` that is no repository is refused as unfit.
    fs::remove_file(sandbox.path("repo/.git/HEAD")).expect("HEAD");
    let (code, answer) = sandbox.run(&["cargo", "test"]);
    assert_eq!(code, Some(86), "{answer}");
    assert!(answer.contains("not the top of a Git checkout"), "{answer}");
    assert!(!sandbox.path("step/checks").exists() && !sandbox.path("repo/started").exists());
}

/// `make rust-check` through the real `make`, which must not take `MAKEFLAGS`.
#[test]
fn make_rust_check_passes_only_on_its_evidence() {
    let clippy = "\t@echo RUST_CLIPPY_CHANGED_PATHS=a.rs\n\t@echo RUST_CLIPPY_SELECTED_PACKAGES=x\n\t@echo RUST_CLIPPY_SELECTED_TARGETS=\n\t@echo RUST_CLIPPY_COMMAND=cargo clippy --locked\n\t@echo '    Finished `dev` profile [unoptimized] target(s) in 0.1s' >&2\n";
    let bad = "\t@echo RUST_CLIPPY_COMMAND=cargo clippy --locked\n\t@echo 'error: a lint' >&2\n\t@echo RUST_CLIPPY_HOOK_RAN=false REASON=clippy-failed >&2; exit 101\n";
    for (recipe, target, status, verdict) in [
        (format!("{clippy}\t@echo RUST_CLIPPY_HOOK_RAN=true\n"), "rust-check", 0, Verdict::Passed),
        (clippy.to_owned(), "rust-check", 80, Verdict::Unverified),
        (bad.to_owned(), "rust-check", 2, Verdict::Failed),
        ("\t@echo 'error: no build' >&2; exit 1\n".to_owned(), "rust-check", 2, Verdict::Failed),
        (
            "\t@echo RUST_CLIPPY_HOOK_RAN=false REASON=no-rust-changes\n".to_owned(),
            "rust-check",
            0,
            Verdict::NotApplicable,
        ),
        ("\t@echo fine\n".to_owned(), "lint", 80, Verdict::Unverified),
    ] {
        let sandbox = Sandbox::new("");
        let makefile = format!("{target}:\n{recipe}");
        fs::write(sandbox.path("repo/Makefile"), makefile).expect("makefile");
        let (code, answer) = sandbox.run(&["make", target]);
        assert_eq!(code, Some(status), "{answer}");
        assert_eq!(sandbox.record().verdict, verdict, "{answer}");
    }
}
