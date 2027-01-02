//! `checks run` as an agent calls it, over scripted programs: the exit status,
//! the retained bytes, the typed result and the answer, each on its own, in the
//! foreground and under `bgjob`.

#![cfg(unix)]

use assert_cmd::Command as AssertCommand;
use larch_core::checked_run::{CheckCommand, CheckEnd, CheckRecord, Reader, Reading, Stream, Verdict, judge, EXIT_UNSUPPORTED};
use larch_test_support::{git, write_program};
use std::{
    fs,
    io::Read as _,
    os::unix::fs::{PermissionsExt as _, symlink},
    path::PathBuf,
    process::{Command, Output, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};
use nix::sys::signal::Signal;
use tempfile::TempDir;

const DEADLINE: Duration = Duration::from_secs(20);
const PASS: &str = "printf '\\nrunning 1 test\\ntest a ... ok\\n\\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\\n\\n'\nprintf '    Finished `test` profile [unoptimized] target(s) in 0.50s\\n     Running unittests src/lib.rs (x)\\n' >&2\n";

/// The same run, with a filter that no test matched.
fn no_test() -> String {
    let none = PASS.replace("1 test\\ntest a ... ok\\n", "0 tests\\n").replace("1 passed", "0 passed");
    assert_ne!(none, PASS);
    none
}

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
            sandbox.program("cargo", script);
        }
        sandbox
    }

    /// The same with a commit, whose checks write a line to `ran` in the sandbox.
    fn committed(script: &str) -> Self {
        let sandbox = Self::new("");
        let repo = sandbox.path("repo");
        fs::remove_dir_all(repo.join(".git")).expect("no repository yet");
        git(&repo, &["init", "-q", "-b", "main"]);
        sandbox.commit("a.rs", "one");
        sandbox.program("cargo", &format!("echo \"$*\" >> {}\n{script}", sandbox.path("ran").display()));
        sandbox
    }

    fn commit(&self, file: &str, text: &str) {
        let repo = self.path("repo");
        fs::write(repo.join(file), text).expect(file);
        git(&repo, &["add", file]);
        git(&repo, &["commit", "-q", "-m", text]);
    }

    /// How many checks really ran.
    fn ran(&self) -> usize {
        fs::read_to_string(self.path("ran")).unwrap_or_default().lines().count()
    }

    /// `checks owed` for `words`, demanded by a rule of the repository.
    fn owed(&self, words: &[&[&str]]) -> (Option<i32>, String) {
        let checks: Vec<_> = words.iter().map(|words| serde_json::json!({"rule": "AGENTS.md:1", "words": words})).collect();
        let list = serde_json::json!({"read": ["AGENTS.md"], "checks": checks});
        let file = self.path("demanded.json");
        fs::write(&file, list.to_string()).expect("list");
        self.other("owed", &["--demanded", &file.display().to_string()])
    }

    /// Another command of `checks` on the same checkout and step.
    fn other(&self, verb: &str, words: &[&str]) -> (Option<i32>, String) {
        let mut command = self.command(words);
        verb.clone_into(&mut command[2]);
        told(&self.spawnable(&command).output().expect(verb))
    }

    fn program(&self, name: &str, script: &str) {
        write_program(&self.path("bin").join(name), &format!("#!/bin/sh\n{script}"));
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
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn run(&self, words: &[&str]) -> (Option<i32>, String) {
        told(&self.spawnable(&self.command(words)).output().expect("larch"))
    }

    /// `checks show` of the check numbered `check`.
    fn show(&self, check: u32, from: &str) -> (Option<i32>, String) {
        let check = self.path("step/checks").join(check.to_string());
        let mut words = vec![self.command(&[])[0].clone()];
        words.extend(["checks", "show", "--from", from, "--check"].map(str::to_owned));
        words.push(check.display().to_string());
        told(&self.spawnable(&words).output().expect("show"))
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

/// A shell and its child that stay until they are stopped. The child reports both pids
/// once it has shed the shell's TERM trap. It runs in the foreground, since Bash 3.2 can
/// lose a TERM just before its `wait`. The TERM may end the child first, so the shell
/// then stays a moment for its own. Bash's word on the child's end is not shown.
const LINGER: &str = "{ sh -c 'printf \"%s\\n\" $PPID $$ ready > pids; exec sleep 300'; sleep 1; } 2>/dev/null\n";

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
        if name == "not UTF-8" {
            assert_eq!(sandbox.bytes("stderr.log"), b"error: \xff bad\n");
        }
    }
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
    let (code, page) = sandbox.show(1, "30000");
    assert_eq!(code, Some(0), "{page}");
    assert!(page.starts_with("check failed: cargo build: the check itself exited 9; "), "{page}");
    assert!(page.contains("\nlines 30000-") && page.len() <= 8_000, "{page}");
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

/// What `words` prove by an output that larch has read from no program.
fn read(words: &[&str], stdout: &str, stderr: &str) -> Reading {
    let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
    let command = CheckCommand::parse(&words).expect("a supported check");
    assert_eq!(command.program().executable(), words[0]);
    let mut reader = Reader::new(&command);
    let streams = [(Stream::Stdout, stdout), (Stream::Stderr, stderr)];
    let lines = streams.iter().flat_map(|(stream, text)| text.lines().map(move |line| (*stream, line)));
    for (at, (stream, line)) in (1..).zip(lines) {
        reader.line(stream, line, at, at, line.len() + 1);
    }
    reader.finish()
}

/// Each kind's pass, a failure with a clean output, and output that larch
/// doesn't know, judged on the texts. How a real program's streams and status
/// get there is the same for each kind, so each program is started for one pass
/// here, `pre-commit` for a failure too, whose answer counts the hooks, and
/// `cargo test` for the rest in [`no_failure_reads_as_a_pass`].
#[test]
fn each_kind_passes_on_its_own_evidence_alone() {
    let built = "    Finished `dev` profile [unoptimized] target(s) in 0.1s\n";
    for (words, stdout, stderr, started) in [
        (&["cargo", "clippy"][..], "", built, false),
        (&["cargo", "check"], "", built, false),
        (&["cargo", "build"], "", built, false),
        // Its pass is the one that prints nothing.
        (&["cargo", "fmt", "--check"], "", "", true),
        (&["pre-commit", "run"], HOOKS, "", true),
        (&["agent-lint", "--pedantic"], "Plugin structure OK\n", "", true),
    ] {
        for (more, exit, status, verdict) in [
            ("", 0, 0, Verdict::Passed),
            ("", 3, 3, Verdict::Failed),
            ("v9 says so\n", 0, 80, Verdict::Unverified),
        ] {
            let reading = read(words, stdout, &format!("{stderr}{more}"));
            let (found, why, code) = judge(&CheckEnd::Exited(exit), &reading, None, None, None);
            assert_eq!((found, code), (verdict, status), "{words:?}: {why}");
        }
        if started {
            let (sandbox, code, answer) = run_kind(words, stdout, stderr, "exit 0");
            assert_eq!(code, Some(0), "{words:?}: {answer}");
            let record = sandbox.record();
            assert_eq!((record.end, record.verdict), (CheckEnd::Exited(0), Verdict::Passed));
            assert_eq!(sandbox.bytes("stdout.log"), stdout.as_bytes());
            assert_eq!(sandbox.bytes("stderr.log"), stderr.as_bytes());
            let hooks = answer.contains("hooks: 1 passed, 1 skipped");
            assert_eq!(hooks, words[0] == "pre-commit", "{answer}");
        }
    }
    let (sandbox, code, answer) = run_kind(&["pre-commit", "run"], HOOKS, "", "exit 3");
    assert_eq!(code, Some(3), "{answer}");
    let record = sandbox.record();
    assert_eq!((record.end, record.verdict), (CheckEnd::Exited(3), Verdict::Failed));
    assert!(answer.contains("hooks: 1 passed, 1 skipped"), "{answer}");
}

#[test]
fn a_check_gets_the_callers_caches_and_profile_but_no_wrapper() {
    let sandbox = Sandbox::new("env >&2; exit 1\n");
    let output = sandbox
        .spawnable(&sandbox.command(&["cargo", "build"]))
        .env("XDG_CACHE_HOME", "/kept/cache")
        .env("CARGO_INCREMENTAL", "0")
        .env("CARGO_HOME", "/kept/cargo")
        .env("RUSTUP_HOME", "/kept/rustup")
        .env("RUSTUP_TOOLCHAIN", "kept-toolchain")
        .env("CARGO_TARGET_DIR", "/kept/target")
        .env("PRE_COMMIT_HOME", "/kept/hooks")
        .env("JAVA_HOME", "/kept/java")
        .env("GOPATH", "/kept/go")
        .env("VIRTUAL_ENV", "/kept/venv")
        .env("RUSTC_WRAPPER", "/dropped/wrapper")
        .output()
        .expect("larch");
    assert_eq!(output.status.code(), Some(1));
    let seen = String::from_utf8(sandbox.bytes("stderr.log")).expect("environment");
    for (word, kept) in [
        ("XDG_CACHE_HOME=/kept/cache", true),
        ("CARGO_INCREMENTAL=0", true),
        ("CARGO_HOME=/kept/cargo", true),
        ("RUSTUP_HOME=/kept/rustup", true),
        ("RUSTUP_TOOLCHAIN=kept-toolchain", true),
        ("CARGO_TARGET_DIR=/kept/target", true),
        ("PRE_COMMIT_HOME=/kept/hooks", true),
        ("JAVA_HOME=/kept/java", true),
        ("GOPATH=/kept/go", true),
        ("VIRTUAL_ENV=/kept/venv", true),
        ("RUSTC_WRAPPER", false),
        ("MAKEFLAGS", false),
    ] {
        assert_eq!(seen.contains(word), kept, "{word}\n{seen}");
    }
}

/// The run of a step's directory answers, not what the session was started with.
#[test]
fn a_check_of_an_epics_step_is_urgent_by_its_loop_alone() {
    let sandbox = Sandbox::new("env >&2; exit 1\n");
    fs::create_dir(sandbox.path("loop")).expect("directory");
    fs::write(sandbox.path("loop/asap"), "one\n").expect("flag");
    for (id, given, expected) in [("one", "0", "ASAP=1"), ("two", "1", "ASAP=")] {
        let step = sandbox.path(id).join("steps/s1");
        fs::create_dir_all(&step).expect("directory");
        let run = format!("loop\t{}\nloop_id\t{id}\n", sandbox.path("loop").display());
        fs::write(sandbox.path(id).join("run.tsv"), run).expect("run");
        let mut words = sandbox.command(&["cargo", "build"]);
        let place = words.iter().position(|word| word == "--tmpdir").expect("tmpdir") + 1;
        words[place] = step.display().to_string();
        sandbox
            .spawnable(&words)
            .env("ASAP", given)
            .output()
            .expect("larch");
        let seen = fs::read_to_string(step.join("checks/1/stderr.log")).expect("environment");
        assert!(seen.lines().any(|line| line == expected), "{id}\n{seen}");
    }
}

#[test]
fn a_signal_to_larch_ends_the_check_and_records_no_pass() {
    // A check that answers the stop with a status of its own has failed with it.
    let own = format!("trap 'exit 7' TERM\n{LINGER}");
    for (script, end, verdict, status) in [
        (format!("{PASS}{LINGER}"), CheckEnd::Cancelled, Verdict::Cancelled, 143),
        (own, CheckEnd::Exited(7), Verdict::Failed, 7),
    ] {
        let sandbox = Sandbox::new(&script);
        let child = sandbox
            .spawnable(&sandbox.command(&["cargo", "test"]))
            .spawn()
            .expect("larch");
        let pids = sandbox.pids();
        signal(child.id(), Signal::SIGTERM);
        let (code, answer) = told(&child.wait_with_output().expect("end"));
        Sandbox::assert_gone(&pids);
        let record = sandbox.record();
        assert_eq!((record.end, record.verdict, record.exit), (end, verdict, status));
        assert_eq!(code, Some(i32::from(status)), "{answer}");
    }
}

/// Both ways in which a check goes when larch stops it at its limit: the signal
/// ends it, or it is quicker and exits with a status of its own, as `make` does
/// whose recipe went first. Larch ended it either way, so both are the same end.
#[test]
fn a_time_limit_ends_the_check_and_all_it_started_and_keeps_what_it_said() {
    std::thread::scope(|scope| {
        for own in [false, true] {
            scope.spawn(move || {
                let trap = if own { "trap 'exit 2' TERM\n" } else { "" };
                let (sandbox, code, answer) = stopped_at_its_limit(&format!("{trap}{PASS}{LINGER}"));
                let pids = sandbox.pids();
                assert_eq!(pids.len(), 2, "{pids:?}");
                Sandbox::assert_gone(&pids);
                let record = sandbox.record();
                assert_eq!((code, record.exit), (Some(83), 83), "{answer}");
                assert_eq!((record.end, record.verdict), (CheckEnd::TimedOut, Verdict::TimedOut));
                assert!(answer.starts_with("check timed out: "), "{answer}");
                let told = answer.contains("\nwhy: the check exited 2 during the stop\n");
                assert_eq!(told, own, "{answer}");
                // What it said before the limit is kept whole, and shown.
                assert_eq!(sandbox.bytes("stdout.log"), SUITE.as_bytes());
                let built = "    Finished `test` profile [unoptimized] target(s) in 0.50s\n     Running unittests src/lib.rs (x)\n";
                assert_eq!(sandbox.bytes("stderr.log"), built.as_bytes());
                assert!(record.log_complete);
                assert!(answer.contains("Running unittests src/lib.rs"), "{answer}");
            });
        }
    });
}

/// `cargo test` with `script` for `cargo`, which its limit stopped after it had
/// written its pids. A busy machine may take longer than a limit to start the
/// script, so another check then gets a longer one.
fn stopped_at_its_limit(script: &str) -> (Sandbox, Option<i32>, String) {
    for limit in ["1", "5", "25", "125"] {
        let sandbox = Sandbox::new(script);
        let (code, answer) = sandbox.run(&["--timeout-s", limit, "cargo", "test"]);
        let pids = fs::read_to_string(sandbox.path("repo/pids"));
        // A child that began only after the TERM may have lost it.
        let written = |file: &str| fs::metadata(sandbox.path(file)).and_then(|data| data.modified());
        let in_time = || {
            let started = written("step/checks/1/start.json").expect("start");
            let limit = Duration::from_secs(limit.parse().expect("limit"));
            written("repo/pids").expect("pids") < started + limit
        };
        if pids.is_ok_and(|text| text.ends_with("ready\n")) && in_time() {
            return (sandbox, code, answer);
        }
    }
    panic!("the check never started");
}

fn signal(pid: u32, signal: Signal) {
    let pid = nix::unistd::Pid::from_raw(i32::try_from(pid).expect("pid"));
    nix::sys::signal::kill(pid, signal).expect("signal");
}

/// What the briefs have an agent do that can't tell how its check ended.
#[test]
fn show_tells_which_check_it_is_and_what_became_of_it() {
    let sandbox = Sandbox::new(&format!(
        "if [ $1 = test ]; then\n{LINGER}fi\necho 'error: no build' >&2\nexit 3\n"
    ));
    let mut child = sandbox
        .spawnable(&sandbox.command(&["cargo", "test"]))
        .spawn()
        .expect("larch");
    let pids = sandbox.pids();
    // Another check overlaps it and has the last number.
    let (code, answer) = sandbox.run(&["cargo", "build"]);
    assert_eq!(code, Some(3), "{answer}");
    let (code, other) = sandbox.show(2, "1");
    assert_eq!(code, Some(0), "{other}");
    let first = "check failed: cargo build: the check itself exited 3; larch exits 3; ";
    assert!(other.starts_with(first), "{other}");
    assert!(other.contains("\nstarted 20") && other.contains("error: no build"), "{other}");
    let running = "check still running: cargo test; it has no result yet\n";
    assert!(sandbox.show(1, "1").1.starts_with(running));
    // The check outlives a larch that was killed.
    signal(child.id(), Signal::SIGKILL);
    child.wait().expect("larch");
    let (code, left) = sandbox.show(1, "1");
    assert!(code == Some(0) && left.starts_with(running), "{left}");
    for pid in &pids {
        signal(u32::try_from(*pid).expect("pid"), Signal::SIGKILL);
    }
    let start = Instant::now();
    let ended = loop {
        let (code, text) = sandbox.show(1, "1");
        assert_eq!(code, Some(0), "{text}");
        if !text.starts_with(running) {
            break text;
        }
        assert!(start.elapsed() < DEADLINE, "{text}");
        sleep(Duration::from_millis(50));
    };
    let gone = "check without a result: cargo test; nothing of it runs any more";
    assert!(ended.starts_with(gone), "{ended}");
    assert!(ended.contains("not shown: all of the output"), "{ended}");
    assert!(!sandbox.path("step/checks/1/result.json").exists(), "show changes nothing");
    // The next check gives the lost one its result.
    sandbox.run(&["cargo", "build"]);
    let (code, lost) = sandbox.show(1, "1");
    let first = "check lost: cargo test: how the check itself ended is unknown; larch exits 85; ";
    assert!(code == Some(0) && lost.starts_with(first), "{lost}");
    assert!(lost.contains("not shown: all of the output"), "{lost}");
    let (code, none) = sandbox.show(9, "1");
    assert_eq!(code, Some(1), "{none}");
}

#[test]
fn a_check_runs_in_a_directory_of_the_checkout_alone() {
    let sandbox = Sandbox::new(&format!(
        "pwd\ncase $PWD in */sub)\ncd ..\n{LINGER};;\nesac\nexit 3\n"
    ));
    fs::create_dir(sandbox.path("repo/sub")).expect("sub");
    std::os::unix::fs::symlink(sandbox.path("step"), sandbox.path("repo/out")).expect("link");
    let outside = sandbox.path("bin").display().to_string();
    for (directory, why) in [
        ("..", "outside the checkout"),
        ("out", "outside the checkout"),
        (&outside, "outside the checkout"),
        ("none", "--directory"),
    ] {
        let (code, answer) = sandbox.run(&["--directory", directory, "cargo", "test"]);
        assert_eq!(code, Some(86), "{answer}");
        assert!(answer.contains(why), "{answer}");
    }
    let within = ["--directory", "sub", "cargo", "test"];
    let child = sandbox.spawnable(&sandbox.command(&within)).spawn().expect("larch");
    let pids = sandbox.pids();
    // The same words elsewhere are another check.
    let (code, answer) = sandbox.run(&["cargo", "test"]);
    assert_eq!(code, Some(3), "{answer}");
    let (code, answer) = sandbox.run(&within);
    assert_eq!(code, Some(86), "{answer}");
    assert!(answer.contains("the same check still runs"), "{answer}");
    signal(child.id(), Signal::SIGTERM);
    child.wait_with_output().expect("end");
    Sandbox::assert_gone(&pids);
    let place = sandbox.path("repo/sub").display().to_string();
    assert_eq!(sandbox.record().start.working_directory, place);
    assert_eq!(sandbox.bytes("stdout.log"), format!("{place}\n").as_bytes());
    assert!(sandbox.show(1, "1").1.contains(&format!(" in {place}\n")));
}

/// Another directory has another makefile, which larch knows nothing of.
#[test]
fn make_runs_in_the_top_directory_alone() {
    let sandbox = Sandbox::new("");
    fs::create_dir(sandbox.path("repo/sub")).expect("sub");
    let makefile = "rust-check:\n\t@touch ran; echo RUST_CLIPPY_HOOK_RAN=false REASON=no-rust-changes\n";
    for place in ["repo", "repo/sub"] {
        fs::write(sandbox.path(place).join("Makefile"), makefile).expect("makefile");
    }
    let (code, answer) = sandbox.run(&["--directory", "sub", "make", "rust-check"]);
    assert_eq!(code, Some(2), "{answer}");
    assert!(answer.contains("unsupported, nothing was started: make: "), "{answer}");
    assert!(!sandbox.path("repo/sub/ran").exists() && !sandbox.path("step/checks").exists());
    let (code, answer) = sandbox.run(&["--directory", ".", "make", "rust-check"]);
    assert_eq!(code, Some(0), "{answer}");
}

#[test]
fn find_tells_of_a_launch_by_the_words_of_its_run() {
    let sandbox = Sandbox::new("echo 'error: no build' >&2; exit 3\n");
    let ask = |launch: &str| {
        let mut words = sandbox.command(&["--launch", launch, "cargo", "build"]);
        words[2] = "find".to_owned();
        told(&sandbox.spawnable(&words).output().expect("find"))
    };
    let (code, none) = ask("check-1");
    assert!(code == Some(3) && none.starts_with("no record of this launch"), "{none}");
    let (code, _) = sandbox.run(&["--launch", "check-1", "cargo", "build"]);
    assert_eq!(code, Some(3));
    let (code, one) = ask("check-1");
    assert_eq!(code, Some(0), "{one}");
    assert!(one.starts_with("check failed: cargo build: the check itself exited 3; "), "{one}");
    assert!(one.ends_with(", launch check-1\n"), "{one}");
    let (code, twice) = sandbox.run(&["--launch", "check-1", "cargo", "build"]);
    assert!(code == Some(86) && twice.contains("has a record already"), "{twice}");
    let (code, bad) = sandbox.run(&["--launch", "a b", "cargo", "build"]);
    assert!(code == Some(2) && bad.contains("a launch's name"), "{bad}");
}

/// A key is left out from mark to mark wherever they stand, and what is left
/// out is told.
#[test]
fn a_private_key_is_left_out_and_counted() {
    let [begin, end] =
        ["BEGIN", "END"].map(|side| format!("-----{side} PRIVATE KEY{}", "-".repeat(5)));
    let inside = format!("error: got \"{begin}\nMIIbody\nMIImore\n{end}\" in a.json\nerror: after\n");
    let one_line = format!("{begin}MIIbody{end}\nerror: after\n");
    let never = format!("error: before {begin}\nMIIbody\nerror: after\n");
    for (output, exit, shown, not_shown) in [
        (&inside, 1, &["error: got \"", "\" in a.json", "error: after"][..], "2 lines that may"),
        (&one_line, 1, &["error: after"], "nothing"),
        (&never, 1, &["error: before ", "which never ends"], "2 lines that may"),
        (&never, 0, &["error: before ", "because a private key that never ends"], "2 lines that may"),
    ] {
        let sandbox = Sandbox::new(&format!("cat err >&2; exit {exit}\n"));
        fs::write(sandbox.path("repo/err"), output).expect("err");
        let (code, answer) = sandbox.run(&["cargo", "build"]);
        assert_eq!(code, Some(if exit == 0 { 80 } else { exit }), "{answer}");
        for text in shown {
            assert!(answer.contains(text), "{text}\n{answer}");
        }
        assert!(answer.contains(&format!("\nnot shown: {not_shown}")), "{answer}");
        assert!(!answer.contains("MII"), "{answer}");
        assert!(!sandbox.show(1, "1").1.contains("MII"));
        assert_eq!(sandbox.bytes("stderr.log"), output.as_bytes());
    }
}

const WARNING: &str = "warning: unused variable: `a`\n --> src/lib.rs:1:14\n  |\n1 | pub fn f() { let a = 1; }\n  |                  ^ help: if this is intentional, prefix it with an underscore: `_a`\n  |\n  = note: `#[warn(unused_variables)]` on by default\n\n";
const SUITE: &str = "\nrunning 1 test\ntest a ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n";
const HOOKS: &str = "a......Passed\nb......(no files to check)Skipped\n";
const CLIPPY: &str = "RUST_CLIPPY_CHANGED_PATHS=a.rs\nRUST_CLIPPY_SELECTED_PACKAGES=x\nRUST_CLIPPY_SELECTED_TARGETS=\nRUST_CLIPPY_COMMAND=cargo clippy --locked\nRUST_CLIPPY_HOOK_RAN=true\n";

/// What a program prints on stdout and on stderr.
type Printed<'a> = (&'a str, &'a str);

/// Run `words` over a program that prints `stdout` and `stderr` and then does
/// `end`. `make` is the real one, with these as its recipe.
fn run_kind(words: &[&str], stdout: &str, stderr: &str, end: &str) -> (Sandbox, Option<i32>, String) {
    let sandbox = Sandbox::new("");
    fs::write(sandbox.path("repo/out"), stdout).expect("out");
    fs::write(sandbox.path("repo/err"), stderr).expect("err");
    let script = format!("cat out; cat err >&2; {end}");
    if words[0] == "make" {
        // A signal has to end `make` itself, and not its recipe's shell.
        let recipe = script.replace("$$", "$$PPID");
        let makefile = format!("{}:\n\t@{recipe}\n", words[1]);
        fs::write(sandbox.path("repo/Makefile"), makefile).expect("makefile");
    } else {
        sandbox.program(words[0], &format!("{script}\n"));
    }
    // Nothing hangs on where the check is when the limit passes.
    let mut line = vec!["--timeout-s", if end.contains("sleep") { "1" } else { "3600" }];
    line.extend(words);
    let (code, answer) = sandbox.run(&line);
    (sandbox, code, answer)
}

/// The ends that every kind of check can have, beside those of
/// [`each_kind_passes_on_its_own_evidence_alone`]: each program is started for
/// them, and what another kind of `cargo` makes of them is judged on the texts.
#[test]
fn each_kind_tells_every_end_apart() {
    let finished = "    Finished `dev` profile [unoptimized] target(s) in 0.1s\n";
    // As Cargo sums up what a crate's build printed.
    let summed = |more: &str| {
        format!("    Checking x v0.1.0 (/x)\n{WARNING}warning: `x` (lib) generated 1 warning{more}\n")
    };
    let fix = " (run `cargo clippy --fix --lib -p x` to apply 1 suggestion)";
    let tested = format!(
        "{}warning: `x` (lib test) generated 1 warning (1 duplicate)\n{finished}     Running unittests src/lib.rs (x)\n",
        summed("")
    );
    let warned = format!("{}{finished}", summed(""));
    let lints = format!("{}{finished}", summed(fix));
    let unstaged = format!("[WARNING] Unstaged files detected.\n{HOOKS}");
    // The words, a clean output and one with a warning, where the kind has one.
    let kinds: [(&[&str], Printed<'_>, Option<Printed<'_>>); 8] = [
        (&["cargo", "test"], (SUITE, finished), Some((SUITE, &tested))),
        (&["cargo", "clippy"], ("", finished), Some(("", &lints))),
        (&["cargo", "check"], ("", finished), Some(("", &warned))),
        (&["cargo", "build"], ("", finished), Some(("", &warned))),
        (&["cargo", "fmt", "--check"], ("", ""), None),
        (&["pre-commit", "run"], (HOOKS, ""), Some((&unstaged, ""))),
        (&["agent-lint"], ("Plugin structure OK\n", ""), None),
        (&["make", "rust-check"], (CLIPPY, finished), Some((CLIPPY, &lints))),
    ];
    // Side by side, since each waits out its time limit.
    std::thread::scope(|scope| {
        for (words, (stdout, stderr), warning) in kinds {
            if words[0] == "cargo" && words[1] != "test" {
                let clean = read(words, stdout, stderr);
                for (end, status, verdict) in [
                    (CheckEnd::TimedOut, 83, Verdict::TimedOut),
                    (CheckEnd::Signal, 82, Verdict::Signal),
                    (CheckEnd::NotStarted(String::new()), 81, Verdict::NotStarted),
                ] {
                    let (found, _, code) = judge(&end, &clean, None, None, None);
                    assert_eq!((found, code), (verdict, status), "{words:?}");
                }
                if let Some((stdout, stderr)) = warning {
                    let warned = read(words, stdout, stderr);
                    let (found, why, code) = judge(&CheckEnd::Exited(0), &warned, None, None, None);
                    let told = (found, code, warned.warnings);
                    assert_eq!(told, (Verdict::PassedWithWarnings, 0, 1), "{words:?}: {why}");
                }
                continue;
            }
            scope.spawn(move || {
                for (does, end, status, verdict) in [
                    ("exec sleep 300", CheckEnd::TimedOut, 83, Verdict::TimedOut),
                    ("kill -9 $$", CheckEnd::Signal, 82, Verdict::Signal),
                ] {
                    let (sandbox, code, answer) = run_kind(words, stdout, stderr, does);
                    assert_eq!(code, Some(status), "{words:?}: {answer}");
                    let record = sandbox.record();
                    assert_eq!((record.end, record.verdict), (end, verdict), "{words:?}");
                    let first = format!("check {}: {}: ", verdict.words(), words.join(" "));
                    assert!(answer.starts_with(&first), "{answer}");
                    if verdict == Verdict::TimedOut {
                        // The limit may pass before a busy machine starts the program,
                        // so what is kept is asked in
                        // `a_time_limit_ends_the_check_and_all_it_started_and_keeps_what_it_said`.
                        // Both logs are there all the same.
                        for name in ["stdout.log", "stderr.log"] {
                            sandbox.bytes(name);
                        }
                        continue;
                    }
                    // A `make` that ends may say so last.
                    for (name, whole) in [("stdout.log", stdout), ("stderr.log", stderr)] {
                        let kept = sandbox.bytes(name);
                        assert!(kept.starts_with(whole.as_bytes()), "{words:?} {name}");
                    }
                }
                let sandbox = Sandbox::new("");
                let mut command = sandbox.spawnable(&sandbox.command(words));
                let output = command.env("PATH", sandbox.path("bin")).output();
                let (code, answer) = told(&output.expect("larch"));
                assert_eq!(code, Some(81), "{words:?}: {answer}");
                assert_eq!(sandbox.record().verdict, Verdict::NotStarted);
                assert!(answer.contains("the check itself never ran"), "{answer}");
                if let Some((stdout, stderr)) = warning {
                    let (sandbox, code, answer) = run_kind(words, stdout, stderr, "exit 0");
                    assert_eq!(code, Some(0), "{words:?}: {answer}");
                    let record = sandbox.record();
                    let told = (record.end, record.verdict, record.warnings);
                    assert_eq!(told, (CheckEnd::Exited(0), Verdict::PassedWithWarnings, 1));
                    assert!(answer.starts_with("check passed with warnings: "), "{answer}");
                    let shown = if stderr.is_empty() { "[WARNING] Unstaged" } else { WARNING };
                    assert!(answer.contains(shown), "{answer}");
                }
            });
        }
    });
}

/// The answer without what differs from run to run: its paths and seconds.
fn settled(answer: &str, sandbox: &Sandbox) -> String {
    let text = answer.replace(&sandbox.path("").display().to_string(), "/");
    regex::Regex::new(r"; \d+ s").expect("pattern").replace_all(&text, "; - s").into_owned()
}

#[test]
fn the_answer_is_the_same_on_a_terminal() {
    let colored = format!("printf '\\033[1;31merror\\033[0m: a bad thing\\n' >&2\n{PASS}exit 4\n");
    for (script, first) in [(PASS, "check passed: "), (&colored, "check failed: "), ("echo v9", "check unverified: ")] {
        let sandbox = Sandbox::new(script);
        let words = sandbox.command(&["cargo", "test"]);
        let piped = sandbox.spawnable(&words).env("TERM", "xterm-256color").output();
        let (code, answer) = told(&piped.expect("larch"));
        assert!(answer.starts_with(first), "{answer}");

        let sandbox_on_terminal = Sandbox::new(script);
        let words = sandbox_on_terminal.command(&["cargo", "test"]);
        let terminal = nix::pty::openpty(None, None).expect("terminal");
        let side = || Stdio::from(terminal.slave.try_clone().expect("terminal"));
        let mut command = sandbox_on_terminal.spawnable(&words);
        command.env("TERM", "xterm-256color").stdin(side()).stdout(side()).stderr(side());
        let mut child = command.spawn().expect("larch");
        // Once larch has ended nothing holds this side, and the read ends.
        drop(command);
        drop(terminal.slave);
        let mut seen = Vec::new();
        // Linux ends it with an error, and what was read before is kept.
        let _ = fs::File::from(terminal.master).read_to_end(&mut seen);
        assert_eq!(child.wait().expect("end").code(), code);
        let seen = String::from_utf8(seen).expect("UTF-8").replace("\r\n", "\n");
        assert_eq!(settled(&seen, &sandbox_on_terminal), settled(&answer, &sandbox));
    }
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
        if recipe == bad {
            // The unit tests that answer for `make` end a failed check so too.
            // GNU make 4 names the place of the target, and make 3.81 doesn't.
            let log = String::from_utf8(sandbox.bytes("stderr.log")).expect("log");
            let end = log.strip_prefix("error: a lint\nRUST_CLIPPY_HOOK_RAN=false REASON=clippy-failed\n");
            let end = end.unwrap_or_else(|| panic!("{log}"));
            let place = end.strip_prefix("make: *** [").and_then(|end| end.strip_suffix("rust-check] Error 101\n"));
            let place = place.unwrap_or_else(|| panic!("{log}"));
            assert!(place.is_empty() || place.starts_with("Makefile:"), "{log}");
        }
    }
}

