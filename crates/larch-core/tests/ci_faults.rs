//! The fault reader over pieces of real logs of this repository's CI, and over made ones
//! for the forms that no recent red run had.

use larch_core::{Fault, FaultKind, JobFaults, read_job_faults};

const END: &str = "Cleaning up orphan processes";
/// In parts, since the scan for secrets reads this file too.
const BEGIN: &str = concat!("-----BEGIN ", "PRIVATE KEY-----");
const LAST: &str = concat!("-----END ", "PRIVATE KEY-----");
const EXIT: &str = "##[error]Process completed with exit code 1.";

/// A GitHub log of one step that printed `output` and failed.
fn github(output: &str) -> JobFaults {
    read_job_faults(&format!(
        "##[group]Run make x\nmake x\n##[endgroup]\n{output}\n{EXIT}\n{END}\n"
    ))
}

/// Kind, name, place and message of each fault, when nothing is left unread.
fn rows(found: &JobFaults) -> Vec<[&str; 4]> {
    assert_eq!(found.unread, []);
    faults(found)
}

fn faults(found: &JobFaults) -> Vec<[&str; 4]> {
    let row = |fault: &Fault| fault.kind.as_str();
    found
        .faults
        .iter()
        .map(|fault| [row(fault), &fault.name, &fault.place, &fault.message])
        .collect()
}

/// The one reason why something is unread.
fn why(found: &JobFaults) -> &str {
    assert_eq!(found.unread.len(), 1, "{found:?}");
    assert_ne!(found.unread[0].end, [""; 0]);
    &found.unread[0].why
}

#[test]
fn real_logs_give_every_fault_once() {
    let nextest = read_job_faults(include_str!("fixtures/ci-faults/nextest.log"));
    assert_eq!(
        rows(&nextest),
        [
            [
                "test",
                "larch-cli::integration ci_workflow_contract::main_from_nothing_checks_the_plain_larch_too",
                "crates/larch-cli/tests/ci_workflow_contract.rs:2532:5",
                r#"assertion failed: prompts.contains("      - name: Run the harness of prompts and documents\n        run: make test-prompt-text\n")"#,
            ],
            [
                "test",
                "larch-cli::integration ci_workflow_contract::rust_dependency_cache_consumers_match_the_published_profile",
                "crates/larch-cli/tests/ci_workflow_contract.rs:1133:5",
                r#"assertion `left == right` failed | left: ["rust-lint", "rust-lint", "build", "prompt-text"] | right: ["rust-lint", "build", "prompt-text", "rust-lint"]"#,
            ],
        ]
    );
    assert_eq!(nextest.faults[0].step, "Run this shard's tests");

    // The step checked twice, so its log has each fault twice.
    let clippy = include_str!("fixtures/ci-faults/clippy.log");
    assert_eq!(
        rows(&read_job_faults(clippy)),
        [
            [
                "lint",
                "clippy::assert-is-empty",
                "crates/larch-cli/tests/ci_workflow_contract.rs:2636:5",
                "used `assert!` to check that a value is not empty",
            ],
            [
                "lint",
                "clippy::format-push-string",
                "crates/larch-cli/tests/ci_workflow_contract.rs:2640:9",
                "`format!(..)` appended to existing `String`",
            ],
        ]
    );
    let compile = read_job_faults(include_str!("fixtures/ci-faults/compile.log"));
    let lines = ["932:5", "934:5", "942:5"]
        .map(|line| format!("crates/larch-cli/tests/ci_workflow_contract.rs:{line}"));
    let message = "cannot find function `executable` in this scope";
    let row = |place| ["compile", "E0425", place, message];
    assert_eq!(rows(&compile), lines.each_ref().map(|place| row(place)));
}

#[test]
fn real_logs_of_the_linters_give_each_row() {
    let policy = read_job_faults(include_str!("fixtures/ci-faults/policy.log"));
    let inventory = "docs/git-operation-inventory.md:1";
    assert_eq!(
        rows(&policy),
        [
            [
                "policy",
                "",
                ".github/workflows/after-merge.yaml:261",
                "developer tooling spawns git; a Rust crate already provides this capability",
            ],
            [
                "policy",
                "",
                inventory,
                "Git operation has no current typed owner: .github/workflows/after-merge.yaml",
            ],
            [
                "policy",
                "",
                inventory,
                "production Git surface is missing from the matrix: .github/workflows/after-merge.yaml\tlater-domain\t#7685\tmerge-base",
            ],
        ]
    );
    let hooks = read_job_faults(include_str!("fixtures/ci-faults/pre-commit.log"));
    let found: Vec<_> = rows(&hooks).iter().map(|row| [row[1], row[2]]).collect();
    assert_eq!(
        found,
        [
            ["markdownlint", "docs/implement-epic.md:590:682"],
            ["markdownlint", "docs/implement-epic.md:2754:268"],
        ]
    );
    assert!(hooks.faults.iter().all(|fault| fault.kind == FaultKind::Hook));
    let shell = read_job_faults(include_str!("fixtures/ci-faults/shellcheck.log"));
    let script = "crates/larch-test-support/isolation/run-test.sh";
    assert_eq!(
        rows(&shell),
        [
            [
                "lint",
                "SC2178",
                &format!("{script}:178:1"),
                "Variable was used as an array but is now assigned a string.",
            ],
            [
                "lint",
                "SC2128",
                &format!("{script}:184:11"),
                "Expanding an array without an index only gives the first element.",
            ],
        ]
    );
    let agent = read_job_faults(include_str!("fixtures/ci-faults/agent-lint.log"));
    assert_eq!(rows(&agent).len(), 4);
    assert_eq!(agent.faults[0].name, "S062/skill-closure-large");
    let gate = read_job_faults(include_str!("fixtures/ci-faults/gate.log"));
    let message = "rust-full shard result=failure";
    assert_eq!(rows(&gate), [["gate", "rust-full shard", "", message]]);
}

