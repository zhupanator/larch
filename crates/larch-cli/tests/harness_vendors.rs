//! No shell harness starts a vendor program of the person who runs it (#10057).

use larch_core::{VendorProgram, account_vendor};
use std::{
    collections::BTreeSet,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    thread,
};

/// The harnesses that run a larch command which can start a vendor.
const HARNESSES: [&str; 3] = [
    "scripts/test-external-tool-registry.sh",
    "scripts/test-prompt-template-invariants.sh",
    "scripts/test-token-vendor-scrapers.sh",
];

/// What such a command looks like after `larch.sh`.
const VENDOR_COMMANDS: [&str; 5] = [
    "agent check-reviewers",
    "agent launch-",
    "implement step2-dispatch",
    "review-and-fix apply-findings",
    "review-and-fix step5",
];

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("a workspace")
        .to_path_buf()
}

/// Every name by which larch starts a vendor program.
fn vendor_names() -> BTreeSet<&'static str> {
    [
        VendorProgram::Claude,
        VendorProgram::Codex,
        VendorProgram::Cursor,
    ]
    .into_iter()
    .flat_map(|vendor| {
        let vendor = account_vendor(vendor);
        let launcher = vendor.launcher().map(|(name, _)| name);
        vendor.executables().iter().copied().chain(launcher)
    })
    .collect()
}

/// The harnesses share nothing, so they run side by side.
#[test]
fn the_harnesses_start_no_installed_vendor() {
    thread::scope(|scope| {
        for harness in HARNESSES {
            scope.spawn(|| starts_no_installed_vendor(harness));
        }
    });
}

fn starts_no_installed_vendor(harness: &str) {
    let installed = tempfile::tempdir().expect("directory");
    let started = installed.path().join("started");
    for name in vendor_names() {
        let program = installed.path().join(name);
        let script = format!("#!/bin/sh\necho \"$0 $*\" >> '{}'\n", started.display());
        larch_test_support::write_program(&program, &script);
    }
    let path = env::var("PATH").expect("PATH");
    let output = Command::new("bash")
        .arg(repository().join(harness))
        .env("PATH", format!("{}:{path}", installed.path().display()))
        .env("LARCH_BINARY", env!("CARGO_BIN_EXE_larch"))
        .output()
        .expect("a run");
    let started = fs::read_to_string(&started).unwrap_or_default();
    assert_eq!(started, "", "{harness} started an installed vendor");
    assert!(
        output.status.success(),
        "{harness}: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn every_harness_that_can_start_a_vendor_is_checked_above() {
    let root = repository();
    let skills = fs::read_dir(root.join("skills")).expect("skills");
    let mut directories = skills
        .map(|skill| skill.expect("a skill").path().join("scripts"))
        .filter(|scripts| scripts.is_dir())
        .collect::<Vec<_>>();
    directories.push(root.join("scripts"));
    let mut found = directories
        .iter()
        .flat_map(|directory| fs::read_dir(directory).expect("scripts"))
        .map(|entry| entry.expect("a script").path())
        .filter(|path| is_harness(path))
        .filter(|path| {
            let text = fs::read_to_string(path).expect("a harness");
            text.lines().any(starts_a_vendor_command)
        })
        .map(|path| path.strip_prefix(&root).expect("inside").to_path_buf())
        .collect::<Vec<_>>();
    found.sort();
    assert_eq!(found, HARNESSES.map(PathBuf::from), "add the harness above and isolate it");
}

fn is_harness(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    name.starts_with("test-") && name.ends_with(".sh")
}

/// `line` runs one of the commands, and doesn't only look for its text.
fn starts_a_vendor_command(line: &str) -> bool {
    let line = line.trim_start();
    if line.starts_with('#') || line.contains("grep") || line.contains("assert") {
        return false;
    }
    line.split("/scripts/larch.sh\" ")
        .skip(1)
        .any(|command| VENDOR_COMMANDS.iter().any(|it| command.starts_with(it)))
}
