//! What a full validation runs, in order: what is cheap comes first.

use std::path::Path;

use crate::host::{Host, Step};
use crate::pins::{COVERAGE_IGNORE, MIN_LINES};

/// Where a run keeps what it makes besides build output.
pub struct Places<'a> {
    pub root: &'a Path,
    pub request: &'a Path,
}

fn pair(name: &str, value: impl Into<String>) -> (String, String) {
    (name.to_owned(), value.into())
}

/// The secret scans of the commits after `base`, and of the files at HEAD.
/// The range is scanned as in CI: `--remerge-diff` shows what a merge adds to
/// the one git makes itself, which git can't do for more than two parents.
pub fn secret_scans(places: &Places, base: &str) -> Vec<Step> {
    let scan = |name: &str, range: &str| {
        // When git fails, gitleaks logs an error and still exits 0.
        let script = "out=\"$(gitleaks detect --source . --config .gitleaks.toml --redact \
             --no-banner --no-color --log-opts \"$1\" 2>&1)\"; rc=$?; printf '%s\\n' \"$out\"; \
             case \"$out\" in *' ERR '*) echo 'gitleaks could not read the history'; exit 1 ;; esac; \
             exit \"$rc\"";
        Step::new(name, places.root, &["sh", "-c", script, "scan", range])
    };
    let files = "set -e; mkdir -p \"$1\"; git archive HEAD | tar -x -C \"$1\"; \
         gitleaks detect --source \"$1\" --config .gitleaks.toml --redact --no-banner --no-git; \
         rm -rf \"$1\"";
    let copy = places.request.join("tree").display().to_string();
    vec![
        scan("secrets", &format!("--remerge-diff {base}..HEAD")),
        scan(
            "secrets-of-octopus-merges",
            &format!("--diff-merges=first-parent --min-parents=3 {base}..HEAD"),
        ),
        Step::new(
            "secrets-in-files",
            places.root,
            &["sh", "-c", files, "scan", &copy],
        ),
    ]
}

/// The linters, all of them whatever fails, before anything is compiled.
pub fn linters(root: &Path) -> Step {
    Step::new(
        "linters",
        root,
        &[
            "make",
            "--no-print-directory",
            "-k",
            "-j",
            "8",
            "validate-linters",
        ],
    )
}

/// The checks that need no coverage build.
pub fn uninstrumented(root: &Path) -> Vec<Step> {
    let plain = [
        pair("CARGO_PROFILE_DEV_DEBUG", "0"),
        pair("CARGO_PROFILE_TEST_DEBUG", "0"),
    ];
    vec![
        Step::new(
            "dependency-policy",
            root,
            &["cargo", "deny", "--locked", "--all-features", "check"],
        ),
        Step::new(
            "clippy",
            root,
            &["make", "--no-print-directory", "rust-clippy"],
        )
        .with_env(&plain),
    ]
}

/// The environment that makes cargo build and run for coverage, as
/// `cargo llvm-cov show-env` prints it for a build directory of its own.
pub fn coverage_environment(host: &dyn Host, root: &Path) -> Result<Vec<(String, String)>, String> {
    let target = root.join("target/llvm-cov-target").display().to_string();
    let own = [
        pair("CARGO_TARGET_DIR", target),
        // Processes of one program share four files, see the coverage action.
        pair("LLVM_PROFILE_FILE_NAME", "larch-%4m.profraw"),
        pair("CARGO_INCREMENTAL", "0"),
        pair("CARGO_PROFILE_TEST_DEBUG", "0"),
        pair("CARGO_PROFILE_TEST_OPT_LEVEL", "0"),
    ];
    let step =
        Step::new("coverage", root, &["cargo", "llvm-cov", "show-env", "--sh"]).with_env(&own);
    let (passed, text) = host.capture(&step)?;
    if !passed {
        return Err(format!("cargo llvm-cov show-env failed: {}", text.trim()));
    }
    let mut environment = own.to_vec();
    environment.extend(parse_environment(&text)?);
    if !environment
        .iter()
        .any(|(name, _)| name == "LLVM_PROFILE_FILE")
    {
        return Err("cargo llvm-cov show-env names no profile file".to_owned());
    }
    Ok(environment)
}

pub fn parse_environment(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut environment = Vec::new();
    for line in text.lines().filter(|line| line.starts_with("export ")) {
        let (name, value) = line["export ".len()..]
            .split_once('=') // lint-kv-codec: ok cargo-llvm-cov's shell output, read by a crate without dependencies
            .ok_or_else(|| format!("unexpected line: {line}"))?;
        let value = value
            .strip_prefix('\'')
            .and_then(|value| value.strip_suffix('\''))
            .unwrap_or(value);
        if value.contains('\'') {
            return Err(format!("a quote in the value of {name}"));
        }
        // This one tells cargo-llvm-cov to run nothing itself.
        if name != "CARGO_LLVM_COV_SHOW_ENV" {
            environment.push(pair(name, value));
        }
    }
    Ok(environment)
}

