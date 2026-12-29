//! The private files of a check, with the failures no real program makes on
//! request. `tests/checks_run.rs` runs the command itself.

#[cfg(test)]
mod private_file_tests {
    use super::super::{find::found, *};
    use larch_core::{
        ProcessStatus,
        checked_run::{EXIT_AMBIGUOUS, EXIT_NO_RECORD},
    };
    use larch_test_support::{run_past_limit, write_program};
    use std::process::Command;

    struct Full;

    impl Write for Full {
        fn write(&mut self, _bytes: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(io::ErrorKind::StorageFull))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn prepared(home: &Path, target: &str) -> Result<Prepared, Refusal> {
        prepare(&asking(home, &["make", target], None))
    }

    fn asking(home: &Path, words: &[&str], launch: Option<&str>) -> RunArguments {
        let repo = home.join("repo");
        let run = home.join("run");
        for part in ["objects", "refs"] {
            fs::create_dir_all(repo.join(".git").join(part)).expect("repo");
        }
        fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").expect("HEAD");
        fs::create_dir_all(&run).expect("run");
        fs::write(
            repo.join("Makefile"),
            "says:\n\t@echo a private word; exit 0\nfails:\n\t@echo a private word; exit 3\n",
        )
        .expect("makefile");
        RunArguments {
            repo_root: repo,
            directory: None,
            tmpdir: run,
            timeout_s: 60,
            launch: launch.map(str::to_owned),
            check: words.iter().map(|word| (*word).to_owned()).collect(),
        }
    }

    /// Set in the process of the test below that a signal ends.
    const SIGNALLED: &str = "LARCH_TEST_CHECK_SIGNALLED";

    /// The logs of a failed check take longer to read than the watcher of a
    /// signal waits. The redactor here never ends, and the watcher's time is short.
    #[test]
    fn a_signal_while_the_logs_are_read_keeps_the_status_of_the_check() {
        let _starts = larch_unit_test_starts::starting_programs_here_or_in_child(SIGNALLED);
        if let Some(home) = std::env::var_os(SIGNALLED) {
            let home = PathBuf::from(home);
            let check = prepared(&home, "fails").expect("prepared");
            check.run(&move |_, _| {
                fs::write(home.join("reading"), "").expect("mark");
                loop {
                    std::thread::park();
                }
            });
            return;
        }
        let home = tempfile::tempdir().expect("home");
        let name = std::thread::current().name().expect("name").to_owned();
        let mut process = Command::new(std::env::current_exe().expect("test binary")) // lint-subprocess-via-runner: ok the test signals this process, so it holds its handle
            .args(["--exact", &name, "--nocapture"])
            .env(SIGNALLED, home.path())
            .env("LARCH_TEST_SHUTDOWN_DRAIN_MS", "50")
            .spawn()
            .expect("a process of its own");
        let start = Instant::now();
        while !home.path().join("reading").exists() {
            assert!(start.elapsed() < Duration::from_secs(20), "never read");
            std::thread::sleep(Duration::from_millis(20));
        }
        let pid = nix::unistd::Pid::from_raw(i32::try_from(process.id()).expect("pid"));
        nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM).expect("TERM");
        // `make` exits 2 for a recipe that failed.
        assert_eq!(process.wait().expect("the process").code(), Some(2));
    }

    /// Set in the process of a test below that finds its `cargo` on `PATH`.
    const APART: &str = "LARCH_TEST_CHECK_APART";
    const PASS: &str = "printf '\\nrunning 1 test\\ntest a ... ok\\n\\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\\n\\n'\nprintf '    Finished `test` profile [unoptimized] target(s) in 0.50s\\n     Running unittests src/lib.rs (x)\\n' >&2\n";
    /// What [`PASS`] prints on stdout and on stderr.
    const SAID: (&str, &str) = (
        "\nrunning 1 test\ntest a ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n",
        "    Finished `test` profile [unoptimized] target(s) in 0.50s\n     Running unittests src/lib.rs (x)\n",
    );

