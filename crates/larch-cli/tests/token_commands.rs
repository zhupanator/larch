//! The `token` verb that finds the login's folder in the process's own home.
//! The rest run in `in_process/token.rs`.

use std::{fs, process::Command};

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
