//! What a full validation runs, in order: what is cheap comes first.

use std::path::Path;

use crate::host::Step;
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

/// Defines `through_make`, which runs `make` and ends as it does, but with the
/// code of a recipe that a signal ended or whose program could not start: 126
/// and above. `make` itself gives 2 for every failed recipe. So the recipes run
/// in a shell that writes such codes down. It is made in `$MAKE_ENDS`.
const THROUGH_MAKE: &str = r#"through_make() {
    { mkdir -p "$MAKE_ENDS" && rm -f "$MAKE_ENDS/codes" && printf '%s\n' '#!/bin/sh' \
        '/bin/sh "$@"' 'code=$?' '[ "$code" -lt 126 ] || echo "$code" >> "${0%/*}/codes"' \
        'exit "$code"' > "$MAKE_ENDS/shell" && chmod +x "$MAKE_ENDS/shell"; } || exit 126
    make --no-print-directory SHELL="$MAKE_ENDS/shell" "$@" || {
        code=$?
        [ ! -s "$MAKE_ENDS/codes" ] || code="$(tail -n 1 "$MAKE_ENDS/codes")"
        exit "$code"
    }
}
"#;

/// A shell script that can call `through_make`.
fn with_make(name: &str, places: &Places, script: &str, arguments: &[&str]) -> Step {
    let script = format!("{THROUGH_MAKE}{script}");
    let mut argv = vec!["sh", "-ec", &script, "check"];
    argv.extend_from_slice(arguments);
    let ends = places.request.join("make").display().to_string();
    Step::new(name, places.root, &argv).with_env(&[pair("MAKE_ENDS", ends)])
}

/// The linters, all of them whatever fails, before anything is compiled.
pub fn linters(places: &Places) -> Step {
    let script = "through_make -k -j 8 validate-linters";
    with_make("linters", places, script, &[])
}

/// The steps that fetch. Their failure says nothing about the code.
pub const FETCHES: [&str; 2] = ["crates", "advisories"];

/// Get the crates, the index and the advisories, so that the checks after it
/// judge without the network. The crates are fetched for a copy, where Cargo may
/// bring `Cargo.lock` up to date: whether it is so is a check of the code.
pub fn dependencies(places: &Places) -> Vec<Step> {
    let copy = places.request.join("crates").display().to_string();
    let [crates, advisories] = FETCHES;
    let fetch = "rm -rf \"$1\"; mkdir -p \"$1\"; git archive HEAD | tar -x -C \"$1\"; \
         (cd \"$1\"; cargo fetch); rm -rf \"$1\"";
    // The second reads `deny.toml`, which the fetch of the advisories needs.
    let settings = "cargo metadata --locked --offline --format-version 1 > /dev/null; \
         cargo deny --locked --offline --all-features check sources";
    vec![
        Step::new(crates, places.root, &["sh", "-ec", fetch, "fetch", &copy]),
        Step::new("dependency-settings", places.root, &["sh", "-ec", settings]),
        Step::new(
            advisories,
            places.root,
            &["cargo", "deny", "--locked", "--all-features", "fetch"],
        ),
    ]
}

/// The checks that need no coverage build.
pub fn uninstrumented(places: &Places) -> Vec<Step> {
    let root = places.root;
    let plain = [
        pair("CARGO_PROFILE_DEV_DEBUG", "0"),
        pair("CARGO_PROFILE_TEST_DEBUG", "0"),
    ];
    vec![
        Step::new(
            "dependency-policy",
            root,
            &[
                "cargo",
                "deny",
                "--locked",
                "--offline",
                "--all-features",
                "check",
            ],
        ),
        with_make("clippy", places, "through_make rust-clippy", &[]).with_env(&plain),
    ]
}

/// Settings of `cargo llvm-cov` for a build directory of its own.
fn coverage_settings(root: &Path) -> [(String, String); 5] {
    let target = root.join("target/llvm-cov-target").display().to_string();
    [
        // Processes of one program share four files, see the coverage action.
        pair("LLVM_PROFILE_FILE_NAME", "larch-%4m.profraw"),
        pair("CARGO_TARGET_DIR", target),
        pair("CARGO_INCREMENTAL", "0"),
        pair("CARGO_PROFILE_TEST_DEBUG", "0"),
        pair("CARGO_PROFILE_TEST_OPT_LEVEL", "0"),
    ]
}

/// A program that builds or runs with coverage and counts for the figure, in
/// the environment that `cargo llvm-cov show-env` prints for a shell. Its
/// marker is taken out, since it tells cargo-llvm-cov to run nothing itself.
fn counted(name: &str, root: &Path, argv: &[&str]) -> Step {
    let script = "settings=\"$(cargo llvm-cov show-env --sh)\"; eval \"$settings\"; \
         unset CARGO_LLVM_COV_SHOW_ENV; test -n \"$LLVM_PROFILE_FILE\"; exec \"$@\"";
    let mut whole = vec!["sh", "-ec", script, "coverage"];
    whole.extend_from_slice(argv);
    Step::new(name, root, &whole).with_env(&coverage_settings(root))
}

