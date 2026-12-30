//! Golden-driven black-box contract for the `/design` step1 verbs.
//!
//! Scope note: the heavy `step1d5 --mode collect` / dirty-tree-checkpoint
//! branches are covered by injected-seam unit tests in
//! `crates/larch-cli/src/design_step1_commands.rs`. The goldens here cover the
//! deterministic driver dispatch/skip/resume branches (plus one `EMIT_PLAN`
//! success path where a Rust-owned child returns rc 0), the step1d5 entry
//! modes, step1d7, step1e-reentry, and step1-log.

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

/// One recorded Step 1 case whose arguments include the `design` or
/// `plan` command domain.
fn recorded_case(
    name: &'static str,
    arguments: &[String],
    seeds: Vec<SeedFile>,
    env_rows: &[(&str, String)],
) -> RecordedCase {
    let root = repository_root();
    let plugin_root = root.to_string_lossy().into_owned();
    let path = env::var("PATH").expect("PATH");
    let binary = env!("CARGO_BIN_EXE_larch");

    let mut program = Program::new(binary)
        .args(arguments.iter().cloned())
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

// -------------------------------------------------------------------- step1-log

fn step1_log_arguments(tail_args: &[&str]) -> Vec<String> {
    let mut arguments = args(&["plan", "step1-log"]);
    arguments.extend(tail_args.iter().map(|value| (*value).to_owned()));
    arguments
}

/// Starts larch twice, the first time with a file for its output.
fn step1_log_case() -> RecordedCase {
    // The default Rust entrypoint composes the plan-goals-test body, then
    // `run-log write` records it under the resolved run ID.
    let seeds = vec![
        SeedFile::text("impl/session-env.sh", "RUN_ID=testrun\n"),
        SeedFile::text(
            "impl/plan.txt",
            "## Implementation Plan\n\n- build the widget\n- wire the launcher\n- preserve the command contract\n\n## Test plan\n\n- cargo test\n",
        ),
    ];
    let arguments = step1_log_arguments(&[
        "--implement-tmpdir",
        "{sandbox}/impl",
        "--goal-text",
        "Ship the widget",
    ]);
    recorded_case(
        "design-step1-step1log-compose-and-log",
        &arguments,
        seeds,
        &[],
    )
}

#[test]
fn recorded_design_step1_log_contract() {
    let case = step1_log_case();
    let golden = fixture_directory().join(format!("goldens/{}.golden.json", case.name));
    assert_recorded_case(&case, &golden).unwrap_or_else(|error| panic!("{error}"));
}
