//! `larch accounts` as the skill and a terminal run it, with a scripted
//! `claude` and no repository, run-log storage or other vendor.
#![cfg(unix)]

use assert_cmd::Command;
use serde_json::Value;
use std::{
    fs,
    io::Read as _,
    os::unix::fs::PermissionsExt as _,
    process::{Command as Program, Stdio},
};
use tempfile::TempDir;

/// Signed in as `me` in its default directory, and nowhere else.
const CLAUDE: &str = r#"#!/bin/sh
if [ "$*" = 'auth status --json' ] && [ -z "$CLAUDE_CONFIG_DIR" ]; then
  echo '{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","email":"me","orgId":"o"}'
else
  echo '{"loggedIn":false}'
fi
"#;
const FILE: &str = ".config/larch/larch.toml";

struct Machine(TempDir);

impl Machine {
    fn new() -> Self {
        let home = tempfile::tempdir().expect("home");
        for directory in ["bin", ".claude"] {
            fs::create_dir(home.path().join(directory)).expect("directory");
        }
        let claude = home.path().join("bin/claude");
        fs::write(&claude, CLAUDE).expect("claude");
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).expect("mode");
        Self(home)
    }

    fn larch(&self, arguments: &[&str]) -> Command {
        let home = fs::canonicalize(self.0.path()).expect("home");
        let mut command = Command::cargo_bin("larch").expect("larch binary");
        command
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", home.join("bin").display()))
            .env("HOME", &home)
            .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|file| ("LLVM_PROFILE_FILE", file)))
            .current_dir(&home)
            .arg("accounts")
            .args(arguments);
        command
    }

    fn report(&self, arguments: &[&str]) -> Value {
        let output = self.larch(arguments).assert().success().get_output().clone();
        serde_json::from_slice(&output.stdout).expect("one JSON report")
    }

    fn refusal(&self, arguments: &[&str]) -> String {
        let output = self.larch(arguments).assert().code(1).get_output().clone();
        assert_eq!(output.stdout, b"");
        String::from_utf8(output.stderr).expect("text")
    }

    /// Answer each question a session is asked by `answers`, until none is.
    fn answer(&self, mut report: Value, answers: &[(&str, &str)]) -> Value {
        while report["next"]["do"] == "ask" {
            let mut arguments = vec!["confirm".to_owned()];
            for name in ["operation", "revision"] {
                let value = report[name].as_str().expect("a step");
                arguments.extend([format!("--{name}"), value.to_owned()]);
            }
            for question in report["next"]["questions"].as_array().expect("questions") {
                let id = question["id"].as_str().expect("id");
                let given = answers.iter().find(|(known, _)| *known == id);
                let given = given.map_or("yes", |(_, given)| given);
                arguments.extend(["--answer".to_owned(), id.to_owned(), given.to_owned()]);
            }
            let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();
            report = self.report(&arguments);
        }
        report
    }

    fn file(&self) -> String {
        fs::read_to_string(self.0.path().join(FILE)).unwrap_or_default()
    }
}

const ANSWERS: &[(&str, &str)] = &[
    ("claude", "private"),
    ("codex", ""),
    ("cursor", ""),
    ("disclose", "here"),
    ("place", "private"),
];

#[test]
fn one_account_is_set_up_the_same_from_a_session_and_a_terminal() {
    let session = Machine::new();
    let first = session.report(&["plan"]);
    assert_eq!(first["schema"], 1);
    let notes = first["notes"].to_string();
    assert!(notes.contains("the Cursor command isn't installed"), "{notes}");
    let ready = session.answer(first, ANSWERS);
    assert_eq!(ready["next"]["do"], "apply", "{ready}");
    assert_eq!(session.file(), "");
    let done = session.report(&["plan"]);
    assert_eq!(done["next"]["do"], "nothing", "{done}");

    let terminal = Machine::new();
    // Private Claude, no Codex, no Cursor; the sign-in is Private's; start.
    let shown = terminal
        .larch(&["wizard"])
        .write_stdin("1\n\n\n1\n1\n1\n")
        .assert()
        .success()
        .get_output()
        .clone();
    let shown = String::from_utf8(shown.stdout).expect("text");
    assert!(shown.contains("Which Claude accounts do you use?"), "{shown}");
    assert!(session.file().contains("claude = "), "{}", session.file());
    assert_eq!(terminal.file(), session.file());

    let checked = session.report(&["check"]);
    let accounts = checked["accounts"].as_array().expect("accounts");
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0]["state"], "healthy", "{checked}");
    assert!(!checked.to_string().contains("\"me\""), "{checked}");

    let removal = session.report(&["remove", "--label", "private"]);
    session.answer(removal, &[]);
    session.report(&["plan"]);
    assert!(!session.file().contains("claude = "), "{}", session.file());
    assert!(session.0.path().join(".claude").is_dir());
}