    /// Run `test` in a process of its own, whose `PATH` begins with the `bin` of
    /// a private directory, and give it that directory. It is the calling test,
    /// started again.
    fn apart(test: impl FnOnce(&Path)) {
        if let Some(home) = std::env::var_os(APART) {
            let home = PathBuf::from(home);
            test(&home);
            fs::write(home.join("passed"), "").expect("mark");
            return;
        }
        let home = tempfile::tempdir().expect("home");
        fs::create_dir(home.path().join("bin")).expect("bin");
        let name = std::thread::current().name().expect("name").to_owned();
        let path = format!("{}:/usr/bin:/bin", home.path().join("bin").display());
        let status = Command::new(std::env::current_exe().expect("test binary")) // lint-subprocess-via-runner: ok only a process of its own can have another PATH
            .args(["--exact", &name, "--nocapture"])
            .env(APART, home.path())
            .env("PATH", path)
            .status()
            .expect("a process of its own");
        assert!(status.success(), "{status}");
        assert!(home.path().join("passed").exists(), "no test {name} ran");
    }

    /// Run `cargo test` with `script` for `cargo`. Its time limit passes once the
    /// file `mark` in the checkout ends with the line "ready", however long the
    /// machine takes to start the script. What a script starts must sleep longer
    /// than [`run_past_limit`] waits in all, or its own end would pass for the stop.
    fn stopped_at_its_limit(home: &Path, script: &str, mark: &str) -> (String, u8, CheckRecord) {
        write_program(&home.join("bin/cargo"), &format!("#!/bin/sh\n{script}"));
        let mut asked = asking(home, &["cargo", "test"], None);
        asked.timeout_s = 600;
        let mark = asked.repo_root.join(mark);
        let _ = fs::remove_file(&mark);
        let check = prepare(&asked).expect("prepared");
        let ready = move || fs::read_to_string(&mark).is_ok_and(|text| text.ends_with("ready\n"));
        let (answer, exit) = check.run_by(&redact, |call| {
            Ok(run_past_limit(check.timeout, ready, call))
        });
        let record = result_of(&check.directory).expect("read").expect("result");
        (answer, exit, record)
    }