#[test]
fn a_form_that_is_not_known_gives_the_raw_end() {
    let unknown = read_job_faults(include_str!("fixtures/ci-faults/unknown.log"));
    assert_eq!(unknown.faults, []);
    assert_eq!(why(&unknown), "no known form of a fault");
    let end = &unknown.unread[0].end;
    let last = "test_data/git/whole-run.txt differs: run `make store-whole-run-git`";
    assert_eq!(end[end.len() - 2], last);

    let long = github(&"output\n".repeat(200));
    assert_eq!(
        why(&long),
        "no known form of a fault; the last 80 of 202 lines follow"
    );
    assert_eq!(long.unread[0].end.len(), 80);
    // The words of a step can be the sum of rows that it printed.
    let own = github("row 1\n##[error]2 rows are wrong");
    assert_eq!(faults(&own), [["other", "", "", "2 rows are wrong"]]);
    assert_eq!(why(&own), "only the step's own error line is understood");
    let link = github("   Compiling a v1\nerror: could not compile `a` (lib)");
    assert_eq!(
        why(&link),
        "a crate didn't compile, and no error has a known form"
    );
}

#[test]
fn a_log_that_is_cut_off_does_not_look_complete() {
    let policy = include_str!("fixtures/ci-faults/policy.log");
    let cut = &policy[..policy.find("##[error]").expect("an error")];
    let found = read_job_faults(cut);
    assert_eq!(found.faults, []);
    assert_eq!(why(&found), "the log stops before the end of the job");
    let without_end = policy.replace(END, "");
    let found = read_job_faults(&without_end);
    assert_eq!(found.faults.len(), 3);
    assert_eq!(why(&found), "the log stops before the end of the job");
    for log in ["", "output\n"] {
        let why = &read_job_faults(log).unread[0].why;
        assert_eq!(why, "the log stops before the end of the job");
    }

    let canceled = "a.rs:1: x\n##[error]The operation was canceled.\n";
    let found = read_job_faults(&format!("{canceled}{END}\n"));
    assert_eq!(found.faults.len(), 1);
    assert_eq!(
        why(&found),
        "the runner stopped the step: The operation was canceled."
    );
    let green = read_job_faults(&format!("all well\n{END}\n"));
    assert_eq!(why(&green), "no step of the log ends with an error");
}

#[test]
fn hundreds_of_failed_tests_all_have_a_name() {
    use std::fmt::Write as _;
    let mut output = String::new();
    let mut list = String::new();
    for test in 0..300 {
        let row = format!("        FAIL [   0.1s] ({test:3}/900) a::integration t::n{test}\n");
        write!(output, "{row}  stderr ───\n\n    thread 't' (1) panicked at a.rs:{test}:1:\n    no {test}\n\n").unwrap();
        list += &row;
    }
    // One of them prints what looks like a summary.
    output += "         Summary [ 0.1s] 1 tests run: 0 passed, 1 failed\n            FAIL [ 0.1s] (1/1) a printed\n";
    let summary = |failed| format!("     Summary [   9.0s] 900 tests run: 590 passed, {failed}\n");
    let whole = github(&format!("{output}{}{list}", summary("300 failed")));
    let found = rows(&whole);
    assert_eq!(found.len(), 300);
    let end = ["test", "a::integration t::n299", "a.rs:299:1", "no 299"];
    assert_eq!(found[299], end);

    let some = github(&format!(
        "{output}{}{list}warning: 7/900 tests were not run due to test failure\n",
        summary("300 failed, 10 timed out")
    ));
    assert_eq!(some.faults.len(), 300);
    assert!(
        why(&some).starts_with(
            "7/900 tests were not run; 310 tests failed, and 300 have a name; the last 80 of"
        ),
        "{}",
        why(&some)
    );
}

#[test]
fn a_test_without_a_panic_and_a_killed_one_have_a_name() {
    let found = github(concat!(
        "        PASS [   0.1s] (1/3) a t::ok\n",
        "     SIGABRT [   0.1s] (2/3) a t::aborts\n  stderr ───\n    out of memory\n\n",
        "     TIMEOUT [   9.1s] (3/3) a t::hangs\n────────\n",
        "     Summary [   9.1s] 3 tests run: 1 passed, 1 failed, 1 timed out, 0 skipped\n",
        "     SIGABRT [   0.1s] (2/3) a t::aborts\n",
        "     TIMEOUT [   9.1s] (3/3) a t::hangs\nerror: test run failed",
    ));
    assert_eq!(
        rows(&found),
        [
            ["test", "a t::aborts", "", "out of memory"],
            ["test", "a t::hangs", "", ""],
        ]
    );
}

#[test]
fn cargo_test_and_shell_harnesses_name_what_failed() {
    let cargo = concat!(
        "running 2 tests\ntest t::one ... FAILED\ntest src/lib.rs - doc (line 3) ... FAILED\n\n",
        "failures:\n\n---- t::one stdout ----\n\nthread 't::one' (7) panicked at src/a.rs:5:9:\nno\n",
        "note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n\n",
        "---- src/lib.rs - doc (line 3) stdout ----\nerror[E0425]: no `x`\n\n",
        "failures:\n    src/lib.rs - doc (line 3)\n    t::one\n\ntest result: FAILED. 0 passed; 2 failed; 0 ignored\n",
    );
    let tests = [
        ["test", "t::one", "src/a.rs:5:9", "no"],
        [
            "test",
            "src/lib.rs - doc (line 3)",
            "",
            "error[E0425]: no `x`",
        ],
    ];
    assert_eq!(rows(&github(cargo)), tests);
    let missing = cargo.replace("test t::one ... FAILED\n", "");
    let missing = github(&missing.replace("    t::one\n", ""));
    assert_eq!(missing.faults.len(), 1);
    assert_eq!(why(&missing), "2 tests failed, and 1 have a name");

    let harnesses = github(&format!(
        concat!(
            "ok: 3\nLARCH_HARNESS_TIMING\ttest-good\t0.10s\n",
            "ok: 1\nFAIL: a.sh:4: no output\nLARCH_HARNESS_TIMING\ttest-bad\t0.20s\n",
            "make: *** [Makefile:315: test-bad] Error 1\n",
            "{}make: *** [Makefile:320: test-cargo] Error 101\n",
            "make: Target 'test-harnesses-1' not remade because of errors.\n",
        ),
        cargo
    ));
    let bad = ["harness", "test-bad", "", "FAIL: a.sh:4: no output"];
    assert_eq!(rows(&harnesses), [bad, tests[0], tests[1]]);

    let several = github(concat!(
        "PASS: one\nFAIL: case1: rc=1\nFAIL: case2: rc=2\nResults: 1 passed, 2 failed\n",
        "LARCH_HARNESS_TIMING\ttest-x\t0.20s\nmake: *** [Makefile:1: test-x] Error 1\n",
        "odd\nLARCH_HARNESS_TIMING\ttest-y\t0.20s\nmake: *** [Makefile:2: test-y] Error 1",
    ));
    assert_eq!(
        faults(&several),
        [
            ["harness", "test-x", "", "FAIL: case1: rc=1"],
            ["harness", "test-x", "", "FAIL: case2: rc=2"],
            ["harness", "test-y", "", "odd"],
        ]
    );
    assert_eq!(
        why(&several),
        "the harness test-y names no failure in a known form"
    );
}