/// #9827: the line of `checks run` in an owner's and in a fixer's brief, run
/// as they give it, tells each end that a short answer could hide.
#[test]
fn the_line_of_each_brief_hides_no_end() {
    // The options each brief gives, and each list of them once.
    let mut given = ["owner.md", "fix.md"].map(|brief| {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../skills/implement-epic/references/v2")
            .join(brief);
        let text = fs::read_to_string(path).expect(brief);
        let (_, line) = text.split_once("/scripts/larch.sh\" checks run ").expect("the line");
        let (line, _) = line.split_once(" -- <the check's words>`").expect("its end");
        let line = line.replace("<name>", "a-check");
        let words: Vec<String> = line.split(' ').map(str::to_owned).collect();
        let given = words.iter().position(|word| *word == "--launch").expect("--launch");
        // The rest names the checkout and the step directory, as `run` does.
        assert_eq!((&*words[0], words.len() - given), ("--repo-root", 4), "{line}");
        words[given..].to_vec()
    })
    .to_vec();
    given.dedup();
    for options in &given {
        let options: Vec<&str> = options.iter().map(String::as_str).collect();
        let run = |script: &str| {
            let sandbox = Sandbox::new(script);
            let (code, answer) = sandbox.run(&[&options[..], &["--", "cargo", "test"]].concat());
            (sandbox, code, answer)
        };

        let none = PASS.replace("running 1 test\\ntest a ... ok", "running 0 tests");
        let none = none.replace("1 passed; 0 failed", "0 passed; 0 failed");
        let (_, _, answer) = run(&none.replace("0 filtered out", "5 filtered out"));
        assert!(!answer.starts_with("check passed: cargo test; 1"), "{answer}");
        assert!(answer.contains("0 passed"), "{answer}");

        let warned = format!(
            "cat >&2 <<'END'\n    Checking x v0.1.0 (/x)\n{WARNING}warning: `x` (lib) generated 1 warning\nEND\n{PASS}"
        );
        let (_, code, answer) = run(&warned);
        assert_eq!(code, Some(0), "{answer}");
        assert!(answer.starts_with("check passed with warnings: "), "{answer}");
        assert!(answer.contains("unused variable: `a`"), "{answer}");

        let (_, code, answer) = run("echo 'error: no such thing' >&2\nexit 101\n");
        assert_eq!(code, Some(101), "{answer}");
        assert!(answer.starts_with("check failed: "), "{answer}");
        assert!(answer.contains("error: no such thing"), "{answer}");

        let (_, code, answer) = run(&format!("{PASS}kill -9 $$\n"));
        assert_eq!(code, Some(82), "{answer}");
        assert!(!answer.contains("check passed"), "{answer}");

        let noise = "noise ".repeat(30);
        let (sandbox, code, answer) = run(&format!(
            "yes '{noise}' | head -c 60000 >&2\necho 'error: last' >&2\nexit 9\n"
        ));
        assert_eq!(code, Some(9), "{answer}");
        assert!(answer.contains("error: last") && answer.len() <= 8_000, "{answer}");
        assert!(answer.contains("not shown"), "{answer}");
        assert_eq!(sandbox.bytes("stderr.log").len(), 60_000 + "error: last\n".len());
    }
}

