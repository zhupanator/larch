//! What larch reads of the installed Cargo's `metadata`, whose stored output its
//! unit tests take.

use std::{fs, process::Command};

use larch_test_support::{RunFolder, git, stored_cargo_metadata, write_cargo_workspace};
use serde_json::Value;

/// How `larch <arguments>` ended, and what it said on both outputs.
fn larch(arguments: &[&str]) -> (Option<i32>, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_larch"))
        .args(arguments)
        .output()
        .expect("larch");
    let text = |bytes| String::from_utf8(bytes).expect("UTF-8");
    (
        output.status.code(),
        text(output.stdout),
        text(output.stderr),
    )
}

#[test]
fn the_stored_metadata_is_what_cargo_says() {
    let folder = RunFolder::new();
    // A temporary folder may have any name.
    let root = folder
        .path()
        .join("O'Brien #1 50% ^\\z \"é\"/the/workspace");
    fs::create_dir_all(&root).expect("workspace");
    let root = root.canonicalize().expect("real path");
    write_cargo_workspace(&root);
    // The one that larch's own calls take.
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .args(["--locked", "--offline"])
        .current_dir(&root)
        .output()
        .expect("cargo");
    assert!(output.status.success(), "{output:?}");
    let read = |text: &str| {
        let mut read: Value = serde_json::from_str(text).expect("JSON");
        // Settings of whoever runs the tests move both, and larch reads neither.
        for folder in ["target_directory", "build_directory"] {
            read.as_object_mut().expect("an object").remove(folder);
        }
        read
    };
    let said = String::from_utf8(output.stdout).expect("UTF-8");
    assert_eq!(
        read(&stored_cargo_metadata(&root)),
        read(&said),
        "if Cargo is a new one, store this in crates/larch-test-support/fixtures/cargo-metadata.json, with /the/workspace for {}:\n{said}",
        root.display()
    );
}

/// Both commands that ask for it, where Cargo has an answer and where it has none.
#[test]
fn larch_reads_cargos_answer_and_tells_that_there_is_none() {
    let folder = RunFolder::new();
    let root = folder.path();
    let commit = |name: &str, text: &str| {
        fs::create_dir_all(root.join(name).parent().expect("folder")).expect("folder");
        fs::write(root.join(name), text).expect(name);
        git(root, &["add", "--all"]);
        git(root, &["commit", "--quiet", "-m", name]);
        git(root, &["rev-parse", "HEAD"])
    };
    git(root, &["init", "--quiet"]);
    let place = root.to_str().expect("text");

    let clippy = ["checks", "rust-clippy", "--repo-root", place];
    // However the folders above it look, Cargo finds this one.
    commit("Cargo.toml", "no manifest\n");
    commit("crates/x/src/lib.rs", "");
    let (code, _, errors) = larch(&[&clippy[..], &["crates/x/src/lib.rs"]].concat());
    assert_eq!(code, Some(1), "{errors}");
    let told = "RUST_CLIPPY_HOOK_RAN=false REASON=cargo-metadata-failed";
    assert!(errors.lines().any(|line| line == told), "{errors}");

    write_cargo_workspace(root);
    let base = commit("README.md", "A workspace.\n");
    let head = commit("leaf/src/lib.rs", "pub fn value() -> u8 { 2 }\n");
    let select = ["ci", "rust-select", "--event-name", "pull_request"];
    let where_ = [
        "--base-sha",
        &base,
        "--head-sha",
        &head,
        "--repo-root",
        place,
    ];
    let (_, said, errors) = larch(&[&select[..], &where_].concat());
    let selection: Value = serde_json::from_str(&said).expect("JSON");
    assert_eq!(selection["mode"], "partial", "{said}{errors}");
    let affected = serde_json::json!(["larch-cli", "leaf"]);
    assert_eq!(selection["affected_packages"], affected, "{said}");
}
