//! What `checks run` changes for an owner's checks (#10053), beside the calls
//! of a review (#9797): host calls, characters of output, and checks run again
//! with nothing changed between. `fixtures/checks-run.txt` lists each case.
//!
//! Through larch every number is measured, from the real command over a real
//! `make`. By hand the output is measured, and the host and the agent follow
//! two fixed rules, taken from #10053: the host shows a failed command's first
//! and last 5,000 characters and no path to the rest, and a check whose status
//! a pipe hid, or whose failure was cut, has to run again to be read.
#[cfg(test)]
mod checks_tests {
    use super::super::host_calls::{Caller, Form, HostCall, of_verb};
    use crate::checks_run_commands::{RunArguments, answer, page_of};
    use clap::Parser;
    use std::{
        fmt::Write as _,
        fs,
        path::Path,
        process::{Command, Stdio},
    };

    /// What the host shows of a failed command.
    const HOST_CHARS: usize = 10_000;
    /// The lines `| tail` leaves.
    const TAIL: usize = 5;
    /// The length of the step's path and of the checkout's. The answer names the
    /// first and shows less output the longer it is, and each page names both,
    /// so neither may follow the machine's.
    const PATH_LENGTH: usize = 160;
    /// What GNU make 4 names before the failed target, and make 3.81 doesn't.
    const MAKE_PLACE: &str = "Makefile:2: ";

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
        fs::write(repo.join("out"), output(case)).expect("output");
        let end = if case.failures == 0 {
            "echo RUST_CLIPPY_HOOK_RAN=true"
        } else {
            "exit 101"
        };
        fs::write(
            repo.join("Makefile"),
            format!("rust-check:\n\t@printf '%s\\n' RUST_CLIPPY_CHANGED_PATHS=a.rs RUST_CLIPPY_SELECTED_PACKAGES=x RUST_CLIPPY_SELECTED_TARGETS= 'RUST_CLIPPY_COMMAND=cargo clippy --locked'; cat out >&2; {end}\n"),
        )
        .expect("makefile");

        // By hand.
        let by_hand = Command::new("make") // lint-subprocess-via-runner: ok the check as an agent runs it by hand
            .arg("rust-check")
            .current_dir(&repo)
            .env_remove("MAKEFLAGS")
            .stdin(Stdio::null())
            .output()
            .expect("make");
        let raw = String::from_utf8([by_hand.stdout, by_hand.stderr].concat())
            .expect("text")
            .replace(MAKE_PLACE, "");
        assert_eq!(by_hand.status.success(), case.failures == 0);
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
        let (first, exit) =
            answer(&Line::try_parse_from(line).expect("line").run).expect("started");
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
            first.replace(MAKE_PLACE, "").len(),
            runs - 1,
            calls("checks run", 1 + pages),
            all.replace(MAKE_PLACE, "").len(),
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
        let _starts = larch_unit_test_starts::starting_programs();
        let rows: String = CASES.iter().map(row).collect();
        let listed: String = include_str!("fixtures/checks-run.txt")
            .lines()
            .filter(|line| !line.starts_with('#'))
            .fold(String::new(), |all, line| all + line + "\n");
        assert_eq!(rows, listed);
    }
}