/// What a test prints can look like a result, and isn't one.
#[test]
fn the_output_of_a_test_names_no_failure() {
    let inner = "running 1 test\ntest imaginary ... FAILED\n\nfailures:\n\nfailures:\n    imaginary\n\n\
                 test result: FAILED. 0 passed; 1 failed; 0 ignored\nerror: made up\nx.rs:1: made up\n";
    let cargo = format!(
        "running 1 test\ntest real ... FAILED\n\nfailures:\n\n---- real stdout ----\n{inner}\n\
         failures:\n    real\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored\n"
    );
    let found = rows(&github(&cargo)).len();
    assert_eq!(found, 1, "{cargo}");
    let indented = format!("    {}\n", inner.trim_end().replace('\n', "\n    "));
    let row = "        FAIL [   0.1s] (1/1) a real";
    let nextest = format!(
        "{row}\n{indented}         Summary [ 1.0s] 1 test run: 0 passed, 1 failed\n            FAIL [ 0.1s] (1/1) a imaginary\n\
         ────────────\n     Summary [   1.0s] 1 test run: 0 passed, 1 failed\n{row}\nerror: test run failed"
    );
    let found = github(&nextest);
    assert_eq!(rows(&found).len(), 1);
    assert_eq!(found.faults[0].name, "a real");
}

#[test]
fn the_whole_output_of_an_unread_step_can_be_kept() {
    let token = format!("ghp_{}", "a".repeat(36));
    let rows = "bad thing\n".repeat(400);
    let found = github(&format!("{token}\n{rows}"));
    assert_eq!(found.unread[0].end.len(), 80);
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("step.log");
    let step = &found.unread[0];
    let whole = step.keep(&file, root.path(), 1_000_000).unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.starts_with("Run make x\n"));
    assert!(text.contains(&rows) && !text.contains(&token));
    assert_eq!((whole.lines, whole.is_whole()), (text.lines().count(), true));
    assert!(!whole.pointer("x/step.log").contains("not whole"));

    // A part says so itself, in its first line.
    let part = step.keep(&file, root.path(), 1000).unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.starts_with("[larch: this output is not whole: its last "));
    assert_eq!(part.lines, text.lines().count() - 1);
    assert_eq!(part.lines + part.left_out, whole.lines);
    assert!(part.pointer("x/step.log").ends_with(" lines are left out"));
    assert!(step.keep(&file, &root.path().join("other"), 1000).is_err());
}

#[test]
fn a_warning_after_the_end_of_a_job_is_no_cut() {
    let log = format!(
        "##[group]Run make x\nmake x\n##[endgroup]\na.rs:1: too long\n{EXIT}\n{END}\n##[warning]Node.js 20 is deprecated.\n"
    );
    assert_eq!(rows(&read_job_faults(&log)).len(), 1);
}

#[test]
fn a_log_that_its_forge_cut_is_never_whole() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("step.log");
    let ended = "Job's log exceeded limit of 4194304 bytes.\nJob execution will continue but no more output will be collected.\n";
    for log in [
        "##[group]Run make x\n##[endgroup]\na.rs:1: too long\n".to_owned(),
        format!("section_start:1:step_script\na.rs:1: too long\n{ended}ERROR: Job failed: exit code 1\n"),
    ] {
        let found = read_job_faults(&log);
        let unread = found.unread.last().unwrap();
        let kept = unread.keep(&file, root.path(), 1_000_000).unwrap();
        assert!(!kept.is_whole());
        let text = std::fs::read_to_string(&file).unwrap();
        let first = "[larch: this output is not whole: the log itself lacks a part, of unknown size]\n";
        assert!(text.starts_with(first), "{text}");
    }
}

#[test]
fn a_harness_of_another_project_is_not_read_in_full() {
    let found = github(concat!(
        "--- FAIL: TestParse (0.00s)\n    parse_test.go:12: got 1, want 2\n",
        "FAIL\nFAIL\texample.com/parse\t0.004s\nFAIL\n",
        "make: *** [Makefile:9: test-go] Error 1",
    ));
    assert!(why(&found).contains("the output of test-go can have more"));
    assert!(found.unread[0].whole.contains("TestParse"));
}

#[test]
fn an_unknown_error_beside_a_fault_is_said() {
    for line in [
        "tool: fatal: repository not found",
        "src/a.ts(3,4): error TS2322: Type 'string' is not assignable",
        "npm ERR! code ELIFECYCLE",
        "npm error code ERESOLVE",
        "sh: 1: eslint: not found",
        "[ERROR] Failed to execute goal",
        "panic: runtime error: index out of range",
        "curl: (22) The requested URL returned an error",
        "ValueError: no such key",
        "--- FAIL: TestParse (0.00s)",
        "FAILED tests/test_a.py::test_b - assert 1 == 2",
        "Traceback (most recent call last):",
        "x.sh: line 3: jq: command not found",
        "thread 'main' panicked at src/main.rs:3:5",
        "make: *** [Makefile:9: docs] Error 2",
    ] {
        let found = github(&format!(
            "Diff in a.rs:5:\n-x\n+y\nmake: *** [Makefile:3: format] Error 1\nBuilding docs\n{line}"
        ));
        assert_eq!(faults(&found).len(), 1, "{line}");
        assert!(why(&found).starts_with("beside the faults"), "{line}");
        assert_eq!(found.unread[0].end, [line]);
    }
}

