//! No shell harness starts a vendor program of the person who runs it (#10057).

use larch_core::{VendorProgram, account_vendor};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// The harnesses that run a larch command which can start a vendor.
const HARNESSES: [&str; 3] = [
    "scripts/test-external-tool-registry.sh",
    "scripts/test-prompt-template-invariants.sh",
    "scripts/test-token-vendor-scrapers.sh",
];

const NO_VENDOR: &str = "crates/larch-test-support/isolation/no-vendor.sh";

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

/// Each harness runs with the others in `make test-harnesses`, through
/// `no-vendor.sh`, which fails when it starts an installed vendor.
#[test]
fn each_harness_runs_where_a_started_vendor_is_found() {
    let makefile = fs::read_to_string(repository().join("Makefile")).expect("Makefile");
    let all = makefile
        .lines()
        .filter(|line| line.starts_with("test-harnesses-"))
        .flat_map(str::split_whitespace)
        .collect::<BTreeSet<_>>();
    for harness in HARNESSES {
        let runs = makefile
            .split("\n\n")
            .flat_map(|rules| rules.lines().zip(rules.lines().skip(1)))
            .filter(|(_, line)| line.contains(harness) && !line.trim_start().starts_with('#'))
            .collect::<Vec<_>>();
        let [(rule, recipe)] = runs[..] else {
            panic!("{harness} runs elsewhere too: {runs:?}")
        };
        assert!(
            recipe.ends_with(&format!(
                " env LARCH_BINARY=\"$(HARNESS_LARCH)\" {NO_VENDOR} bash {harness}"
            )),
            "{recipe}"
        );
        let (target, _) = rule.split_once(':').expect("a rule");
        assert!(all.contains(target), "{target}");
    }
}

#[test]
fn a_started_vendor_fails_its_harness() {
    let run = |script: &str| {
        let output = Command::new(repository().join(NO_VENDOR))
            .args(["sh", "-c", script])
            .output()
            .expect("a run");
        let said = String::from_utf8_lossy(&output.stderr).into_owned();
        (output.status.code(), said)
    };
    for name in vendor_names() {
        let (code, said) = run(&format!("{name} --version; exit 0"));
        assert_eq!(code, Some(1), "{name}: {said}");
        assert!(said.ends_with(&format!(":\n{name} --version\n")), "{said}");
    }
    let (code, said) = run("codex exec; exit 143");
    assert_eq!(code, Some(143), "{said}");
    assert!(said.contains("started an installed vendor"), "{said}");
    assert_eq!(run("exit 3"), (Some(3), String::new()));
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
    assert_eq!(
        found,
        HARNESSES.map(PathBuf::from),
        "add the harness above, isolate it, and run it through no-vendor.sh"
    );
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
