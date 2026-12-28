//! The `voting` case whose relative path only the program's own folder resolves.
//! The rest run in `in_process/voting.rs`.

use std::{fs, process::Command};

#[test]
fn scoreboard_normalizes_a_relative_path_on_the_wire() {
    let sandbox = tempfile::tempdir().expect("create sandbox");
    let output = Command::new(env!("CARGO_BIN_EXE_larch"))
        .args(["voting", "scoreboard", "--reviewer-labels", "One"])
        .args(["--output-file", "./nested//score with space.md"])
        .current_dir(sandbox.path())
        .output()
        .expect("run voting scoreboard");
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        output.stdout,
        b"SCOREBOARD_FILE=nested/score\\ with\\ space.md\n"
    );
    assert_eq!(output.stderr, b"");
    assert_eq!(
        fs::read_to_string(sandbox.path().join("nested/score with space.md"))
            .expect("read scoreboard"),
        "| Reviewer | Score |\n|---|---:|\n| One | 0 |\n"
    );
}
