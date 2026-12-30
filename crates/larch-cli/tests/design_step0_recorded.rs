//! Golden-driven black-box contracts for the `/design` Step 0 verbs.
//!
//! The heavy `step0-session` orchestration and the `step0-route` success
//! path are covered by injected-seam unit tests. These cases pin the
//! deterministic verbs and the proceed route's folded env-refresh path.

#[path = "support/recorded.rs"]
#[allow(dead_code)]
mod recorded_support;

use std::{
    env,
    path::{Path, PathBuf},
};

use recorded_support::{NormalizationRule, Program, RecordedCase, SeedFile, assert_recorded_case};

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("canonical repository root")
}

fn fixture_directory() -> PathBuf {
    repository_root().join("crates/larch-cli/tests/fixtures/recorded")
}

fn recorded_case(
    name: &'static str,
    arguments: &[String],
    seeds: Vec<SeedFile>,
    env_rows: &[(&str, &str)],
) -> RecordedCase {
    let root = repository_root();
    let plugin_root = root.to_string_lossy().into_owned();
    let path = env::var("PATH").expect("PATH");
    let binary = env!("CARGO_BIN_EXE_larch");
    let mut program = Program::new(binary)
        .args(std::iter::once("design".to_owned()).chain(arguments.iter().cloned()))
        .env("CLAUDE_PLUGIN_ROOT", &plugin_root)
        .env("LARCH_BINARY", binary)
        .env("LARCH_QUIET_DISABLE", "1")
        .env("LARCH_TEST_TIMING_NOW", "1787000000")
        .env("COLUMNS", "1000")
        .env("PATH", &path);
    for (key, value) in env_rows {
        program = program.env(key, value);
    }
    RecordedCase {
        name,
        program,
        seed_files: seeds,
        side_effect_records: Vec::new(),
        normalization: vec![
            NormalizationRule::SandboxRoot,
            NormalizationRule::Rfc3339Utc,
            NormalizationRule::ProcessIdentity,
        ],
    }
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn parse_args(tail: &[&str]) -> Vec<String> {
    let mut argv = args(&[
        "step0-parse",
        "--plugin-root",
        "{sandbox}",
        "--claude-pid",
        "4242",
    ]);
    argv.push("--".to_owned());
    argv.extend(tail.iter().map(|value| (*value).to_owned()));
    argv
}

/// `step0-parse` has `bash` quote these words.
fn quoted_cases() -> Vec<RecordedCase> {
    vec![
        recorded_case(
            "design-step0-parse-flags-and-run-id",
            &parse_args(&["-p", "--brainstorm", "--run-id", "it's-rid", "123"]),
            Vec::new(),
            &[],
        ),
        recorded_case(
            "design-step0-parse-verbal-unicode",
            &parse_args(&["add", "a", "😀", "café", "ÿ", "widget"]),
            Vec::new(),
            &[],
        ),
    ]
}

#[test]
fn recorded_design_step0_quoting_contract() {
    let goldens = fixture_directory().join("goldens");
    for case in quoted_cases() {
        assert_recorded_case(&case, &goldens.join(format!("{}.golden.json", case.name)))
            .unwrap_or_else(|error| panic!("{error}"));
    }
}