#[test]
fn nothing_hides_an_unknown_error() {
    // A target without any output.
    let make = "Diff in a.rs:5:\n-x\n+y\nmake: *** [Makefile:3: format] Error 1\nmake: *** [Makefile:9: docs] Error 2";
    // A hook, and a compiler's block.
    let hook = "Check words....Failed\n- hook id: words\n- exit code: 1\n\na.rs:1: bad\nValueError: missing key";
    let block = "error[E0425]: cannot find value `x`\n  --> a.rs:1:2\nValueError: missing key";
    // A fault is that of one target alone, and each target of an inner `make` counts.
    let shared = "make: *** [Makefile:9: docs] Error 2\nDiff in a.rs:5:\n-x\n+y\nmake: *** [Makefile:3: format] Error 1";
    let inner = "Diff in a.rs:5:\n-x\n+y\nmake[1]: *** [Makefile:3: format] Error 1\nmake[1]: *** [Makefile:9: docs] Error 2";
    for output in [make, hook, block, shared, inner] {
        let found = github(output);
        assert_eq!(faults(&found).len(), 1, "{output}");
        assert!(why(&found).contains("look like an error"), "{found:?}");
        let whole = &found.unread[0].whole;
        assert!(output.lines().all(|line| whole.contains(line)), "{found:?}");
    }
    // A group of the program that starts like the header of a step.
    let found = github("before\n##[group]Run tests\n  FAIL src/a.test.js\n##[endgroup]\nafter");
    let whole = "Run make x\nbefore\n##[group]Run tests\n  FAIL src/a.test.js\n##[endgroup]\nafter\n";
    assert!(found.unread[0].whole.starts_with(whole), "{found:?}");
}

#[test]
fn what_tells_of_a_known_fault_is_no_unknown_error() {
    let found = github(concat!(
        "warning: failed to connect to jobserver from environment variable\n",
        "  Downloaded gix-error v0.5.3\n",
        "PASS: ERROR is not written to the output\n",
        "error[E0425]: cannot find value `x`\n  --> a.rs:1:2\n\n",
        "For more information about this error, try `rustc --explain E0425`.\n",
        "error: could not compile `larch-core` (lib) due to 1 previous error\n",
        "warning: build failed, waiting for other jobs to finish...\n",
        "src/foo.c:12:4: error: expected expression\n",
        "make[1]: *** [Makefile:7: foo.o] Error 1\nmake[1]: Leaving directory 'src'\nmake: *** [Makefile:2: all] Error 2\n",
        // Two streams: the line of `make` can come before the output of its target.
        "make: *** [Makefile:119: rust-fmt] Error 1\n",
        "Diff in a.rs:5:\n-x\n+y",
    ));
    assert_eq!(rows(&found).len(), 3);
}

/// The coverage build prints the logs of several checks one after the other.
#[test]
fn one_program_hides_no_fault_of_another() {
    let run = |test: &str| {
        let row = format!("        FAIL [   0.1s] (1/1) a {test}");
        format!("{row}\n     Summary [   1.0s] 1 test run: 0 passed, 1 failed\n{row}\nerror: test run failed\n")
    };
    let found = github(&format!(
        "{}{}   Compiling b v1\nerror[E0425]: no `x`\n --> b.rs:1:2\n\nlarch 61.4.0\na.md:1: no owner",
        run("first"),
        run("second")
    ));
    assert_eq!(
        rows(&found),
        [
            ["test", "a first", "", ""],
            ["test", "a second", "", ""],
            ["compile", "E0425", "b.rs:1:2", "no `x`"],
            ["policy", "", "a.md:1", "no owner"],
        ]
    );
    let twice = "        FAIL [   0.1s] (1/2) a first\n";
    let summary = "     Summary [   1.0s] 2 tests run: 0 passed, 2 failed\n";
    let found = github(&format!("{summary}{twice}{twice}"));
    assert_eq!(why(&found), "2 tests failed, and 1 have a name");
    let found = github(twice);
    assert_eq!(found.faults.len(), 1);
    assert_eq!(why(&found), "a run of tests has no summary");
}

#[test]
fn only_the_words_of_a_gate_make_a_gate() {
    let build = github("##[error]the build of larch ended with cancelled");
    let message = "the build of larch ended with cancelled";
    assert_eq!(rows(&build), [["gate", "larch", "", message]]);
    let own = github("two columns differ\n##[error]rust-full shard result=failure");
    assert_eq!(own.faults[0].kind, FaultKind::Other);
    let words = "schema validation ended with failure";
    let other = github(&format!("##[error]{words}"));
    assert_eq!(rows(&other), [["other", "", "", words]]);
}

#[test]
fn every_failed_step_and_hook_counts() {
    let step = |name: &str, output: &str, conclusion: &str| {
        format!(
            "##[start-action display={name};id=__run]\n##[group]Run x\n##[endgroup]\n{output}\n{EXIT}\n\
             ##[end-action id=__run;outcome=failure;conclusion={conclusion};duration_ms=1]\n"
        )
    };
    let log = [
        step("policy", "larch 1.2.3\na.rs:1: one", "failure"),
        step("may fail", "b.rs:1: two", "success"),
        step("format", "Diff in /home/runner/work/r/r/crates/c.rs:3:", "failure"),
    ]
    .concat()
        // GitHub's word on a step counts, not only its error line.
        .replacen(EXIT, "", 1);
    let found = read_job_faults(&format!("{log}{END}\n"));
    let format = "not formatted as `cargo fmt` does it";
    assert_eq!(
        rows(&found),
        [
            ["policy", "", "a.rs:1", "one"],
            ["lint", "rustfmt", "crates/c.rs:3", format],
        ]
    );
    assert_eq!(found.faults[1].step, "format");

    let hooks = github(concat!(
        "Lint A......(no files to check)Skipped\nLint B.........Failed\n- hook id: b\n- exit code: 1\n",
        "- files were modified by this hook\n\nLint C.........Failed\n- hook id: c\n- exit code: 2\n\nodd\n",
        "Lint D.........Passed\nmake: *** [Makefile:185: lint-only] Error 1",
    ));
    let changed = "files were modified by this hook";
    assert_eq!(faults(&hooks), [["hook", "b", "", changed]]);
    assert_eq!(why(&hooks), "no known form in the hook c");
}

