//! The recorded `redact` case that starts `git`: only a process of its own gives
//! its children the sandbox's `PATH`, with the fake `git`. The rest run in
//! `src/in_process_tests/redact_recorded.rs`.

#[path = "support/recorded.rs"]
#[allow(dead_code)]
mod recorded_support;

use recorded_support::{NormalizationRule, Program, RecordedCase, SeedFile, assert_recorded_case};
use std::path::{Path, PathBuf};

#[test]
fn recorded_submodule_scrub_asks_the_sandbox_git() {
    let case = RecordedCase {
        name: "redact-scrub-submodule-paths",
        program: Program::new(env!("CARGO_BIN_EXE_larch")).args([
            "redact",
            "scrub-submodule-paths",
            "--input",
            "{sandbox}/findings.md",
            "--output",
            "{sandbox}/out/findings.md",
            "--log",
            "{sandbox}/audit/removed.txt",
        ]),
        seed_files: vec![
            SeedFile::text(
                ".gitmodules",
                "[submodule \"lib\"]\n\tpath = vendor/libfoo\n",
            ),
            SeedFile::text(
                "findings.md",
                concat!(
                    "préamble 😀\n",
                    "### FINDING_1: keep\n- **Location**: src/main.rs:2\nbody\n",
                    "### FINDING_2: drop\n- **Location**: vendor/libfoo:12\nbody\n",
                    "### OOS_3: retain\nmentions vendor/live/file.rs\n",
                ),
            ),
            SeedFile::executable_text(".bin/git", "#!/bin/sh\nprintf '%s\\n' 'vendor/live'\n"),
        ],
        side_effect_records: ["out/findings.md", "audit/removed.txt"]
            .map(PathBuf::from)
            .into(),
        normalization: vec![NormalizationRule::SandboxRoot],
    };
    let golden = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/recorded/goldens/redact-scrub-submodule-paths.golden.json");
    assert_recorded_case(&case, &golden).unwrap_or_else(|error| panic!("{error}"));
}
