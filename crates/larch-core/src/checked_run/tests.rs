//! Each kind of check against the output of its real program, and the outputs
//! that other tools printed as a success.

#![expect(
    clippy::format_push_string,
    reason = "the fixtures are clearer as text put together line by line"
)]

#[cfg(test)]
mod checked_run_tests {
    use super::super::*;
    use std::io;

    struct Text {
        lines: Vec<String>,
        stdout: u64,
    }

    impl LineSource for Text {
        fn lines(&self, first: u64, last: u64) -> io::Result<Vec<String>> {
            let at = |line: u64| usize::try_from(line).expect("small");
            Ok(self.lines[at(first - 1)..at(last)].to_vec())
        }
        fn stdout_lines(&self) -> u64 {
            self.stdout
        }
        fn total_lines(&self) -> u64 {
            self.lines.len() as u64
        }
        fn total_bytes(&self) -> u64 {
            self.lines.iter().map(|line| line.len() as u64 + 1).sum()
        }
    }

    fn command(words: &str) -> CheckCommand {
        let words: Vec<String> = words.split(' ').map(str::to_owned).collect();
        CheckCommand::parse(&words).expect("a supported check")
    }

    fn read(words: &str, stdout: &str, stderr: &str) -> (Reading, Text) {
        let mut reader = Reader::new(&command(words));
        let mut text = Text {
            lines: Vec::new(),
            stdout: stdout.lines().count() as u64,
        };
        for (stream, output) in [(Stream::Stdout, stdout), (Stream::Stderr, stderr)] {
            for line in output.lines() {
                text.lines.push(line.to_owned());
                let at = text.total_lines();
                reader.line(stream, line, at, at, line.len() + 1);
            }
        }
        (reader.finish(), text)
    }

    fn record(words: &str, end: CheckEnd, reading: &Reading) -> CheckRecord {
        let (verdict, why, exit) = judge(&end, reading, None, None, None);
        CheckRecord {
            start: CheckStart {
                schema_version: CHECK_SCHEMA_VERSION,
                command: command(words).words().to_vec(),
                repo_root: "/repo".to_owned(),
                working_directory: "/repo".to_owned(),
                head: "-".to_owned(),
                started_at: 0,
                launch: None,
                subject: None,
                by_hand: false,
            },
            seconds: 4,
            end,
            verdict,
            why,
            exit,
            log_complete: true,
            stdout_bytes: 0,
            stderr_bytes: 0,
            tests: reading.tests,
            hooks: reading.hooks,
            warnings: reading.warnings,
            held: false,
            vouchable: reading.may_be_vouched(),
            repeats: None,
            left_to: None,
        }
    }

    /// Run a check on paper: the verdict, larch's status and the answer.
    fn check(words: &str, end: CheckEnd, stdout: &str, stderr: &str) -> (Verdict, u8, String) {
        let (reading, text) = read(words, stdout, stderr);
        let record = record(words, end, &reading);
        let answer = render(&record, &reading, "/run/checks/1", Some(&text));
        assert!(answer.len() <= ANSWER_BYTES, "{} bytes", answer.len());
        (record.verdict, record.exit, answer)
    }

    const BUILT: &str = "   Compiling x v0.1.0 (/repo)\n    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.50s\n     Running unittests src/lib.rs (target/debug/deps/x-0123456789abcdef)\n";
    const CHECKED: &str = "    Checking x v0.1.0 (/repo)\n    Finished `dev` profile [unoptimized] target(s) in 0.31s\n";
    const WARNING: &str = "warning: unused variable: `a`\n --> src/lib.rs:1:14\n  |\n1 | pub fn f() { let a = 1; }\n  |                  ^ help: prefix it: `_a`\n  |\n  = note: `#[warn(unused_variables)]` on by default\n\nwarning: `x` (lib) generated 1 warning\n";
    const ERROR: &str = "error[E0308]: mismatched types\n --> src/lib.rs:1:21\n  |\n1 | pub fn f() -> u32 { \"\" }\n  |               ---   ^^ expected `u32`, found `&str`\n\nFor more information about this error, try `rustc --explain E0308`.\nerror: could not compile `x` (lib) due to 1 previous error\n";