/// Everything that uses the one coverage build, with that build. `coverage` is
/// from `coverage_environment`, whose second entry names the profiles; `clean`
/// and `report` get that one alone, since they find the directory themselves.
pub fn instrumented(places: &Places, coverage: &[(String, String)], threads: u32) -> Vec<Step> {
    let root = places.root;
    let larch = root
        .join("target/llvm-cov-target/debug/larch")
        .display()
        .to_string();
    let plugin = places.request.join("plugin").display().to_string();
    let report = places.request.join("lcov.info").display().to_string();
    let threads = threads.to_string();
    let runtime = [
        pair("CLAUDE_PLUGIN_ROOT", root.display().to_string()),
        pair("LARCH_BINARY", &larch),
    ];
    // CI counts the policy scan and the tests. What else runs the same program
    // keeps its profiles out of the figure.
    let uncounted = [pair(
        "LLVM_PROFILE_FILE",
        places
            .request
            .join("uncounted-%4m.profraw")
            .display()
            .to_string(),
    )];
    let own = |name: &str, script: &str| {
        Step::new(name, root, &["sh", "-ec", script, "check", &plugin])
            .with_env(&runtime)
            .with_env(&uncounted)
    };
    vec![
        // Old executables in the directory can only lower the figure, so the
        // build is kept; profiles are this run's alone.
        Step::new("old-profiles", root, &["cargo", "llvm-cov", "clean", "--profraw-only"])
            .with_env(&coverage[1..2]),
        Step::new(
            "build",
            root,
            &["cargo", "test", "--workspace", "--all-features", "--locked", "--no-run"],
        )
        .with_env(coverage),
        Step::new("policy-scan", root, &["scripts/larch.sh", "lint", "all"])
            .with_env(coverage)
            .with_env(&runtime),
        own(
            "agent-sync",
            "scripts/larch.sh generate check
             scripts/larch.sh lint rule topology-rule-paths
             scripts/larch.sh lint rule focus-area-enum",
        ),
        own("contains-pins", "scripts/larch.sh checks contains-pins"),
        own(
            "plugin",
            "scripts/larch.sh --version; scripts/larch.sh release plugin-runtime --output \"$1\"",
        ),
        own(
            "bootstrap",
            "sum=\"$(shasum -a 256 \"$LARCH_BINARY\")\"
             LARCH_TEST_RUST_BINARY=\"$LARCH_BINARY\" LARCH_TEST_RUST_BINARY_SHA256=\"${sum%% *}\" \\
                 RUST_CI_MODE=full bash scripts/test-rust-integration-consumer.sh
             make --no-print-directory test-findings-classification",
        ),
        own(
            "shell-harnesses",
            "make --no-print-directory -k test-harnesses HARNESS_LARCH=\"$LARCH_BINARY\"",
        ),
        Step::new(
            "tests-and-doctests",
            root,
            &[
                "cargo", "test", "--workspace", "--all-features", "--locked", "--no-fail-fast",
                "--", "--test-threads", &threads,
            ],
        )
        .with_env(coverage),
        Step::new(
            "coverage",
            root,
            &[
                "cargo", "llvm-cov", "report", "--ignore-filename-regex", COVERAGE_IGNORE,
                "--fail-under-lines", MIN_LINES, "--lcov", "--output-path", &report,
            ],
        )
        .with_env(&coverage[1..2]),
        Step::new(
            "test-homes",
            root,
            &["crates/larch-test-support/isolation/run-test.sh", "--clean"],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_of_the_coverage_tool_is_read_without_its_marker() {
        let text = "info: x\nexport RUSTFLAGS='-C a=b --cfg c'\nexport CARGO_LLVM_COV=1\n\
                    export CARGO_LLVM_COV_SHOW_ENV=1\n";
        assert_eq!(
            parse_environment(text),
            Ok(vec![
                pair("RUSTFLAGS", "-C a=b --cfg c"),
                pair("CARGO_LLVM_COV", "1")
            ])
        );
        assert!(parse_environment("export A='it'\\''s'").is_err());
    }

    #[test]
    fn nothing_but_the_tests_and_the_policy_scan_adds_to_the_coverage() {
        let places = Places {
            root: Path::new("/clone"),
            request: Path::new("/request"),
        };
        let coverage = [
            pair("CARGO_TARGET_DIR", "/t"),
            pair("LLVM_PROFILE_FILE_NAME", "counted"),
            pair("LLVM_PROFILE_FILE", "/t/counted"),
        ];
        let counted: Vec<String> = instrumented(&places, &coverage, 8)
            .into_iter()
            .filter(|step| step.env.contains(&coverage[2]))
            .map(|step| step.name)
            .collect();
        assert_eq!(counted, ["build", "policy-scan", "tests-and-doctests"]);
    }
}
