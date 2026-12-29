//! What `checks run` changes for an owner's checks (#10053), beside the calls
//! of a review (#9797): host calls, characters of output, and checks run again
//! with nothing changed between. `fixtures/checks-run.txt` lists each case.
//!
//! `make` is answered here: `tests/checks_run.rs` starts the real one and holds
//! how it ends. Through larch every number is measured. By hand the output is
//! measured, and the host and the agent follow two fixed rules, taken from
//! #10053: the host shows a failed command's first and last 5,000 characters
//! and no path to the rest, and a check whose status a pipe hid, or whose
//! failure was cut, has to run again to be read.
#[cfg(test)]
mod checks_tests {
    use super::super::host_calls::{Caller, Form, HostCall, of_verb};
    use crate::{
        checks_run_commands::{RunArguments, answer, page_of},
        programs::with_test_programs,
    };
    use clap::Parser;
    use larch_core::ProcessOutput;
    use larch_test_support::{AnsweringRunner, ProcessOutputBuilder};
    use std::{fmt::Write as _, fs, path::Path, sync::Arc};

    /// What the host shows of a failed command.
    const HOST_CHARS: usize = 10_000;
    /// The lines `| tail` leaves.
    const TAIL: usize = 5;
    /// The length of the step's path and of the checkout's. The answer names the
    /// first and shows less output the longer it is, and each page names both,
    /// so neither may follow the machine's.
    const PATH_LENGTH: usize = 160;

    #[derive(Parser)]
    struct Line {
        #[command(flatten)]
        run: RunArguments,
    }

    struct Case {
        name: &'static str,
        /// `Compiling` lines, then failures of three lines each.
        built: usize,
        failures: usize,
        /// By hand, the check is piped into `tail`.
        piped: bool,
    }

    const CASES: [Case; 5] = [
        Case {
            name: "a pass",
            built: 40,
            failures: 0,
            piped: false,
        },
        Case {
            name: "a pass, piped",
            built: 40,
            failures: 0,
            piped: true,
        },
        Case {
            name: "one failure",
            built: 5,
            failures: 1,
            piped: false,
        },
        Case {
            name: "one failure, piped",
            built: 5,
            failures: 1,
            piped: true,
        },
        Case {
            name: "300 failures",
            built: 40,
            failures: 300,
            piped: false,
        },
    ];

    /// What `make rust-check` ends with.
    fn made(case: &Case) -> ProcessOutput {
        let mut said =
            "RUST_CLIPPY_CHANGED_PATHS=a.rs\nRUST_CLIPPY_SELECTED_PACKAGES=x\nRUST_CLIPPY_SELECTED_TARGETS=\nRUST_CLIPPY_COMMAND=cargo clippy --locked\n"
                .to_owned();
        let mut errors = output(case);
        let ended = if case.failures == 0 {
            said.push_str("RUST_CLIPPY_HOOK_RAN=true\n");
            ProcessOutputBuilder::success()
        } else {
            errors.push_str("make: *** [rust-check] Error 101\n");
            ProcessOutputBuilder::failure(2)
        };
        ended.stdout(said).stderr(errors).build()
    }

    fn output(case: &Case) -> String {
        let mut text = String::new();
        for n in 0..case.built {
            let _ = writeln!(
                text,
                "    Checking some-package-{n} v1.0.0 (/work/crates/{n})"
            );
        }
        for n in 0..case.failures {
            let _ = writeln!(
                text,
                "error[E0308]: mismatched types in item {n}\n  --> src/lib.rs:{n}:5\n   | expected `u8`, found `String`\n"
            );
        }
        if case.failures == 0 {
            text.push_str("    Finished `dev` profile [unoptimized] target(s) in 9.10s\n");
        } else {
            let _ = writeln!(
                text,
                "error: could not compile `x` (lib) due to {} previous errors",
                case.failures
            );
        }
        text
    }

