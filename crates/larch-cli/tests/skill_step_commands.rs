//! Runs, through the CLI, the commands that took over steps which skills used to
//! spell out in shell (#10052). The rules of each are unit tests beside it.

#![cfg(unix)]

use assert_cmd::Command;
use std::{
    fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    process::Output,
};
use tempfile::TempDir;

/// A home and a session directory that the cleanup guard allows.
struct Fixture {
    root: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let temporary = fs::canonicalize("/tmp").expect("/tmp");
        let root = tempfile::Builder::new()
            .prefix("claude-skill-steps-")
            .tempdir_in(temporary)
            .expect("root");
        fs::create_dir(root.path().join("session")).expect("session");
        let bootstrap = root.path().join("plugin/scripts/larch.sh");
        fs::create_dir_all(root.path().join("plugin/scripts")).expect("plugin");
        let script = format!(
            "#!/bin/sh\nexec '{}' \"$@\"\n",
            env!("CARGO_BIN_EXE_larch")
        );
        fs::write(&bootstrap, script).expect("bootstrap");
        fs::set_permissions(&bootstrap, fs::Permissions::from_mode(0o755)).expect("mode");
        Self { root }
    }

    /// A plugin root whose bootstrap runs this build.
    fn plugin(&self) -> PathBuf {
        self.root.path().join("plugin")
    }

    fn session(&self) -> PathBuf {
        self.root.path().join("session")
    }

    fn cache(&self) -> PathBuf {
        self.root.path().join("cache")
    }

    fn write(&self, name: &str, contents: &str) {
        fs::write(self.session().join(name), contents).expect("session file");
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.session().join(name)).expect("session file")
    }

    fn run_with(&self, arguments: &[&str], input: &str) -> Output {
        #[allow(deprecated)]
        let mut command = Command::cargo_bin("larch").expect("larch binary");
        command
            .env("HOME", self.root.path())
            .env("XDG_CACHE_HOME", self.cache())
            .env("CLAUDE_PLUGIN_ROOT", self.plugin())
            .env_remove("LARCH_LOG_ROOT")
            .current_dir(self.root.path())
            .args(arguments)
            .write_stdin(input)
            .output()
            .expect("larch runs")
    }

    fn run(&self, arguments: &[&str]) -> Output {
        self.run_with(arguments, "")
    }

    /// A step of `/research` in the session.
    fn research(&self, verb: &str, arguments: &[&str], input: &str) -> Output {
        let session = self.session();
        let session = session.to_str().expect("UTF-8 path");
        let line = ["research", verb, "--tmpdir", session];
        self.run_with(&[&line[..], arguments].concat(), input)
    }

    /// What the skill's Write hook says to a write of `path`.
    fn hook(&self, token: &str, path: &Path) -> String {
        let payload = serde_json::json!({
            "tool_name": "Write",
            "tool_input": { "file_path": path },
        });
        let output = self.run_with(&["hook", "deny-edit-write", token], &payload.to_string());
        succeeded(&output)
    }
}

fn succeeded(output: &Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout.clone()).expect("UTF-8 output")
}

/// The command failed by itself, and says `reason`.
fn refused(output: &Output, code: i32, reason: &str) {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains(reason), "{said}");
}

fn value<'a>(rows: &'a str, key: &str) -> &'a str {
    rows.lines()
        .find_map(|row| row.strip_prefix(key)?.strip_prefix('='))
        .unwrap_or_else(|| panic!("no {key}: {rows}"))
}

#[test]
fn each_skills_write_hook_blocks_between_its_two_commands() {
    let outside = Path::new("/larch-repository/file.txt");
    for (skill, key, scratch) in [
        ("audit-epic", "AUDIT_WRITE_SENTINEL", None),
        ("audit-epic-run", "AUDIT_WRITE_SENTINEL", None),
        ("epic", "EPIC_DENY_ACTIVE_SENTINEL", None),
        ("file-bug", "BUG_DENY_ACTIVE_SENTINEL", Some("BUG_TMPDIR")),
        ("research", "RESEARCH_DENY_ACTIVE_SENTINEL", None),
        (
            "triage",
            "TRIAGE_DENY_ACTIVE_SENTINEL",
            Some("TRIAGE_TMPDIR"),
        ),
    ] {
        let fixture = Fixture::new();
        assert_eq!(fixture.hook(skill, outside), "", "{skill}: not on yet");
        let on = ["session", "write-hook-on", "--skill", skill, "--pid", "77"];
        let rows = succeeded(&fixture.run(&on));
        let sentinel = value(&rows, key);
        assert!(sentinel.ends_with(&format!("/{skill}-77")), "{rows}");
        assert!(fixture.hook(skill, outside).contains("\"deny\""), "{skill}");
        let mut off = vec!["session", "write-hook-off", "--skill", skill];
        off.extend(["--sentinel", sentinel]);
        if let Some(directory) = scratch.map(|key| value(&rows, key)) {
            let inside = Path::new(directory).join("notes.md");
            assert_eq!(fixture.hook(skill, &inside), "", "{skill}: its scratch");
            off.extend(["--dir", directory]);
        }
        succeeded(&fixture.run(&off));
        assert_eq!(fixture.hook(skill, outside), "", "{skill}: off again");
        if let Some(directory) = scratch.map(|key| value(&rows, key)) {
            assert!(!Path::new(directory).exists(), "{skill}");
        }
    }
}