/// Everything that uses the one coverage build, with that build. `clean` and
/// `report` get the name of the profiles alone: they find the directory.
pub fn instrumented(places: &Places, threads: u32) -> Vec<Step> {
    let root = places.root;
    let larch = root
        .join("target/llvm-cov-target/debug/larch")
        .display()
        .to_string();
    let plugin = places.request.join("plugin").display().to_string();
    let report = places.request.join("lcov.info").display().to_string();
    let threads = threads.to_string();
    let profiles = &coverage_settings(root)[..1];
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
        with_make(name, places, script, &[&plugin])
            .with_env(&runtime)
            .with_env(&uncounted)
    };
    vec![
        // Old executables in the directory can only lower the figure, so the
        // build is kept; profiles are this run's alone.
        Step::new("old-profiles", root, &["cargo", "llvm-cov", "clean", "--profraw-only"])
            .with_env(profiles),
        counted(
            "build",
            root,
            &["cargo", "test", "--workspace", "--all-features", "--locked", "--no-run"],
        ),
        counted("policy-scan", root, &["scripts/larch.sh", "lint", "all"])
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
             through_make test-findings-classification",
        ),
        own(
            "shell-harnesses",
            "through_make -k test-harnesses HARNESS_LARCH=\"$LARCH_BINARY\"",
        ),
        counted(
            "tests-and-doctests",
            root,
            &[
                "cargo", "test", "--workspace", "--all-features", "--locked", "--no-fail-fast",
                "--", "--test-threads", &threads,
            ],
        ),
        Step::new(
            "coverage",
            root,
            &[
                "cargo", "llvm-cov", "report", "--ignore-filename-regex", COVERAGE_IGNORE,
                "--fail-under-lines", MIN_LINES, "--lcov", "--output-path", &report,
            ],
        )
        .with_env(profiles),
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
    use crate::fake::starts;
    use crate::host::{CALL, Host, Machine};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn ended(step: &Step) -> Option<i32> {
        let host = Machine {
            own_groups: true,
            answer_within: CALL,
        };
        host.capture(step).expect("an end").0
    }

    /// It needs real programs: only `make` itself shows what it hides.
    #[test]
    fn a_step_through_make_ends_with_the_code_of_a_program_that_was_broken_off() {
        let _alone = starts();
        let home = tempfile::tempdir().expect("home");
        let places = Places {
            root: home.path(),
            request: &home.path().join("request"),
        };
        let recipes = "passes:\n\ttrue\nfails:\n\texit 3\nkilled:\n\tkill -9 $$$$\n\
             missing:\n\tno-such-program-of-larch\nnested:\n\t$(MAKE) missing\n";
        fs::write(home.path().join("Makefile"), recipes).expect("a Makefile");
        // In this order: what an earlier call wrote down says nothing later.
        for (targets, code) in [
            ("killed", 137),
            ("missing", 127),
            ("nested", 127),
            ("-k fails missing", 127),
            ("fails", 2),
            ("passes", 0),
        ] {
            let script = format!("through_make {targets}");
            let step = with_make("x", &places, &script, &[]);
            assert_eq!(ended(&step), Some(code), "{targets}");
        }
    }

    /// The recipe of a linter in larch's own Makefile, with made-up tools.
    #[test]
    fn a_linter_tells_a_missing_or_killed_tool_from_what_it_finds() {
        let _alone = starts();
        let home = tempfile::tempdir().expect("home");
        let places = Places {
            root: &Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
            request: &home.path().join("request"),
        };
        let tools = home.path().join("tools");
        let script = "through_make validate-lint-agnix VALIDATE_TOOLS=\"$1\"";
        let step = with_make("x", &places, script, &[&tools.display().to_string()]);
        assert_eq!(ended(&step), Some(127), "no tools");
        fs::create_dir_all(tools.join("bin")).expect("directory");
        for (agnix, code) in [("kill -9 $$", 137), ("exit 1", 2), ("exit 0", 0)] {
            for (name, script) in [("pre-commit", ""), ("agnix", agnix)] {
                let program = tools.join("bin").join(name);
                fs::write(&program, format!("#!/bin/sh\n{script}\n")).expect("a tool");
                fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("mode");
            }
            assert_eq!(ended(&step), Some(code), "{agnix}");
        }
    }

    #[test]
    fn nothing_but_the_tests_and_the_policy_scan_adds_to_the_coverage() {
        let places = Places {
            root: Path::new("/clone"),
            request: Path::new("/request"),
        };
        let counted: Vec<String> = instrumented(&places, 8)
            .into_iter()
            .filter(|step| step.argv.iter().any(|word| word.contains("show-env")))
            .map(|step| step.name)
            .collect();
        assert_eq!(counted, ["build", "policy-scan", "tests-and-doctests"]);
    }
}