    fn suite(passed: u64, ignored: u64, filtered: u64) -> String {
        let mut text = format!("\nrunning {} tests\n", passed + ignored);
        for test in 0..passed {
            text.push_str(&format!("test reads_error_and_fail_{test} ... ok\n"));
        }
        for test in 0..ignored {
            text.push_str(&format!("test slow_{test} ... ignored, needs a disk\n"));
        }
        text.push_str(&format!("\ntest result: ok. {passed} passed; 0 failed; {ignored} ignored; 0 measured; {filtered} filtered out; finished in 0.00s\n\n"));
        text
    }

    fn many(count: usize, text: impl Fn(usize) -> String) -> String {
        (0..count).map(text).collect()
    }

    fn failing(tests: usize, lines: usize) -> String {
        let mut text = format!("\nrunning {tests} tests\n");
        for test in 0..tests {
            text.push_str(&format!("test t{test} ... FAILED\n"));
        }
        text.push_str("\nfailures:\n\n");
        for test in 0..tests {
            text.push_str(&format!("---- t{test} stdout ----\n"));
            text.push_str(&format!("evidence of t{test}\n").repeat(lines));
            text.push('\n');
        }
        text.push_str("\nfailures:\n");
        for test in 0..tests {
            text.push_str(&format!("    t{test}\n"));
        }
        text.push_str(&format!("\ntest result: FAILED. 0 passed; {tests} failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n\n"));
        text
    }

