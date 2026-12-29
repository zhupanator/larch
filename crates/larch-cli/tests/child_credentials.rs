//! What a program that larch starts without its process runner gets of the
//! caller's credentials. A stand-in notes which of them it sees, by name. The
//! starts of `bgjob` have their test in `bgjob.rs`, and `larch lint rule
//! subprocess-via-runner` holds every place to the same.
#![cfg(unix)]

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Duration, Instant},
};

use larch_test_support::write_program;
use tempfile::TempDir;

/// Made-up credentials: one that larch has never heard of, GitHub's, one that a
/// nested larch signs in with, and Cargo's own. The last is an ordinary setting.
const CALLER: [&str; 5] = [
    "ODD_TOKEN",
    "GH_TOKEN",
    "OPENAI_API_KEY",
    "CARGO_REGISTRY_TOKEN",
    "PLAIN",
];
const NESTED_LARCH: &str = "OPENAI_API_KEY PLAIN";
const CARGO: &str = "CARGO_REGISTRY_TOKEN PLAIN";
const NOTHING: &str = "PLAIN";

struct Sandbox {
    _folder: TempDir,
    root: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let folder = tempfile::Builder::new()
            .prefix("larch-credentials-")
            .tempdir_in("/tmp")
            .expect("folder");
        let root = folder.path().canonicalize().expect("path");
        Self {
            _folder: folder,
            root,
        }
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.root.join(name);
        fs::create_dir_all(path.parent().expect("folder")).expect("folder");
        fs::write(&path, text).expect("file");
        path
    }

    /// A program that notes its first two arguments and the names it sees, and
    /// goes on with `rest`.
    fn stand_in(&self, name: &str, rest: &str) -> PathBuf {
        let path = self.write(name, "");
        fs::remove_file(&path).expect("no file yet");
        let seen = CALLER.map(|name| format!("${{{name}+ {name}}}")).concat();
        let seen = format!("printf '%s\\n' \"$1 $2:{seen}\" >> '{}'", self.seen());
        write_program(&path, &format!("#!/bin/sh\n{seen}\n{rest}\n"));
        path
    }

    fn seen(&self) -> String {
        self.root.join("seen").display().to_string()
    }

    fn larch(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_larch"));
        command.args(arguments).current_dir(&self.root);
        for name in CALLER {
            command.env(name, "made-up");
        }
        command
    }

    /// Whether the programs were these, by their first two arguments, and each saw
    /// only `names`. The last one may outlive larch.
    fn assert_seen(&self, programs: &[&str], names: &str, output: &Output) {
        // The limit only ends a hang.
        let start = Instant::now();
        let seen = loop {
            let seen = fs::read_to_string(self.seen()).unwrap_or_default();
            if seen.lines().count() >= programs.len() || start.elapsed() > Duration::from_mins(1) {
                break seen;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let expected = programs.iter().map(|program| format!("{program}: {names}\n"));
        let expected: Vec<_> = expected.collect();
        let said = String::from_utf8_lossy(&output.stderr);
        assert_eq!(seen, expected.concat(), "{said}");
    }
}

fn text(path: &Path) -> &str {
    path.to_str().expect("UTF-8 path")
}

#[test]
fn a_hook_starts_larch_with_its_own_credentials_alone() {
    let sandbox = Sandbox::new();
    sandbox.stand_in("scripts/larch.sh", "");
    let output = sandbox
        .larch(&["hook", "cleanup-sessionstart"])
        .env("CLAUDE_PLUGIN_ROOT", &sandbox.root)
        .env("TMPDIR", &sandbox.root)
        .output()
        .expect("larch");
    sandbox.assert_seen(&["bgjob reap", "cleanup run"], NESTED_LARCH, &output);
}

#[test]
fn a_step_starts_larch_with_its_own_credentials_alone() {
    let sandbox = Sandbox::new();
    // The second log fails, so that the failure is logged too.
    let fails = "case \"$*\" in *parent-issue\\ --input-file*) exit 1 ;; esac";
    sandbox.stand_in("scripts/larch.sh", fails);
    sandbox.write("session-env.sh", "RUN_ID=testrun\n");
    sandbox.write("plan.txt", "a plan\n");
    sandbox.write("parent-issue.md", "an issue\n");
    let folder = text(&sandbox.root);
    let arguments = ["plan", "step1-log", "--implement-tmpdir", folder];
    let output = sandbox
        .larch(&arguments)
        .args(["--goal-text", "goal"])
        .env("CLAUDE_PLUGIN_ROOT", &sandbox.root)
        .output()
        .expect("larch");
    let started = [
        "plan compose-goals-test",
        "run-log write",
        "run-log write",
        "run-log append-failure",
    ];
    sandbox.assert_seen(&started, NESTED_LARCH, &output);
}

#[test]
fn a_script_asked_for_its_help_gets_no_credential() {
    let sandbox = Sandbox::new();
    sandbox.stand_in("scripts/demo.sh", "echo 'usage: demo.sh --mode'");
    let plan = "## Test plan\n\n```bash\nscripts/demo.sh --mode\n```\n";
    let plan = sandbox.write("plan.txt", plan);
    let output = sandbox
        .larch(&["plan", "validate", "--plan-file", text(&plan)])
        .args(["--repo-root", text(&sandbox.root)])
        .env("CLAUDE_PLUGIN_ROOT", &sandbox.root)
        .output()
        .expect("larch");
    sandbox.assert_seen(&["--help "], NOTHING, &output);
}

#[test]
fn a_programs_replacement_gets_no_credential() {
    let sandbox = Sandbox::new();
    let plan = sandbox.write("plan.txt", "a plan\n");
    sandbox.write("validate-plan-commands.log", "prior\n");
    let dispatch = sandbox.stand_in("dispatch.sh", "");
    let validate = sandbox.stand_in("validate.sh", "echo VALIDATE_STATUS=ok");
    let output = sandbox
        .larch(&["plan", "auto-fix-commands", "--plan-file", text(&plan)])
        .args(["--design-tmpdir", text(&sandbox.root)])
        .args(["--codex-binary-found", "true"])
        .args(["--cursor-binary-found", "false", "--max-attempts", "1"])
        .args(["--timeout", "5", "--site", "site"])
        .env("LARCH_AUTOFIX_DISPATCH_SH", &dispatch)
        .env("LARCH_AUTOFIX_VALIDATE_PLAN_SH", &validate)
        .output()
        .expect("larch");
    let validated = format!("--plan-file {}", text(&plan));
    sandbox.assert_seen(&["--vendor codex", &validated], NOTHING, &output);
}

#[test]
fn cargo_keeps_the_tokens_of_its_registries() {
    let sandbox = Sandbox::new();
    let manifest = "[package]\nname = \"one\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
    sandbox.write("Cargo.toml", manifest);
    let lock = "version = 4\n\n[[package]]\nname = \"one\"\nversion = \"0.1.0\"\n";
    sandbox.write("Cargo.lock", lock);
    sandbox.write("src/lib.rs", "");
    let git = Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(&sandbox.root)
        .status();
    assert!(git.expect("git").success());
    let real = format!("[ \"$1\" != metadata ] || exec '{}' \"$@\"", env!("CARGO"));
    let cargo = sandbox.stand_in("bin/cargo", &real);
    let path = std::env::var("PATH").expect("PATH");
    let folder = text(cargo.parent().expect("folder"));
    let output = sandbox
        .larch(&["checks", "rust-clippy", "--repo-root", text(&sandbox.root)])
        .arg("Cargo.toml")
        .env("PATH", format!("{folder}:{path}"))
        .env("CARGO", &cargo)
        .output()
        .expect("larch");
    let clippy = fs::read_to_string(sandbox.seen()).unwrap_or_default();
    let clippy = clippy.lines().last().and_then(|line| line.split_once(':'));
    let (clippy, _) = clippy.expect("Cargo was started");
    assert!(clippy.starts_with("clippy "), "{clippy}");
    sandbox.assert_seen(&["metadata --format-version", clippy], CARGO, &output);
}
