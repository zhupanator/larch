//! `analyze-bugs runtime` runs the test that a fix changed. The unit tests of
//! `analyze_bugs_commands` answer for its `python3` and check its exact line; here the
//! program runs.

use assert_cmd::Command;
use larch_test_support::installed_git;
use serde_json::{Value, json};
use std::fs;

/// Stands for pytest, which a host needn't have: it runs the test in the file that the
/// line names, and refuses a line without it.
const PYTEST: &str = "from pathlib import Path
import runpy
import sys

expected = 'python/tests/test_runtime_fixture.py'
if expected not in sys.argv:
    raise SystemExit(2)
Path('.runtime-pytest-shim-ran').write_text('ran\\n')
namespace = runpy.run_path(expected)
namespace['test_runtime_fixture']()
";

#[test]
fn a_changed_python_test_is_run_and_its_end_is_told() {
    for (body, status) in [("assert True", "passed"), ("assert False", "failed")] {
        let temporary = tempfile::tempdir().expect("temporary state");
        let root = temporary.path().join("repository");
        fs::create_dir_all(root.join("python/tests")).expect("repository");
        installed_git(&root, &["init", "-q", "-b", "main"]);
        installed_git(&root, &["config", "user.email", "test@example.com"]);
        installed_git(&root, &["config", "user.name", "Larch Test"]);
        fs::write(root.join("README.md"), "initial\n").expect("initial source");
        installed_git(&root, &["add", "-A"]);
        installed_git(&root, &["commit", "-q", "-m", "initial"]);
        let test = format!("def test_runtime_fixture():\n    {body}\n");
        fs::write(root.join("python/tests/test_runtime_fixture.py"), test).expect("test");
        fs::write(root.join("pytest.py"), PYTEST).expect("pytest");
        installed_git(&root, &["add", "-A"]);
        installed_git(&root, &["commit", "-q", "-m", "add runtime test"]);
        let fix = installed_git(&root, &["rev-parse", "HEAD"]);
        let fix = fix.trim();
        let manifest = temporary.path().join("manifest.json");
        let row = json!({
            "issue_number": 1,
            "cache_key": "runtime",
            "fix_sha": fix,
            "later_history_hash": "history-1",
            "bundle_path": "bundle-1.md",
            "mechanical_verdict": "",
            "touched_files": ["python/larch/zone-1.py"],
            "fix_time": 1,
            "added_lines": 100,
            "marker_references": [],
            "marker_fingerprint": "",
            "zones": ["python/larch/shared"],
            "baseline_extended": false,
            "diff_scan_status": "ok",
            "consumer_scan_status": "ok",
            "later_history_scan_status": "ok",
            "revert_scan_status": "ok",
        });
        fs::write(&manifest, json!({ "issues": [row] }).to_string()).expect("manifest");
        let run = temporary.path().join("run");
        Command::cargo_bin("larch")
            .expect("larch")
            .args(["analyze-bugs", "runtime", "--runtime-max", "1", "--run-dir"])
            .arg(&run)
            .arg("--manifest")
            .arg(&manifest)
            .arg("--ledger-path")
            .arg(temporary.path().join("ledger.jsonl"))
            .arg("--repo-root")
            .arg(&root)
            .assert()
            .success();
        let results = fs::read_to_string(run.join("runtime-results.jsonl")).expect("results");
        let results: Value = serde_json::from_str(&results).expect("JSON");
        assert_eq!(results["fix_sha"], json!(fix));
        assert_eq!(results["components"][0]["status"], json!(status), "{results}");
        let marker = fs::read_to_string(root.join(".runtime-pytest-shim-ran"));
        assert_eq!(marker.expect("it ran"), "ran\n");
    }
}