#[test]
fn a_write_hook_that_cannot_change_fails_its_step() {
    let fixture = Fixture::new();
    let on = |extra: &[&str]| {
        let line = ["session", "write-hook-on", "--skill", "research"];
        fixture.run(&[&line[..], extra].concat())
    };
    for wrong in [&[][..], &["--pid", ""], &["--pid", "0"], &["--pid", "1", "--pid", "2"]] {
        refused(&on(wrong), 2, "--pid");
    }
    let active = fixture.cache().join("larch/deny-edit-write-active");
    fs::create_dir_all(active.join("research-7/in-the-way")).expect("directory");
    let session = fixture.session();
    let discard = session.to_str().expect("UTF-8 path");
    let output = on(&["--pid", "7", "--discard", discard]);
    refused(&output, 1, "ERROR: ");
    assert!(String::from_utf8_lossy(&output.stdout).contains("Aborting."));
    assert!(!session.exists(), "the refused session is removed");

    let off = |sentinel: &str| {
        let line = ["session", "write-hook-off", "--skill", "research"];
        fixture.run(&[&line[..], &["--sentinel", sentinel]].concat())
    };
    refused(&off(""), 2, "--sentinel");
    refused(&off("/tmp/research-7"), 1, "not a Write-hook sentinel");
    let blocked = active.join("research-7");
    refused(
        &off(blocked.to_str().expect("UTF-8 path")),
        1,
        "failed to turn off",
    );
}

#[test]
fn the_research_steps_write_their_files_through_the_cli() {
    let fixture = Fixture::new();
    refused(
        &fixture.research("write-reviewer-inputs", &[], "\n"),
        1,
        "no research question",
    );
    succeeded(&fixture.research("write-reviewer-inputs", &[], "Why $(x)?\n"));
    assert_eq!(fixture.read("research-question.txt"), "Why $(x)?\n");
    assert!(
        fixture
            .read("research-in-scope-instruction.txt")
            .ends_with("Do NOT modify files.\n")
    );

    fixture.write("research-report.txt", "old\n");
    refused(&fixture.research("replace-report", &[], ""), 1, "no report");
    assert_eq!(fixture.read("research-report.txt"), "old\n");
    succeeded(&fixture.research("replace-report", &[], "new `x`\n"));
    assert_eq!(fixture.read("research-report.txt"), "new `x`\n");

    let statuses = ["--cursor-status", "ok", "--codex-status", "ok"];
    let reasons = "CURSOR_REASON=can't start\nCODEX_REASON=--no such flag\n";
    let set_with = |arguments: &[&str], reasons: &str| {
        fixture.research("set-validation-status", arguments, reasons)
    };
    let set = |arguments: &[&str]| set_with(arguments, reasons);
    refused(&set(&statuses), 1, "lane-status.txt");
    fixture.write("lane-status.txt", "RESEARCH_ARCH_STATUS=ok\n");
    refused(&set(&statuses[..2]), 2, "--codex-status");
    refused(&set(&[&statuses[..], &statuses[..2]].concat()), 2, "--cursor-status");
    refused(&set(&["--cursor-status", "", "--codex-status", "ok"]), 1, "is empty");
    refused(&set_with(&statuses, "CURSOR_REASON=\n"), 1, "no CODEX_REASON");
    let twice = format!("{reasons}CODEX_REASON=\n");
    refused(&set_with(&statuses, &twice), 1, "duplicate");
    assert_eq!(fixture.read("lane-status.txt"), "RESEARCH_ARCH_STATUS=ok\n");
    succeeded(&set(&statuses));
    let rows = fixture.read("lane-status.txt");
    assert!(rows.starts_with("RESEARCH_ARCH_STATUS=ok\nVALIDATION_CODE_STATUS=ok\n"));
    assert_eq!(value(&rows, "VALIDATION_CODEX_STATUS"), "ok");
    assert_eq!(value(&rows, "VALIDATION_CURSOR_REASON"), "can't start");
    assert_eq!(value(&rows, "VALIDATION_CODEX_REASON"), "--no such flag");
}

