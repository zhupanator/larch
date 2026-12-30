//! What one validation is made of: versions, limits and settings.

/// The version of what a full validation checks. It is part of the name of a
/// receipt. Raise it when a check is added, removed or changed in a way that
/// the validated tree itself does not show, such as another tool version.
pub const CONTRACT: &str = "v1";

/// The namespace of the receipts, on the remote that the branch goes to.
pub const RECEIPTS: &str = "refs/larch-validated";

pub const REMOTE: &str = "origin";
pub const MAIN: &str = "origin/main";

/// The coverage limit and exclusions of `.github/workflows/ci.yaml`.
pub const MIN_LINES: &str = "88.000";
pub const COVERAGE_IGNORE: &str =
    r"(^|/)(crates/larch-test-support|tests|fixtures)(/|$)|/build\.rs$";

/// What decides how a commit is validated, with the scripts that a step starts
/// to judge it. A merge of `main` that changes one of these needs a validation
/// of its own.
///
/// `Cargo.toml`, `crates/larch-lint` and all else under validation are left out:
/// a changed rule in them counts as code, and the run after the merge finds
/// where it clashes with a branch.
pub const VALIDATION: &[&str] = &[
    ".agnix.toml",
    ".cargo",
    ".github",
    ".gitleaks.toml",
    ".gitleaksignore",
    ".markdownlint.json",
    ".markdownlintignore",
    ".pre-commit-config.yaml",
    "Makefile",
    "agent-lint.toml",
    "clippy.toml",
    "crates/larch-core/data/credential-names.mk",
    "crates/larch-core/src/credential_names.rs",
    "crates/larch-test-support/isolation",
    "crates/larch-validate",
    "deny.toml",
    "rust-toolchain.toml",
    "scripts/larch.sh",
    "scripts/pre-commit-bash-syntax.sh",
    "scripts/pre-commit-shellcheck.sh",
    "scripts/test-rust-integration-consumer.sh",
    "scripts/validate-changed-files.sh",
];
/// How many merges of `main` a receipt may lie behind a head.
pub const MERGES: usize = 50;

/// The required checks that a receipt answers: all but the two secret scans.
pub const REPORTED: [&str; 9] = [
    "agent-lint",
    "agent-sync",
    "contains-pins",
    "lint",
    "lint-local",
    "rust-coverage",
    "rust-gate",
    "shellcheck",
    "test-harnesses-gate",
];
/// The one that holds back a merge: it is given last, and taken back.
pub const FAILED: &str = "rust-coverage";
/// Says who gives them on a pull request: `ci`, whose jobs then have these
/// names, or `receipt`. Only `main`'s copy counts, so no branch can choose.
pub const GIVER: &str = ".github/pull-request-checks";
/// Heads whose names begin so get them from a receipt whatever `main` says, to
/// prove the check on GitHub.
pub const PROOF_HEADS: &str = "receipt-proof/";

/// How many tests one test program runs at a time, and all of them together. The two
/// largest programs take 16 of the places. The other four let programs that compute
/// little and take long start beside them, not only when one of them has ended.
pub const TEST_THREADS: u32 = 8;
pub const ALL_TEST_THREADS: u32 = 20;

/// `fseventsd` past this many KiB stops a validation, and one below
/// `RESUME_PERCENT` of it lets the next start.
pub const MEMORY_LIMIT_KIB: u64 = 1024 * 1024;
pub const RESUME_PERCENT: u64 = 75;
pub const MACHINE_RETRIES: u32 = 3;
pub const MACHINE_WAIT_S: u64 = 45 * 60;

/// How long installed larch versions wait for all of a pull request's CI.
pub const DEADLINE_S: u64 = 7_200;
/// What a run is taken to need while no earlier one was measured.
pub const EXPECTED_RUN_S: u64 = 900;

/// How long a validation or a quick run may keep its turn, so that a test that hangs
/// doesn't stop everybody. The longest sound ones took about 4 minutes.
pub const TURN_LIMIT_S: u64 = 900;

/// One call of `make validate-wait`, inside a foreground limit of 170 s.
pub const WAIT_S: u64 = 150;

/// A receipt younger than this is never removed.
pub const RECEIPT_KEEP_S: u64 = 14 * 24 * 3_600;
pub const RECEIPT_REMOVALS: usize = 50;

/// A release archive, the checksum of it, and the program in it.
pub struct Release {
    pub name: &'static str,
    pub version: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub member: &'static str,
    pub version_arguments: &'static [&'static str],
}