    #[test]
    fn a_proven_pass_is_one_line_with_every_count() {
        let (verdict, exit, answer) = check(
            "cargo test -p x reads",
            CheckEnd::Exited(0),
            &suite(3, 1, 7),
            BUILT,
        );
        assert_eq!((verdict, exit), (Verdict::Passed, 0));
        assert_eq!(
            answer,
            "check passed: cargo test -p x reads; 3 passed, 1 ignored, 7 filtered out in 1 suites; 4 s; log /run/checks/1\n"
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one table of outputs and their verdicts"
    )]
    fn exit_zero_passes_only_on_the_kinds_complete_output() {
        let two = format!("{BUILT}   Doc-tests x\n");
        let passed = Verdict::Passed;
        let warned = Verdict::PassedWithWarnings;
        let nothing = Verdict::NothingRan;
        let unverified = Verdict::Unverified;
        let contradictory = Verdict::Contradictory;
        let warned_build = format!(
            "    Checking x v0.1.0 (/repo)\n{WARNING}    Finished `dev` profile [unoptimized] target(s) in 0.31s\n"
        );
        let clippy = "RUST_CLIPPY_CHANGED_PATHS=a.rs\nRUST_CLIPPY_SELECTED_PACKAGES=x\nRUST_CLIPPY_SELECTED_TARGETS=\nRUST_CLIPPY_COMMAND=cargo clippy --locked --package x -- -D warnings\n";
        let ran = format!("{clippy}RUST_CLIPPY_HOOK_RAN=true\n");
        let strange = format!("warning: odd\n --> a.rs:1:1\nv9 says no\n\n{CHECKED}");
        let missing = format!("warning: `x` (lib) generated 1 warning\n{CHECKED}");
        let repeated = format!(
            "{WARNING}warning: `x` (lib test) generated 1 warning (1 duplicate)\n{CHECKED}"
        );
        let hook =
            "ruff.....................................................................Passed\n";
        let skipped =
            "ruff.................................................(no files to check)Skipped\n";
        let skipped_verbose = format!("{skipped}- hook id: cargo-clippy\n");
        let verbose = format!(
            "changed-path Rust Clippy lint....Passed\n- hook id: cargo-clippy\n- duration: 0.77s\n\n{ran}{CHECKED}\n"
        );
        let cases: Vec<(&str, String, &str, Verdict)> = vec![
            ("cargo test", suite(2, 0, 0) + &suite(1, 0, 0), &two, passed),
            // Fewer results than programs, more, none, and a suite cut off.
            ("cargo test", suite(2, 0, 0), &two, contradictory),
            (
                "cargo test",
                suite(2, 0, 0) + &suite(1, 0, 0),
                BUILT,
                contradictory,
            ),
            ("cargo test", String::new(), BUILT, contradictory),
            (
                "cargo test",
                "\nrunning 2 tests\ntest a ... ok\n".to_owned(),
                BUILT,
                contradictory,
            ),
            ("cargo test", suite(0, 0, 9), BUILT, nothing),
            ("cargo test", suite(0, 4, 0), BUILT, nothing),
            ("cargo test", String::new(), "", unverified),
            // Compiled or listed only.
            ("cargo test", String::new(), CHECKED, nothing),
            (
                "cargo test",
                "a: test\n\n1 test, 0 benchmarks\n".to_owned(),
                BUILT,
                unverified,
            ),
            // A suite that failed, beside one that passed, with exit 0.
            (
                "cargo test",
                suite(2, 0, 0) + &failing(1, 1),
                &two,
                contradictory,
            ),
            // Counts that don't fit their lines.
            (
                "cargo test",
                suite(2, 0, 0).replace("2 passed", "3 passed"),
                BUILT,
                contradictory,
            ),
            ("cargo test", suite(2, 0, 0) + "stray\n", BUILT, unverified),
            (
                "cargo test",
                suite(2, 0, 0),
                "error: the linker failed\n",
                contradictory,
            ),
            ("cargo check", String::new(), CHECKED, passed),
            (
                "cargo clippy -- -D warnings",
                String::new(),
                CHECKED,
                passed,
            ),
            ("cargo build --locked", String::new(), &warned_build, warned),
            ("cargo build", String::new(), "", unverified),
            ("cargo build", "v9 output\n".to_owned(), CHECKED, unverified),
            ("cargo build", String::new(), ERROR, contradictory),
            ("cargo fmt --all --check", String::new(), "", passed),
            (
                "cargo fmt --check",
                "Diff in /repo/a.rs:1:\n-a\n+b\n".to_owned(),
                "",
                contradictory,
            ),
            (
                "cargo fmt --check",
                String::new(),
                "Warning: can't set `x`\n",
                unverified,
            ),
            (
                "pre-commit run --all-files",
                format!("[INFO] Installing environment for x.\n{hook}{skipped}"),
                "",
                passed,
            ),
            (
                "pre-commit run",
                format!("[WARNING] Unstaged files detected.\n{hook}"),
                "",
                warned,
            ),
            ("pre-commit run", skipped.to_owned(), "", nothing),
            ("pre-commit run", verbose, "", passed),
            // A skipped hook that is verbose says its id, and nothing more.
            (
                "pre-commit run --files a.md",
                format!("{hook}{skipped_verbose}{skipped}"),
                "",
                passed,
            ),
            ("pre-commit run", skipped_verbose.clone(), "", nothing),
            (
                "pre-commit run",
                format!("{hook}{skipped_verbose}- hook id: ruff\n"),
                "",
                unverified,
            ),
            (
                "pre-commit run",
                format!("{hook}{skipped_verbose}- exit code: 1\n"),
                "",
                unverified,
            ),
            (
                "pre-commit run",
                format!("{hook}{skipped}- hook id: \n"),
                "",
                unverified,
            ),
            (
                "pre-commit run",
                format!("{hook}{skipped}"),
                "- hook id: cargo-clippy\n",
                unverified,
            ),
            (
                "pre-commit run",
                format!("{hook}{skipped_verbose}{ran}"),
                "",
                unverified,
            ),
            (
                "pre-commit run",
                format!("{hook}{skipped_verbose}ruff....Failed\n- hook id: ruff\n- exit code: 1\n"),
                "",
                contradictory,
            ),
            (
                "pre-commit run",
                format!("{hook}- hook id: ruff\n\nsomething\n"),
                "",
                unverified,
            ),
            ("pre-commit run", String::new(), "", unverified),
            (
                "agent-lint --pedantic .",
                "Plugin structure OK\n".to_owned(),
                "(441 suppressed)\n",
                passed,
            ),
            (
                "agent-lint",
                "warning[X001]: a.md: odd\n".to_owned(),
                "",
                unverified,
            ),
            ("agent-lint", String::new(), "", unverified),
            ("make rust-check", ran.clone(), CHECKED, passed),
            ("make rust-check", ran.clone(), &warned_build, warned),
            (
                "make rust-check",
                "RUST_CLIPPY_HOOK_RAN=false REASON=no-rust-changes\n".to_owned(),
                "",
                Verdict::NotApplicable,
            ),
            // No evidence that Clippy completed, or evidence that doesn't fit.
            ("make rust-check", String::new(), "", unverified),
            ("make rust-check", clippy.to_owned(), CHECKED, unverified),
            ("make rust-check", ran.clone(), "", contradictory),
            (
                "make rust-check",
                ran + "RUST_CLIPPY_HOOK_RAN=false REASON=no-rust-changes\n",
                CHECKED,
                contradictory,
            ),
            // A build's last line that is not whole, words no reader knows after
            // a warning, and a summary of warnings that are not there.
            ("cargo build", String::new(), "    Finished\n", unverified),
            (
                "cargo build",
                String::new(),
                "    Finished `dev` and more\n",
                unverified,
            ),
            ("cargo build", String::new(), &strange, unverified),
            ("cargo build", String::new(), &missing, contradictory),
            ("cargo build", String::new(), &repeated, warned),
            // A failure's text or an unknown field beside a clean summary.
            (
                "cargo test",
                suite(1, 0, 0).replace(
                    "\ntest result",
                    "\nfailures:\n\n---- a stdout ----\nlost\n\ntest result",
                ),
                BUILT,
                contradictory,
            ),
            (
                "cargo test",
                suite(1, 0, 0).replace("; finished", "; 1 lost; finished"),
                BUILT,
                unverified,
            ),
            // Clippy without the record of what it chose.
            (
                "make rust-check",
                "RUST_CLIPPY_COMMAND=cargo clippy --locked\nRUST_CLIPPY_HOOK_RAN=true\n".to_owned(),
                CHECKED,
                unverified,
            ),
            (
                "make rust-check",
                "RUST_CLIPPY_HOOK_RAN=false REASON=no-rust-changes\n".to_owned(),
                CHECKED,
                contradictory,
            ),
            ("make lint", "all good\n".to_owned(), "", unverified),
            ("make lint", String::new(), "", unverified),
        ];
        for (words, stdout, stderr, expected) in cases {
            let (verdict, exit, answer) = check(words, CheckEnd::Exited(0), &stdout, stderr);
            assert_eq!(verdict, expected, "{words}\n{stdout}{stderr}\n{answer}");
            assert_eq!(
                exit,
                if expected.is_success() {
                    0
                } else {
                    EXIT_UNPROVEN
                }
            );
            if !expected.is_success() {
                // The first line alone tells both ends and the reason.
                let first = answer.lines().next().expect("a line");
                let (_, why) = first
                    .split_once("the check itself exited 0; larch exits 80, because ")
                    .expect(first);
                assert!(!why.starts_with(';'), "{answer}");
                assert!(!answer.contains("\nwhy: "), "{answer}");
            }
            if expected == warned {
                assert!(answer.contains("warning"), "{answer}");
            }
        }
    }