#[test]
fn warnings_count_when_cargo_denies_them() {
    let warnings = concat!(
        "    Checking a v1\nwarning: failed to connect to jobserver\n",
        "warning: unused variable: `y`\n --> a/src/lib.rs:1:13\n  |\n",
        "  = note: `#[warn(unused_variables)]` on by default\n\n",
    );
    let denied = "error: `a` (lib) generated 1 warning\n\
                  error: warnings are denied by `build.warnings` configuration";
    let found = github(&format!("{warnings}{denied}"));
    let row = ["lint", "", "a/src/lib.rs:1:13", "unused variable: `y`"];
    assert_eq!(rows(&found), [row]);
    let other = github(&format!("{warnings}error: could not find `Cargo.toml`"));
    let row = ["compile", "", "", "could not find `Cargo.toml`"];
    assert_eq!(rows(&other), [row]);
}

/// The same programs in a GitLab trace: sections, colours and no `##[error]`.
#[test]
fn a_gitlab_trace_gives_the_same_faults() {
    let trace = |script: &str, end: &str| {
        format!(
            "Running with gitlab-runner 18.1.0\n\
             section_start:1:get_sources\r\x1b[0K\x1b[36;1mGetting source from Git repository\x1b[0;m\n\
             section_end:2:get_sources\r\x1b[0K\n\
             section_start:2:step_script\r\x1b[0K\x1b[36;1mExecuting \"step_script\"\x1b[0;m\n\
             \x1b[32;1m$ make check\x1b[0;m\n{script}\n\
             section_end:9:step_script\r\x1b[0Ksection_start:9:after_script\r\x1b[0KRunning after_script\n\
             c.rs:9: not a fault\nsection_end:9:after_script\r\x1b[0K\n{end}\n"
        )
    };
    let failed = "\x1b[31;1mERROR: Job failed: exit code 1\n\x1b[0;m";
    let test = "     Summary [ 1.0s] 2 tests run: 1 passed, 1 failed\n\x1b[31m        FAIL\x1b[0m [ 0.1s] (1/2) a t::x";
    let found = read_job_faults(&trace(test, failed));
    assert_eq!(rows(&found), [["test", "a t::x", "", ""]]);
    assert_eq!(found.faults[0].step, "step_script");
    // The script can fold a part of its own output.
    let folded = "section_start:3:lints[collapsed=true]\r\x1b[0KLints\n\
                  error: unused\n   --> a.rs:1:2\n   = note: `-D unused` implied by `-D warnings`\n\
                  section_end:4:lints\r\x1b[0K";
    let found = read_job_faults(&trace(folded, failed));
    assert_eq!(rows(&found), [["lint", "unused", "a.rs:1:2", "unused"]]);

    let odd = read_job_faults(&trace("odd", failed));
    assert_eq!(why(&odd), "no known form of a fault");
    assert!(odd.unread[0].end.contains(&"odd".to_owned()));
    let hung = "ERROR: Job failed: execution took longer than 1h0m0s seconds";
    let hung = read_job_faults(&trace(test, hung));
    assert_eq!(hung.faults.len(), 1);
    assert_eq!(why(&hung), "the runner ended the job, not its script");
    let cut = read_job_faults(&trace(test, ""));
    assert_eq!(why(&cut), "the log stops before the end of the job");
    let green = read_job_faults(&trace("ok", "Job succeeded"));
    assert_eq!(why(&green), "the log says that the job succeeded");
    // Newer runners write a time and a stream before each line.
    // The words of one forge in a log of the other.
    let github = github("section_start:1:x\nERROR: Job failed: exit code 1\na.rs:1: one");
    assert_eq!(github.faults.len(), 1);
    let timed = "2026-12-30T10:00:00.000000Z 01O section_start:2:step_script\r\x1b[0KRun\n\
                 2026-12-30T10:00:00.000000Z 01O a.rs:1: one\n\
                 2026-12-30T10:00:00.000000Z 00O ERROR: Job failed: exit code 1\n";
    let timed = read_job_faults(timed);
    assert_eq!(faults(&timed), [["lint", "", "a.rs:1", "one"]]);
}

#[test]
fn text_is_redacted_and_a_cut_is_told() {
    let token = format!("ghp_{}", "a".repeat(36));
    let long = "x".repeat(600);
    let found = github(&format!("a.rs:1: {token}\nb.rs:2: {long}"));
    assert!(!format!("{found:?}").contains(&token));
    let message = &found.faults[1].message;
    assert_eq!(
        *message,
        format!("{}… (100 more characters)", "x".repeat(500))
    );
    let two = github(&format!("a.rs:1: {long}A\na.rs:1: {long}B"));
    assert_eq!(rows(&two).len(), 2);
    let step = format!("##[start-action display=Deploy {token};id=x]\nodd\n{EXIT}\n");
    assert!(!format!("{:?}", read_job_faults(&step)).contains(&token));
    let body = "TUlJRXZRSUJBREFOQmdrcWhraUc5dzBCQVFFRkFBU0NCS2N3Z2dTakFnRUFBb0lCQVFD";
    let key = github(&format!("{BEGIN}\n{body}"));
    assert!(!format!("{key:?}").contains(body));
    let key = format!("{BEGIN}\n{}", format!("{body}\n").repeat(90));
    assert!(!format!("{:?}", read_job_faults(&key)).contains(body));
}

