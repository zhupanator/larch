//! `ci rust-select` in a shallow clone that the installed `git` makes.

use std::{fs, path::Path, process::Command};

use larch_test_support::{RunFolder, git};

#[test]
fn a_shallow_clone_cannot_prove_a_comparison_base() {
    let folder = RunFolder::new();
    let upstream = folder.path().join("upstream");
    fs::create_dir_all(upstream.join("docs")).expect("folder");
    git(&upstream, &["init", "-q"]);
    let commit = |name: &str| {
        fs::write(upstream.join("docs").join(name), name).expect(name);
        git(&upstream, &["add", "-A"]);
        git(&upstream, &["commit", "-q", "-m", name]);
        git(&upstream, &["rev-parse", "HEAD"])
    };
    let [base, head] = ["base.md", "head.md"].map(commit);
    let source = format!("file://{}", upstream.display());
    let cloned = Command::new("git")
        .args(["clone", "--quiet", "--depth", "1", &source, "shallow"])
        .current_dir(folder.path())
        .status();
    assert!(cloned.expect("git").success());

    let selected = |repository: &Path| {
        let output = Command::new(env!("CARGO_BIN_EXE_larch"))
            .args(["ci", "rust-select", "--event-name", "pull_request"])
            .args(["--base-sha", &base, "--head-sha", &head, "--repo-root"])
            .arg(repository)
            .output()
            .expect("larch");
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<serde_json::Value>(&output.stdout).expect("JSON")
    };
    let shallow = selected(&folder.path().join("shallow"));
    assert_eq!(shallow["mode"], "full", "{shallow}");
    assert_eq!(shallow["full_run_trigger"], "base-commit-failed");
    // The whole history has the base, and a change of documents needs no tests.
    let whole = selected(&upstream);
    assert_eq!(whole["mode"], "skip", "{whole}");
}