    #[test]
    fn a_nonzero_exit_fails_whatever_the_output_says() {
        for (words, stdout, stderr) in [
            ("cargo test", suite(3, 0, 0), BUILT),
            ("cargo fmt --check", String::new(), ""),
            ("agent-lint", "Plugin structure OK\n".to_owned(), ""),
            (
                "make rust-check",
                String::new(),
                "RUST_CLIPPY_HOOK_RAN=false REASON=clippy-failed\n",
            ),
        ] {
            // 80 is larch's own status too: the words tell them apart.
            for code in [1, 80, 101] {
                let (verdict, exit, answer) = check(words, CheckEnd::Exited(code), &stdout, stderr);
                assert_eq!((verdict, i32::from(exit)), (Verdict::Failed, code));
                assert!(answer.starts_with("check failed: "), "{answer}");
                assert!(answer.contains(&format!(
                    "the check itself exited {code}; larch exits {code}"
                )));
            }
        }
    }

    #[test]
    fn an_end_without_a_status_has_one_of_larchs() {
        for (end, verdict, status) in [
            (CheckEnd::Signal, Verdict::Signal, EXIT_SIGNAL),
            (CheckEnd::TimedOut, Verdict::TimedOut, EXIT_TIMED_OUT),
            (CheckEnd::Cancelled, Verdict::Cancelled, EXIT_CANCELLED),
            (
                CheckEnd::NotStarted("no cargo".to_owned()),
                Verdict::NotStarted,
                EXIT_NOT_STARTED,
            ),
            (
                CheckEnd::Lost("unread".to_owned()),
                Verdict::Lost,
                EXIT_LOST,
            ),
        ] {
            // The output so far looks clean, and proves nothing.
            let (found, exit, answer) = check("cargo test", end, &suite(2, 0, 0), BUILT);
            assert_eq!((found, exit), (verdict, status), "{answer}");
            assert!(
                answer.contains("test reads_error_and_fail_1 ... ok"),
                "{answer}"
            );
        }
    }

