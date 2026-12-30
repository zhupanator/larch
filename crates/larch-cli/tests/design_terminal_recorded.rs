//! `design log-publish` through the real entrypoint and its nested commands. The
//! recorded cases of the `/design` terminal verbs run in process.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use tempfile::TempDir;

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("canonical repository root")
}

fn git(repo: &Path, arguments: &[&str]) {
    larch_test_support::git(repo, arguments);
}

#[test]
fn terminal_log_publish_uses_real_dispatcher_and_reads_publish_ok() {
    assert_terminal_log_publish(None);
}

#[test]
fn terminal_log_publish_reads_the_run_below_the_selected_state_root() {
    assert_terminal_log_publish(Some("selected-state"));
}

/// Run `design log-publish` through an entrypoint that keeps what its nested
/// commands reported and the credential path they received. Return the outer
/// stderr and that record.
fn nested_lifecycle_failure(settings: &[(&str, &str)]) -> (String, String) {

    let temp = TempDir::new().expect("tempdir");
    let consumer = temp.path().join("consumer");
    let design = temp.path().join("design");
    let plugin = temp.path().join("plugin");
    for directory in [&consumer, &design, &plugin.join("scripts")] {
        fs::create_dir_all(directory).expect("fixture directory");
    }
    git(&consumer, &["init", "-b", "main"]);
    git(
        &consumer,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/client.git",
        ],
    );
    let entrypoint = plugin.join("scripts/larch.sh");
    larch_test_support::write_program(&entrypoint, "#!/bin/sh\nprintf 'credentials=%s\\n' \"$GOOGLE_APPLICATION_CREDENTIALS\" >>\"$(dirname \"$0\")/../nested.log\"\nexec \"$LARCH_BINARY\" \"$@\" 2>>\"$(dirname \"$0\")/../nested.log\"\n");
    let mut command = Command::new(env!("CARGO_BIN_EXE_larch"));
    for name in [
        "XDG_STATE_HOME",
        "LARCH_LOGS_URI",
        "LARCH_STORAGE_BASE_URI",
        "LARCH_R2_ACCOUNT_ID",
        "LARCH_R2_ENDPOINT",
        "GOOGLE_APPLICATION_CREDENTIALS",
    ] {
        command.env_remove(name);
    }
    let output = command
        .args(["design", "log-publish", "--design-tmpdir"])
        .arg(&design)
        .args(["--run-id", "ABCDEF01-2345-6789-ABCD-EF0123456789"])
        .args(["--issue", "42", "--outcome", "cancelled-operator"])
        .current_dir(&consumer)
        .env("CLAUDE_PLUGIN_ROOT", &plugin)
        .env("LARCH_BINARY", env!("CARGO_BIN_EXE_larch"))
        .env("CLAUDE_PROJECT_DIR", &consumer)
        .env("REPO_ROOT", &consumer)
        .env("HOME", temp.path().join("home"))
        .env("XDG_CACHE_HOME", temp.path().join("cache"))
        .envs(settings.iter().copied())
        .output()
        .expect("log-publish should run");
    (
        String::from_utf8_lossy(&output.stderr).into_owned(),
        fs::read_to_string(plugin.join("nested.log")).expect("nested stderr"),
    )
}

fn assert_nested_lifecycle(settings: &[(&str, &str)], expected: &str) {
    let (outer, nested) = nested_lifecycle_failure(settings);
    assert!(
        nested.contains(expected),
        "nested: {nested}\nouter: {outer}"
    );
    assert!(outer.contains("lifecycle context unavailable"), "{outer}");
}

#[test]
fn nested_lifecycle_start_uses_the_storage_override() {
    // The variable alone enables storage, so the run is looked for below it.
    assert_nested_lifecycle(
        &[("LARCH_STORAGE_BASE_URI", "s3://b")],
        "/client/storage-origins/",
    );
}

#[test]
fn nested_lifecycle_start_refuses_the_retired_storage_setting() {
    assert_nested_lifecycle(
        &[("LARCH_LOGS_URI", "s3://old-bucket")],
        "LARCH_LOGS_URI is no longer supported",
    );
}

