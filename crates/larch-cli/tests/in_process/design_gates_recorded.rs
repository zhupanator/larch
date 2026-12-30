//! Golden-driven contracts for `design render-gate`, and for the refusal of
//! `design render-final-summary`.

use super::recorded_support::{
    NormalizationRule, Program, RecordedCase, SeedFile, assert_recorded_case,
};
use crate::process_scope::tests::output;
use std::path::Path;

const DESIGN_RELATIVE: &str = "design";

fn recorded_case(name: &'static str, arguments: &[String], seeds: Vec<SeedFile>) -> RecordedCase {
    RecordedCase {
        name,
        program: Program::called(output)
            .args(arguments.iter().cloned())
            .env("LARCH_QUIET_DISABLE", "1")
            .env("COLUMNS", "1000"),
        seed_files: seeds,
        side_effect_records: Vec::new(),
        normalization: vec![NormalizationRule::SandboxRoot],
    }
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn gate_case(name: &'static str, tail: &[&str], seeds: Vec<SeedFile>) -> RecordedCase {
    let mut arguments = args(&["design", "render-gate"]);
    arguments.extend(tail.iter().map(|value| (*value).to_owned()));
    recorded_case(name, &arguments, seeds)
}

fn gate_cases() -> Vec<RecordedCase> {
    vec![
        gate_case("design-gate-summary-gate-a", &["--gate", "A"], Vec::new()),
        gate_case(
            "design-gate-summary-gate-a-without-see-full-plan",
            &["--gate", "A", "--without-see-full-plan"],
            Vec::new(),
        ),
        gate_case(
            "design-gate-summary-gate-b-auto-apply",
            &["--gate", "B", "--accepted-count", "3"],
            Vec::new(),
        ),
        gate_case(
            "design-gate-summary-gate-b-approve",
            &["--gate", "B", "--approve-requested", "true"],
            Vec::new(),
        ),
        gate_case("design-gate-summary-gate-c", &["--gate", "C"], Vec::new()),
        gate_case("design-gate-summary-gate-help", &["--help"], Vec::new()),
        gate_case(
            "design-gate-summary-gate-c-panel-failed-escalation",
            &[
                "--gate",
                "C",
                "--panel-failed",
                "true",
                "--accepted-audit-escalation",
                "true",
            ],
            Vec::new(),
        ),
        gate_case(
            "design-gate-summary-gate-c-at-cap",
            &["--gate", "C", "--design-tmpdir", "{sandbox}/design"],
            vec![SeedFile::text(
                &format!("{DESIGN_RELATIVE}/review-round-count.txt"),
                "2",
            )],
        ),
        gate_case(
            "design-gate-summary-gate-c-nonnumeric-warn",
            &["--gate", "C", "--design-tmpdir", "{sandbox}/design"],
            vec![SeedFile::text(
                &format!("{DESIGN_RELATIVE}/review-round-count.txt"),
                "xx",
            )],
        ),
        gate_case(
            "design-gate-summary-gate-b-negative-count-error",
            &["--gate", "B", "--accepted-count", "-1"],
            Vec::new(),
        ),
        gate_case(
            "design-gate-summary-gate-invalid-choice-error",
            &["--gate", "D"],
            Vec::new(),
        ),
        gate_case(
            "design-gate-summary-gate-missing-required-error",
            &[],
            Vec::new(),
        ),
    ]
}

#[test]
fn recorded_design_gate_contract() {
    let goldens = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/recorded/goldens");
    let mut cases = gate_cases();
    // Unknown outcome: stderr + exit 2, no side effects.
    cases.push(recorded_case(
        "design-gate-summary-final-invalid-outcome",
        &args(&[
            "design",
            "render-final-summary",
            "--design-tmpdir",
            "{sandbox}/design",
            "--outcome",
            "bogus-outcome",
        ]),
        vec![SeedFile::text("design/.keep", "")],
    ));
    for case in cases {
        assert_recorded_case(&case, &goldens.join(format!("{}.golden.json", case.name)))
            .unwrap_or_else(|error| panic!("{error}"));
    }
}