    #[test]
    fn a_stopped_check_timed_out_whatever_status_it_gave() {
        let (reading, _) = read("cargo test", &suite(2, 0, 0), BUILT);
        for (stopped, log, told) in [
            (None, None, ""),
            (Some("it exited 2"), None, "it exited 2"),
            (
                Some("it exited 2"),
                Some("disk full"),
                "it exited 2; the log is incomplete: disk full",
            ),
        ] {
            assert_eq!(
                judge(&CheckEnd::TimedOut, &reading, stopped, log, None),
                (Verdict::TimedOut, told.to_owned(), EXIT_TIMED_OUT)
            );
        }
    }

    #[test]
    fn a_gap_in_the_record_is_no_pass_and_hides_no_failure() {
        let (reading, _) = read("cargo test", &suite(2, 0, 0), BUILT);
        for (log, view) in [(Some("disk full"), None), (None, Some("a secret is left"))] {
            let (verdict, why, exit) = judge(&CheckEnd::Exited(0), &reading, None, log, view);
            assert_eq!((verdict, exit), (Verdict::Incomplete, EXIT_UNPROVEN));
            assert!(why.contains(log.or(view).expect("one")), "{why}");
            let (verdict, why, exit) = judge(&CheckEnd::Exited(7), &reading, None, log, view);
            assert_eq!((verdict, exit), (Verdict::Failed, 7));
            assert!(why.contains(log.or(view).expect("one")), "{why}");
        }
    }

