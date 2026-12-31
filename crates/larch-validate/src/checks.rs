//! What a full validation runs, and what each step needs. The list goes from
//! cheap to dear: a failure ends only what comes after it, see `run.rs`.
//!
//! Steps that don't need each other run at the same time, so no two of them may
//! write the same file. Clippy and the build of the tests have a build directory
//! each, and what runs larch besides the tests has a copy of it.

use std::path::Path;

use crate::host::{Kind, Step};
use crate::suite::{self, RUNNER};

/// What Cargo said about the build, in the request's directory.
pub const BUILT: &str = "built.json";

/// The step that stands for all test programs and the doctests.
pub const TESTS: &str = "tests-and-doctests";

/// Where a validation builds larch and all its tests, with all features. It holds no
/// counters for coverage, which GitHub measures alone. A build with them is never in here:
/// Cargo could take its programs for those of this one.
pub const BUILD: &str = "target/all-features";

/// Where a run keeps what it makes besides build output.
pub struct Places<'a> {
    pub root: &'a Path,
    pub request: &'a Path,
}

fn pair(name: &str, value: impl Into<String>) -> (String, String) {
    (name.to_owned(), value.into())
}

/// The names of `secret_scans`. What starts before they have passed takes a few seconds
/// and publishes nothing.
const SCANS: [&str; 3] = ["secrets", "secrets-of-octopus-merges", "secrets-in-files"];