#[test]
fn nested_lifecycle_start_receives_the_google_credential_path() {
    assert_nested_lifecycle(
        &[
            ("LARCH_STORAGE_BASE_URI", "gs://bucket"),
            ("GOOGLE_APPLICATION_CREDENTIALS", "/key.json"),
        ],
        "credentials=/key.json\n",
    );
}

fn assert_terminal_log_publish(state_home: Option<&str>) {
    let temp = TempDir::new().expect("tempdir");
    let state_home = state_home.map(|name| temp.path().join(name));
    let state_setting = state_home.iter().map(|path| ("XDG_STATE_HOME", path));
    let consumer = temp.path().join("consumer");
    let design = temp.path().join("design");
    fs::create_dir(&consumer).expect("consumer repo");
    fs::create_dir(&design).expect("design tmpdir");
    fs::create_dir(design.join("final-summary.md")).expect("non-file summary blocks remote upsert");
    git(&consumer, &["init", "-b", "main"]);
    git(
        &consumer,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/client.git",
        ],
    );
    let root = repository_root();
    let run_id = "ABCDEF01-2345-6789-ABCD-EF0123456789";
    let started = Command::new(env!("CARGO_BIN_EXE_larch"))
        .args([
            "run-log",
            "lifecycle-start",
            "--repo-root",
            consumer.to_str().expect("consumer repo"),
            "--skill",
            "design",
            "--run-id",
            run_id,
        ])
        .current_dir(&consumer)
        .env("HOME", temp.path().join("home"))
        .env("XDG_CACHE_HOME", temp.path().join("cache"))
        .env_remove("XDG_STATE_HOME")
        .envs(state_setting.clone())
        .env_remove("LARCH_LOGS_URI")
        .env_remove("LARCH_STORAGE_BASE_URI")
        .output()
        .expect("lifecycle should start");
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    let output = Command::new(env!("CARGO_BIN_EXE_larch"))
        .args([
            "design",
            "step-final-summary",
            "--plugin-root",
            root.to_str().expect("plugin root"),
            "--outcome",
            "cancelled-operator",
        ])
        .current_dir(&consumer)
        .env("CLAUDE_PLUGIN_ROOT", &root)
        .env("LARCH_BINARY", env!("CARGO_BIN_EXE_larch"))
        .env("LARCH_QUIET_DISABLE", "1")
        .env("CLAUDE_PROJECT_DIR", &consumer)
        .env("REPO_ROOT", &consumer)
        .env("DESIGN_TMPDIR", &design)
        .env("SESSION_ID", run_id)
        .env("ISSUE_NUMBER", "42")
        .env("HOME", temp.path().join("home"))
        .env("XDG_CACHE_HOME", temp.path().join("cache"))
        .env_remove("XDG_STATE_HOME")
        .envs(state_setting.clone())
        .env_remove("LARCH_LOGS_URI")
        .env_remove("LARCH_STORAGE_BASE_URI")
        .output()
        .expect("step-final-summary should run");
    assert_eq!(output.status.code(), Some(1));
    let publish_stdout = fs::read_to_string(design.join("design-log-publish.terminal.stdout.log"))
        .expect("terminal publish stdout");
    let publish_stderr = fs::read_to_string(design.join("design-log-publish.terminal.stderr.log"))
        .expect("terminal publish stderr");
    assert!(
        publish_stdout.contains("PUBLISH_OK=true\n"),
        "stdout:\n{publish_stdout}\nstderr:\n{publish_stderr}\nouter stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let issues = fs::read_to_string(design.join("execution-issues.md")).expect("issues");
    assert!(
        issues.contains("tracking-issue upsert-summary failed"),
        "{issues}"
    );
    assert!(!issues.contains("design log publish failed"), "{issues}");
    if let Some(state_home) = state_home {
        assert!(state_home.is_dir(), "the run lives below the selected root");
        assert!(!temp.path().join("home/.local/state").exists());
    }
}
