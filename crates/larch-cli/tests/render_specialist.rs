//! The `render specialist` case whose relative path only the program's own
//! folder resolves. The rest run in `src/in_process_tests/rendering_recorded.rs`.

use std::{fs, path::Path, process::Command};

#[test]
fn specialist_writes_a_relative_payload_sidecar_below_its_folder() {
    let sandbox = tempfile::tempdir().expect("create sandbox");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = Command::new(env!("CARGO_BIN_EXE_larch"))
        .args(["render", "specialist", "--mode", "description"])
        .arg("--agent-file")
        .arg(root.join("agents/reviewer-structure.md"))
        .args(["--description-text", "payload π"])
        .args(["--scope-files", "crates/**"])
        .args(["--payload-bytes-output", "payload/bytes.txt"])
        .env("CLAUDE_PLUGIN_ROOT", &root)
        .env_remove("IMPLEMENT_TMPDIR")
        .env_remove("LARCH_RENDER_CACHE_DIR")
        .env_remove("REVIEW_TMPDIR")
        .env_remove("SESSION_ENV_PATH")
        .current_dir(sandbox.path())
        .output()
        .expect("run render specialist");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(sandbox.path().join("payload/bytes.txt")).expect("payload sidecar"),
        format!("{}\n", "payload π".len()),
    );
}