#[test]
fn each_kind_has_a_text_of_its_own() {
    let texts = [
        "test", "harness", "compile", "lint", "policy", "hook", "gate", "other",
    ];
    for text in texts {
        assert_eq!(FaultKind::parse(text).map(FaultKind::as_str), Some(text));
    }
    assert_eq!(FaultKind::parse("tests"), None);
}

const RUN: &str = " Nextest run ID 1 with nextest profile: ci\n";

/// A program that died has no result, and doesn't get that of the next one.
#[test]
fn a_run_that_was_ended_borrows_nothing_from_the_next() {
    let found = github(concat!(
        "running 1 test\ntest hangs ...\nerror: test failed, to rerun pass `--test broken`\n",
        "running 1 test\ntest healthy ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored\n",
        "Diff in src/lib.rs:4:\n-a.rs:1: x\n+b\n",
    ));
    let format = "not formatted as `cargo fmt` does it";
    let row = ["lint", "rustfmt", "src/lib.rs:4", format];
    assert_eq!(faults(&found), [row]);
    assert_eq!(why(&found), "a test program has no result");

    let first = "        FAIL [   0.1s] (1/2) a first\n";
    let second = "        FAIL [   0.1s] (1/1) b second\n";
    let found = github(&format!(
        "{RUN}{first}{RUN}{second}     Summary [   0.2s] 1 test run: 0 passed, 1 failed\n{second}"
    ));
    let rows = [["test", "a first", "", ""], ["test", "b second", "", ""]];
    assert_eq!(faults(&found), rows);
    assert_eq!(why(&found), "a run of tests has no summary");

    let twice = concat!(
        "running 2 tests\ntest a ... FAILED\ntest a ... FAILED\n\nfailures:\n\nfailures:\n    a\n    b\n\n",
        "test result: FAILED. 0 passed; 2 failed; 0 ignored",
    );
    assert_eq!(faults(&github(twice)).len(), 2);
    let short = twice.replace("    b\n", "");
    assert_eq!(why(&github(&short)), "2 tests failed, and 1 have a name");
}

#[test]
fn a_harness_keeps_what_it_says_under_a_failure() {
    let found = github(concat!(
        "error: cannot find `y`\n --> c.rs:1:2\n\nFAIL: x differs\n  first case\n  second case\nLARCH_HARNESS_TIMING\tstep-7a-bash-harness\t0.2s\n",
        "make: *** [Makefile:6: step-7a-bash-harness] Error 1\nDATABASE ERROR no connection\n",
        "error[E0425]: no `x`\n --> b.rs:1:2\n\ndocs/a.md:17:3 error MD001 Heading levels",
    ));
    let message = "FAIL: x differs | first case | second case";
    assert_eq!(
        rows(&found),
        [
            ["compile", "", "c.rs:1:2", "cannot find `y`"],
            ["harness", "step-7a-bash-harness", "", message],
            ["compile", "E0425", "b.rs:1:2", "no `x`"],
            ["lint", "", "docs/a.md:17:3", "error MD001 Heading levels"],
        ]
    );
}

#[test]
fn a_hook_takes_only_its_own_output() {
    let found = github(concat!(
        "Rust tests.........Failed\n- hook id: tests\n- exit code: 1\n\nrunning 1 test\ntest real ... FAILED\n\n",
        "failures:\n\n---- real stdout ----\nx.rs:1: imaginary\n     Summary [   0.1s] 1 test run: 0 passed, 1 failed\n",
        "        FAIL [   0.1s] (1/1) a imaginary\n\nfailures:\n    real\n\n",
        "test result: FAILED. 0 passed; 1 failed; 0 ignored\n\nJSON.........Passed\n",
        "error[E0425]: no `x`\n --> b.rs:1:2",
    ));
    let found: Vec<_> = rows(&found).iter().map(|row| [row[0], row[1]]).collect();
    assert_eq!(found, [["test", "real"], ["compile", "E0425"]]);
}

#[test]
fn a_cancelled_step_keeps_its_faults_and_says_so() {
    let step = |output: &str, conclusion: &str| {
        format!(
            "##[start-action display=x;id=a]\n{output}\n\
             ##[end-action id=a;outcome={conclusion};conclusion={conclusion};duration_ms=1]\n"
        )
    };
    let compile = "error[E0425]: no `x`\n --> a.rs:1:2\n";
    let log = format!(
        "{}{}{END}\n",
        step(compile, "cancelled"),
        step("Diff in b.rs:3:", "failure")
    );
    let found = read_job_faults(&log);
    assert_eq!(found.faults.len(), 2);
    assert_eq!(why(&found), "the step was cancelled");
}

#[test]
fn a_key_within_a_line_is_hidden_and_ends_with_its_step() {
    let body = "QUJDREVGR0hJSktMTU5PUA==";
    let key = format!("##[error]bad key: {BEGIN}\n{body}\n");
    let whole = github(&format!("{key}{LAST}\na.rs:1: x"));
    assert!(!format!("{whole:?}").contains(body));
    assert_eq!(whole.faults.len(), 2);
    let open = github(&format!("{key}##[group]Run y\n##[endgroup]\na.rs:1: x"));
    assert!(!format!("{open:?}").contains(body));
    assert!(faults(&open).contains(&["lint", "", "a.rs:1", "x"]));
    let hidden = "a private key without an end hides a part of the log";
    assert!(open.unread.iter().any(|unread| unread.why.starts_with(hidden)));
}

/// The short rows of `cargo test --quiet`, and the marks of a test's mode.
#[test]
fn each_form_of_a_cargo_row_names_its_test() {
    let program = |row: &str| {
        format!(
            "\nrunning 1 test\n{row}\nfailures:\n\n---- t::a stdout ----\nnote: no panic\n\nfailures:\n    t::a\n\n\
             test result: FAILED. 0 passed; 1 failed; 0 ignored\n\nerror: test failed, to rerun pass `--lib`\n"
        )
    };
    let next = "\nrunning 1 test\n.\ntest result: ok. 1 passed; 0 failed; 0 ignored\n\nDiff in b.rs:4:\n";
    let forms = [
        "t::a --- FAILED\n",
        "test t::a - should panic ... FAILED\n",
        "a form of another day\n",
    ];
    for form in forms {
        let found = github(&format!("{}{next}", program(form)));
        let found = rows(&found);
        assert_eq!(found[0], ["test", "t::a", "", "note: no panic"], "{form}");
        assert_eq!(found.len(), 2);
    }
}