/// A check that passed on a tree isn't run again there, by whoever asks.
#[test]
fn a_check_runs_once_on_a_tree() {
    let sandbox = Sandbox::committed(PASS);
    let once = |words: &[&str]| {
        let (code, answer) = sandbox.run(&[&["--once"], words].concat());
        assert_eq!(code, Some(0), "{answer}");
        assert!(answer.starts_with("check passed: "), "{answer}");
        (answer.contains("not run again"), sandbox.ran())
    };
    let (a, b) = (["cargo", "test", "a"], ["cargo", "test", "b"]);
    assert_eq!(once(&a), (false, 1));
    assert_eq!(once(&a), (true, 1));
    // A successor's launch of its own finds a record of its own.
    let (_, answer) = sandbox.run(&["--once", "--launch", "next", "cargo", "test", "a"]);
    assert!(answer.contains("passed on this tree (") && answer.contains("checks/1)"), "{answer}");
    let (code, found) = sandbox.other("find", &["--launch", "next", "cargo", "test", "a"]);
    assert_eq!(code, Some(0), "{found}");
    assert_eq!(sandbox.ran(), 1);
    // Another set of tests, another tree, and a tool that changed.
    assert_eq!(once(&b), (false, 2));
    sandbox.commit("a.rs", "two");
    assert_eq!(once(&a), (false, 3));
    assert_eq!(once(&a), (true, 3));
    sandbox.program("rustc", "exit 0");
    assert_eq!(once(&a), (false, 4));
    // Back at the first tree with the first tools.
    for file in ["bin/rustc", "bin/rustc.text"] {
        fs::remove_file(sandbox.path(file)).expect(file);
    }
    sandbox.commit("a.rs", "one");
    assert_eq!(once(&a), (true, 4));
    // A change that no commit holds, and a file that Git doesn't know.
    fs::write(sandbox.path("repo/a.rs"), "three").expect("change");
    assert_eq!(once(&a), (false, 5));
    assert_eq!(once(&a), (false, 6));
    fs::write(sandbox.path("repo/a.rs"), "one").expect("change");
    fs::write(sandbox.path("repo/new.rs"), "").expect("new");
    assert_eq!(once(&a), (false, 7));
    fs::remove_file(sandbox.path("repo/new.rs")).expect("new");
    // Without the flag a check always runs, as an owner of protocol 2 expects.
    let (_, answer) = sandbox.run(&a);
    assert!(!answer.contains("not run again"), "{answer}");
    assert_eq!(sandbox.ran(), 8);
}