#[test]
fn what_is_no_step_of_the_operation_is_refused() {
    let machine = Machine::new();
    machine.report(&["plan"]);
    let step = ["--operation", "x", "--revision", "x"];
    for command in ["login", "confirm"] {
        let refused = machine.refusal(&[&[command], &step[..]].concat());
        assert!(refused.contains("earlier state"), "{refused}");
    }
    for (arguments, why) in [
        (&["plan", "--for", "setup", "--directory", "claude", "here"][..], "absolute path"),
        (&["plan", "--for", "repair", "--label", "private"], "name the account and the vendor"),
        (&["remove", "--label", "none"], "no account has that label"),
        (&["wizard", "remove"], "name the account to remove"),
        (&["wizard", "repair", "--directory", "claude", "/here"], "to a setup alone"),
        (&["wizard", "sideways"], "use check, setup, repair"),
    ] {
        let refused = machine.refusal(arguments);
        assert!(refused.contains(why), "{refused}");
    }
    let cancelled = machine.report(&["plan", "--for", "cancel"]);
    assert_eq!(cancelled["next"]["do"], "nothing");
    // A wizard whose operator went away changes nothing.
    let gone = machine.larch(&["wizard"]).write_stdin("").assert().code(1).get_output().clone();
    let gone = String::from_utf8(gone.stderr).expect("text");
    assert!(gone.contains("go on later with larch-accounts"), "{gone}");
    assert_eq!(machine.file(), "");
}

#[test]
fn a_signal_at_a_question_ends_the_wizard() {
    let machine = Machine::new();
    let home = fs::canonicalize(machine.0.path()).expect("home");
    let larch = machine.larch(&[]);
    let mut wizard = Program::new(larch.get_program())
        .args(["accounts", "wizard"])
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", home.join("bin").display()))
        .env("HOME", &home)
        .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|file| ("LLVM_PROFILE_FILE", file)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("wizard");
    // Its input stays open, so that only the signal can end it.
    let input = wizard.stdin.take();
    let mut output = wizard.stdout.take().expect("output");
    let mut shown = Vec::new();
    while !shown.ends_with(b"for none: ") {
        let mut byte = [0];
        output.read_exact(&mut byte).expect("a question");
        shown.extend(byte);
    }
    let sent = Program::new("/bin/kill").args(["-INT", &wizard.id().to_string()]).status();
    assert!(sent.expect("kill").success());
    let ended = wizard.wait_with_output().expect("end");
    drop(input);
    assert_eq!(ended.status.code(), Some(1));
    let why = String::from_utf8(ended.stderr).expect("text");
    assert!(why.contains("stopped; go on later with larch-accounts"), "{why}");
    assert_eq!(machine.file(), "");
}

/// Only the operator starts the skill, and it goes on after a sign-in only
/// by the job's own result.
#[test]
fn the_skill_is_the_operators_and_reads_the_jobs_result() {
    let skill = include_str!("../../../skills/larch-accounts/SKILL.md");
    let front = skill.split("---").nth(1).expect("front matter");
    assert!(front.contains("\ndisable-model-invocation: true\n"));
    assert!(skill.contains("/bgjob/accounts-login.result.env`. Go on only when it holds `BGJOB_RC=0`"));
    let failed = skill.split("- **`false`**: ").nth(1).expect("a failed sign-in");
    assert!(failed.starts_with("the sign-in failed, though the command itself ended well. Ask whether to try again."));
    assert!(skill.contains("On `DEAD`, a missing result or any other `BGJOB_RC`, the sign-in failed."));
}