/// Shell variables don't outlive a Bash call, so each step names the whole path.
#[test]
fn a_batch_of_issues_is_created_from_the_file_that_the_parser_wrote() {
    let skill = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/issue/SKILL.md");
    let skill = fs::read_to_string(skill).expect("issue skill");
    let path = |command: &str, option: &str| {
        let fences: Vec<&str> = skill
            .split("```bash\n")
            .skip(1)
            .filter_map(|rest| rest.split("```").next())
            .filter(|body| body.contains(command))
            .collect();
        assert_eq!(fences.len(), 1, "fences with {command}");
        let mut words = fences[0].split_whitespace();
        words.find(|word| *word == option).expect("option");
        words.next().expect("path").to_owned()
    };
    let written = path("issue parse-input", "--output");
    assert_eq!(written, "\"$ISSUE_TMPDIR/parse-output.env\"");
    assert_eq!(path("issue create-batch", "--parse-output"), written);
}

#[test]
fn a_finished_research_report_is_printed_and_becomes_an_issue_body() {
    let fixture = Fixture::new();
    let place = ["--branch", "main", "--commit", "abc"];
    let finish = || fixture.research("finish-report", &place, "");
    let compose = |question: &str| {
        let line = [&["--question", question][..], &place].concat();
        fixture.research("compose-issue-body", &line, "")
    };
    refused(&finish(), 1, "research-report-final.md");
    refused(&compose("Q?"), 1, "research-report-final.md");

    fixture.write("research-report-final.md", "# Report\n");
    fixture.write("citation-validation.md", "## Citation Validation\n");
    fixture.write("research-question.txt", "Q?\n");
    // No findings to render is a warning, as the skill says.
    for _ in 0..2 {
        let said = succeeded(&finish());
        assert!(said.contains("render-findings-batch helper exited non-zero"));
        assert!(said.ends_with("# Report\n\n## Citation Validation\n"), "{said}");
    }
    refused(&compose(""), 1, "--question is empty");
    succeeded(&compose("Q?"));
    assert!(fixture.read("research-issue-body.md").starts_with(
        "**Research question**: Q?\n**Branch**: main\n**Commit**: abc\n\n# Report\n"
    ));
}

#[test]
fn subquestions_stand_when_no_operator_is_at_a_terminal() {
    let fixture = Fixture::new();
    fixture.write("subquestions.txt", "A?\nB?\n");
    let output = fixture.research("review-subquestions", &["--sentinel", "/none"], "abort\n");
    assert_eq!(succeeded(&output), "");
    assert_eq!(fixture.read("subquestions.txt"), "A?\nB?\n");
}

#[test]
fn a_pause_finds_the_session_of_the_process_it_is_given() {
    let fixture = Fixture::new();
    let pause = |pid: &str| fixture.run(&["design", "pause-current", "--claude-pid", pid]);
    for wrong in ["", "0", "x"] {
        refused(&pause(wrong), 2, "--claude-pid");
    }
    assert!(succeeded(&pause("77")).contains("nothing to pause"));
    let sessions = fixture.root.path().join(".cache/larch/sessions");
    fs::create_dir_all(&sessions).expect("sessions");
    fs::write(sessions.join("current-design-env-77.sh"), "garbage\n").expect("pointer");
    let output = pause("77");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("save failed"));
    assert!(succeeded(&pause("78")).contains("nothing to pause"));
}

#[test]
fn a_review_logs_its_scout_or_says_why_not() {
    let fixture = Fixture::new();
    let session = fixture.session();
    let session = session.to_str().expect("UTF-8 path");
    let log = |run_id: &str, slots: &str| {
        let line = ["review", "log-scout-manifest", "--review-tmpdir", session];
        let scout = ["--scout-status", "ok", "--dynamic-slots", slots];
        fixture.run(&[&line[..], &scout, &["--run-id", run_id]].concat())
    };
    for wrong in ["", "many"] {
        refused(&log("run-1", wrong), 2, "--dynamic-slots");
    }
    assert!(succeeded(&log("", "2")).contains("skipped: no valid run ID"));
    let payload = "review-scout-manifest.json";
    assert!(!fixture.session().join(payload).exists());
    let output = log("run-1", "2");
    assert!(output.status.success(), "{output:?}");
    assert!(fixture.read(payload).contains("\"dynamic_slots\":2"));
    // A log that can't be written fails the step.
    fs::remove_dir_all(fixture.plugin()).expect("plugin");
    refused(&log("run-1", "2"), 1, "log-phase: ");
}

#[test]
fn an_epic_mutation_stops_at_a_mark_that_fails() {
    let fixture = Fixture::new();
    let proposal = fixture.session().join("no-proposal.json");
    let line = ["epic", "mutate", "--repo", "o/r", "--issue", "12"];
    let steps = [
        "--title",
        "[EPIC] T",
        "--proposal",
        proposal.to_str().expect("UTF-8 path"),
        "--mark-in-flight",
        "true",
        "--then-wire",
        "true",
    ];
    let output = fixture.run(&[&line[..], &steps].concat());
    assert!(!output.status.success(), "{output:?}");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("PUBLISHED=true"));
}