#[test]
fn no_run_without_a_proven_pass_counts_for_a_later_one() {
    for script in [
        "exit 1",
        "echo v9",
        &no_test(),
        "kill -9 $$",
    ] {
        let sandbox = Sandbox::committed(script);
        for ran in 1..=2 {
            let (_, answer) = sandbox.run(&["--once", "cargo", "test"]);
            assert!(!answer.contains("not run again"), "{answer}");
            assert_eq!(sandbox.ran(), ran, "{script}");
        }
    }
    // An unfinished run: larch itself is gone, and nothing says how it ended.
    let sandbox = Sandbox::committed(PASS);
    sandbox.run(&["cargo", "test"]);
    fs::remove_file(sandbox.path("step/checks/1/result.json")).expect("result");
    let (_, answer) = sandbox.run(&["--once", "cargo", "test"]);
    assert!(!answer.contains("not run again"), "{answer}");
    assert_eq!(sandbox.ran(), 2);
}

#[test]
fn what_the_repository_demands_is_passed_or_missing_on_the_tree() {
    let test: &[&str] = &["cargo", "test"];
    let sandbox = Sandbox::committed(PASS);
    let (code, answer) = sandbox.owed(&[]);
    assert_eq!(code, Some(0), "{answer}");
    let (code, answer) = sandbox.owed(&[test]);
    assert_eq!(code, Some(8), "{answer}");
    assert!(answer.contains("missing cargo test: no run of it"), "{answer}");
    sandbox.run(test);
    let (code, answer) = sandbox.owed(&[test]);
    assert_eq!(code, Some(0), "{answer}");
    assert!(answer.contains("passed cargo test [AGENTS.md:1]"), "{answer}");
    assert_eq!(sandbox.ran(), 1, "owed runs nothing");
    sandbox.commit("a.rs", "two");
    assert_eq!(sandbox.owed(&[test]).0, Some(8), "another tree");
    for (script, why) in [
        (no_test().as_str(), "ran no test"),
        ("kill -9 $$", "ended by a signal"),
    ] {
        let sandbox = Sandbox::committed(script);
        sandbox.run(test);
        let (code, answer) = sandbox.owed(&[test]);
        assert_eq!(code, Some(8), "{answer}");
        assert!(answer.contains(why), "{answer}");
    }
}

/// The owner's word stands for an output that larch doesn't know, and for a
/// program that it doesn't run. It is told apart from a pass.
#[test]
fn the_owner_vouches_for_what_larch_cannot_read_and_for_nothing_else() {
    let sandbox = Sandbox::committed("exit 1");
    sandbox.program("make", "echo all fine");
    let lint: &[&str] = &["make", "lint"];
    let vouch = |check: &str| {
        let larch = sandbox.command(&[])[0].clone();
        let check = sandbox.path("step/checks").join(check).display().to_string();
        let words = [&larch, "checks", "vouch", "--check", &check, "--text", "it says all fine"].map(str::to_owned);
        told(&sandbox.spawnable(&words).output().expect("vouch"))
    };
    assert_eq!(sandbox.run(lint).0, Some(80));
    let (code, answer) = sandbox.owed(&[lint]);
    assert_eq!(code, Some(8), "{answer}");
    let (code, answer) = vouch("1");
    assert_eq!(code, Some(0), "{answer}");
    let (code, answer) = sandbox.owed(&[lint]);
    assert_eq!(code, Some(7), "{answer}");
    assert!(answer.contains("vouched make lint: it says all fine"), "{answer}");
    assert_eq!(vouch("1").0, Some(1), "one word for one run");
    sandbox.run(&["cargo", "test"]);
    let (code, answer) = vouch("2");
    assert_eq!(code, Some(1), "{answer}");
    assert!(answer.contains("this one is failed"), "{answer}");

    let npm: &[&str] = &["npm", "test"];
    assert_eq!(sandbox.owed(&[npm]).0, Some(8));
    let hand = ["--text", "12 tests passed", "--", "npm", "test"];
    fs::write(sandbox.path("repo/new.rs"), "").expect("new");
    assert_eq!(sandbox.other("vouch", &hand).0, Some(1), "no tree");
    fs::remove_file(sandbox.path("repo/new.rs")).expect("new");
    let (code, answer) = sandbox.other("vouch", &hand);
    assert_eq!(code, Some(0), "{answer}");
    let (code, answer) = sandbox.owed(&[npm]);
    assert_eq!(code, Some(7), "{answer}");
    let (code, answer) = sandbox.other("vouch", &["--text", "fine", "--", "cargo", "test"]);
    assert_eq!(code, Some(1), "{answer}");
    assert!(answer.contains("run it there"), "{answer}");
}

/// What a check does to its checkout ends its worth for the tree, also once the
/// checkout is clean again. A failure still ends an earlier pass.
#[test]
fn a_run_that_changed_its_checkout_counts_only_against_the_tree() {
    let test: &[&str] = &["cargo", "test"];
    let sandbox = Sandbox::committed(&format!("[ -e ../quiet ] || date >> made.rs\n[ ! -e ../bad ] || exit 1\n{PASS}"));
    let clean = || fs::remove_file(sandbox.path("repo/made.rs")).expect("made.rs");
    assert_eq!(sandbox.run(test).0, Some(0));
    assert!(!sandbox.record().held);
    clean();
    let (code, answer) = sandbox.owed(&[test]);
    assert_eq!(code, Some(8), "{answer}");
    assert!(answer.contains("no run of it on this tree"), "{answer}");
    fs::write(sandbox.path("quiet"), "").expect("quiet");
    assert_eq!(sandbox.run(test).0, Some(0));
    assert_eq!(sandbox.owed(&[test]).0, Some(0));
    fs::remove_file(sandbox.path("quiet")).expect("quiet");
    fs::write(sandbox.path("bad"), "").expect("bad");
    assert_eq!(sandbox.run(test).0, Some(1));
    clean();
    let (code, answer) = sandbox.owed(&[test]);
    assert_eq!(code, Some(8), "{answer}");
    assert!(answer.contains("its last run failed"), "{answer}");
    let (_, answer) = sandbox.run(&["--once", "cargo", "test"]);
    assert!(!answer.contains("not run again"), "{answer}");
}