#[test]
fn a_test_that_failed_each_try_counts_once() {
    let found = github(concat!(
        "  TRY 1 FAIL [   1.0s] (1/1) a t::x\n  stderr ───\n\n    thread 't' (1) panicked at a.rs:1:2:\n    no\n\n",
        "  TRY 2 FAIL [   1.0s] (1/1) a t::x\n  stderr ───\n\n    thread 't' (1) panicked at a.rs:1:2:\n    no\n\n",
        "────────────\n     Summary [   2.0s] 1 test run: 0 passed, 1 failed, 0 skipped\n",
        "  TRY 2 FAIL [   1.0s] (1/1) a t::x\nerror: test run failed",
    ));
    assert_eq!(rows(&found), [["test", "a t::x", "a.rs:1:2", "no"]]);

    // Nextest can keep the output until its list.
    let list = "        FAIL [   0.1s] (1/2) a x\n        FAIL [   0.1s] (2/2) a y\n";
    let says = |line| format!("  stderr ───\n    thread 'x' (1) panicked at a.rs:{line}:2:\n    no\n\n");
    let mut later = format!("{list}────────────\n     Summary [   0.1s] 2 tests run: 0 passed, 2 failed\n");
    for (line, row) in list.lines().enumerate() {
        later.extend([row, "\n", &says(line)]);
    }
    let found = github(&format!("{later}error: test run failed\nb.rs:1: x"));
    assert_eq!(
        rows(&found),
        [
            ["test", "a x", "a.rs:0:2", "no"],
            ["test", "a y", "a.rs:1:2", "no"],
            ["lint", "", "b.rs:1", "x"],
        ]
    );
}

#[test]
fn a_sum_is_no_failure_of_its_own() {
    let found = github(concat!(
        "FAIL: one\nFAIL: test-x.sh (1 failures, 41 passes)\nLARCH_HARNESS_TIMING\ttest-x\t0.2s\n",
        "make: *** [Makefile:4: test-x] Error 1\n",
        "FAIL: test-y.sh - 2 failed, 3 passed, 0 skipped\n  two\n  three\nLARCH_HARNESS_TIMING\ttest-y\t0.2s\n",
        "make: *** [Makefile:5: test-y] Error 1",
    ));
    let found: Vec<_> = rows(&found).iter().map(|row| [row[1], row[3]]).collect();
    let expected = [["test-x", "FAIL: one"], ["test-y", "two"], ["test-y", "three"]];
    assert_eq!(found, expected);
}

#[test]
fn a_diagnostic_ends_where_its_lines_end() {
    let found = github(concat!(
        "In a.sh line 2:\n\tcp $1 $2\n           ^-- SC2086 (info): Double quote.\n              ^-- SC2086 (info): Double quote.\n\n\n",
        "In a.sh line 4:\n\n^-- SC1047 (error): Expected 'fi'.\n^-- SC1072 (error): Fix any.\n\n",
        "error[S062/large]: too large\nLint: 1 error(s), 0 warning(s)\nlarch 61.3.0\na.md:1: no owner",
    ));
    assert_eq!(
        rows(&found),
        [
            ["lint", "SC2086", "a.sh:2:5", "Double quote."],
            ["lint", "SC2086", "a.sh:2:8", "Double quote."],
            ["lint", "SC1047", "a.sh:4:1", "Expected 'fi'."],
            ["lint", "SC1072", "a.sh:4:1", "Fix any."],
            ["lint", "S062/large", "", "too large"],
            ["policy", "", "a.md:1", "no owner"],
        ]
    );
    let body = "QUJDREVGR0hJSktMTU5PUA==";
    let key = github(&format!(
        "##[debug]{BEGIN}\n##[debug]{body}\n##[debug]{LAST}"
    ));
    assert!(!format!("{key:?}").contains(body));
}

/// Clippy names a lint's level once, and its page each time.
#[test]
fn the_second_place_of_a_lint_has_its_name_too() {
    let page = "  = help: for further information visit https://rust-lang.github.io/rust-clippy/rust-1.100.0/index.html#len_zero\n";
    let first = format!(
        "error: length comparison to zero\n --> a.rs:1:2\n{page}  = note: `-D clippy::len-zero` implied by `-D warnings`\n\n"
    );
    let second = format!("error: length comparison to zero\n --> a.rs:2:2\n{page}");
    let found = github(&format!("{first}{second}"));
    let row = |place| ["lint", "clippy::len-zero", place, "length comparison to zero"];
    assert_eq!(rows(&found), [row("a.rs:1:2"), row("a.rs:2:2")]);
}

#[test]
fn a_python_traceback_names_no_lint() {
    let found = github(concat!(
        "tests/test_a.py:140: in test_mean\n",
        "    frame.mean()\n",
        "core/frame.py:12: in <module>\n",
        "core/frame.py:13 in mean\n",
        "core/frame.py:729: RuntimeWarning: invalid value encountered\n",
        "core/frame.py:88: numpy.exceptions.AxisError\n",
        "core/frame.py:90: Failed: DID NOT RAISE",
    ));
    assert_eq!(faults(&found), [[""; 4]; 0]);
    assert_eq!(why(&found), "no known form of a fault");
    // Beside a fault that is read, it says that there is more.
    for words in ["in test_Warning", "Failed: expected UserWarning", "RuntimeWarning"] {
        let known = "error[E0425]: no x\n --> a.rs:1:2\n\n";
        let found = github(&format!("{known}tests/test_a.py:9: {words}"));
        assert_eq!(faults(&found).len(), 1);
        assert!(why(&found).starts_with("beside the faults these lines look like an error too"));
    }
    // The rows of a linter and of a type checker stay faults.
    let found = github(concat!(
        "core/frame.py:3:1: F401 'os' imported but unused\n",
        "core/frame.py:9: error: Incompatible return value type",
    ));
    let places: Vec<_> = rows(&found).iter().map(|row| row[2].to_owned()).collect();
    assert_eq!(places, ["core/frame.py:3:1", "core/frame.py:9"]);
}

