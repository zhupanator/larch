//! The checks of a scripted owner and fixer (#10053), as their briefs say:
//! each through `checks run`, and a required one it refuses by itself.
use super::{Owner, git, last};
use crate::{
    checks_run_commands::{Refusal, RunArguments, answer},
    programs::with_test_programs,
};
use clap::Parser;
use larch_core::ProcessOutput;
use larch_test_support::{AnsweringRunner, ProcessOutputBuilder};
use std::{fs, path::Path, process::Command, sync::Arc};

/// The repo's checks: `make rust-check` ends as larch's does and fails until
/// `x.txt` starts with `X`. `lint.sh` is required and no kind larch takes.
const FILES: [(&str, &str); 3] = [
    ("Makefile", "rust-check:\n\t@sh rust-check.sh\n"),
    (
        "rust-check.sh",
        "echo RUST_CLIPPY_CHANGED_PATHS=x.rs\necho RUST_CLIPPY_SELECTED_PACKAGES=x\n\
         echo RUST_CLIPPY_SELECTED_TARGETS=\necho RUST_CLIPPY_COMMAND=cargo clippy --locked\nif grep -q '^X' x.txt; then\n\
         echo '    Finished `dev` profile [unoptimized] target(s) in 0.1s' >&2\necho RUST_CLIPPY_HOOK_RAN=true\nelse\n\
         echo 'error: x.txt has no X' >&2\nexit 101\nfi\n",
    ),
    ("lint.sh", "test -s x.txt\n"),
];

/// What the real `make rust-check` of [`FILES`] ends with in `clone`.
fn rust_check(clone: &Path) -> ProcessOutput {
    let selected = "RUST_CLIPPY_CHANGED_PATHS=x.rs\nRUST_CLIPPY_SELECTED_PACKAGES=x\nRUST_CLIPPY_SELECTED_TARGETS=\nRUST_CLIPPY_COMMAND=cargo clippy --locked\n";
    let text = fs::read_to_string(clone.join("x.txt")).expect("x.txt");
    if text.lines().any(|line| line.starts_with('X')) {
        ProcessOutputBuilder::success()
            .stdout(format!("{selected}RUST_CLIPPY_HOOK_RAN=true\n"))
            .stderr("    Finished `dev` profile [unoptimized] target(s) in 0.1s\n")
    } else {
        ProcessOutputBuilder::failure(2)
            .stdout(selected)
            .stderr("error: x.txt has no X\nmake: *** [rust-check] Error 101\n")
    }
    .build()
}

#[derive(Parser)]
struct Line {
    #[command(flatten)]
    run: RunArguments,
}

impl Owner {
    pub(super) fn add_checks(clone: &Path) {
        for (name, text) in FILES {
            fs::write(clone.join(name), text).expect(name);
            git(clone, &["add", "--", name]);
        }
    }

    /// `checks run` of `words` in `clone`, its records in the step directory. Only
    /// the owners with real programs start `make`.
    fn checked(&self, clone: &Path, words: &[&str]) -> Result<(String, u8), Refusal> {
        let (clone, dir) = (clone.display().to_string(), self.dir.display().to_string());
        let mut line = vec!["run", "--repo-root", &clone, "--tmpdir", &dir];
        line.extend(["--timeout-s", "160", "--"]);
        line.extend(words);
        let line = Line::try_parse_from(line).expect("a line of checks run");
        let checked = || answer(&line.run);
        if self.real {
            return checked();
        }
        let make = AnsweringRunner::new(|asked| {
            (asked.line() == ["make", "rust-check"]).then(|| rust_check(&asked.directory))
        });
        with_test_programs(Arc::new(make), checked)
    }

    /// Every check the repo requires, before a push: a broken `x.txt` fails
    /// first, its repair passes, and each ran as often as the file changed.
    pub(super) fn checks_before_push(&self, clone: &Path) {
        let before = self.checks_run();
        let good = fs::read_to_string(clone.join("x.txt")).expect("x.txt");
        fs::write(clone.join("x.txt"), "broken\n").expect("x.txt");
        let rust_check = ["make", "rust-check"];
        let (failed, exit) = self.checked(clone, &rust_check).expect("started");
        assert_eq!(exit, 2, "{failed}");
        assert!(failed.starts_with("check failed: make rust-check: the check itself exited 2"));
        assert!(failed.contains("error: x.txt has no X"), "{failed}");
        self.log("note", "ran make rust-check: failed");

        fs::write(clone.join("x.txt"), good).expect("x.txt");
        let (passed, exit) = self.checked(clone, &rust_check).expect("started");
        assert_eq!(exit, 0, "{passed}");
        assert!(passed.starts_with("check passed: make rust-check; "));
        assert_eq!(passed.lines().count(), 1);
        self.log("note", "ran make rust-check: passed");
        assert_eq!(self.checks_run(), before + 2);

        // Refused with nothing started, so it runs as the repo names it.
        let refused = self
            .checked(clone, &["sh", "lint.sh"])
            .expect_err("refused");
        assert!(refused.why.contains("is no supported check"), "{refused:?}");
        assert_eq!(self.checks_run(), before + 2);
        if self.real {
            let lint = Command::new("sh") // lint-subprocess-via-runner: ok the check's own route, which larch doesn't run
                .arg("lint.sh")
                .current_dir(clone)
                .status()
                .expect("lint.sh");
            assert!(lint.success());
        } else {
            let read = fs::read(clone.join("x.txt")).expect("x.txt");
            assert_ne!(read, b"", "lint.sh");
        }
        self.log("note", "ran sh lint.sh: passed");
        let log: Vec<String> = self.read("log.md").lines().map(str::to_owned).collect();
        assert!(last(&log).ends_with("ran sh lint.sh: passed"));
    }

    /// How many checks of the step have a result.
    pub(super) fn checks_run(&self) -> usize {
        fs::read_dir(self.dir.join("checks")).map_or(0, |checks| {
            checks
                .filter(|check| {
                    let check = check.as_ref().expect("check").path();
                    check.join("result.json").exists()
                })
                .count()
        })
    }
}