/// The tools and settings a check runs with, each changed under an earlier pass.
#[test]
fn a_changed_tool_or_setting_ends_a_pass() {
    let sandbox = Sandbox::committed(PASS);
    let home = sandbox.path("home");
    let toolchain = home.join(".rustup/toolchains/own/bin");
    let (library, own) = (sandbox.path("shared/target/lib/libstd.rlib"), home.join(".rustup/toolchains/own"));
    for directory in [&toolchain, &own.join("lib"), library.parent().expect("lib")] {
        fs::create_dir_all(directory).expect("toolchain");
    }
    symlink(sandbox.path("shared"), own.join("lib/rustlib")).expect("a shared library");
    symlink(&own, sandbox.path("shared/loop")).expect("a loop");
    fs::write(&library, "std").expect("library");
    write_program(&toolchain.join("rustc"), "#!/bin/sh\nexit 0\n");
    let run = |more: &[(&str, &str)]| {
        let words = sandbox.command(&["--once", "cargo", "test"]);
        let mut command = sandbox.spawnable(&words);
        command.env("HOME", &home);
        for key in ["RUSTUP_HOME", "CARGO_HOME", "XDG_CONFIG_HOME", "DISPLAY", "SSH_AUTH_SOCK"] {
            command.env_remove(key);
        }
        command.envs(more.iter().copied());
        let (code, answer) = told(&command.output().expect("larch"));
        assert_eq!(code, Some(0), "{answer}");
        answer.contains("not run again")
    };
    assert!(!run(&[]));
    assert!(run(&[]));
    assert!(!run(&[("SSH_AUTH_SOCK", "/one/session")]), "a check may need an agent");
    assert!(run(&[("SSH_AUTH_SOCK", "/another/session")]));
    assert!(!run(&[("DISPLAY", "")]), "set to nothing isn't absent");
    assert!(run(&[]));
    let rustc = toolchain.join("rustc");
    fs::remove_file(&rustc).expect("rustc");
    fs::write(&rustc, "another").expect("rustc");
    assert!(!run(&[]), "a toolchain rebuilt in its place");
    fs::write(&library, "another").expect("library");
    assert!(!run(&[]), "a library deep in it");
    fs::create_dir_all(sandbox.path(".cargo")).expect("above");
    fs::write(sandbox.path(".cargo/config.toml"), "[build]\n").expect("config");
    assert!(!run(&[]), "Cargo's settings above the checkout");
    assert!(run(&[]));
    // Settings that can't be read are no settings that are known.
    fs::create_dir(sandbox.path("rust-toolchain")).expect("no file");
    assert!(!run(&[]));
    assert!(!run(&[]));
    fs::remove_dir(sandbox.path("rust-toolchain")).expect("no file");
    // So do settings in the checkout that Git ignores.
    fs::write(sandbox.path("repo/.git/info/exclude"), ".cargo\n").expect("exclude");
    fs::create_dir(sandbox.path("repo/.cargo")).expect("ignored");
    fs::write(sandbox.path("repo/.cargo/config.toml"), "[net]\n").expect("config");
    assert!(!run(&[]), "ignored settings");
    assert!(run(&[]));
    // The same text at another place may name another program.
    fs::rename(sandbox.path(".cargo/config.toml"), sandbox.path(".cargo/config")).expect("config");
    assert!(!run(&[]));
}

/// The same words choose other files once the commits they name are others.
#[test]
fn a_check_of_chosen_files_counts_for_these_files_alone() {
    let sandbox = Sandbox::committed("exit 1");
    sandbox.program("pre-commit", "echo x >> ../hooks\nprintf 'lint.....Passed\\n'\n");
    let hooks = || fs::read_to_string(sandbox.path("hooks")).expect("hooks").lines().count();
    let check: &[&str] = &["pre-commit", "run", "--from-ref", "HEAD~1", "--to-ref", "HEAD"];
    let once = [&["--once"], check].concat();
    let repo = sandbox.path("repo");
    git(&repo, &["checkout", "-q", "-b", "one"]);
    sandbox.commit("x.py", "x");
    sandbox.commit("y.py", "y");
    // The same behind another program, which the owner runs by hand. The branch's
    // name only begins like `HEAD`, and `--to-ref` may be no option at all.
    git(&repo, &["branch", "HEAD-base", "HEAD~1"]);
    let by_hand = [
        [&["env", "SKIP=slow"], check].concat(),
        [&["cargo", "xtask"], check].concat(),
        vec!["env", "A=1", "pre-commit", "run", "--from-ref", "HEAD-base", "--to-ref", "HEAD"],
        vec!["rg", "-q", "--", "--to-ref", "a.rs"],
    ];
    for words in &by_hand {
        let word = [&["--text", "all passed", "--"], &words[..]].concat();
        let (code, answer) = sandbox.other("vouch", &word);
        assert_eq!(code, Some(0), "{answer}");
        assert_eq!(sandbox.owed(&[words]).0, Some(7), "{words:?}");
    }
    let (code, answer) = sandbox.run(&once);
    assert_eq!(code, Some(0), "{answer}");
    sandbox.run(&once);
    assert_eq!(hooks(), 1);
    assert_eq!(sandbox.owed(&[check]).0, Some(0));
    // The same tree in one commit, whose parent is another. `main` stays, and so
    // does what the branch has in common with it.
    git(&repo, &["checkout", "-q", "-b", "two", "main"]);
    fs::write(repo.join("x.py"), "x").expect("x");
    git(&repo, &["add", "x.py"]);
    sandbox.commit("y.py", "y");
    let (code, answer) = sandbox.owed(&[check]);
    assert_eq!(code, Some(8), "{answer}");
    assert!(answer.contains("another base"), "{answer}");
    git(&repo, &["branch", "-f", "HEAD-base", "HEAD~1"]);
    for (words, owed) in by_hand.iter().zip([8, 8, 8, 7]) {
        let (code, answer) = sandbox.owed(&[words]);
        assert_eq!(code, Some(owed), "{words:?}: {answer}");
    }
    sandbox.run(&once);
    assert_eq!(hooks(), 2);
}

/// A record that can't be read makes the check run again, under the launch's own
/// name. It brings no older pass back.
#[test]
fn a_damaged_record_brings_no_pass_back() {
    for name in ["result.json", "vouched.json"] {
        let sandbox = Sandbox::committed(PASS);
        sandbox.run(&["cargo", "test"]);
        sandbox.program("cargo", "exit 1");
        sandbox.run(&["cargo", "test"]);
        sandbox.program("cargo", PASS);
        fs::write(sandbox.path("step/checks/2").join(name), "{").expect(name);
        let (code, answer) = sandbox.run(&["--once", "--launch", "next", "cargo", "test"]);
        assert_eq!(code, Some(0), "{name}: {answer}");
        assert!(!answer.contains("not run again"), "{name}: {answer}");
        assert_eq!(sandbox.owed(&[&["cargo", "test"]]).0, Some(1), "{name}: nothing can be told");
    }
}

/// An empty run stays one, whatever else its output holds, and so does one whose
/// test failed before the output broke off.
#[test]
fn no_word_makes_an_empty_or_failed_run_good() {
    no_word_for(&format!("{}echo 'odd line'\n", no_test()));
    no_word_for("printf '\\nrunning 1 test\\ntest a ... FAILED\\nodd line\\n'\n");
}

fn no_word_for(script: &str) {
    let sandbox = Sandbox::committed(script);
    let (code, answer) = sandbox.run(&["cargo", "test"]);
    assert_eq!(code, Some(80), "{answer}");
    let larch = sandbox.command(&[])[0].clone();
    let check = sandbox.path("step/checks/1").display().to_string();
    let words = [&larch, "checks", "vouch", "--check", &check, "--text", "fine"].map(str::to_owned);
    let (code, answer) = told(&sandbox.spawnable(&words).output().expect("vouch"));
    assert_eq!(code, Some(1), "{answer}");
    assert!(answer.contains("that nothing ran"), "{answer}");
    assert!(!sandbox.path("step/checks/1/vouched.json").exists());
}

#[test]
fn a_make_target_below_the_top_is_vouched_for_by_hand() {
    let sandbox = Sandbox::committed("exit 1");
    fs::create_dir(sandbox.path("repo/sub")).expect("sub");
    sandbox.commit("sub/Makefile", "test:");
    let hand = ["--directory", "sub", "--text", "3 passed", "--", "make", "test"];
    let (code, answer) = sandbox.other("vouch", &hand);
    assert_eq!(code, Some(0), "{answer}");
    let list = serde_json::json!({"read": ["a"], "checks": [{"rule": "a:1", "words": ["make", "test"], "directory": "sub"}]});
    let file = sandbox.path("demanded.json");
    fs::write(&file, list.to_string()).expect("list");
    let (code, answer) = sandbox.other("owed", &["--demanded", &file.display().to_string()]);
    assert_eq!(code, Some(7), "{answer}");
    assert!(answer.contains("vouched make test: 3 passed"), "{answer}");
}

/// What the owner writes reaches other agents.
#[test]
fn no_secret_of_the_owner_is_kept_or_shown() {
    for secret in [["ghp_", &"a1B2".repeat(9)].concat(), ["glpat-", &"a1B2".repeat(5)].concat()] {
        let sandbox = Sandbox::committed(PASS);
        let word = format!("TOKEN={secret}");
        let (code, answer) = sandbox.other("vouch", &["--text", "fine", "--", "env", &word, "./test.sh"]);
        assert_eq!(code, Some(1), "{answer}");
        assert!(!answer.contains(&secret), "{answer}");
        assert!(!sandbox.path("step/checks/1").exists(), "nothing is recorded");
        let (code, answer) = sandbox.owed(&[&["env", &word, "./test.sh"]]);
        assert_eq!(code, Some(8), "{answer}");
        assert!(!answer.contains(&secret), "{answer}");
        let (code, answer) = sandbox.other("vouch", &["--text", &word, "--", "./test.sh"]);
        assert_eq!(code, Some(0), "{answer}");
        let kept = fs::read_to_string(sandbox.path("step/checks/1/vouched.json")).expect("word");
        assert!(!kept.contains(&secret), "{kept}");
        let list = serde_json::json!({"read": ["AGENTS.md"], "checks": [{"rule": word, "words": []}]});
        fs::write(sandbox.path("bad.json"), list.to_string()).expect("list");
        let (code, answer) = sandbox.other("owed", &["--demanded", &sandbox.path("bad.json").display().to_string()]);
        assert_eq!(code, Some(1), "{answer}");
        assert!(!answer.contains(&secret), "{answer}");
    }
}

/// A repository whose accepted instructions demand checks of other programs, all
/// played by `script`, and the list that its owner read out of them.
struct Demanding(Sandbox);