    /// The failures an answer shows whole and those it counts as not shown.
    #[test]
    fn every_failure_is_shown_or_counted() {
        for (tests, lines) in [(1, 1), (3, 40), (40, 20), (300, 3), (2, 4_000)] {
            let ended = format!("{BUILT}error: test failed, to rerun pass `--lib`\n");
            let (_, _, answer) = check(
                "cargo test",
                CheckEnd::Exited(101),
                &failing(tests, lines),
                &ended,
            );
            let whole = (0..tests)
                .filter(|test| answer.matches(&format!("evidence of t{test}\n")).count() == lines)
                .count();
            assert!(
                answer.contains("evidence of t0\n"),
                "the first diagnostic\n{answer}"
            );
            assert!(
                answer.contains("error: test failed"),
                "the final error\n{answer}"
            );
            if answer.contains("not shown: nothing\n") {
                assert_eq!(whole, tests);
            } else {
                let counted = format!("failures not shown: {},", tests - whole);
                assert!(
                    answer.contains(&counted),
                    "{whole} of {tests}: {counted}\n{answer}"
                );
            }
        }
        let (_, _, answer) = check("cargo build", CheckEnd::Exited(101), "", ERROR);
        assert!(
            answer.contains("not shown: nothing\n") && answer.contains(ERROR),
            "{answer}"
        );
    }

    #[test]
    fn the_first_line_says_why_an_exit_0_is_no_proof() {
        let (_, _, answer) = check("make lint", CheckEnd::Exited(0), "fine\n", "");
        assert_eq!(
            answer.lines().next(),
            Some(
                "check unverified: make lint: the check itself exited 0; larch exits 80, because larch doesn't know its output from line 1 on; 4 s"
            )
        );
        // The bound of a long reason leaves both ends in place.
        let (reading, text) = read("make lint", "fine\n", "");
        let record = CheckRecord {
            why: "é".repeat(9_000),
            ..record("make lint", CheckEnd::Exited(0), &reading)
        };
        let answer = render(&record, &reading, "/run/checks/1", Some(&text));
        assert!(answer.len() <= ANSWER_BYTES);
        assert!(answer.lines().next().expect("a line").ends_with("; 4 s"));
    }

    /// Neither warnings nor other failures push the first or the final error
    /// out, nor does the progress after them.
    #[test]
    fn the_first_and_the_final_error_outlive_any_number_of_diagnostics() {
        let progress: String = many(3_000, |n| {
            format!("   Compiling package-{n} v0.1.0 (/repo)\n")
        });
        let warnings: String = many(2_500, |n| {
            format!("warning: odd thing {n}\n --> a.rs:{n}:1\n\n")
        });
        for (before, failures) in [
            ("", 2_500),
            (warnings.as_str(), 1),
            (&warnings, 3),
            (&warnings, 2_500),
        ] {
            let errors: String = many(failures, |n| {
                format!("error[E0308]: bad type {n}.\n --> b.rs:{n}:1\n\n")
            });
            let output = format!("{before}{errors}{progress}");
            let (_, _, answer) = check("cargo build", CheckEnd::Exited(101), "", &output);
            for n in [0, failures - 1] {
                assert!(
                    answer.contains(&format!("bad type {n}.\n --> b.rs:{n}:1\n")),
                    "{n} of {failures}\n{answer}"
                );
            }
            let shown = answer.matches("error[E0308]: ").count();
            let left = format!("failures not shown: {},", failures - shown);
            assert!(answer.contains(&left), "{left}\n{answer}");
        }
    }

    /// Nor does a wide final diagnostic vanish when the log's path is long.
    #[test]
    fn a_final_error_too_wide_for_its_share_is_cut_loudly() {
        let directory = format!("/{}", "d".repeat(849));
        let errors: String = many(2_100, |n| format!("error[E0308]: bad type {n}.\n\n"));
        let last = format!("error: the final word é{}", "w".repeat(900 - 24));
        assert_eq!(last.len(), 900);
        let progress: String = many(3_000, |n| {
            format!("   Compiling package-{n} v0.1.0 (/repo)\n")
        });
        let (reading, text) = read("cargo build", "", &format!("{errors}{last}\n\n{progress}"));
        let record = record("cargo build", CheckEnd::Exited(101), &reading);
        let answer = render(&record, &reading, &directory, Some(&text));
        assert!(answer.len() <= ANSWER_BYTES, "{}", answer.len());
        assert!(answer.contains("bad type 0.\n"), "{answer}");
        let cut = answer
            .lines()
            .find(|line| line.starts_with("error: the final word é"))
            .expect("the final error");
        assert!(
            cut.ends_with("w [… the rest of this line isn't shown]"),
            "{cut}"
        );
        // A line that is cut is not shown.
        let shown = answer.matches("bad type ").count();
        let left = format!("failures not shown: {},", 2_101 - shown);
        assert!(answer.contains(&left), "{left}\n{answer}");
    }

