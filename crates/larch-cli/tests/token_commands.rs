//! The `token` verbs that find the login's folder in the process's own home.
//! The rest run in `src/in_process_tests/token.rs`.

use std::{
    ffi::OsString,
    fs,
    path::Path,
    process::{Command, Output},
};

use larch_test_support::ClaudeProject;

const TOKEN_REPORT_LEDGER: &str =
    include_str!("../../larch-core/tests/fixtures/token_scan/ledger.jsonl");
const TOKEN_REPORT_TRANSCRIPT: &str =
    include_str!("../../larch-core/tests/fixtures/token_scan/transcript.jsonl");

/// Start `larch token` in `folder` for the login that `environment` names.
fn token(
    folder: &Path,
    arguments: &[&str],
    environment: [(&'static str, OsString); 6],
) -> Output {
    Command::new(env!("CARGO_BIN_EXE_larch"))
        .current_dir(folder)
        .env("TMPDIR", folder)
        .env("IMPLEMENT_TMPDIR", folder)
        .env_remove("DESIGN_TMPDIR")
        .env_remove("RESEARCH_TMPDIR")
        .env_remove("SESSION_ENV_PATH")
        .env_remove("LARCH_TOKEN_SESSION_ID")
        .env_remove("LARCH_CLAUDE_SOURCE_FILE")
        .env_remove("LARCH_CLAUDE_SESSION_ID")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .arg("token")
        .args(arguments)
        .envs(environment)
        .output()
        .expect("token command should launch")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn claude_source_replays_a_snapshot_whose_session_dir_is_not_on_disk() {
    // A bootstrap snapshot names SESSION_DIR = <project>/<uuid>, a directory that
    // is never created. The replay must still honor the pinned transcript rather
    // than fall back to the newest project scan (which would pick `zzz.jsonl`).
    let directory = tempfile::tempdir().expect("temporary root");
    let base = fs::canonicalize(directory.path()).expect("canonical root");
    let repo = base.join("repo");
    fs::create_dir_all(&repo).expect("repo dir");
    let git = Command::new("git")
        .args(["init", "--quiet", "-b", "main"])
        .current_dir(&repo)
        .status()
        .expect("fixture git should launch");
    assert!(git.success());
    let repo_canonical = fs::canonicalize(&repo).expect("canonical repo");
    let dashed = repo_canonical.to_string_lossy().replace('/', "-");
    let home = base.join("home");
    let project = home.join(".claude").join("projects").join(dashed);
    fs::create_dir_all(&project).expect("project dir");
    let pinned = project.join("aaa.jsonl");
    fs::write(&pinned, "{\"type\":\"user\"}\n").expect("pinned transcript");
    fs::write(project.join("zzz.jsonl"), "{\"type\":\"user\"}\n").expect("competing transcript");
    let source = base.join("source.env");
    fs::write(
        &source,
        format!(
            "TRANSCRIPT_PATH={}\nSESSION_DIR={}\nSESSION_UUID=aaa\n",
            pinned.display(),
            project.join("aaa").display()
        ),
    )
    .expect("source snapshot");

    let mut command = Command::new(env!("CARGO_BIN_EXE_larch"));
    command
        .current_dir(&repo)
        .env("HOME", &home)
        .env_remove("LARCH_CLAUDE_SOURCE_FILE")
        .env_remove("LARCH_CLAUDE_SESSION_ID")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .args([
            "token",
            "claude-source",
            source.to_str().expect("source utf8"),
        ]);
    let output = command.output().expect("token claude-source should launch");

    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let rendered = String::from_utf8_lossy(&output.stdout);
    assert!(
        rendered.contains(&format!("TRANSCRIPT_PATH={}\n", pinned.display())),
        "expected pinned transcript, got: {rendered}"
    );
    assert!(rendered.contains("SESSION_UUID=aaa\n"), "{rendered}");
    assert!(!rendered.contains("zzz.jsonl"), "{rendered}");
}

#[test]
fn report_replays_a_validated_source_snapshot() {
    let directory = tempfile::tempdir().expect("temporary root");
    let ledger = directory.path().join("report-ledger.jsonl");
    fs::write(&ledger, TOKEN_REPORT_LEDGER).expect("report ledger");
    let project = ClaudeProject::at(directory.path());
    let transcript = project.transcript(".claude", "fixture-session", TOKEN_REPORT_TRANSCRIPT);
    let source = project.snapshot(&transcript);
    let output = token(directory.path(), &[
                "report",
                "--summary",
                "--ledger",
                ledger.to_str().expect("ledger utf8"),
                "--source-file",
                source.to_str().expect("source utf8"),
            ], project.environment(""));
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "Tokens: 2k, Claude: 0k | Codex: 2k | Cursor: 0k | Claude (subprocess): 0k\n"
    );
}

#[test]
fn claude_source_replays_a_validated_source_snapshot() {
    let directory = tempfile::tempdir().expect("temporary root");
    let project = ClaudeProject::at(directory.path());
    let read = |account: &str, source: &Path| {
        let output = token(directory.path(), &["claude-source", source.to_str().expect("source utf8")], project.environment(account));
        assert!(output.status.success(), "{}", stderr(&output));
        stdout(&output)
    };
    let user = "{\"type\":\"user\"}\n";
    let source = project.snapshot(&project.transcript(".claude", "fixture-session", user));
    let snapshot = fs::read_to_string(&source).expect("snapshot");
    assert_eq!(read("", &source), snapshot);

    // #9834: a snapshot that another account's session left is not read, nor
    // one of this account's transcript with another's session directory.
    project.two_accounts();
    let one = project.transcript("one", "one", user);
    let two = project.transcript("two", "two", user);
    let source = project.snapshot(&one);
    let snapshot = fs::read_to_string(&source).expect("snapshot");
    assert_eq!(read("one", &source), snapshot);
    assert!(read("two", &source).contains(&format!("TRANSCRIPT_PATH={}\n", two.display())));
    let mixed = snapshot.replace(&one.display().to_string(), &two.display().to_string());
    fs::write(&source, mixed).expect("a mixed snapshot");
    let found = read("two", &source);
    assert!(!found.contains("/one"), "{found}");
}
