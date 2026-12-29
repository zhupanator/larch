//! The launcher that a session gets (`assets/larch-run.sh`), run by Bash.

#![cfg(unix)]

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

const LAUNCHER: &str = include_str!("../assets/larch-run.sh");

/// Run the launcher in `session` as a skill does.
fn run(session: &Path, arguments: &[&str]) -> Output {
    Command::new("bash")
        .arg(session.join("larch-run.sh"))
        .args(arguments)
        .env_remove("IMPLEMENT_TMPDIR")
        .env_remove("CLAUDE_PLUGIN_ROOT")
        .output()
        .expect("run launcher")
}

#[test]
fn session_launcher_executes_only_supported_relative_targets() {
    let temporary = tempfile::tempdir().expect("temporary plugin fixture");
    let plugin = temporary.path().join("plugin");
    fs::create_dir_all(plugin.join("scripts")).expect("plugin scripts");
    larch_test_support::write_program(
        &plugin.join("scripts/echo-argv.sh"),
        "#!/usr/bin/env bash\nprintf 'SH_ARGV=%s|%s\\n' \"$1\" \"$2\"\n",
    );
    // Each file of a session that may name the plugin.
    let [session, session_fallback] = [
        ("session", "plugin-root.env", "CLAUDE_PLUGIN_ROOT"),
        (
            "session-fallback",
            "session-env.sh",
            "LARCH_CLAUDE_PLUGIN_ROOT",
        ),
    ]
    .map(|(name, file, variable)| {
        let session = temporary.path().join(name);
        fs::create_dir(&session).expect("session directory");
        // Bash reads the first of them as its own text, and `awk` the other.
        let quote = if variable == "CLAUDE_PLUGIN_ROOT" {
            "'"
        } else {
            ""
        };
        let line = format!("{variable}={quote}{}{quote}\n", plugin.display());
        fs::write(session.join(file), line).expect("plugin root file");
        fs::write(session.join("larch-run.sh"), LAUNCHER).expect("launcher");
        session
    });

    let shell = run(&session, &["scripts/echo-argv.sh", "one", "two words"]);
    assert!(shell.status.success(), "{shell:?}");
    assert_eq!(
        String::from_utf8_lossy(&shell.stdout),
        "SH_ARGV=one|two words\n"
    );
    let python = run(&session, &["python/echo_argv.py", "alpha", "beta gamma"]);
    assert_eq!(
        python.status.code(),
        Some(2),
        "python target must be rejected: {python:?}"
    );
    assert!(
        String::from_utf8_lossy(&python.stderr).contains("unsupported script target"),
        "{python:?}"
    );
    for (target, kind) in [
        ("/tmp/not-allowed.sh", "absolute"),
        ("../not-allowed.sh", "traversal"),
        ("scripts/not-supported.txt", "unsupported"),
    ] {
        let refused = run(&session, &[target]);
        assert_eq!(
            refused.status.code(),
            Some(2),
            "{kind} target must be rejected"
        );
    }
    let root = run(&session_fallback, &["--print-plugin-root"]);
    assert!(root.status.success(), "{root:?}");
    assert_eq!(
        String::from_utf8_lossy(&root.stdout).trim(),
        plugin.display().to_string()
    );
}