    #[test]
    fn a_time_limit_ends_the_check_and_all_it_started() {
        let _starts = larch_unit_test_starts::starting_programs_here_or_in_child(APART);
        apart(|home| {
            let linger = "sleep 900 &\nprintf '%s\\n%s\\nready\\n' $$ $! > pids\nwait\n";
            let (answer, exit, record) =
                stopped_at_its_limit(home, &format!("{PASS}{linger}"), "pids");
            assert_eq!(exit, 83, "{answer}");
            assert!(answer.starts_with("check timed out: "), "{answer}");
            assert_eq!(record.verdict, Verdict::TimedOut);
            // What it said before the limit is kept whole.
            for (name, said) in [(STDOUT_FILE, SAID.0), (STDERR_FILE, SAID.1)] {
                let kept = fs::read_to_string(home.join("run/checks/1").join(name));
                assert_eq!(kept.expect(name), said, "{name}");
            }
            assert!(record.log_complete);
            let pids = fs::read_to_string(home.join("repo/pids")).expect("pids");
            let pids: Vec<i32> = pids.lines().filter_map(|line| line.parse().ok()).collect();
            assert_eq!(pids.len(), 2, "{pids:?}");
            let live =
                |pid: i32| nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok();
            let start = Instant::now();
            while pids.iter().any(|pid| live(*pid)) {
                // The limit only ends a hang; what lingers would sleep 900 s.
                assert!(
                    start.elapsed() < Duration::from_mins(1),
                    "still running: {pids:?}"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        });
    }

    /// Both ways in which a check goes when larch stops it: the signal ends it,
    /// or it is quicker and exits with a status of its own, as `make` does whose
    /// recipe went first. Larch ended it either way, so both are the same end.
    #[test]
    fn a_time_limit_is_told_whatever_status_the_check_then_gives() {
        let _starts = larch_unit_test_starts::starting_programs_here_or_in_child(APART);
        apart(|home| {
            for (script, own) in [
                (
                    "echo building >&2\necho ready > mark\nexec sleep 900\n",
                    false,
                ),
                (
                    "trap 'exit 2' TERM\necho building >&2\nsleep 900 &\necho ready > mark\nwait\n",
                    true,
                ),
            ] {
                let (answer, exit, record) = stopped_at_its_limit(home, script, "mark");
                assert_eq!((exit, record.exit), (83, 83), "{answer}");
                assert_eq!(
                    (record.end, record.verdict),
                    (CheckEnd::TimedOut, Verdict::TimedOut)
                );
                assert!(answer.starts_with("check timed out: "), "{answer}");
                assert!(answer.contains("building"), "{answer}");
                let told = answer.contains("\nwhy: the check exited 2 during the stop\n");
                assert_eq!(told, own, "{answer}");
            }
        });
    }

    /// Two checks at once whose shown words and start are the same.
    #[test]
    fn a_launch_is_found_by_all_its_words_and_its_name() {
        let home = tempfile::tempdir().expect("home");
        let long = "a/".repeat(200);
        let words = |last: &str| {
            let file = format!("{long}{last}");
            ["pre-commit", "run", "--files", &file].map(str::to_owned)
        };
        let ask = |last: &str, launch| {
            let words = words(last);
            asking(home.path(), &words.each_ref().map(String::as_str), launch)
        };
        assert_eq!(found(&ask("x", None)).expect("none").1, EXIT_NO_RECORD);
        let checks = [("x", "one", 0), ("y", "two", 7)].map(|(last, launch, code)| {
            let mut check = prepare(&ask(last, Some(launch))).expect("prepared");
            check.start.started_at = 0;
            write_json(&check.directory, START_FILE, &check.start).expect("start");
            (last, launch, code, check)
        });
        for (last, launch, _, check) in &checks {
            let place = check.directory.display().to_string();
            for launch in [None, Some(*launch)] {
                let (text, exit) = found(&ask(last, launch)).expect("found");
                assert_eq!(exit, 0, "{text}");
                assert!(text.starts_with("check still running: "), "{text}");
                assert!(text.contains(&format!("\nlog: {place}\n")), "{text}");
            }
        }
        let shown = |text: String| {
            let lines = text.lines().filter(|line| !line.starts_with("log: "));
            let lines: Vec<String> = lines.map(str::to_owned).collect();
            lines.join("\n").replace("one", "two")
        };
        let [x, y] = ["x", "y"].map(|last| shown(found(&ask(last, None)).expect("found").0));
        assert_eq!(x, y, "nothing but the log tells them apart");
        for (last, launch, code, check) in checks {
            for name in [STDOUT_FILE, STDERR_FILE] {
                create_file(&check.directory.join(name)).expect("log");
            }
            let ended = Ended {
                end: CheckEnd::Exited(code),
                gap: None,
                stopped: None,
            };
            let logs = [Written::default(), Written::default()];
            check.conclude(
                ended,
                logs,
                Instant::now(),
                &ShutdownScope::enter(),
                &redact,
            );
            drop(check);
            let (text, _) = found(&ask(last, Some(launch))).expect("found");
            let own = format!("the check itself exited {code}; ");
            assert!(text.contains(&own), "{text}");
        }
        // One name is one launch, so the same command can't run twice by mistake.
        let refused = prepare(&ask("x", Some("one"))).expect_err("refused");
        assert_eq!(refused.exit, EXIT_REFUSED);
        assert!(refused.why.contains("has a record already"), "{refused:?}");
        assert_eq!(
            found(&ask("x", Some("new"))).expect("none").1,
            EXIT_NO_RECORD
        );
        let other = found(&ask("y", Some("one"))).expect_err("another check");
        assert!(other.contains("of another check"), "{other}");
        // A second launch of the same check, and no name to tell them apart.
        let again = prepare(&ask("x", Some("three"))).expect("prepared");
        let (text, exit) = found(&ask("x", None)).expect("both");
        assert_eq!(exit, EXIT_AMBIGUOUS, "{text}");
        assert!(
            text.starts_with("2 records are of this very check"),
            "{text}"
        );
        assert_eq!(found(&ask("x", Some("three"))).expect("one").1, 0);
        // A start that can't be read may be the launch looked for.
        fs::write(again.directory.join(START_FILE), "{").expect("start");
        assert!(found(&ask("x", Some("three"))).is_err());
    }

    #[test]
    fn a_failed_redaction_shows_no_output_and_is_no_pass() {
        let _starts = larch_unit_test_starts::starting_programs();
        let home = tempfile::tempdir().expect("home");
        let failing: &Redact = &|_, _| Err("the redactor broke".to_owned());
        for (target, status, verdict) in [
            ("says", 80, "incompletely recorded"),
            ("fails", 2, "failed"),
        ] {
            let check = prepared(home.path(), target).expect("prepared");
            let (answer, exit) = check.run(failing);
            assert_eq!(exit, status, "{answer}");
            assert!(
                answer.starts_with(&format!("check {verdict}: ")),
                "{answer}"
            );
            assert!(answer.contains("the redactor broke"), "{answer}");
            assert!(!answer.contains("private word"), "{answer}");
            assert!(!check.directory.join(VIEW_FILE).exists());
            assert!(open_view(&check.directory).is_err());
            let raw = fs::read_to_string(check.directory.join(STDOUT_FILE)).expect("raw");
            assert_eq!(raw, "a private word\n");
        }
    }

    #[test]
    fn a_full_disk_is_told_by_the_sink() {
        let written = Arc::new(Mutex::new(Written::default()));
        let mut sink = LogSink {
            file: Full,
            written: Arc::clone(&written),
        };
        assert!(sink.write_all(b"x").is_err());
        let written = written.lock().expect("written").clone();
        assert!(written.failure.is_some() && written.bytes == 0);
    }

    #[expect(clippy::used_underscore_binding, reason = "larch only holds the lock")]
    #[test]
    fn an_equal_check_under_way_is_refused_and_a_lost_one_is_settled() {
        let home = tempfile::tempdir().expect("home");
        let first = prepared(home.path(), "says").expect("prepared");
        let refused = prepared(home.path(), "says").expect_err("refused");
        assert_eq!(refused.exit, EXIT_REFUSED);
        assert!(
            refused.why.contains("the same check still runs"),
            "{refused:?}"
        );
        prepared(home.path(), "fails").expect("another check");
        // What the check started holds the lock on, when larch itself is gone.
        let directory = first.directory.clone();
        let inherited = fcntl(&first._lock, FcntlArg::F_GETFD).expect("its flags");
        assert_eq!(inherited & FdFlag::FD_CLOEXEC.bits(), 0, "no child has it");
        // As a child has it: another number of the same open file.
        let child = first._lock.try_clone().expect("the lock");
        drop(first);
        assert!(prepared(home.path(), "says").is_err());
        drop(child);
        // A program that another test starts now may hold the lock for a moment.
        let start = Instant::now();
        while let Err(why) = prepared(home.path(), "says") {
            assert!(start.elapsed() < Duration::from_secs(20), "{why:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
        let record: CheckRecord =
            serde_json::from_reader(open_file(&directory.join(RESULT_FILE)).expect("result"))
                .expect("record");
        assert_eq!(
            (record.verdict, record.log_complete),
            (Verdict::Lost, false)
        );
    }

    /// The larch that runs a check writes its result and lets the lock go
    /// between the two steps of one that looks for lost checks.
    #[test]
    fn a_result_written_before_the_lock_was_free_is_left_as_it_is() {
        let _starts = larch_unit_test_starts::starting_programs();
        let home = tempfile::tempdir().expect("home");
        let check = prepared(home.path(), "fails").expect("prepared");
        let (directory, start) = (check.directory.clone(), check.start.clone());
        let lock = open_file(&directory.join(LOCK_FILE)).expect("lock");
        check.run(&redact);
        drop(check);
        let result = fs::read(directory.join(RESULT_FILE)).expect("result");
        settle_with(&lock, &directory, &start).expect("settled");
        assert_eq!(
            fs::read(directory.join(RESULT_FILE)).expect("result"),
            result
        );
    }

    #[test]
    fn a_lost_output_keeps_the_status_of_the_check() {
        let lost = |kind, code| {
            let output = ProcessOutput::new(
                ProcessStatus::new(code == 0, Some(code)),
                Vec::new(),
                Vec::new(),
                true,
                true,
            );
            end_of(Err(ProcessError::new(kind, "a pipe broke", Some(output))))
        };
        let home = tempfile::tempdir().expect("home");
        for (code, status, verdict, first) in [
            (
                0,
                80,
                Verdict::Incomplete,
                "check incompletely recorded: make says: the check itself exited 0; larch exits 80, because the log is incomplete: a pipe broke; ",
            ),
            (
                7,
                7,
                Verdict::Failed,
                "check failed: make says: the check itself exited 7; larch exits 7; ",
            ),
        ] {
            // A deadline that stopped the check leaves it no status of its own.
            let stopped = lost(ProcessErrorKind::TimedOut, code);
            assert_eq!(stopped.end, CheckEnd::TimedOut);
            assert_eq!(stopped.stopped.is_some(), code != 0, "{stopped:?}");
            // A signal to larch leaves it a failing one.
            let cancelled = lost(ProcessErrorKind::Cancelled, code);
            let end = if code == 0 {
                CheckEnd::Cancelled
            } else {
                CheckEnd::Exited(code)
            };
            assert_eq!(cancelled.end, end);
            let ended = lost(ProcessErrorKind::Capture, code);
            assert_eq!(ended.end, CheckEnd::Exited(code));
            let check = prepared(home.path(), "says").expect("prepared");
            for name in [STDOUT_FILE, STDERR_FILE] {
                create_file(&check.directory.join(name)).expect("log");
            }
            let (answer, exit) = check.conclude(
                ended,
                [Written::default(), Written::default()],
                Instant::now(),
                &ShutdownScope::enter(),
                &redact,
            );
            assert_eq!(exit, status, "{answer}");
            assert!(answer.starts_with(first), "{answer}");
            assert!(answer.contains("a pipe broke"), "{answer}");
            let record = result_of(&check.directory).expect("read").expect("result");
            assert_eq!(
                (record.end, record.verdict, record.log_complete),
                (CheckEnd::Exited(code), verdict, false)
            );
        }
    }

    #[test]
    fn an_unreadable_start_blocks_only_while_its_check_runs() {
        let home = tempfile::tempdir().expect("home");
        let first = prepared(home.path(), "says").expect("prepared");
        fs::write(first.directory.join(START_FILE), "{").expect("start");
        // What an interrupted write of an older larch left is no obstacle.
        fs::write(first.directory.join("result.json.partial"), "{").expect("partial");
        let refused = prepared(home.path(), "fails").expect_err("refused");
        assert!(refused.why.contains("can't be read"), "{refused:?}");
        drop(first);
        let start = Instant::now();
        while let Err(why) = prepared(home.path(), "fails") {
            assert!(start.elapsed() < Duration::from_secs(20), "{why:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_log_that_cannot_be_opened_is_no_silent_pass() {
        let home = tempfile::tempdir().expect("home");
        let check = prepared(home.path(), "says").expect("prepared");
        fs::create_dir(check.directory.join(STDERR_FILE)).expect("no file");
        let why = check.redacted(&redact).expect_err("unread");
        assert!(why.starts_with(STDERR_FILE), "{why}");
    }

    #[test]
    fn a_line_becomes_plain_text_and_a_huge_one_is_cut_loudly() {
        let read = |bytes: &[u8]| next_line(&mut io::Cursor::new(bytes)).expect("line");
        assert_eq!(read(b""), None);
        assert_eq!(read(b"\n"), Some(String::new()));
        assert_eq!(
            read(b"\x1b[1;31merror\x1b[0m: \xff\x07\r\n").expect("line"),
            "error: \u{fffd}\u{fffd}"
        );
        let mut huge = vec![b'x'; 8 * 1024 * 1024 + 5];
        huge.extend(b"\nnext\n");
        let mut log = io::Cursor::new(huge);
        let line = next_line(&mut log).expect("line").expect("some");
        assert!(line.ends_with("[… 5 more bytes of this line only in the raw log]"));
        assert_eq!(next_line(&mut log).expect("line").as_deref(), Some("next"));
    }
}