/// The tools of CI, for the Mac that validates.
pub const RELEASES: [Release; 5] = [
    Release {
        name: "agent-lint",
        version: "4.0.9",
        url: "https://github.com/zhupanov/agent-lint/releases/download/v4.0.9/agent-lint-v4.0.9-aarch64-apple-darwin.tar.gz",
        sha256: "8758a647b998409de94238d98943a2b3a872849298e2ab041c459bd9a1a8184b",
        member: "agent-lint",
        version_arguments: &["--version"],
    },
    Release {
        name: "agnix",
        version: "0.62.1",
        url: "https://github.com/agent-sh/agnix/releases/download/v0.62.1/agnix-aarch64-apple-darwin.tar.gz",
        sha256: "5bc8740e975bf1bbc00468dfa7b34f0d6b23ebf67cc0d90e9fee559119ce1018",
        member: "agnix",
        version_arguments: &["--version"],
    },
    Release {
        name: "cargo-deny",
        version: "0.22.2",
        url: "https://github.com/EmbarkStudios/cargo-deny/releases/download/0.22.2/cargo-deny-0.22.2-aarch64-apple-darwin.tar.gz",
        sha256: "901e729e66a544985d85762b75d6e109e06a67372c8176a4faf7ef30ec2468cd",
        member: "cargo-deny-0.22.2-aarch64-apple-darwin/cargo-deny",
        version_arguments: &["--version"],
    },
    Release {
        name: "cargo-llvm-cov",
        version: "0.8.7",
        url: "https://github.com/taiki-e/cargo-llvm-cov/releases/download/v0.8.7/cargo-llvm-cov-aarch64-apple-darwin.tar.gz",
        sha256: "3efee732ed7e9a653e20d96c930e0ec799901289cce90f46bb20f627e2c0d2e9",
        member: "cargo-llvm-cov",
        version_arguments: &["llvm-cov", "--version"],
    },
    Release {
        name: "gitleaks",
        version: "8.30.1",
        url: "https://github.com/gitleaks/gitleaks/releases/download/v8.30.1/gitleaks_8.30.1_darwin_arm64.tar.gz",
        sha256: "b40ab0ae55c505963e365f271a8d3846efbc170aa17f2607f13df610a9aeb6a5",
        member: "gitleaks",
        version_arguments: &["version"],
    },
];

/// Installed with pip from the requirement files that CI reads.
pub const REQUIREMENTS: [&str; 2] = [
    ".github/workflows/requirements-lint.txt",
    ".github/workflows/requirements-agent-linters.txt",
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    const WORKFLOW: &str = include_str!("../../../.github/workflows/ci.yaml");
    const AGENT_TOOLS: &str =
        include_str!("../../../.github/actions/agent-tools-bootstrap/action.yaml");
    const MAKEFILE: &str = include_str!("../../../Makefile");

    fn version(name: &str) -> &'static str {
        RELEASES
            .iter()
            .find(|release| release.name == name)
            .expect("a pinned release")
            .version
    }

    #[test]
    fn the_limits_and_versions_are_those_of_ci() {
        for expected in [
            format!("RUST_COVERAGE_MIN_LINES: \"{MIN_LINES}\""),
            format!("RUST_COVERAGE_IGNORE_REGEX: '{COVERAGE_IGNORE}'"),
            format!("CARGO_LLVM_COV_VERSION: \"{}\"", version("cargo-llvm-cov")),
            format!("GITLEAKS_VERSION: \"{}\"", version("gitleaks")),
        ] {
            assert!(WORKFLOW.contains(&expected), "ci.yaml lacks {expected}");
        }
        for expected in [
            format!("AGENT_LINT_VERSION: \"{}\"", version("agent-lint")),
            format!("AGNIX_VERSION: \"{}\"", version("agnix")),
        ] {
            assert!(AGENT_TOOLS.contains(&expected), "missing {expected}");
        }
        let deny = format!("CARGO_DENY_VERSION ?= {}\n", version("cargo-deny"));
        assert!(MAKEFILE.contains(&deny), "the Makefile lacks {deny}");
    }

    #[test]
    fn every_script_that_a_step_starts_decides_the_validation() {
        let (_, targets) = MAKEFILE
            .split_once("# Validation of a commit on the Mac")
            .expect("the targets of the validation");
        let (targets, _) = targets
            .split_once("# Bash regression-harness")
            .expect("their end");
        let checks = include_str!("checks.rs");
        let hooks = include_str!("../../../.pre-commit-config.yaml");
        let hooks = hooks
            .lines()
            .filter_map(|line| line.trim().strip_prefix("entry: scripts/"))
            .map(|script| format!("scripts/{script}"));
        let scripts: Vec<String> = [checks, targets]
            .iter()
            .flat_map(|text| {
                text.split(|one: char| !one.is_alphanumeric() && !"/._-".contains(one))
            })
            .filter(|word| Path::new(word).extension().is_some_and(|end| end == "sh"))
            .map(ToOwned::to_owned)
            .chain(hooks)
            .collect();
        // What `rustc` compiles into the driver from beside it.
        let main = include_str!("main.rs");
        let beside = main
            .lines()
            .filter_map(|line| line.strip_prefix("#[path = \"../../")?.strip_suffix("\"]"));
        for path in beside {
            let path = format!("crates/{path}");
            assert!(VALIDATION.contains(&path.as_str()), "{path}");
        }
        assert!(VALIDATION.contains(&"crates/larch-core/src/credential_names.rs"));
        assert!(VALIDATION.contains(&"crates/larch-core/data/credential-names.mk"));
        for known in ["scripts/larch.sh", "scripts/validate-changed-files.sh"] {
            assert!(scripts.iter().any(|script| script == known), "{scripts:?}");
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for script in &scripts {
            assert!(root.join(script).exists(), "there is no {script}");
            assert!(
                VALIDATION
                    .iter()
                    .any(|path| Path::new(script).starts_with(path)),
                "{script} is not in VALIDATION"
            );
        }
    }

    #[test]
    fn every_release_is_pinned_by_version_and_checksum() {
        for release in &RELEASES {
            assert!(release.url.contains(release.version), "{}", release.name);
            assert!(release.url.starts_with("https://github.com/"));
            assert_eq!(release.sha256.len(), 64, "{}", release.name);
        }
    }
}