/// The secret scans of the commits after `base`, and of the files at `head`.
/// The range is scanned as in CI: `--remerge-diff` shows what a merge adds to
/// the one git makes itself, which git can't do for more than two parents.
pub fn secret_scans(places: &Places, base: &str, head: &str) -> Vec<Step> {
    let scan = |name: &str, range: &str| {
        // When git fails, gitleaks logs an error and still exits 0.
        let script = "out=\"$(gitleaks detect --source . --config .gitleaks.toml --redact \
             --no-banner --no-color --log-opts \"$1\" 2>&1)\"; rc=$?; printf '%s\\n' \"$out\"; \
             case \"$out\" in *' ERR '*) echo 'gitleaks could not read the history'; exit 1 ;; esac; \
             exit \"$rc\"";
        Step::new(name, places.root, &["sh", "-c", script, "scan", range])
    };
    let files = "set -e; mkdir -p \"$1\"; git archive \"$2\" | tar -x -C \"$1\"; \
         gitleaks detect --source \"$1\" --config .gitleaks.toml --redact --no-banner --no-git; \
         rm -rf \"$1\"";
    let copy = places.request.join("tree").display().to_string();
    let [commits, merges, in_files] = SCANS;
    vec![
        scan(commits, &format!("--remerge-diff {base}..{head}")),
        scan(
            merges,
            &format!("--diff-merges=first-parent --min-parents=3 {base}..{head}"),
        ),
        Step::new(
            in_files,
            places.root,
            &["sh", "-c", files, "scan", &copy, head],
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
    make -f Makefile --no-print-directory SHELL="$MAKE_ENDS/shell" "$@" || {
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
    // Each step writes the codes of its own recipes.
    let ends = places.request.join("make").join(name);
    let ends = ends.display().to_string();
    Step::new(name, places.root, &argv).with_env(&[pair("MAKE_ENDS", ends)])
}

/// The linters, all of them whatever fails. With `changed`, those that take
/// files get the changed ones only.
pub fn linters(places: &Places, changed: bool) -> Step {
    let changed = if changed { " VALIDATE_CHANGED=1" } else { "" };
    let script = format!("through_make -k -j 8 validate-linters{changed}");
    with_make("linters", places, &script, &[])
}

/// The steps that fetch. Their failure says nothing about the code.
pub const FETCHES: [&str; 2] = ["crates", "advisories"];

/// Get the crates, the index and the advisories, so that the checks after it
/// judge without the network. The crates are fetched for a copy, where Cargo may
/// bring `Cargo.lock` up to date: whether it is so is a check of the code.
fn dependencies(places: &Places, head: &str) -> Vec<Step> {
    let copy = places.request.join("crates").display().to_string();
    let [crates, advisories] = FETCHES;
    let fetch = "rm -rf \"$1\"; mkdir -p \"$1\"; git archive \"$2\" | tar -x -C \"$1\"; \
         (cd \"$1\"; cargo fetch); rm -rf \"$1\"";
    // The second reads `deny.toml`, which the fetch of the advisories needs.
    let settings = "cargo metadata --locked --offline --format-version 1 > /dev/null; \
         cargo deny --locked --offline --all-features check sources";
    vec![
        Step::new(
            crates,
            places.root,
            &["sh", "-ec", fetch, "fetch", &copy, head],
        ),
        Step::new("dependency-settings", places.root, &["sh", "-ec", settings])
            .after(&SCANS)
            .after(&[crates]),
        Step::new(
            advisories,
            places.root,
            &["cargo", "deny", "--locked", "--all-features", "fetch"],
        )
        .after(&["dependency-settings"]),
    ]
}

/// The checks that need no build of the tests. They judge what was fetched.
fn unbuilt(places: &Places) -> Vec<Step> {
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
        )
        .after(&FETCHES[1..]),
        // Clippy and the build use the crates, and nothing else that is fetched.
        with_make("clippy", places, "through_make rust-clippy", &[])
            .with_env(&plain)
            .after(&SCANS)
            .after(&FETCHES[..1]),
    ]
}

/// Settings of the build in `BUILD`, and of what runs from it.
fn build_settings(root: &Path) -> [(String, String); 4] {
    [
        pair("CARGO_TARGET_DIR", root.join(BUILD).display().to_string()),
        // A build after a small change is much shorter so. It leaves
        // compiler state behind, see `old_compiler_state`.
        pair("CARGO_INCREMENTAL", "1"),
        pair("CARGO_PROFILE_TEST_DEBUG", "0"),
        pair("CARGO_PROFILE_TEST_OPT_LEVEL", "0"),
    ]
}

/// How many threads the front end of rustc gets, in the builds of the tests alone. 0 turns
/// this off. It is the one switch.
const FRONT_END_THREADS: u32 = 8;

/// The arguments by which Cargo starts another program in the place of rustc, for the
/// crates of larch. Cargo takes what comes from another path for another build. So this
/// one and a plain `cargo test` keep their output side by side. If they shared it, each
/// would throw the other's compiler state away, since the options are different.
/// As a variable of the environment it would reach the tests, and what they build.
pub fn own_compiler() -> [String; 2] {
    let program = compiler(FRONT_END_THREADS);
    let setting = format!("build.rustc-workspace-wrapper='{program}'");
    ["--config".to_owned(), setting]
}

fn compiler(threads: u32) -> String {
    format!("target/validate/rustc-{threads}")
}

/// `argv`, which builds with `own_compiler`, with the threads. They are an unstable part
/// of rustc, like in CI. So the compiler gets a time limit, and a build that failed is
/// done as usual. That one goes on from the same path, so it repeats what failed and what
/// needs it, and nothing else. No feature that is unstable, or was, gets through. Look
/// here when the toolchain changes.
pub fn in_parallel(name: &str, root: &Path, argv: &[&str]) -> Step {
    with_threads(FRONT_END_THREADS, name, root, argv)
}

fn with_threads(threads: u32, name: &str, root: &Path, argv: &[&str]) -> Step {
    // Up to four commands of one clone can build side by side, so the program is always the
    // same, and is renamed into its place. It is rustc as usual, but for a build that asks
    // for the threads: so a later step can't fail by them either.
    let script = r#"own="$1"; threads="$2"; shift 2
    mkdir -p "${own%/*}"
    {
        echo '#!/bin/sh'
        [ "$threads" = 0 ] || {
            echo '[ -z "$LARCH_RUSTC_THREADS" ] ||'
            echo '    RUSTC_BOOTSTRAP=1 exec perl -e "alarm shift; exec @ARGV or exit 126" 240 "$@" \'
            echo "    -Zthreads=$threads -Zallow-features= -Fstable-features"
        }
        echo 'exec "$@"'
    } > "$own.$$"
    chmod +x "$own.$$"
    mv -f "$own.$$" "$own"
    unset LARCH_RUSTC_THREADS
    [ "$threads" != 0 ] || exec "$@"
    if LARCH_RUSTC_THREADS=1 "$@"; then exit 0; fi
    echo "the build failed with $threads threads; now as usual" >&2
    exec "$@""#;
    let (own, threads) = (compiler(threads), threads.to_string());
    let mut whole = vec!["sh", "-ec", script, "compile", &own, &threads];
    whole.extend_from_slice(argv);
    Step::new(name, root, &whole)
}

/// The command of `make quick`, if it is one `cargo test` without anything of the shell:
/// built with the threads, so that it goes on from what `make validate-quick` has built.
/// The tests run once, whichever way the build passed.
pub fn quick_test(root: &Path, argv: &[&str]) -> Option<Step> {
    let ["sh", "-c", command] = argv else {
        return None;
    };
    let plain = |letter: char| letter.is_ascii_alphanumeric() || " -_=:/.,+".contains(letter);
    let words: Vec<&str> = command.split(' ').filter(|word| !word.is_empty()).collect();
    let end = words.iter().position(|word| *word == "--");
    let (cargo, tests) = words.split_at(end.unwrap_or(words.len()));
    // Not `--doc`, since Cargo builds no doctest by itself, nor a release build, which
    // stays as it is.
    let known = [
        "-p",
        "-q",
        "--all-features",
        "--bin",
        "--features",
        "--lib",
        "--locked",
        "--no-fail-fast",
        "--package",
        "--quiet",
        "--test",
        "--tests",
        "--workspace",
    ];
    let known = |word: &&str| {
        let name = word.split('=').next().unwrap_or_default();
        !word.starts_with('-') || known.contains(&name)
    };
    if !command.chars().all(plain)
        || !cargo.starts_with(&["cargo", "test"])
        || !cargo.iter().all(known)
    {
        return None;
    }
    let own = own_compiler();
    let own = own.each_ref().map(String::as_str);
    let build = in_parallel("build", root, &[cargo, &own, &["--no-run"]].concat());
    let script = format!(
        "config=\"$1\"; own=\"$2\"; shift 2; \"$@\" && exec {} \"$config\" \"$own\" {}",
        cargo.join(" "),
        tests.join(" "),
    );
    let mut whole = vec!["sh", "-c", &script, "test", own[0], own[1]];
    whole.extend(build.argv.iter().map(String::as_str));
    Some(Step::new("command", root, &whole))
}

/// How much compiler state of the build of the tests is kept, in MiB, before a build
/// adds its own. One build of larch has 4,800.
pub const COMPILER_STATE_MIB: u64 = 10_000;

/// Removes compiler state of the folder `build` beyond `mebibytes`. What was written last is kept. The
/// compiler replaces the state of a crate when it compiles it again, but a new
/// version of larch or of a dependency gives crates new names, and the old ones
/// stay. Trouble says nothing about the code, so it ends with 126.
pub fn old_compiler_state(root: &Path, build: &str, mebibytes: u64) -> Step {
    let script = "state=\"./$2/debug/incremental\"
         mkdir -p \"$state\" && cd \"$state\" && crates=\"$(ls -t)\" || exit 126
         printf '%s\\n' \"$crates\" | { kept=0; while IFS= read -r one; do
             [ -n \"$one\" ] || continue
             size=\"$(du -sk \"./$one\")\" || exit 126
             kept=$((kept + ${size%%[!0-9]*}))
             [ \"$kept\" -le \"$1\" ] || rm -rf \"./$one\" || exit 126
         done; }";
    let kibibytes = (mebibytes * 1024).to_string();
    Step::new(
        "old-compiler-state",
        root,
        &["sh", "-ec", script, "state", &kibibytes, build],
    )
}

/// Cargo with the build in `BUILD`.
pub fn from_build(name: &str, root: &Path, argv: &[&str]) -> Step {
    Step::new(name, root, argv).with_env(&build_settings(root))
}

/// Runs `$2` and on, the call that lists the tests, and then gives them the kept larch,
/// `$1`, in place of the copy that Cargo has made once more. A larch that isn't the same
/// byte for byte stays: the tests start the one of this build.
const LIST_AND_KEEP: &str = r#"kept="$1"; shift; "$@"
    now=target/all-features/debug/larch
    if cmp -s "$kept" "$now"; then ln -f "$kept" "$now.kept"; mv -f "$now.kept" "$now"; fi"#;

/// Starts each new test program that the build names in `$1` once, for its list of tests.
/// macOS checks a program at its first start, 5 s for the largest, and one after another.
/// So it does that while the rest compiles, the small programs first, as they are linked.
/// The tests start the same programs again, so how a start ends here says nothing. A build
/// that is repeated writes `$1` anew, so only one that passed is the end. Larch isn't among
/// them: Cargo replaces its file, and the steps after the build start the kept one at once.
const FIRST_STARTS: &str = r#"set -f; IFS='
'
    started="$IFS" ended=
    while test -z "$ended"; do
        sleep 0.2; ! grep -qsxF '{"reason":"build-finished","success":true}' "$1" || ended=1
        for new in $(sed -nE '/"test":true\},"features"/s/.*"executable":"([^"\\]+)","fresh":false\}$/\1/p' "$1" 2> /dev/null); do
            case "$started" in *"$IFS$new$IFS"*) continue ;; esac
            started="$started$new$IFS"; "$2" "$new" --list > /dev/null 2>&1 || true
        done
    done"#;

/// The larch that a validation keeps, below the root of its files.
pub const KEPT: &str = "target/validate/built/larch";

/// Everything that uses the one build of the tests, with that build.
///
/// On a Mac, Cargo removes `debug/larch` and copies it there again whenever it
/// starts, also when nothing has changed. So whatever runs larch beside the
/// tests has a file of its own. It is kept as long as Cargo's is the same byte for
/// byte: macOS checks a new file for seconds at its first start. Another larch
/// replaces it by a new file, since macOS ends a program whose file was written over.
fn built(places: &Places) -> Vec<Step> {
    let root = places.root;
    let larch = root.join(KEPT);
    let larch = larch.display().to_string();
    // Cargo names the programs of this build in `$2`, for the first starts,
    // which look for the same end.
    let build = "cargo test --workspace --all-features --locked --no-run \
             \"$3\" \"$4\" --message-format=json-render-diagnostics > \"$2\"
         grep -qxF '{\"reason\":\"build-finished\",\"success\":true}' \"$2\"
         mkdir -p \"${1%/*}\"; built=target/all-features/debug/larch
         cmp -s \"$built\" \"$1\" || ln -f \"$built\" \"$1\"";
    let plugin = places.request.join("plugin").display().to_string();
    let programs = places.request.join(BUILT).display().to_string();
    let runtime = [
        pair("CLAUDE_PLUGIN_ROOT", root.display().to_string()),
        pair("LARCH_BINARY", &larch),
    ];
    let own = |name: &str, script: &str| {
        with_make(name, places, script, &[&plugin])
            .with_env(&runtime)
            .after(&["build"])
    };
    let [config, wrapper] = &own_compiler();
    let list = suite::list(None);
    let mut kept = vec!["sh", "-ec", LIST_AND_KEEP, "list", &larch];
    kept.extend(list.iter().map(String::as_str));
    let compile = in_parallel(
        "build",
        root,
        &[
            "sh", "-ec", build, "build", &larch, &programs, config, wrapper,
        ],
    );
    let compile: Vec<&str> = compile.argv.iter().map(String::as_str).collect();
    vec![
        // Thousands of folders of ended test runs can take over a minute to
        // delete. It starts beside the build, and no test waits for it.
        Step::new("old-test-folders", root, &[RUNNER, "--clean-folders"]).after(&SCANS),
        old_compiler_state(root, BUILD, COMPILER_STATE_MIB),
        from_build("build", root, &compile)
            .after(&SCANS)
            .after(&FETCHES[..1])
            .after(&["old-compiler-state"]),
        // Beside the build, and no test waits for it.
        Step::new("first-starts", root, &["sh", "-ec", FIRST_STARTS, "starts", &programs, RUNNER])
            .after(&SCANS),
        Step::new("policy-scan", root, &["scripts/larch.sh", "lint", "all"])
            .with_env(&runtime)
            .after(&["build"]),
        own(
            "agent-sync",
            "scripts/larch.sh generate check
             scripts/larch.sh lint rule topology-rule-paths
             scripts/larch.sh lint rule focus-area-enum",
        ),
        own("contains-pins", "scripts/larch.sh checks contains-pins --every-pin"),
        own(
            "plugin",
            "scripts/larch.sh --version; scripts/larch.sh release plugin-runtime --output \"$1\"",
        ),
        own(
            "bootstrap",
            "sum=\"$(shasum -a 256 \"$LARCH_BINARY\")\"
             LARCH_TEST_RUST_BINARY=\"$LARCH_BINARY\" LARCH_TEST_RUST_BINARY_SHA256=\"${sum%% *}\" \\
                 LARCH_TEST_RUST_BINARY_COUNTS=no \\
                 bash scripts/test-rust-integration-consumer.sh
             through_make test-findings-classification",
        ),
        // `-o` leaves out the one harness of Rust tests. It would compile them
        // once more, and no validation passes without `tests-and-doctests`, which
        // runs them all.
        own(
            "shell-harnesses",
            "through_make -k -o test-prompt-text test-harnesses HARNESS_LARCH=\"$LARCH_BINARY\"",
        ),
        // It names the test programs, which then run in its place.
        from_build(TESTS, root, &kept).of_kind(Kind::Lists)
        // Some tests depend on time, so nothing compiles beside them.
        .after(&["clippy", "build"]),
        Step::new(
            "test-homes",
            root,
            &[RUNNER, "--clean"],
        )
        .after(&["shell-harnesses", "tests-and-doctests", "first-starts"]),
    ]
}

/// Everything, from cheap to dear.
pub fn all(places: &Places, base: &str, head: &str) -> Vec<Step> {
    let mut steps = secret_scans(places, base, head);
    steps.push(linters(places, false).after(&SCANS));
    steps.extend(dependencies(places, head));
    steps.extend(unbuilt(places));
    steps.extend(built(places));
    steps
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::starts;
    use crate::host::{CALL, Host, Machine};
    use std::collections::BTreeSet;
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

    /// On a Mac each call of Cargo makes `debug/larch` a new file. The tests get the kept
    /// one, and never another larch than Cargo's, whatever is planted there.
    #[test]
    fn the_tests_start_the_larch_of_this_build_in_a_file_that_stays() {
        use std::os::unix::fs::MetadataExt as _;
        let _alone = starts();
        let home = tempfile::tempdir().expect("home");
        let root = home.path();
        let request = root.join("request");
        let debug = root.join(BUILD).join("debug");
        for new in [&request, &debug, &root.join("tools")] {
            fs::create_dir_all(new).expect("directory");
        }
        let cargo = "#!/bin/sh\nrm -f target/all-features/debug/larch\n\
             echo '{\"reason\":\"build-finished\",\"success\":true}'\n\
             cp source target/all-features/debug/larch\n";
        let tool = root.join("tools/cargo");
        fs::write(&tool, cargo).expect("a cargo");
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).expect("mode");
        let path = std::env::var("PATH").expect("a path");
        let path = format!("{}:{path}", root.join("tools").display());
        let places = Places {
            root,
            request: &request,
        };
        let run = |name: &str| {
            let mut steps = built(&places).into_iter();
            let step = steps.find(|step| step.name == name).expect("a step");
            assert_eq!(ended(&step.with_env(&[pair("PATH", &path)])), Some(0));
        };
        let kept = root.join(KEPT);
        // What the tests start: its text, and whether it is the kept file.
        let started = || {
            let file = |path: &Path| fs::metadata(path).expect("a larch").ino();
            let larch = debug.join("larch");
            let text = fs::read_to_string(&larch).expect("larch");
            (text, file(&larch) == file(&kept))
        };
        let source = |text: &str| fs::write(root.join("source"), text).expect("a source");

        source("one");
        run("build");
        run(TESTS);
        assert_eq!(started(), ("one".to_owned(), true));
        let first = fs::metadata(&kept).expect("larch").ino();
        run("build");
        run(TESTS);
        assert_eq!(started(), ("one".to_owned(), true));
        assert_eq!(fs::metadata(&kept).expect("larch").ino(), first);
        // Another larch, of the same size.
        source("two");
        run("build");
        run(TESTS);
        assert_eq!(started(), ("two".to_owned(), true));
        // A stale one that was planted before the build, and one after it.
        fs::remove_file(&kept).expect("removed");
        fs::write(&kept, "old").expect("a stale larch");
        run("build");
        assert_eq!(fs::read_to_string(&kept).expect("larch"), "two");
        fs::remove_file(&kept).expect("removed");
        fs::write(&kept, "old").expect("a stale larch");
        run(TESTS);
        assert_eq!(started(), ("two".to_owned(), false));
    }

    /// Also while the build still writes their names, and when it is repeated.
    #[test]
    fn each_new_test_program_of_a_build_is_started_once_whatever_it_says() {
        let _alone = starts();
        let home = tempfile::tempdir().expect("home");
        let root = home.path();
        let runner = root.join(RUNNER);
        fs::create_dir_all(runner.parent().expect("parent")).expect("directory");
        let script = "#!/bin/sh\necho \"${1##*/} $2\" >> started\nexit 1\n";
        fs::write(&runner, script).expect("a runner");
        fs::set_permissions(&runner, fs::Permissions::from_mode(0o755)).expect("mode");
        // In the words of Cargo.
        let program = |name: &str, test: bool, fresh: bool| {
            format!(
                r#"{{"reason":"compiler-artifact","target":{{"test":true}},"profile":{{"overflow_checks":true,"test":{test}}},"features":[],"filenames":["/a b/{name}"],"executable":"/a b/{name}","fresh":{fresh}}}"#
            ) + "\n"
        };
        let end = |passed: bool| format!(r#"{{"reason":"build-finished","success":{passed}}}"#);
        let line = |name: &str| format!("{name} --list\n");
        let started = || fs::read_to_string(root.join("started")).unwrap_or_default();
        let list = root.join(BUILT);
        let places = Places {
            root,
            request: root,
        };
        let mut steps = built(&places).into_iter();
        let step = steps.find(|step| step.name == "first-starts");
        let step = step.expect("a step");
        std::thread::scope(|scope| {
            let reader = scope.spawn(|| ended(&step));
            fs::write(&list, program("sm all", true, false) + &end(false)).expect("list");
            let early = (0..500).any(|_| {
                std::thread::sleep(std::time::Duration::from_millis(20));
                started() == line("sm all")
            });
            let repeated = [
                program("sm all", true, false),
                program("old", true, true),
                program("larch", false, false),
                program("*", true, false),
                end(true),
            ];
            fs::write(&list, repeated.concat()).expect("list");
            assert_eq!(reader.join().expect("a reader"), Some(0));
            assert!(early, "it waited for the end of the build");
        });
        assert_eq!(started(), line("sm all") + &line("*"));
    }

    /// A build that fails with the threads passes without them, and one that fails
    /// without them too has failed.
    #[test]
    fn a_build_that_fails_with_the_threads_is_repeated_without_them() {
        let _alone = starts();
        let home = tempfile::Builder::new().prefix("a b").tempdir();
        let home = home.expect("home");
        let rustc = home.path().join("compiler");
        let with = "a b -Zthreads=8 -Zallow-features= -Fstable-features 1\n";
        let both = format!("{with}a b \n");
        for (threads, body, code, calls) in [
            (8, "", 0, with),
            (8, "[ \"$#\" = 1 ] || kill -9 $$", 0, &both),
            (8, "exit 5", 5, &both),
            (0, "exit 5", 5, "a b \n"),
        ] {
            let told = home.path().join("calls");
            let _ = fs::remove_file(&told);
            let script = "#!/bin/sh\necho \"$* $RUSTC_BOOTSTRAP\" >> \"${0%/*}/calls\"\n";
            fs::write(&rustc, format!("{script}{body}\n")).expect("a compiler");
            fs::set_permissions(&rustc, fs::Permissions::from_mode(0o755)).expect("mode");
            // As Cargo does it: the program gets the compiler and its arguments.
            let (own, rustc) = (compiler(threads), rustc.display().to_string());
            let step = with_threads(threads, "build", home.path(), &[&own, &rustc, "a b"]);
            let step = step.with_env(&[pair("RUSTC_BOOTSTRAP", "")]);
            assert_eq!(ended(&step), Some(code), "{threads} {body}");
            assert_eq!(fs::read_to_string(&told).expect("calls"), calls);
        }
    }

    #[test]
    fn a_cargo_test_of_make_quick_is_built_first_and_any_other_command_is_left_alone() {
        let _alone = starts();
        let home = tempfile::tempdir().expect("home");
        let asked = |command: &str| quick_test(home.path(), &["sh", "-c", command]);
        for other in [
            "cargo build",
            "cargo test --release",
            "cargo test -qr",
            "cargo test --config=build.jobs=1",
            "cargo test --profile=x",
            "cargo test --doc",
            "cargo test a; cargo test b",
            "X=1 cargo test a",
            "cargo test 'a b'",
        ] {
            assert_eq!(asked(other), None, "{other}");
        }
        assert_eq!(quick_test(home.path(), &["cargo", "test"]), None);

        let cargo = home.path().join("cargo");
        let path = std::env::var("PATH").expect("a path");
        let path = format!("{}:{path}", home.path().display());
        let own = own_compiler().join(" ");
        let build = format!("test -p a b {own} --no-run\n");
        let tests = format!("test -p a b {own} -- --exact\n");
        let again = if FRONT_END_THREADS != 0 { &build } else { "" };
        for (body, code, calls) in [
            (
                "case $* in *--exact) exit 7 ;; esac",
                7,
                format!("{build}{tests}"),
            ),
            ("exit 5", 5, format!("{build}{again}")),
        ] {
            let told = home.path().join("calls");
            let _ = fs::remove_file(&told);
            let script = format!("#!/bin/sh\necho \"$*\" >> \"${{0%/*}}/calls\"\n{body}\n");
            fs::write(&cargo, script).expect("a cargo");
            fs::set_permissions(&cargo, fs::Permissions::from_mode(0o755)).expect("mode");
            let step = asked("cargo test -p a b -- --exact").expect("a step");
            assert_eq!(ended(&step.with_env(&[pair("PATH", &path)])), Some(code));
            assert_eq!(fs::read_to_string(&told).expect("calls"), calls);
        }
    }

    #[test]
    fn the_compiler_state_written_longest_ago_goes_beyond_the_limit() {
        let _alone = starts();
        let home = tempfile::tempdir().expect("home");
        // A setting of the shell that sends `cd` to another checkout.
        let other = home.path().join("other");
        let keep = |mebibytes| {
            let other = pair("CDPATH", other.display().to_string());
            ended(&old_compiler_state(home.path(), BUILD, mebibytes).with_env(&[other]))
        };
        let below = "target/all-features/debug/incremental";
        let state = home.path().join(below);
        let crates = |state: &Path| {
            let left = |name: &&str| state.join(name).exists();
            ["a", "b", "c", "d"]
                .into_iter()
                .filter(left)
                .collect::<String>()
        };
        let make = |state: &Path| {
            // The order of the names is not that of the times.
            for (name, age, kibibytes) in [
                ("a", 100, 900),
                ("b", 300, 900),
                ("c", 0, 900),
                ("d", 200, 0),
            ] {
                let one = state.join(name);
                fs::create_dir_all(&one).expect("directory");
                if kibibytes > 0 {
                    fs::write(one.join("dep-graph.bin"), vec![1; kibibytes << 10]).expect("state");
                }
                let written = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
                let one = fs::File::open(&one).expect("directory");
                one.set_modified(written).expect("a time");
            }
        };

        make(&other.join(below));
        assert_eq!(keep(1), Some(0), "no build yet");
        make(&state);
        assert_eq!(keep(3), Some(0));
        assert_eq!(crates(&state), "abcd");
        // `d` is what an ended removal left: it takes no space.
        assert_eq!(keep(2), Some(0));
        assert_eq!(crates(&state), "acd");
        assert_eq!(crates(&other.join(below)), "abcd");

        let closed = state.join("a");
        let allow = |mode| fs::set_permissions(&closed, fs::Permissions::from_mode(mode));
        allow(0o000).expect("mode");
        let code = keep(1);
        allow(0o755).expect("mode");
        assert_eq!(code, Some(126), "no failure of the code");
        fs::remove_dir_all(&state).expect("no state");
        fs::write(&state, "").expect("a file in its place");
        assert_eq!(keep(1), Some(126), "no failure of the code");
    }

    fn every_step() -> Vec<Step> {
        let places = Places {
            root: Path::new("/clone"),
            request: Path::new("/request"),
        };
        all(&places, "base", "head")
    }

    /// All that a step waits for, directly or not.
    fn before(steps: &[Step], name: &str) -> BTreeSet<String> {
        let step = steps.iter().find(|step| step.name == name);
        let needs = &step.expect("a step").needs;
        let mut all: BTreeSet<String> = needs.iter().cloned().collect();
        for need in needs {
            all.extend(before(steps, need));
        }
        all
    }

    #[test]
    fn a_step_needs_only_steps_before_it_and_all_but_a_few_need_the_secret_scans() {
        let steps = every_step();
        for (at, step) in steps.iter().enumerate() {
            for need in &step.needs {
                assert!(
                    steps[..at].iter().any(|one| one.name == *need),
                    "{} needs {need}",
                    step.name
                );
            }
            let few = ["crates", "old-compiler-state"];
            let beside = SCANS.iter().chain(&few).any(|one| *one == step.name);
            let after = before(&steps, &step.name);
            assert_eq!(!beside, SCANS.iter().all(|one| after.contains(*one)));
        }
    }

    #[test]
    fn a_step_waits_for_what_it_uses() {
        let steps = every_step();
        for (name, needs) in [
            ("advisories", "dependency-settings"),
            ("dependency-policy", "advisories"),
            ("clippy", "crates"),
            ("build", "crates"),
            // It must not remove what the build is writing.
            ("build", "old-compiler-state"),
            ("shell-harnesses", "build"),
            ("tests-and-doctests", "build"),
            ("tests-and-doctests", "clippy"),
            ("test-homes", "tests-and-doctests"),
            // Some harnesses have a home there too.
            ("test-homes", "shell-harnesses"),
            ("test-homes", "first-starts"),
        ] {
            assert!(before(&steps, name).contains(needs), "{name}: {needs}");
        }
        // The tests wait for these two, so they wait for nothing they don't use.
        for name in ["clippy", "build"] {
            assert!(!before(&steps, name).contains("dependency-settings"));
        }
    }

    /// Cargo would compile again what the build has, with other settings. What
    /// is left out must be Rust tests, which `tests-and-doctests` runs too.
    #[test]
    fn the_shell_harnesses_leave_out_the_rust_tests_and_nothing_else() {
        let _alone = starts();
        let steps = every_step();
        let step = steps.iter().find(|step| step.name == "shell-harnesses");
        let script = &step.expect("a step").argv[2];
        let (_, targets) = script.split_once("through_make -k ").expect("a call");
        let recipes = |targets: &str| -> BTreeSet<String> {
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            let script = format!("make -n HARNESS_MARK=marked {targets}");
            let step = Step::new("x", &root, &["sh", "-ec", &script]);
            let step = step.with_env(&[pair("LARCH_BINARY", "/built/larch")]);
            let host = Machine {
                own_groups: true,
                answer_within: CALL,
            };
            let (code, said) = host.capture(&step).expect("an end");
            assert_eq!(code, Some(0), "{said}");
            said.lines().map(str::to_owned).collect()
        };
        let run = recipes(targets);
        assert!(
            run.iter().all(|recipe| !recipe.contains("cargo ")),
            "{run:?}"
        );
        let all = recipes("test-harnesses HARNESS_LARCH=/built/larch");
        let left_out: Vec<&String> = all.difference(&run).collect();
        let rust_tests = "marked --label test-prompt-text -- cargo test --locked \
             --package larch-lint --test integration -- prompt_text:: implement_fences:: \
             harness_shards::";
        assert_eq!(left_out, [rust_tests]);
    }

    /// Without this a validation would wait for itself, and a release for a queue.
    #[test]
    fn make_asks_for_a_turn_only_on_a_mac_and_outside_of_one() {
        let _alone = starts();
        let recipes = |setting: &str, target: &str| {
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            let script = format!("env -u LARCH_TURN -u GITHUB_ACTIONS {setting} make -n {target}");
            let step = Step::new("x", &root, &["sh", "-ec", &script]);
            let host = Machine {
                own_groups: true,
                answer_within: CALL,
            };
            let (code, said) = host.capture(&step).expect("an end");
            assert_eq!(code, Some(0), "{said}");
            // The folder of a validation has the driver's name in its own path.
            let root = root.canonicalize().expect("a directory");
            said.replace(&root.display().to_string(), ".")
        };
        // The folder of the kept larch has that name too.
        let has_driver = |recipes: &str| recipes.contains("target/validate/larch-validate");
        for (target, class) in [
            ("rust-lint", "larch-validate shared -- "),
            ("rust-clippy", "larch-validate shared -- "),
            ("rust-build", "larch-validate shared -- "),
            ("test-redact", "larch-validate shared -- "),
            ("quick RUN=x", "larch-validate shared"),
            ("rust-test", "larch-validate heavy --shown "),
            ("test-harnesses", "larch-validate heavy --shown "),
            ("release-driver", ""),
            ("rebalance-tests", ""),
            ("rust-check", ""),
        ] {
            let asks = recipes("", target);
            let expected = cfg!(target_os = "macos") && !class.is_empty();
            assert_eq!(has_driver(&asks), expected, "{asks}");
            assert!(!expected || asks.contains(class), "{asks}");
            assert_eq!(recipes("GITHUB_ACTIONS=false LARCH_TURN=", target), asks);
            for setting in ["LARCH_TURN=held", "GITHUB_ACTIONS=true"] {
                let asks = recipes(setting, target);
                assert!(!has_driver(&asks), "{setting}: {asks}");
            }
        }
    }

    /// The turn comes before the timer, and only for a harness that runs Cargo.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_harness_that_runs_cargo_waits_for_its_turn_before_the_timer() {
        let _alone = starts();
        let home = tempfile::tempdir().expect("home");
        let driver = home.path().join("driver");
        std::fs::write(&driver, "#!/bin/sh\nprintf '<%s>' \"$@\"\n").expect("a driver");
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        std::fs::set_permissions(&driver, mode).expect("its mode");
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let script =
            "env -u LARCH_TURN -u GITHUB_ACTIONS make -k -j 2 VALIDATE_DRIVER=\"$1\" test-redact";
        let step = Step::new(
            "x",
            &root,
            &["sh", "-ec", script, "x", &driver.display().to_string()],
        );
        let host = Machine {
            own_groups: true,
            answer_within: CALL,
        };
        let (code, said) = host.capture(&step).expect("an end");
        assert_eq!(code, Some(0), "{said}");
        let asked = said
            .split_once("<shared><--><sh><-c><timer=")
            .expect("the driver")
            .1;
        assert!(
            asked.contains("<--label><test-redact><--><cargo><test>"),
            "{asked}"
        );
    }

    #[test]
    fn steps_that_run_at_the_same_time_have_their_own_places() {
        let steps = every_step();
        let set = |name: &str, setting: &str| {
            let step = steps.iter().find(|step| step.name == name).expect("a step");
            let mut all = step.env.iter();
            all.find(|(name, _)| name == setting)
                .map(|(_, value)| value.clone())
        };
        // Cargo replaces its own copy of larch when the tests start.
        let larch = Some("/clone/target/validate/built/larch".to_owned());
        assert_eq!(set("policy-scan", "LARCH_BINARY"), larch);
        for name in [
            "agent-sync",
            "contains-pins",
            "plugin",
            "bootstrap",
            "shell-harnesses",
        ] {
            assert_eq!(set(name, "LARCH_BINARY"), larch, "{name}");
            let ends = Some(format!("/request/make/{name}"));
            assert_eq!(set(name, "MAKE_ENDS"), ends);
        }
        for name in ["linters", "clippy"] {
            let ends = Some(format!("/request/make/{name}"));
            assert_eq!(set(name, "MAKE_ENDS"), ends);
        }
        // Without the setting Cargo builds in `target`.
        assert_eq!(set("clippy", "CARGO_TARGET_DIR"), None);
        let own = Some("/clone/target/all-features".to_owned());
        for name in ["build", "tests-and-doctests"] {
            assert_eq!(set(name, "CARGO_TARGET_DIR"), own);
            // With another compiler Cargo would build all of larch again.
            let step = steps.iter().find(|step| step.name == name).expect("a step");
            assert!(step.argv.ends_with(&own_compiler()), "{name}");
        }
    }

    /// GitHub measures it alone, in `rust-coverage`.
    #[test]
    fn no_step_builds_or_runs_with_counters_for_coverage() {
        for step in every_step() {
            let env = step.env.iter().flat_map(|(name, value)| [name, value]);
            for word in step.argv.iter().chain(env) {
                let word = word.to_lowercase();
                for counters in ["llvm", "instrument-coverage"] {
                    assert!(!word.contains(counters), "{}: {word}", step.name);
                }
            }
        }
    }
}