impl Demanding {
    const RULES: &'static str = "# Checks\nBefore each push run `pytest`, then `npm test`.\n\n    go test ./...\n\nUse `bash test.sh` on Linux, or `CI=1 npm test`, and `cd api && pytest -x`.\n`./check.sh -q` looks at the rest.\n";

    fn new(script: &str) -> Self {
        let sandbox = Sandbox::committed("");
        let script = format!("echo \"$0 $*\" >> {}\n{script}", sandbox.path("ran").display());
        for name in ["pytest", "npm", "go"] {
            sandbox.program(name, &script);
        }
        sandbox.commit("AGENTS.md", Self::RULES);
        git(&sandbox.path("repo"), &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        let demanding = Self(sandbox);
        demanding.list(&[("AGENTS.md:2", "pytest"), ("AGENTS.md:2", "npm test"), ("AGENTS.md:4", "go test ./...")]);
        demanding
    }

    fn list(&self, checks: &[(&str, &str)]) {
        let checks: Vec<_> = checks
            .iter()
            .map(|(rule, words)| serde_json::json!({"rule": rule, "words": words.split(' ').collect::<Vec<_>>()}))
            .collect();
        let list = serde_json::json!({"read": ["AGENTS.md"], "checks": checks});
        fs::write(self.0.path("step/demanded.json"), list.to_string()).expect("list");
    }

    fn words(&self, options: &[&str], check: &str) -> Vec<String> {
        let list = self.0.path("step/demanded.json").display().to_string();
        let mut words = self.0.command(&["--demanded", &list]);
        words.extend(options.iter().chain(&["--"]).map(|word| (*word).to_owned()));
        words.extend(check.split(' ').map(str::to_owned));
        words
    }

    fn run(&self, options: &[&str], check: &str) -> (Option<i32>, String) {
        told(&self.0.spawnable(&self.words(options, check)).output().expect("larch"))
    }

    fn owed(&self) -> (Option<i32>, String) {
        let list = self.0.path("step/demanded.json").display().to_string();
        self.0.other("owed", &["--demanded", &list])
    }
}

/// #10535: the checks of Python, Node and Go repositories run once for a tree,
/// and what larch didn't read is never told as a pass.
#[test]
fn a_demanded_check_of_any_program_runs_once_and_is_told_as_unread() {
    let demanding = Demanding::new("echo '3 failed, but who knows'");
    let sandbox = &demanding.0;
    for (at, check) in ["pytest", "npm test", "go test ./..."].into_iter().enumerate() {
        let (code, answer) = demanding.run(&["--once"], check);
        assert_eq!(code, Some(80), "{answer}");
        let first = answer.lines().next().expect("a line");
        assert!(first.starts_with(&format!("check ended with 0, unread: {check}: ")), "{answer}");
        assert!(first.contains("larch didn't read its output"), "{answer}");
        assert!(answer.contains("3 failed, but who knows"), "{answer}");
        let (code, answer) = demanding.run(&["--once"], check);
        assert_eq!(code, Some(80), "{answer}");
        assert!(answer.contains("not run again, the same check ended with 0 on this tree, and larch didn't read"), "{answer}");
        assert!(!answer.contains("passed"), "{answer}");
        assert_eq!(sandbox.ran(), at + 1, "{check}");
    }
    let record = sandbox.record();
    assert_eq!((record.end, record.verdict), (CheckEnd::Exited(0), Verdict::Unread));
    assert_eq!(record.start.head, git(&sandbox.path("repo"), &["rev-parse", "HEAD"]));

    let (code, answer) = demanding.owed();
    assert_eq!(code, Some(8), "{answer}");
    let unread = "missing pytest: its last run ended with 0, larch didn't read its output, and nobody vouched for it";
    assert!(answer.contains(unread), "{answer}");
    // The word given to a launch that ran nothing is one for the run behind it.
    let larch = sandbox.command(&[])[0].clone();
    for check in ["1", "4", "5"] {
        let check = sandbox.path("step/checks").join(check).display().to_string();
        let words = [&larch, "checks", "vouch", "--check", &check, "--text", "3 passed"].map(str::to_owned);
        assert_eq!(sandbox.spawnable(&words).output().expect("vouch").status.code(), Some(0));
    }
    demanding.run(&["--once"], "npm test");
    let (code, answer) = demanding.owed();
    assert_eq!(code, Some(7), "{answer}");
    for check in ["pytest", "npm test", "go test ./..."] {
        let vouched = format!("vouched {check}: it ended with 0, larch didn't read its output, and its owner says: 3 passed");
        assert!(answer.contains(&vouched), "{answer}");
    }
    assert_eq!(sandbox.ran(), 3);
    sandbox.commit("a.rs", "two");
    assert_eq!(demanding.owed().0, Some(8), "another tree");
    demanding.run(&["--once"], "pytest");
    assert_eq!(sandbox.ran(), 4);
}

/// #10537: a failure that a variable of the caller would explain says so.
#[test]
fn a_failed_demanded_check_names_the_variables_that_it_ran_without() {
    let demanding = Demanding::new("exit 1");
    let run = demanding
        .0
        .spawnable(&demanding.words(&[], "pytest"))
        .env("JAVA_HOME", "/kept/java")
        .env("SPARK_HOME", "/dropped/spark")
        .env("NOBODYS_TOKEN_PATH_TOKEN", "x")
        .output();
    let (code, answer) = told(&run.expect("larch"));
    assert_eq!(code, Some(1), "{answer}");
    assert!(answer.contains("it ran without these variables that are set outside: "), "{answer}");
    assert!(!answer.contains("/dropped/spark") && !answer.contains("TOKEN"), "{answer}");
    assert!(!answer.contains("JAVA_HOME"), "{answer}");
}

/// #10535: permission to call `checks run` is none to start something else.
#[test]
fn only_what_the_accepted_instructions_spell_out_is_started() {
    let demanding = Demanding::new("");
    let sandbox = &demanding.0;
    // The change's own rules, committed and not yet accepted.
    let own = format!("{}`npm run evil`\n", Demanding::RULES);
    sandbox.commit("AGENTS.md", &own);
    sandbox.commit("own.md", "`npm run evil`");
    fs::create_dir(sandbox.path("repo/api")).expect("api");
    let refused = |options: &[&str], check: &str, why: &str| {
        let (code, answer) = demanding.run(options, check);
        assert_eq!(code, Some(EXIT_UNSUPPORTED.into()), "{check}: {answer}");
        assert!(answer.contains("unsupported, nothing was started") && answer.contains(why), "{check}: {answer}");
    };
    for (rule, check, why) in [
        ("AGENTS.md:8", "npm run evil", "no such line"),
        ("own.md:1", "npm run evil", "no such file"),
        ("AGENTS.md:4", "pytest", "don't stand there"),
        ("AGENTS.md:2", "pytest -p evil", "don't stand there"),
        ("AGENTS.md:2", "npm", "don't stand there"),
        ("AGENTS.md:2", "push run", "don't stand there"),
        ("AGENTS.md", "pytest", "is no place"),
        ("AGENTS.md:6", "bash test.sh", "is a shell"),
        ("AGENTS.md:6", "env CI=1 npm test -- -x", "don't stand there"),
        ("AGENTS.md:6", "env CI=1 bash test.sh", "is a shell"),
        ("AGENTS.md:6", "pytest -x", "`\"directory\": \"api\"`"),
        ("AGENTS.md:6", "cd api && pytest -x", "`directory`"),
        ("AGENTS.md:2", "/bin/sh -c pytest", "inside the checkout"),
        ("AGENTS.md:2", "make -C /x", "exactly one plain target"),
        ("AGENTS.md:2", "Make test", "no supported check"),
    ] {
        demanding.list(&[(rule, check)]);
        refused(&[], check, why);
    }
    demanding.list(&[("AGENTS.md:2", "pytest")]);
    refused(&[], "npm test", "names no such check");
    refused(&["--directory", "api"], "pytest", "names no such check");
    let (code, answer) = sandbox.run(&["pytest"]);
    assert_eq!(code, Some(2), "{answer}");
    assert!(answer.contains("needs --demanded"), "{answer}");
    // A local branch is no one's word but the change's own.
    git(&sandbox.path("repo"), &["update-ref", "-d", "refs/remotes/origin/main"]);
    refused(&[], "pytest", "no branch of origin");
    assert_eq!(sandbox.ran(), 0);
    assert!(!sandbox.path("step/checks").exists());
}

/// Its failure, its time limit, a script of the checkout and a job.
#[test]
fn a_demanded_check_ends_like_a_known_one() {
    let demanding = Demanding::new("exit 1");
    // A run by hand stands for nothing that larch can run itself.
    let hand = ["--text", "all passed", "--", "pytest"];
    assert_eq!(demanding.0.other("vouch", &hand).0, Some(0));
    let (_, answer) = demanding.owed();
    assert!(answer.contains("missing pytest: no run of it"), "{answer}");
    // And where the rule can't be read, nobody can tell.
    let repo = demanding.0.path("repo");
    let rules = git(&repo, &["rev-parse", "HEAD:AGENTS.md"]);
    let object = repo.join(".git/objects").join(&rules[..2]).join(&rules[2..]);
    fs::rename(&object, demanding.0.path("rules")).expect("a loose object");
    let (code, answer) = demanding.owed();
    fs::rename(demanding.0.path("rules"), &object).expect("the object again");
    assert_eq!(code, Some(1), "{answer}");
    assert!(answer.contains("can't be read"), "{answer}");
    let (code, answer) = demanding.run(&[], "pytest");
    assert_eq!(code, Some(1), "{answer}");
    assert!(answer.starts_with("check failed: pytest: "), "{answer}");
    assert!(demanding.owed().1.contains("missing pytest: its last run failed"));
    // Nor does it bury what larch saw.
    let (code, answer) = demanding.0.other("vouch", &hand);
    assert_eq!(code, Some(1), "{answer}");
    assert!(answer.contains("larch ran this check on this tree"), "{answer}");
    assert!(demanding.owed().1.contains("missing pytest: its last run failed"));
    // A script of the checkout, found from there.
    write_program(&demanding.0.path("repo/check.sh"), "#!/bin/sh\nexit 1");
    demanding.list(&[("AGENTS.md:7", "./check.sh -q")]);
    let (code, answer) = demanding.run(&[], "./check.sh -q");
    assert_eq!(code, Some(1), "{answer}");
    // With its variable and in its directory, as the rule has them.
    demanding.0.program("npm", "exit $CI");
    demanding.list(&[("AGENTS.md:6", "env CI=3 npm test"), ("AGENTS.md:6", "env CI=1 npm test")]);
    assert_eq!(demanding.run(&[], "env CI=3 npm test").0, Some(2));
    assert_eq!(demanding.run(&[], "env CI=1 npm test").0, Some(1));
    let entry = serde_json::json!({"rule": "AGENTS.md:6", "directory": "api", "words": ["pytest", "-x"]});
    let list = serde_json::json!({"read": ["AGENTS.md"], "checks": [entry]});
    fs::write(demanding.0.path("step/demanded.json"), list.to_string()).expect("list");
    fs::create_dir(demanding.0.path("repo/api")).expect("api");
    demanding.0.program("pytest", "pwd; exit 4");
    let (code, answer) = demanding.run(&["--directory", "api"], "pytest -x");
    assert_eq!(code, Some(4), "{answer}");
    assert!(answer.contains(&demanding.0.path("repo/api").display().to_string()), "{answer}");

    let demanding = Demanding::new("sleep 300");
    let (code, answer) = demanding.run(&["--timeout-s", "1"], "pytest");
    assert_eq!(code, Some(83), "{answer}");
    let (code, answer) = demanding.owed();
    assert_eq!(code, Some(8), "{answer}");
    assert!(answer.contains("missing pytest: its last run timed out"), "{answer}");
    assert_eq!(demanding.run(&["--once", "--timeout-s", "1"], "pytest").0, Some(83), "it counts for nothing");

    // A slow one is a job of the same command.
    let demanding = Demanding::new("echo fine");
    let sandbox = &demanding.0;
    let list = sandbox.path("step/demanded.json").display().to_string();
    sandbox.start_job(&["--once", "--demanded", &list, "--timeout-s", "7200", "--", "pytest"]);
    let ended = sandbox.bgjob("wait", &["--max-wait-s", "20", "--poll-interval-s", "0.1"].map(str::to_owned));
    assert!(ended.contains("BGJOB_RC=80\n"), "{ended}");
    assert_eq!(sandbox.record().verdict, Verdict::Unread);
    assert!(sandbox.record().held, "it counts for the tree");
}

/// #10535: "there is nothing to read" holds only where that is so.
#[test]
fn a_repository_without_instructions_may_say_so() {
    let sandbox = Sandbox::committed("");
    let repo = sandbox.path("repo");
    let list = sandbox.path("step/demanded.json").display().to_string();
    fs::write(&list, r#"{"read": [], "checks": []}"#).expect("list");
    let owed = || sandbox.other("owed", &["--demanded", &list]);
    let (code, answer) = owed();
    assert_eq!(code, Some(0), "{answer}");
    assert!(answer.contains("by no instructions, since it has none: no local check"), "{answer}");
    for name in ["AGENTS.md", "CLAUDE.md", "CONTRIBUTING.md"] {
        sandbox.commit(name, "Run `pytest`.");
        let (code, answer) = owed();
        assert_eq!(code, Some(1), "{answer}");
        assert!(answer.contains(&format!("{name} is at the top")), "{answer}");
        // The change can't take them away for itself.
        git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        fs::remove_file(repo.join(name)).expect(name);
        git(&repo, &["commit", "-qam", "none"]);
        assert_eq!(owed().0, Some(1), "{name}");
        git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        assert_eq!(owed().0, Some(0), "{name}");
    }
    // Where the accepted base can't be told, neither can "none": without common
    // history, and with a default branch that isn't there.
    git(&repo, &["checkout", "-q", "--orphan", "alone"]);
    sandbox.commit("a.rs", "alone");
    assert_eq!(owed().0, Some(1), "no common history");
    sandbox.commit("AGENTS.md", "Run `pytest`.");
    assert!(owed().1.contains("AGENTS.md is at the top"), "the commit's own file is named");
    fs::remove_file(repo.join("AGENTS.md")).expect("AGENTS.md");
    git(&repo, &["commit", "-qam", "none"]);
    git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    assert_eq!(owed().0, Some(0));
    git(&repo, &["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/gone"]);
    assert_eq!(owed().0, Some(1), "no such branch");
}

/// The calls of `## Checks` in the brief of protocol 3's owner, filled in.
struct Brief {
    calls: Vec<Vec<String>>,
    /// Its example of a list of demanded checks.
    list: String,
}

impl Brief {
    fn read() -> Self {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../skills/implement-epic/references/v3/owner.md");
        let text = fs::read_to_string(path).expect("owner.md");
        let (_, checks) = text.split_once("\n## Checks\n").expect("its part on checks");
        let (_, fence) = checks.split_once("```text\n").expect("its calls");
        let (fence, _) = fence.split_once("```").expect("their end");
        let calls = fence.lines().map(|line| {
            let words = line.strip_prefix("\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" ").expect("larch.sh");
            words.split(' ').map(str::to_owned).collect()
        });
        let (_, list) = checks.split_once("```json\n").expect("its list");
        let (list, _) = list.split_once("```").expect("the list's end");
        Self { calls: calls.collect(), list: list.to_owned() }
    }

    /// The call that starts as `start`, over the sandbox's clone and step.
    fn call(&self, sandbox: &Sandbox, start: &str, given: &[(&str, &str)], check: &[&str]) -> (Option<i32>, String) {
        let call = self.calls.iter().find(|call| call.join(" ").starts_with(start)).expect(start);
        let mut words = vec![sandbox.command(&[])[0].clone()];
        for word in call {
            if word == "<words>" {
                words.extend(check.iter().map(|word| (*word).to_owned()));
                continue;
            }
            let mut word = word.clone();
            for (name, value) in given {
                word = word.replace(name, value);
            }
            let word = word
                .replace("<list>", "{{step_dir}}/demanded.json")
                .replace("<clone>", &sandbox.path("repo").display().to_string())
                .replace("{{step_dir}}", &sandbox.path("step").display().to_string());
            assert!(!word.contains(['<', '{']), "{word}: nothing fills it");
            words.push(word);
        }
        told(&sandbox.spawnable(&words).output().expect("larch"))
    }
}

/// The owner of protocol 3 as its brief has it check a step. The test plays its
/// judgment: which package a change affects, and what the instructions demand.
struct ScriptedOwner {
    sandbox: Sandbox,
    brief: Brief,
    launches: u32,
}

impl ScriptedOwner {
    const WHOLE: [&'static str; 3] = ["cargo", "test", "--workspace"];

    /// Two packages, whose test `one` or `two` fails until it is repaired.
    fn new(instructions: &str) -> Self {
        let sandbox = Sandbox::committed(&format!(
            "case \"$*\" in *' one') grep -q repaired a/lib.rs;; *' two') grep -q repaired b/lib.rs;; esac || exit 101\n{PASS}"
        ));
        for package in ["a", "b"] {
            fs::create_dir(sandbox.path("repo").join(package)).expect(package);
            sandbox.commit(&format!("{package}/lib.rs"), "broken");
        }
        sandbox.commit("AGENTS.md", instructions);
        let origin = sandbox.path("origin.git");
        git(&sandbox.path("repo"), &["init", "-q", "--bare", &origin.display().to_string()]);
        git(&sandbox.path("repo"), &["remote", "add", "origin", &origin.display().to_string()]);
        let demanded: Vec<_> = instructions
            .contains("cargo test --workspace")
            .then(|| serde_json::json!({"rule": "AGENTS.md:1", "words": Self::WHOLE}))
            .into_iter()
            .collect();
        let list = serde_json::json!({"read": ["AGENTS.md"], "checks": demanded});
        fs::write(sandbox.path("step/demanded.json"), list.to_string()).expect("demanded.json");
        Self { sandbox, brief: Brief::read(), launches: 0 }
    }

    fn check(&mut self, words: &[&str]) -> Option<i32> {
        self.launches += 1;
        let name = format!("check-{}", self.launches);
        self.brief.call(&self.sandbox, "checks run", &[("<name>", &name)], words).0
    }

    fn write(&self, package: &str, text: &str) {
        fs::write(self.sandbox.path("repo").join(package).join("lib.rs"), text).expect(package);
    }

    fn git(&self, words: &[&str]) -> String {
        git(&self.sandbox.path("repo"), words)
    }

    fn owed(&self) -> (Option<i32>, String) {
        self.brief.call(&self.sandbox, "checks owed", &[], &[])
    }

    /// Commits, runs what is missing at that commit, and pushes it.
    fn push(&mut self, message: &str) {
        self.git(&["commit", "-qam", message]);
        let reviewed = self.git(&["rev-parse", "HEAD"]);
        let (code, answer) = self.owed();
        if code == Some(8) {
            assert!(answer.contains("missing cargo test --workspace"), "{answer}");
            assert_eq!(self.check(&Self::WHOLE), Some(0));
        }
        let (code, answer) = self.owed();
        assert_eq!(code, Some(0), "{answer}");
        self.git(&["push", "-q", "origin", "HEAD:step"]);
        assert_eq!(git(&self.sandbox.path("origin.git"), &["rev-parse", "step"]), reviewed);
    }

    /// The checks that really ran since the last call.
    fn ran(&self) -> Vec<String> {
        let ran = fs::read_to_string(self.sandbox.path("ran")).unwrap_or_default();
        fs::write(self.sandbox.path("ran"), "").expect("ran");
        ran.lines().map(str::to_owned).collect()
    }
}

/// #10467: a round with two repairs, then a change of one file, in a repository
/// that demands a full run before a push and in one that demands nothing.
#[test]
fn an_owner_checks_what_it_changes_and_once_what_the_push_demands() {
    for (instructions, whole) in [
        ("Before each push run `cargo test --workspace`.\n", &["test --workspace"][..]),
        ("Write short commit messages.\n", &[]),
    ] {
        let mut owner = ScriptedOwner::new(instructions);
        let then_whole = |affected: &[&'static str]| [affected, whole].concat();
        for (package, test) in [("a", "one"), ("b", "two")] {
            let test = ["cargo", "test", "-p", package, test];
            assert_eq!(owner.check(&test), Some(101), "it fails without the repair");
            owner.write(package, "repaired");
            assert_eq!(owner.check(&test), Some(0));
        }
        owner.push("Repair both");
        let affected = ["test -p a one", "test -p a one", "test -p b two", "test -p b two"];
        assert_eq!(owner.ran(), then_whole(&affected), "{instructions}");

        // A successor on the same tree, and the same content in a new commit.
        owner.git(&["commit", "-q", "--allow-empty", "-m", "No change"]);
        assert_eq!(owner.owed().0, Some(0));
        if !whole.is_empty() {
            assert_eq!(owner.check(&ScriptedOwner::WHOLE), Some(0));
        }
        assert_eq!(owner.ran(), Vec::<String>::new(), "{instructions}");

        // One file more: its own tests, and what the next push demands.
        owner.write("b", "repaired well");
        assert_eq!(owner.check(&["cargo", "test", "-p", "b"]), Some(0));
        owner.git(&["commit", "-qam", "One file"]);
        assert_eq!(owner.owed().0, Some(if whole.is_empty() { 0 } else { 8 }));
        owner.git(&["reset", "-q", "--soft", "HEAD~1"]);
        owner.push("One file");
        assert_eq!(owner.ran(), then_whole(&["test -p b"]), "{instructions}");
    }
}

/// #10524: a check that the repository names, not before a push, and that CI runs
/// too, holds nothing back. It runs on the pushed commit, by the list for it.
#[test]
fn a_push_waits_for_no_check_that_runs_beside_ci() {
    let mut owner = ScriptedOwner::new("Push first. `pytest` may run beside CI.\n");
    owner.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    owner.sandbox.program("pytest", "echo pytest >> ../ran\nexit 1\n");
    let checks = [serde_json::json!({"rule": "AGENTS.md:1", "words": ["pytest"]})];
    let list = serde_json::json!({"read": ["AGENTS.md"], "checks": checks}).to_string();
    fs::write(owner.sandbox.path("step/beside-ci.json"), &list).expect("beside-ci.json");
    owner.write("a", "changed");
    owner.push("Change it");
    assert_eq!(owner.ran(), Vec::<String>::new(), "CI has it before any check");

    let beside = [("<name>", "beside-1"), ("<list>", "{{step_dir}}/beside-ci.json")];
    let (code, answer) = owner.brief.call(&owner.sandbox, "checks run", &beside, &["pytest"]);
    assert_eq!(code, Some(1), "{answer}");
    assert_eq!(owner.sandbox.record().start.head, owner.git(&["rev-parse", "HEAD"]));
    assert_eq!(owner.owed().0, Some(0), "its failure is no demand before the next push");
    // Where CI doesn't run it, the brief has it among those before a push.
    fs::write(owner.sandbox.path("step/demanded.json"), &list).expect("demanded.json");
    let (code, answer) = owner.owed();
    assert_eq!(code, Some(8), "{answer}");
}

/// A demanded check that can't show a pass keeps the owner from its push, and
/// the owner's word for it is refused.
#[test]
fn the_owners_brief_leaves_no_way_round_a_missing_check() {
    let mut owner = ScriptedOwner::new("Before each push run `cargo test --workspace`.\n");
    let whole = ScriptedOwner::WHOLE;
    owner.sandbox.program("cargo", &no_test());
    owner.check(&whole);
    let (code, answer) = owner.owed();
    assert_eq!(code, Some(8), "{answer}");
    assert!(answer.contains("ran no test"), "{answer}");
    let log = owner.sandbox.path("step/checks/1").display().to_string();
    let word = [("<log>", &*log), ("<seen>", "fine")];
    let (code, answer) = owner.brief.call(&owner.sandbox, "checks vouch", &word, &[]);
    assert_eq!(code, Some(1), "{answer}");
    assert_eq!(owner.owed().0, Some(8));
}

/// A check that larch can't run passes by the word for a run by hand, as the brief gives it.
#[test]
fn the_owners_brief_vouches_for_a_check_that_larch_cant_run() {
    let owner = ScriptedOwner::new("Before each push run `shellcheck scripts/*.sh`.\n");
    let words = ["shellcheck", "scripts/*.sh"];
    let list = serde_json::json!({"read": ["AGENTS.md"], "checks": [{"rule": "AGENTS.md:1", "words": words}]});
    fs::write(owner.sandbox.path("step/demanded.json"), list.to_string()).expect("demanded.json");
    let (code, answer) = owner.brief.call(&owner.sandbox, "checks run", &[("<name>", "sh")], &words);
    assert_ne!(code, Some(0), "{answer}");
    assert!(answer.contains("unsupported"), "{answer}");
    let seen = [("<seen>", "no finding")];
    let (code, answer) = owner.brief.call(&owner.sandbox, "checks vouch --repo-root", &seen, &words);
    assert_eq!(code, Some(0), "{answer}");
    let (code, answer) = owner.owed();
    assert_eq!(code, Some(7), "{answer}");
}

/// The brief's own example of a list: a check at the top, and one below it with a
/// variable. larch can't read either output, so each passes by the word for its own run.
#[test]
fn each_check_of_the_briefs_list_is_passed_by_its_own_run_alone() {
    let owner = ScriptedOwner::new("See CONTRIBUTING.md.");
    let sandbox = &owner.sandbox;
    let rules = "\n".repeat(26)
        + "Before a push run `npm test`.\nIn `api` run `env CI=1 pytest`.\n\n\nOn a busy machine `env CI=1 pytest` may be left to the CI check `tests`.\n";
    sandbox.commit("CONTRIBUTING.md", &rules);
    fs::create_dir(sandbox.path("repo/api")).expect("api");
    sandbox.commit("api/lib.rs", "api");
    sandbox.git_ref();
    sandbox.program("npm", "echo '12 passed'");
    sandbox.program("pytest", "[ -n \"$CI\" ] && echo '3 passed'");
    let list = sandbox.path("step/demanded.json");
    fs::write(&list, &owner.brief.list).expect("demanded.json");
    let missing = || {
        let (_, answer) = owner.owed();
        answer.lines().filter(|line| line.starts_with("missing ")).count()
    };
    let vouch = |launch: &str| {
        let log = sandbox.path("step/checks").join(launch).display().to_string();
        let word = [("<log>", &*log), ("<seen>", "all passed")];
        owner.brief.call(sandbox, "checks vouch", &word, &[])
    };
    assert_eq!(missing(), 2);
    let run = [("<name>", "npm-1")];
    let (code, answer) = owner.brief.call(sandbox, "checks run", &run, &["npm", "test"]);
    assert_eq!(code, Some(80), "{answer}");
    assert_eq!(missing(), 2, "nobody has read it");
    let (code, answer) = vouch("1");
    assert_eq!((code, missing()), (Some(0), 1), "{answer}");
    let list = list.display().to_string();
    let below = ["--directory", "api", "--demanded", &list, "--", "env", "CI=1", "pytest"];
    let (code, answer) = sandbox.run(&below);
    assert_eq!(code, Some(80), "{answer}");
    let (code, answer) = vouch("2");
    assert_eq!((code, missing()), (Some(0), 0), "{answer}");
    assert_eq!(owner.owed().0, Some(7));
}

/// The long checks of a sandbox: one place, which `held` takes for another session.
struct LongChecks {
    sandbox: Sandbox,
    held: fs::File,
}

impl LongChecks {
    const WORDS: [&'static str; 2] = ["make", "test"];

    fn new(rules: &str) -> Self {
        let sandbox = Sandbox::committed("");
        sandbox.commit("AGENTS.md", rules);
        sandbox.git_ref();
        sandbox.program("make", &format!("echo make >> {}\n", sandbox.path("ran").display()));
        let places = sandbox.path("home/.cache/larch/long-checks");
        fs::create_dir_all(&places).expect("places");
        let held = fs::File::create(places.join("1")).expect("a place");
        held.lock().expect("held");
        Self { sandbox, held }
    }

    fn list(&self, ci: &serde_json::Value) -> String {
        let check = serde_json::json!({"rule": "AGENTS.md:1", "words": Self::WORDS, "ci": ci});
        let list = serde_json::json!({"read": ["AGENTS.md"], "checks": [check]});
        let file = self.sandbox.path("demanded.json");
        fs::write(&file, list.to_string()).expect("list");
        file.display().to_string()
    }

    fn run(&self, more: &[&str]) -> (Option<i32>, String) {
        self.other("run", &[more, &["--"], &Self::WORDS].concat())
    }

    fn other(&self, verb: &str, words: &[&str]) -> (Option<i32>, String) {
        let mut words = self.sandbox.command(words);
        verb.clone_into(&mut words[2]);
        let mut command = self.sandbox.spawnable(&words);
        command.env("HOME", self.sandbox.path("home")).env("LARCH_LONG_CHECKS", "1");
        told(&command.output().expect("larch"))
    }
}

impl Sandbox {
    fn git_ref(&self) {
        git(&self.path("repo"), &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    }
}

/// #10524: without room a check that the repository leaves to CI is recorded as that, by
/// the word of a line which the target branch has.
#[test]
fn a_long_check_without_room_is_left_to_ci_by_the_repositorys_word() {
    let checks = LongChecks::new(
        "Before a push run `make test`.\nOn a busy machine `make test` may be left to the CI check `tests`.\nOn a busy machine `make lint` may be left to the CI check `tests`.\nOn a busy machine `make test` may be left to CI.\n",
    );
    let ci = |line: u32| serde_json::json!({"rule": format!("AGENTS.md:{line}"), "check": "tests"});
    let list = checks.list(&ci(2));
    let long = ["--long", "--once", "--demanded", &list];
    let (code, answer) = checks.run(&long);
    assert_eq!(code, Some(88), "{answer}");
    assert!(answer.starts_with("check left to CI: make test"), "{answer}");
    assert!(answer.contains("the CI check `tests` judges it, since 1 long checks run already"), "{answer}");
    let record = checks.sandbox.record();
    assert_eq!((record.verdict, record.left_to.as_deref()), (Verdict::LeftToCi, Some("tests")));
    assert_eq!(checks.sandbox.ran(), 0);
    let (code, owed) = checks.other("owed", &["--demanded", &list]);
    assert_eq!(code, Some(7), "{owed}");
    assert!(owed.contains("left to CI make test"), "{owed}");

    // A sentence for another command, one without the check, and one that only the change adds.
    let only_here = "On a busy machine `make test` may be left to the CI check `tests`.";
    let file = checks.sandbox.path("repo/AGENTS.md");
    let more = format!("{}{only_here}\n", fs::read_to_string(&file).expect("rules"));
    checks.sandbox.commit("AGENTS.md", &more);
    for (line, why) in [
        (3, "the words don't stand there"),
        (4, "doesn't name the CI check `tests`"),
        (5, "there is no such line"),
    ] {
        checks.list(&ci(line));
        let (code, answer) = checks.run(&long);
        assert_eq!(code, Some(2), "{answer}");
        assert!(answer.contains(why), "{answer}");
    }
    assert_eq!(checks.sandbox.ran(), 0);

    // Without the repository's word it waits, and then nothing was started or recorded.
    checks.list(&serde_json::Value::Null);
    let (code, answer) = checks.run(&["--long", "--wait-s", "1", "--demanded", &list]);
    assert_eq!(code, Some(87), "{answer}");
    assert!(answer.contains("waits up to 1 s for its turn: 1 long checks run already"), "{answer}");
    assert!(answer.contains("no turn, nothing was started"), "{answer}");
    assert!(!checks.sandbox.path("step/checks/2").exists());
    // A short check starts without a look, whatever runs.
    checks.run(&[]);
    assert_eq!(checks.sandbox.ran(), 1);
    drop(checks.held);
}

/// #9558: whoever ends the turn of the agent that started a long check finds its note
/// until it has its result, so a check that runs is left alone as one that waits is.
#[test]
fn a_long_check_has_its_note_while_it_runs() {
    let checks = LongChecks::new("Before a push run `make test`.\n");
    let (sandbox, list) = (&checks.sandbox, checks.list(&serde_json::Value::Null));
    let (note, seen) = (sandbox.path("step/long-check-check-1.json"), sandbox.path("seen"));
    sandbox.program("make", &format!("cat {} > {}\n", note.display(), seen.display()));
    // The machine's load, as the look for a place reads it.
    sandbox.program("sh", "printf '1\\n8\\n0.10 0.10 0.10 1/1 1\\n'\n");
    checks.held.unlock().expect("free");
    let mut words = sandbox.command(&["--long", "--demanded", &list, "--"]);
    words.extend(LongChecks::WORDS.map(str::to_owned));
    let mut command = sandbox.spawnable(&words);
    command.env("HOME", sandbox.path("home")).env("LARCH_LONG_CHECKS", "1");
    command.env("LARCH_BGJOB_JOB", sandbox.path("step/check-1"));
    let (_, answer) = told(&command.output().expect("larch"));
    let text = fs::read_to_string(&seen).unwrap_or_default();
    assert!(text.contains("\"head\""), "{text}: {answer}");
    assert!(!note.exists(), "{answer}");
}