    #[test]
    fn records_that_may_be_the_launch_are_listed_within_the_limit() {
        let (reading, _) = read("cargo build", "", ERROR);
        let ended = record("cargo build", CheckEnd::Exited(101), &reading);
        let mut start = ended.start.clone();
        start.launch = Some("check-2".to_owned());
        let mut records = vec![
            (CheckState::Running(start), "/run/checks/900".to_owned()),
            (
                CheckState::Ended(Box::new(ended)),
                "/run/checks/899".to_owned(),
            ),
        ];
        let text = several(&records);
        assert!(text.starts_with("2 records are of this very check, "));
        assert!(
            text.ends_with("don't run it again on their word\n/run/checks/900: started 1970-01-01T00:00:00Z, launch check-2: still running\n/run/checks/899: started 1970-01-01T00:00:00Z: failed\n"),
            "{text}"
        );
        while records.len() < 900 {
            records.push(records[1].clone());
        }
        let text = several(&records);
        assert!(text.len() <= ANSWER_BYTES);
        let listed = text.matches("/run/checks/").count();
        assert!(text.ends_with(&format!("\nand {} older ones\n", 900 - listed)));
    }

    #[test]
    fn lines_left_out_for_a_key_are_counted_and_no_proof() {
        for (open, why) in [(false, "from line 1 on"), (true, "never ends")] {
            let mut reader = Reader::new(&command("cargo check"));
            let marker = "[7 lines left out]";
            reader.left_out(7, 1, marker.len() + 1, open);
            for (at, line) in (2..).zip(CHECKED.lines()) {
                reader.line(Stream::Stderr, line, at, at, line.len() + 1);
            }
            let reading = reader.finish();
            assert_eq!((reading.left_out, reading.failures()), (7, None));
            let record = record("cargo check", CheckEnd::Exited(0), &reading);
            assert_eq!(record.verdict, Verdict::Unverified);
            assert!(record.why.contains(why), "{}", record.why);
            let text = Text {
                lines: std::iter::once(marker)
                    .chain(CHECKED.lines())
                    .map(str::to_owned)
                    .collect(),
                stdout: 1,
            };
            let answer = render(&record, &reading, "/run/checks/1", Some(&text));
            assert!(
                answer.contains("\nnot shown: 7 lines that may be a private key's"),
                "{answer}"
            );
        }
    }

    #[test]
    fn a_checks_state_names_it_first_and_how_it_ended() {
        let (reading, _) = read("cargo test", &failing(1, 1), BUILT);
        let ended = record("cargo test", CheckEnd::Exited(101), &reading);
        let start = ended.start.clone();
        for (state, first) in [
            (
                CheckState::Ended(Box::new(ended)),
                "check failed: cargo test: the check itself exited 101; larch exits 101; 1 failed",
            ),
            (
                CheckState::Running(start.clone()),
                "check still running: cargo test; it has no result yet",
            ),
            (
                CheckState::Unfinished(start),
                "check without a result: cargo test; nothing of it runs any more",
            ),
        ] {
            let text = about(&state, "/run/checks/1");
            assert!(text.starts_with(first), "{text}");
            assert!(
                text.ends_with("log: /run/checks/1\nstarted 1970-01-01T00:00:00Z in /repo\n"),
                "{text}"
            );
        }
    }

