//! Golden-driven black-box contracts for `implement cleanup`, and for the cases
//! of `implement-finalize` that need the real program. Its others run in process.

#![cfg(unix)]

#[path = "support/recorded.rs"]
#[allow(dead_code)]
mod recorded_support;

use std::{env, path::PathBuf};

use recorded_support::{NormalizationRule, Program, RecordedCase, SeedFile, assert_recorded_case};

const COMMON: &str = concat!(
    "BRANCH_NAME=feature\n",
    "PR_NUMBER=\n",
    "PR_TITLE=Implement feature\n",
    "PR_URL=\n",
    "ISSUE_NUMBER=\n",
    "REPO=\n",
    "DRAFT=false\n",
    "MERGE=false\n",
    "DEFERRED=false\n",
    "REPO_UNAVAILABLE=true\n",
    "PR_CLOSED=false\n",
    "DESIGN_ONLY_DONE=false\n",
    "BAIL_NEEDS_USER_INPUT=false\n",
    "STALL_TRACKING=false\n",
    "DONE_RENAME_APPLIED=false\n",
);
const STATE: &str = "{sandbox}/session/finalize-state.sh";
const TMPDIR: &str = "{sandbox}/session";
fn repository_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("canonical repository root")
}

fn case(
    name: &'static str,
    verb: &str,
    tail: &[&str],
    seeds: Vec<SeedFile>,
) -> RecordedCase {
    let mut arguments = if verb == "cleanup" {
        vec!["implement".to_owned(), "cleanup".to_owned()]
    } else {
        vec!["implement-finalize".to_owned(), verb.to_owned()]
    };
    arguments.extend(tail.iter().map(|value| (*value).to_owned()));
    RecordedCase {
        name,
        program: Program::new(env!("CARGO_BIN_EXE_larch"))
            .args(arguments)
            .env("LARCH_BINARY", env!("CARGO_BIN_EXE_larch")),
        seed_files: seeds,
        side_effect_records: Vec::new(),
        normalization: vec![NormalizationRule::SandboxRoot],
    }
}

fn cleanup_state_case(name: &'static str, state: &str, session_id: Option<&str>) -> RecordedCase {
    let mut seeds = vec![SeedFile::text("session/finalize-state.sh", state)];
    if let Some(session_id) = session_id {
        seeds.push(SeedFile::text("session/session-id", session_id));
    }
    case(name, "cleanup", &["--implement-tmpdir", TMPDIR], seeds)
}

fn with_env(mut case: RecordedCase, key: &str, value: &str) -> RecordedCase {
    case.program = case.program.env(key, value);
    case
}

fn cleanup_empty_ambient_case() -> RecordedCase {
    with_env(
        cleanup_state_case(
            "implement-finalize-cleanup-honors-empty-ambient-identity",
            "EXPECTED_SESSION_ID=owned\nEXPECTED_TMPDIR_BASENAME_PREFIX=other-prefix-\n",
            Some("owned\n"),
        ),
        "EXPECTED_SESSION_ID",
        "",
    )
}

#[rustfmt::skip]
fn cleanup_cases() -> Vec<RecordedCase> {
    vec![
        case("implement-finalize-cleanup-help", "cleanup", &["--help"], vec![]),
        case("implement-finalize-cleanup-rejects-root", "cleanup", &["--implement-tmpdir", "/"], vec![]),
        case("implement-finalize-cleanup-rejects-parent-component", "cleanup", &["--implement-tmpdir", "{sandbox}/session/../session"], vec![SeedFile::text("session/finalize-state.sh", "EXPECTED_SESSION_ID=\nEXPECTED_TMPDIR_BASENAME_PREFIX=session\n")]),
        cleanup_state_case("implement-finalize-cleanup-rejects-malformed-state", "BROKEN\n", None),
        cleanup_state_case("implement-finalize-cleanup-removes-owned-session", "EXPECTED_SESSION_ID=owned\nEXPECTED_TMPDIR_BASENAME_PREFIX=other-prefix-\n", Some("owned\n")),
        cleanup_state_case("implement-finalize-cleanup-rejects-session-mismatch", "EXPECTED_SESSION_ID=owned\nEXPECTED_TMPDIR_BASENAME_PREFIX=other-prefix-\n", Some("wrong\n")),
        cleanup_state_case("implement-finalize-cleanup-rejects-missing-session", "EXPECTED_SESSION_ID=owned\nEXPECTED_TMPDIR_BASENAME_PREFIX=other-prefix-\n", None),
        cleanup_state_case("implement-finalize-cleanup-accepts-prefix-only", "EXPECTED_SESSION_ID=\nEXPECTED_TMPDIR_BASENAME_PREFIX=session\n", None),
        cleanup_empty_ambient_case(),
    ]
}

/// The cases of `implement-finalize` that need the real program: one starts
/// `git`, one looks for the run's jobs in the registry below the home, and one
/// removes the folder of a session that the run owns.
fn finalize_cases() -> [RecordedCase; 3] {
    [
        case(
            "implement-finalize-postmerge-reports-non-repository",
            "postmerge",
            &["--state-file", STATE, "--final-bail-reason-file", "{sandbox}/session/bail"],
            vec![
                SeedFile::text("session/bail", ""),
                SeedFile::text("session/finalize-state.sh", &COMMON.replace("MERGE=false", "MERGE=true")),
            ],
        ),
        case(
            "implement-finalize-teardown-deactivates-run",
            "teardown",
            &["--state-file", STATE, "--implement-tmpdir", TMPDIR],
            vec![SeedFile::text(
                "session/finalize-state.sh",
                &format!("{COMMON}RUN_ID=run-8793\n"),
            )],
        ),
        case(
            "implement-finalize-teardown-cleans-owned-session",
            "teardown",
            &["--state-file", STATE, "--implement-tmpdir", TMPDIR],
            vec![
                SeedFile::text("session/session-id", "owned\n"),
                SeedFile::text(
                    "session/finalize-state.sh",
                    &format!("{COMMON}EXPECTED_SESSION_ID=owned\nEXPECTED_TMPDIR_BASENAME_PREFIX=other-\n"),
                ),
            ],
        ),
    ]
}

fn assert_cases(cases: impl IntoIterator<Item = RecordedCase>) {
    let goldens = repository_root().join("crates/larch-cli/tests/fixtures/recorded/goldens");
    for case in cases {
        assert_recorded_case(&case, &goldens.join(format!("{}.golden.json", case.name)))
            .unwrap_or_else(|error| panic!("{error}"));
    }
}

#[test]
fn recorded_cleanup_contract() {
    assert_cases(cleanup_cases());
}

#[test]
fn recorded_finalize_with_the_program_contract() {
    assert_cases(finalize_cases());
}
