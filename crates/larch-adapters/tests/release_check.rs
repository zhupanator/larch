//! `larch-release-check` against the same cases as `larch`.

use assert_cmd::Command;

#[path = "support/release_asset_checks.rs"]
mod checks;

/// The program that the shared cases run.
fn larch() -> Command {
    Command::new(env!("CARGO_BIN_EXE_larch-release-check"))
}

#[test]
fn a_command_line_that_it_does_not_know_is_refused() {
    let known = [
        "release",
        "asset-candidate",
        "--repo-root",
        ".",
        "--tag",
        "v1.2.3",
        "--source-commit",
        "a",
    ];
    for (words, error) in [
        (&[][..], "unknown command"),
        (&["release", "finish"], "unknown command"),
        (&["asset-candidate"], "unknown command"),
        (&known[..7], "--source-commit has no value"),
        (&known[..6], "--source-commit is missing"),
        (
            &[&known[..], &["--tag", "v1.2.3"]].concat(),
            "--tag is given twice",
        ),
        (
            &[&known[..], &["--other", "b"]].concat(),
            "--other is unknown",
        ),
    ] {
        larch()
            .args(words)
            .assert()
            .code(2)
            .stderr(predicates::str::contains(error));
    }
}