    #[test]
    fn unknown_output_shows_its_start_and_end_and_an_unknown_count() {
        let mut output = "first words\n".to_owned();
        for line in 0..5_000 {
            output.push_str(&format!("line {line} é\n"));
        }
        output.push_str("last words\n");
        let (verdict, _, answer) = check("make lint", CheckEnd::Exited(2), &output, "");
        assert_eq!(verdict, Verdict::Failed);
        for part in [
            "first words\n",
            "last words\n",
            "failures not shown: unknown,",
        ] {
            assert!(answer.contains(part), "{part}\n{answer}");
        }
    }

    #[test]
    fn pages_give_every_line_once() {
        let output: Vec<String> = (1..=2_000).map(|line| format!("line {line}")).collect();
        let (_, text) = read(
            "make lint",
            &output[..1_500].join("\n"),
            &output[1_500..].join("\n"),
        );
        let (mut from, mut seen) = (1, Vec::new());
        while from <= 2_000 {
            let page = page(&text, from, "check failed\n", "/run/checks/1").expect("a page");
            assert!(page.starts_with("check failed\nlines "), "{page}");
            assert!(page.len() <= ANSWER_BYTES);
            let lines: Vec<String> = page
                .lines()
                .filter(|line| line.starts_with("line "))
                .map(str::to_owned)
                .collect();
            assert_ne!(lines.len(), 0, "{page}");
            from += lines.len() as u64;
            seen.extend(lines);
        }
        assert_eq!(seen, output);
        assert!(
            page(&text, 2_001, "", "/x")
                .expect("a page")
                .contains("the output has 2000")
        );
    }

    #[test]
    fn only_the_forms_of_a_supported_check_are_taken() {
        for words in [
            "cargo test --locked -p larch-core --lib checked_run:: -- --exact --skip slow --test-threads 4",
            "cargo clippy --workspace --all-targets -- -Dwarnings -W clippy::pedantic",
            "cargo check --features a,b/c --package=x@1.2.3",
            "cargo fmt --all -- --check",
            "pre-commit run --hook-stage manual agent-lint --all-files",
            "pre-commit run ruff --files a/b.py c.py --show-diff-on-failure",
            "pre-commit run --from-ref origin/main --to-ref HEAD",
            "agent-lint --pedantic .",
            "make rust-check",
        ] {
            command(words);
        }
        let long = |words: &[&str]| {
            words
                .iter()
                .map(|word| (*word).to_owned())
                .collect::<Vec<_>>()
        };
        let mut refused: Vec<Vec<String>> = [
            "sh -c ls",
            "cargo run",
            "cargo +nightly test",
            "/usr/bin/cargo test",
            "cargo test --config build.rustc-wrapper=/bin/x",
            "cargo test --manifest-path ../x/Cargo.toml",
            "cargo test --target-dir /x",
            "cargo test --no-run",
            "cargo test -- --list",
            "cargo test -- --nocapture",
            "cargo check -- -D warnings",
            "cargo clippy --fix",
            "cargo clippy -- -A warnings",
            "cargo build -j x",
            "cargo build -p",
            "cargo fmt",
            "cargo fmt --check -- --config-path /x",
            "pre-commit run -c other.yaml",
            "pre-commit run --config=other.yaml",
            "pre-commit run --files ../x",
            "pre-commit run --files /etc/passwd",
            "pre-commit run --files",
            "pre-commit install",
            "agent-lint --autofix",
            "agent-lint /x",
            "make",
            "make -k lint",
            "make lint test",
            "make lint SHELL=/bin/x",
            "make SHELL=/bin/x",
            "make -C /x",
            "make ../x",
        ]
        .iter()
        .map(|words| long(&words.split(' ').collect::<Vec<_>>()))
        .collect();
        refused.extend([
            long(&[]),
            long(&["cargo test -p x | tail"]),
            long(&["cargo", "test", "a; rm -rf x"]),
            long(&["make", "lint && x"]),
        ]);
        for words in refused {
            let why = CheckCommand::parse(&words).expect_err(&words.join(" "));
            assert_ne!(why, "");
        }
    }
}