const PYTEST: &str = "\
===== test session starts =====
collected 9 items
tests/test_a.py F.E [100%]
===== ERRORS =====
_____ ERROR at setup of test_db _____
tests/conftest.py:5: in db
    connect()
tests/conftest.py:9: ConnectionError
===== FAILURES =====
_____ TestMean.test_mean[a - b] _____
tests/test_a.py:14: in test_mean
    mean()
core/frame.py:88: ValueError
===== short test summary info =====
FAILED tests/test_a.py::TestMean::test_mean[a - b] - ValueError: no mean - at all
ERROR tests/test_a.py::test_db - ConnectionError: refused
";

#[test]
fn pytest_is_read_in_full_when_its_total_agrees() {
    let found = github(&format!("{PYTEST}== 1 failed, 7 passed, 1 error in 61.20s (0:01:01) =="));
    let mean = "tests/test_a.py::TestMean::test_mean[a - b]";
    assert_eq!(
        rows(&found),
        [
            ["test", mean, "core/frame.py:88", "ValueError: no mean - at all"],
            [
                "test",
                "tests/test_a.py::test_db",
                "tests/conftest.py:9",
                "(ERROR) ConnectionError: refused"
            ],
        ]
    );
}

#[test]
fn pytest_with_another_total_or_no_end_stays_unread() {
    let found = github(&format!("{PYTEST}=== 2 failed, 1 error in 1.20s ==="));
    assert_eq!(faults(&found).len(), 2);
    assert!(why(&found).starts_with("3 tests failed, and 2 have a name"));
    let found = github(PYTEST);
    assert!(why(&found).starts_with("a run of pytest has no end"));
    let stopped = "!!!!! stopping after 2 failures !!!!!\n";
    let found = github(&format!("{PYTEST}{stopped}=== 1 failed, 1 error in 1.20s ==="));
    assert_eq!(why(&found), "pytest stopped: stopping after 2 failures");
}

#[test]
fn a_run_of_pytest_that_a_test_printed_is_not_counted() {
    let inner = "\
----- Captured stdout call -----
===== test session starts =====
===== short test summary info =====
FAILED test_inner.py::test_x - assert 0
===== 1 failed in 0.01s =====
===== short test summary info =====
";
    let outer = PYTEST.replace("===== short test summary info =====\n", inner);
    let found = github(&format!("{outer}=== 1 failed, 1 error in 1.20s ==="));
    let names: Vec<_> = rows(&found).iter().map(|row| row[1].to_owned()).collect();
    assert_eq!(
        names,
        ["tests/test_a.py::TestMean::test_mean[a - b]", "tests/test_a.py::test_db"]
    );
    // Without rows of its own, the outer run doesn't take those of the inner one.
    let outer = outer.split("===== short test summary info =====\nFAILED tests").next();
    let found = github(&format!("{}=== 1 failed in 1.20s ===", outer.unwrap_or_default()));
    assert_eq!(faults(&found), [[""; 4]; 0]);
    assert!(why(&found).starts_with("a run of pytest has no end"));
}

#[test]
fn pytest_loses_no_failure_and_makes_none_up() {
    // A test and its teardown.
    let start = "===== test session starts =====\n";
    let rows_of = "===== short test summary info =====\n";
    let row = "test_a.py::test_x - AssertionError\n";
    let found = github(&format!(
        "{start}{rows_of}FAILED {row}ERROR {row}=== 1 failed, 1 error in 0.01s ==="
    ));
    assert_eq!(rows(&found).len(), 2);
    // Two runs side by side.
    let end = "=== 1 failed in 0.01s ===\n";
    let found = github(&format!(
        "{start}{start}{rows_of}FAILED {row}{end}{rows_of}FAILED test_b.py::test_y - x\n{end}"
    ));
    assert_eq!(why(&found), "the lines of two runs of pytest are mixed");
    // Failures of Go that a green test printed, or that ran beside pytest.
    let go = "--- FAIL: TestA (0.00s)\nFAIL\nFAIL\ta/b\t0.1s\n";
    let green = "=== 1 passed in 0.01s ===\n";
    let title = "==== PASSES ====\n_____ test_x _____\n----- Captured stdout call -----\n";
    let among = "failures of go test are among the lines of pytest";
    let without_end = "a run of pytest has no end, or one that isn't known";
    let red = format!("{start}{rows_of}FAILED {row}{end}");
    for (text, count, reason) in [
        (format!("{start}{title}{go}{rows_of}PASSED test_a.py::test_x\n{green}"), 0, among),
        (format!("{start}{title}{go}{green}"), 0, without_end),
        (format!("{start}{go}{green}{red}"), 1, among),
    ] {
        let found = github(&text);
        assert_eq!((faults(&found).len(), why(&found)), (count, reason));
    }
}

#[test]
fn go_test_names_its_tests_and_stays_unread() {
    let found = github(concat!(
        "--- FAIL: TestMove (0.03s)\n",
        "    --- FAIL: TestMove/up (0.01s)\n",
        "        move_test.go:58: got 1, want 2\n",
        "FAIL\n",
        "FAIL\texample.com/a/move\t0.040s\n",
        "ok  \texample.com/a/other\t0.010s\n",
        "FAIL\texample.com/a/broken [build failed]\n",
        "FAIL\texample.com/a/exits\t0.002s\n",
        "FAIL",
    ));
    let silent = "the package failed, and no test has a name";
    assert_eq!(
        faults(&found),
        [
            [
                "test",
                "example.com/a/move TestMove/up",
                "move_test.go:58",
                "move_test.go:58: got 1, want 2"
            ],
            ["compile", "example.com/a/broken", "", "build failed"],
            ["test", "example.com/a/exits", "", silent],
        ]
    );
    assert!(why(&found).starts_with("go test gives no total of the tests that failed"));
}