    /// One case's row, and what the checks show of how it ended.
    fn row(case: &Case) -> String {
        let home = tempfile::tempdir().expect("home"); // lint-tempfile-dir: ok a test's own directory
        let place = home.path().canonicalize().expect("real path");
        let padding = (PATH_LENGTH - 1)
            .checked_sub(place.as_os_str().len())
            .filter(|left| *left > 0)
            .expect("a temporary directory of a shorter path");
        let (repo, step) = (
            place.join("r".repeat(padding)),
            place.join("s".repeat(padding)),
        );
        for part in ["objects", "refs"] {
            fs::create_dir_all(repo.join(".git").join(part)).expect("repo");
        }
        fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").expect("HEAD");
        fs::create_dir_all(&step).expect("step");

        // By hand.
        let made = made(case);
        let raw = String::from_utf8([made.stdout(), made.stderr()].concat()).expect("text");
        let failed = case.failures > 0;
        let shown = if failed {
            raw.len().min(HOST_CHARS)
        } else {
            raw.len()
        };
        let tail: usize = raw
            .lines()
            .rev()
            .take(TAIL)
            .map(|line| line.len() + 1)
            .sum();
        let again = usize::from(case.piped || (failed && raw.len() > HOST_CHARS));
        let hand_chars = if case.piped {
            tail + shown
        } else {
            shown * (1 + again)
        };
        let hand_calls = calls("shell check", 1 + again);

        // Through larch, every line of the failures read.
        let (repo, step) = (repo.display().to_string(), step.display().to_string());
        let line = [
            "run",
            "--repo-root",
            &repo,
            "--tmpdir",
            &step,
            "--",
            "make",
            "rust-check",
        ];
        let answers = AnsweringRunner::new(move |asked| {
            (asked.line() == ["make", "rust-check"]).then(|| made.clone())
        });
        let line = Line::try_parse_from(line).expect("line");
        let (first, exit) =
            with_test_programs(Arc::new(answers), || answer(&line.run)).expect("started");
        assert_eq!(exit == 0, !failed, "{first}");
        assert!(first.len() <= 8_000, "{first}");
        // A failure is told by its first line, however the call ends.
        assert_eq!(first.starts_with("check failed: "), failed, "{first}");
        let first = in_no_time(&first, &step);
        // Then every line of an output that the answer didn't hold.
        let (mut all, mut pages) = (first.clone(), 0);
        if first.contains("; read on: ") {
            let mut from = Some(1);
            while let Some(line) = from {
                let page = page_of(Path::new(&format!("{step}/checks/1")), line).expect("a page");
                pages += 1;
                from = page
                    .lines()
                    .find(|line| line.starts_with("lines "))
                    .and_then(|head| head.split_once(" --from "))
                    .map(|(_, next)| next.parse().expect("a line"));
                all.push_str(&page);
            }
        }
        let runs = fs::read_dir(format!("{step}/checks"))
            .expect("checks")
            .filter(|entry| entry.as_ref().expect("entry").path().is_dir())
            .count();
        format!(
            "{}: {hand_calls} -> {} calls, {hand_chars} -> {} characters, {again} -> {} repeats; every line {} calls, {} characters\n",
            case.name,
            calls("checks run", 1),
            first.len(),
            runs - 1,
            calls("checks run", 1 + pages),
            all.len(),
        )
    }

    /// The answer of a check that took no whole second. The first line says how
    /// many it took, and a slow machine needs more digits for it.
    fn in_no_time(answer: &str, step: &str) -> String {
        record_no_time(&format!("{step}/checks/1/result.json"));
        no_time(answer)
    }

    fn no_time(answer: &str) -> String {
        let (first, rest) = answer.split_once('\n').expect("a first line");
        let is_time = |part: &&str| {
            part.strip_suffix(" s")
                .is_some_and(|seconds| seconds.parse::<u64>().is_ok())
        };
        let parts: Vec<&str> = first.split("; ").collect();
        assert_eq!(
            parts.iter().filter(|part| is_time(part)).count(),
            1,
            "{first}"
        );
        let parts = parts
            .iter()
            .map(|part| if is_time(part) { "0 s" } else { part });
        format!("{}\n{rest}", parts.collect::<Vec<_>>().join("; "))
    }

    /// The same for the check's record, of which each page of `checks show` tells.
    fn record_no_time(result: &str) {
        let record = fs::read_to_string(result).expect("result");
        let mut record: serde_json::Value = serde_json::from_str(&record).expect("a record");
        assert!(record["seconds"].is_u64(), "{record}");
        record["seconds"] = 0.into();
        fs::write(result, record.to_string()).expect("result");
    }

    #[test]
    fn a_slow_check_costs_what_a_quick_one_does() {
        for told in [
            "check passed: make x; 0 s; log /d\n",
            "check failed: make x; 0 s\nlog: /d\n",
        ] {
            for seconds in ["9", "10", "125"] {
                let slow = told.replace("0 s", &format!("{seconds} s"));
                assert_eq!(no_time(&slow), told);
            }
        }
    }

    fn calls(verb: &str, times: usize) -> usize {
        let calls: Vec<HostCall> = (0..times)
            .flat_map(|_| of_verb(Caller::Owner, verb))
            .collect();
        assert!(calls.iter().all(|call| call.form == Form::Command));
        calls.len()
    }

    #[test]
    fn checks_through_larch_cost_what_is_listed_and_repeat_nothing() {
        let rows: String = CASES.iter().map(row).collect();
        let listed: String = include_str!("fixtures/checks-run.txt")
            .lines()
            .filter(|line| !line.starts_with('#'))
            .fold(String::new(), |all, line| all + line + "\n");
        assert_eq!(rows, listed);
    }
}
