//! The private files of a check, with the failures no real program makes on
//! request. `tests/checks_run.rs` runs the command itself.

#[cfg(test)]
mod private_file_tests {
    use super::super::*;
    use larch_core::ProcessStatus;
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
        prepare(&RunArguments {
            repo_root: repo,
            directory: None,
            tmpdir: run,
            timeout_s: 60,
            check: vec!["make".to_owned(), target.to_owned()],
        })
    }

    #[test]
    fn a_failed_redaction_shows_no_output_and_is_no_pass() {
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
        let mut child = Command::new("sleep").arg("60").spawn().expect("sleep"); // lint-subprocess-via-runner: ok the test needs a child that inherits the lock
        drop(first);
        assert!(prepared(home.path(), "says").is_err());
        child.kill().expect("kill");
        child.wait().expect("wait");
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
        let lost = |code| {
            let output = ProcessOutput::new(
                ProcessStatus::new(code == 0, Some(code)),
                Vec::new(),
                Vec::new(),
                true,
                true,
            );
            end_of(Err(ProcessError::new(
                ProcessErrorKind::Capture,
                "a pipe broke",
                Some(output),
            )))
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
            let ended = lost(code);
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
