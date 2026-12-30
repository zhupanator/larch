//! The test programs of the coverage build, which `run.rs` runs side by side.
//!
//! `cargo test` runs one after another, and two of them take most of the time:
//! one computes, the other waits for what it starts. Several `cargo test` at
//! once won't do: on a Mac each replaces `debug/larch`, which the tests of
//! another one run. So Cargo says what it would start, by a runner that only
//! prints it, and each program is a step of its own.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as _};
use std::os::unix::ffi::OsStringExt;
use std::path::Path;
use std::time::Duration;

use crate::checks::{counted, own_compiler};
use crate::host::{Host as _, Kind, Machine, Step};
use crate::pins::TEST_THREADS;
use crate::sets::{Mark, skipping};

/// Starts each test program, as `.cargo/config.toml` says.
pub const RUNNER: &str = "crates/larch-test-support/isolation/run-test.sh";

/// Cargo's words for the tests of `packages`, or of all of them.
fn cargo_test(packages: Option<&[&str]>) -> Vec<String> {
    let mut words = vec!["cargo", "test"];
    match packages {
        None => words.push("--workspace"),
        Some(some) => words.extend(some.iter().flat_map(|one| ["--package", one])),
    }
    words.extend(["--all-features", "--locked", "--no-fail-fast"]);
    words.into_iter().map(ToOwned::to_owned).collect()
}

/// What prints the programs that `cargo test` would start, one after another, without the
/// doctests. This program is the runner, where the Makefile builds it.
pub fn list(packages: Option<&[&str]>) -> Vec<String> {
    let mut words = cargo_test(packages);
    // Text, as the setting that it replaces is: Cargo merges no list with it.
    let runner = "target.'cfg(unix)'.runner='target/validate/larch-validate record'";
    words.extend(["--tests", "--config", runner].map(ToOwned::to_owned));
    words.extend(own_compiler());
    words
}

/// The programs in the order in which to start them, and how many of the
/// `ALL_TEST_THREADS` places each takes. One place is about one busy processor: a
/// program that waits for others or for the clock takes fewer than it runs tests at a
/// time, and one with a single test takes one. The step ends with the longest wait, so
/// one that takes long stands early, however little it computes. A name that no longer
/// fits, or a new long program that isn't here, costs time and nothing else.
const NEEDS: [(&str, u32); 15] = [
    ("larch-cli/larch_cli", 8),
    ("larch-cli/integration", 8),
    ("larch-validate/larch_validate", 1),
    ("larch-validate/main", 1),
    ("larch-test-support/run_test", 1),
    ("larch-adapters/integration", 2),
    ("larch-adapters/larch_adapters", 4),
    ("larch-lint/integration", 4),
    ("larch-test-support/recorded_git", 1),
    ("larch-test-support/in_process_git", 4),
    ("larch-test-support/larch_test_support", 2),
    ("larch-test-support/count_starts", 1),
    ("larch-test-support/in_process_fixtures", 1),
    ("larch-unit-test-starts/guard", 2),
    ("larch-core/larch_core", 4),
];

/// What a program takes that is not in `NEEDS`.
const NEED: u32 = 4;

/// These run as many tests at a time as a program may, the others half as many.
const LONGEST: [&str; 3] = [
    "larch-cli/larch_cli",
    "larch-cli/integration",
    "larch-adapters/integration",
];

/// What Cargo, rustup and cargo-llvm-cov set for a test program: paths, names
/// and how to build. Only these are passed on by the recorder. All else a program
/// gets from the worker, as every step does. So no token gets into the list. It
/// names each one, since a prefix would let in what nobody has thought of.
const SETTINGS: [&str; 22] = [
    "CARGO",
    "CARGO_BIN_EXE_larch",
    "CARGO_HOME",
    "CARGO_INCREMENTAL",
    "CARGO_LLVM_COV",
    "CARGO_LLVM_COV_BUILD_DIR",
    "CARGO_LLVM_COV_TARGET_DIR",
    "CARGO_MANIFEST_DIR",
    "CARGO_MANIFEST_PATH",
    PACKAGE,
    "CARGO_PROFILE_TEST_DEBUG",
    "CARGO_PROFILE_TEST_OPT_LEVEL",
    "CARGO_TARGET_DIR",
    "LLVM_PROFILE_FILE",
    "LLVM_PROFILE_FILE_NAME",
    "PATH",
    "RUSTC_WRAPPER",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    "__CARGO_LLVM_COV_RUSTC_WRAPPER",
    "__CARGO_LLVM_COV_RUSTC_WRAPPER_CRATE_NAMES",
    "__CARGO_LLVM_COV_RUSTC_WRAPPER_RUSTFLAGS",
];
const PACKAGE: &str = "CARGO_PKG_NAME";

/// Why there are no programs to run.
#[derive(Debug, PartialEq, Eq)]
pub enum Unlisted {
    /// The list is wrong.
    Failed(String),
    /// It could not be done.
    Trouble(String),
}

impl From<String> for Unlisted {
    fn from(why: String) -> Self {
        Self::Trouble(why)
    }
}

pub struct Suite<'a> {
    pub root: &'a Path,
    /// Those of a quick run, which counts no coverage. Else all are tested.
    pub packages: Option<&'a [&'a str]>,
    /// What Cargo said about the build, see `REPORT_OF_ONE_BUILD`.
    pub built: &'a Path,
    /// How many places the programs share. No program runs more tests at a time.
    pub threads: u32,
    /// The tests that this run leaves out.
    pub left_out: &'a [Mark<'a>],
}

/// A program as Cargo would start it.
#[derive(Debug, PartialEq, Eq)]
struct Recorded {
    cwd: String,
    command: Vec<String>,
    env: Vec<(String, String)>,
}

/// The start of a program: its directory, the number of its words and they, the
/// number of its settings and they, with a null byte after each.
fn described(
    cwd: &Path,
    command: &[String],
    env: impl Iterator<Item = (OsString, OsString)>,
) -> Vec<u8> {
    let settings: Vec<(OsString, OsString)> = env
        .filter(|(name, _)| name.to_str().is_some_and(|name| SETTINGS.contains(&name)))
        .collect();
    let mut parts: Vec<OsString> = vec![cwd.into(), command.len().to_string().into()];
    parts.extend(command.iter().map(OsString::from));
    parts.push(settings.len().to_string().into());
    parts.extend(settings.into_iter().flat_map(<[OsString; 2]>::from));
    let mut bytes = Vec::new();
    for part in parts {
        bytes.extend(part.into_vec());
        bytes.push(0);
    }
    bytes
}

/// Print the test program that Cargo asks for, and start nothing. Whoever runs
/// `list` reads it from a pipe: it gets into no file.
pub fn record(command: &[String]) -> Result<(), String> {
    let here = std::env::current_dir().map_err(|error| error.to_string())?;
    let mut out = io::stdout().lock();
    out.write_all(&described(&here, command, std::env::vars_os()))
        .and_then(|()| out.flush())
        .map_err(|error| error.to_string())
}

/// All that `record` printed, or none if it is not whole or names a setting that
/// `record` never does. What is wrong with it is told to nobody.
fn recorded(text: &str) -> Option<Vec<Recorded>> {
    let mut parts = text.split_terminator('\0').map(ToOwned::to_owned);
    if !text.is_empty() && !text.ends_with('\0') {
        return None;
    }
    let mut all = Vec::new();
    while let Some(cwd) = parts.next() {
        let mut counted = |each: usize| -> Option<Vec<String>> {
            let number = parts.next()?.parse::<usize>().ok()?.checked_mul(each)?;
            let words: Vec<String> = parts.by_ref().take(number).collect();
            (words.len() == number).then_some(words)
        };
        let command = counted(1).filter(|command| !command.is_empty())?;
        let env = counted(2)?
            .as_chunks::<2>()
            .0
            .iter()
            .map(|[name, value]| (name.clone(), value.clone()))
            .collect::<Vec<_>>();
        if env
            .iter()
            .any(|(name, _)| !SETTINGS.contains(&name.as_str()))
        {
            return None;
        }
        all.push(Recorded { cwd, command, env });
    }
    Some(all)
}

/// The program that a message of Cargo names as built, if it can be read there.
fn program(line: &str) -> Option<&str> {
    line.split_once(r#""executable":""#)
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(program, _)| program)
        .filter(|program| !program.is_empty() && !program.contains('\\'))
}

/// Whether a message of Cargo is about a test program. The target has a `test` of its
/// own: whether it can be tested.
fn is_test(line: &str) -> bool {
    line.split_once(r#""profile":{"#)
        .and_then(|(_, rest)| rest.split_once('}'))
        .is_some_and(|(profile, _)| profile.contains(r#""test":true"#))
}

/// What of the build so far is worth an early start: the test programs and larch itself,
/// where Cargo has made a new file. The build may be writing the last line.
fn new_programs(messages: &str) -> Vec<&str> {
    let whole = messages.rsplit_once('\n').map_or("", |(whole, _)| whole);
    let fresh = |line: &str| line.ends_with(r#""fresh":true}"#);
    whole
        .lines()
        .filter(|line| !fresh(line))
        .filter_map(|line| program(line).map(|program| (line, program)))
        .filter(|(line, program)| is_test(line) || program.ends_with("/debug/larch"))
        .map(|(_, program)| program)
        .collect()
}

/// Start each new program of a running build once, for its list of tests alone.
///
/// macOS checks a program at its first start, 10 ms for each MB, and one program after
/// another for the whole machine. After a build that is 15 s and more, and the tests
/// would wait for it. So it begins while the rest still compiles, the smallest first.
/// How a start ends says nothing: the tests start the same programs again.
pub fn first_starts(root: &Path, arguments: &[String]) -> Result<(), String> {
    let [built, profiles] = arguments else {
        return Err("first-starts takes the messages of the build and the profiles".to_owned());
    };
    let host = Machine {
        own_groups: false,
        answer_within: Duration::from_mins(1),
    };
    let mut started = BTreeSet::new();
    loop {
        let messages = fs::read_to_string(built).unwrap_or_default();
        let size = |program: &&str| fs::metadata(program).map_or(0, |file| file.len());
        let next = new_programs(&messages)
            .into_iter()
            .filter(|program| !started.contains(*program))
            .min_by_key(size);
        if let Some(next) = next {
            let larch = next.ends_with("/debug/larch");
            let asks = if larch { "--version" } else { "--list" };
            let step = Step::new("first-start", root, &[RUNNER, next, asks])
                .with_env(&[("LLVM_PROFILE_FILE".to_owned(), profiles.clone())]);
            let _ = host.capture(&step);
            started.insert(next.to_owned());
        } else if messages.lines().any(|line| line == ENDED) {
            return Ok(());
        } else {
            host.sleep(Duration::from_millis(200));
        }
    }
}

/// Cargo's last message on a build that has passed.
const ENDED: &str = r#"{"reason":"build-finished","success":true}"#;

/// The test programs of a build, from Cargo's own messages.
fn test_programs(messages: &str) -> Result<Vec<String>, String> {
    if !messages.lines().any(|line| line == ENDED) {
        return Err("the list of the build has no end".to_owned());
    }
    let mut programs = Vec::new();
    for line in messages.lines() {
        if !is_test(line) {
            continue;
        }
        let program = program(line)
            .ok_or_else(|| format!("the build names a test program unclearly: {line}"))?;
        programs.push(program.to_owned());
    }
    Ok(programs)
}

/// Whether what Cargo would run is what it built, each once.
fn compare(built: &[String], run: &[String]) -> Result<(), String> {
    let mut wrong = Vec::new();
    let (named, started): (BTreeSet<_>, BTreeSet<_>) =
        (built.iter().collect(), run.iter().collect());
    if named.is_empty() {
        wrong.push("the build has no test program".to_owned());
    }
    wrong.extend(
        named
            .difference(&started)
            .map(|one| format!("{one} would not run")),
    );
    // Its text could be anything.
    if started.difference(&named).next().is_some() {
        wrong.push("a listed program is not in the build".to_owned());
    }
    if started.len() != run.len() || named.len() != built.len() {
        wrong.push("a test program would run twice".to_owned());
    }
    if wrong.is_empty() {
        Ok(())
    } else {
        Err(wrong.join("; "))
    }
}

/// How many tests a program ran, if it reports that all it has went well but for
/// `left_out`, the number of names that it was to skip. A test can start the program
/// again, whose own lines then stand between the first and the last.
///
/// The names are whole and each is there once, so each can leave out one test at
/// most. If as many are left out as there are names, every name is a test's, and
/// all other tests ran.
pub fn all_tests(output: &str, left_out: usize) -> Result<u64, String> {
    let has: u64 = output
        .lines()
        .find_map(|line| {
            let (number, rest) = line.strip_prefix("running ")?.split_once(' ')?;
            rest.starts_with("test").then(|| number.parse().ok())?
        })
        .ok_or("it says nowhere how many tests it has")?;
    let last = output
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("test result: "))
        .ok_or("it reports no result")?;
    let count = |what: &str| -> Option<u64> {
        let before = last.split(what).next().filter(|before| *before != last)?;
        before.split_whitespace().next_back()?.parse().ok()
    };
    let counts = ["passed", "failed", "ignored", "measured", "filtered out"].map(count);
    let [
        Some(passed),
        Some(0),
        Some(ignored),
        Some(measured),
        Some(filtered),
    ] = counts
    else {
        return Err(format!("it did not pass all its tests: {last}"));
    };
    if !last.starts_with("ok. ") {
        return Err(format!("it did not pass: {last}"));
    }
    if filtered != left_out as u64 {
        return Err(format!(
            "it was to leave out {left_out} tests of test-sets.tsv, which may name one that is not there: {last}"
        ));
    }
    if passed + ignored + measured == has {
        Ok(has)
    } else {
        Err(format!("it has {has} tests, but reports: {last}"))
    }
}

/// `package/target`, for a program of Cargo's `target-hash`.
fn name_of(one: &Recorded) -> Result<String, String> {
    let package = one.env.iter().find(|(name, _)| name == PACKAGE);
    let file = Path::new(&one.command[0])
        .file_name()
        .and_then(|name| name.to_str());
    match (package, file) {
        (Some((_, package)), Some(file))
            if package
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte)) =>
        {
            Ok(format!("{package}/{file}"))
        }
        _ => Err(format!("no package is named for {}", one.command[0])),
    }
}

/// `package/target` without the hash.
fn target_of(name: &str) -> &str {
    name.rsplit_once('-').map_or(name, |(target, _hash)| target)
}

/// When to start a program, and how many places it takes.
fn need(name: &str) -> (usize, u32) {
    let target = target_of(name);
    let at = NEEDS.iter().position(|(listed, _)| *listed == target);
    at.map_or((NEEDS.len(), NEED), |at| (at, NEEDS[at].1))
}

impl Suite<'_> {
    /// The steps that what `list` printed stands for, in the order in which to start them:
    /// the doctests, and every test program of the build once.
    pub fn programs(&self, printed: &str) -> Result<Vec<Step>, Unlisted> {
        let broken = || Unlisted::Failed("the list of test programs is not whole".to_owned());
        let listed = recorded(printed).ok_or_else(broken)?;
        let built = fs::read_to_string(self.built)
            .map_err(|error| format!("{}: {error}", self.built.display()))?;
        let started: Vec<String> = listed.iter().map(|one| one.command[0].clone()).collect();
        test_programs(&built)
            .and_then(|built| compare(&built, &started))
            .map_err(Unlisted::Failed)?;

        let long = self.threads.clamp(1, TEST_THREADS);
        let small = (long / 2).max(1);
        let runner = self.root.join(RUNNER).display().to_string();
        let mut programs = Vec::new();
        let mut marked: Vec<&str> = self.left_out.iter().map(|mark| mark.program).collect();
        marked.dedup();
        for one in listed {
            let name = name_of(&one).map_err(Unlisted::Failed)?;
            let marks = self.left_out.iter();
            let marks: Vec<&Mark> = marks
                .filter(|mark| mark.program == target_of(&name))
                .collect();
            if !marks.is_empty() {
                // Each marked program is there once. A count of the marks alone
                // would take one of them twice for another that is not there.
                let place = marked.iter().position(|one| *one == target_of(&name));
                let twice = || Unlisted::Failed(format!("the build has {name} twice"));
                marked.remove(place.ok_or_else(twice)?);
            }
            let threads = if LONGEST.contains(&target_of(&name)) {
                long
            } else {
                small
            };
            let mut step = Step::new(&name, Path::new(&one.cwd), &[&runner])
                .with_env(&one.env)
                .of_kind(Kind::Tests {
                    // Whoever asks for one test at a time gets that.
                    places: need(&name).1.min(threads),
                    left_out: Some(marks.len()),
                });
            step.argv.extend(one.command);
            step.argv
                .extend(["--test-threads".to_owned(), threads.to_string()]);
            step.argv.extend(skipping(marks));
            programs.push(step);
        }
        if let Some(gone) = marked.first() {
            let why = format!("test-sets.tsv names {gone}, which the build does not have");
            return Err(Unlisted::Failed(why));
        }
        programs.sort_by_key(|program| need(&program.name).0);
        programs.splice(..0, self.doctests(small));
        // A quick run has no step of its own for this, so its first program does it.
        if self.packages.is_none() {
            self.mark_as_cleaned()?;
        }
        Ok(programs)
    }

    /// The examples in the documentation, unless no package has any.
    fn doctests(&self, threads: u32) -> Option<Step> {
        // Cargo refuses `--doc` for packages without a library. All others are named, also
        // one without examples: fewer could mean other features, and so another build.
        let has_library = |name: &&str| {
            let package = self.root.join("crates").join(name);
            package.join("src/lib.rs").exists()
                || fs::read_to_string(package.join("Cargo.toml"))
                    .is_ok_and(|manifest| manifest.lines().any(|line| line == "[lib]"))
        };
        let libraries = self
            .packages
            .map(|all| all.iter().copied().filter(has_library).collect::<Vec<_>>());
        if libraries.as_ref().is_some_and(Vec::is_empty) {
            return None;
        }
        let threads = threads.to_string();
        let mut argv = cargo_test(libraries.as_deref());
        // With another compiler Cargo would build the crates of larch again.
        argv.extend(own_compiler());
        argv.extend(["--doc", "--", "--test-threads", &threads].map(ToOwned::to_owned));
        let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
        // They take some seconds, which the step would wait for at its end. So they
        // start first, beside what fills the places. With one place all go one by one.
        // Only the examples are compiled, and `debug/larch` stays as it is, since Cargo
        // builds it for integration tests. Each crate has its own count of them.
        let kind = Kind::Tests {
            places: u32::from(self.threads == 1),
            left_out: None,
        };
        let name = "doctests";
        let step = match self.packages {
            None => counted(name, self.root, &argv),
            Some(_) => Step::new(name, self.root, &argv),
        };
        Some(step.of_kind(kind))
    }

    /// The first test program of a run removes the homes of ended ones, unless
    /// the pid of what starts it marks the run. It would do so in its own group,
    /// beside its tests.
    fn mark_as_cleaned(&self) -> Result<(), String> {
        let homes = self.root.join("target/test-home");
        // The runner refuses it, and says why.
        if homes.is_symlink() {
            return Ok(());
        }
        let mark = homes.join(std::process::id().to_string());
        fs::create_dir_all(&mark).map_err(|error| format!("{}: {error}", mark.display()))
    }
}

/// The tests that a program names as failed, in the order in which they failed.
pub fn failed_tests(output: &str) -> impl Iterator<Item = &str> {
    output
        .lines()
        .filter_map(|line| line.strip_prefix("test ")?.strip_suffix(" ... FAILED"))
}

/// A test program that failed: its name, why, and its output.
pub struct Bad {
    pub name: String,
    pub why: String,
    pub output: String,
}

/// What the log of the step says of those that failed: the end of each, and last
/// the names, since a report shows the last 200 lines.
pub fn told(failed: &[Bad]) -> String {
    const ENDS: usize = 110;
    const NAMES: usize = 70;
    // A heading and an empty line go with each.
    let shown = (ENDS / failed.len().max(1)).saturating_sub(2).max(1);
    let mut text = String::new();
    for one in failed {
        let lines: Vec<&str> = one.output.lines().collect();
        let from = lines.len().saturating_sub(shown);

        let _ = writeln!(
            text,
            "== the end of {}\n{}\n",
            one.name,
            lines[from..].join("\n")
        );
    }
    let mut names = Vec::new();
    for one in failed {
        names.push(format!("{} {}", one.name, one.why));
    }
    for one in failed {
        let tests: BTreeSet<&str> = failed_tests(&one.output).collect();
        names.extend(tests.iter().map(|test| format!("  {test} of {}", one.name)));
    }
    let more = names.len().saturating_sub(NAMES);
    names.truncate(NAMES);
    let _ = writeln!(text, "failed:\n{}", names.join("\n"));
    if more > 0 {
        let _ = writeln!(text, "and {more} more, see the logs of the programs");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::starts;

    const TOKEN: &str = "made-up-token-9f3";

    fn path(name: &str) -> String {
        format!("/clone/target/debug/{name}")
    }

    /// Cargo's messages for a build of these test programs.
    fn messages(programs: &[&str]) -> String {
        let mut text = String::from(
            "{\"reason\":\"compiler-artifact\",\"target\":{\"test\":true},\"profile\":{\"test\":false},\"executable\":\"/clone/larch\"}\n",
        );
        for name in programs {
            let _ = writeln!(
                text,
                "{{\"reason\":\"compiler-artifact\",\"target\":{{\"test\":true}},\"profile\":{{\"debuginfo\":0,\"test\":true}},\"executable\":\"{}\"}}",
                path(name)
            );
        }
        text + "{\"reason\":\"build-finished\",\"success\":true}\n"
    }

    /// What the recorder prints for these, with a token among the settings.
    fn printed(programs: &[&str]) -> String {
        let one = |name: &&str| {
            let package = name.split('/').next().expect("a package");
            let env = [
                ("CARGO_PKG_NAME", package),
                ("LLVM_PROFILE_FILE", "/clone/%4m.profraw"),
                ("LARCH_GH_TOKEN", TOKEN),
                ("CARGO_REGISTRY_TOKEN", TOKEN),
                ("CARGO_PKG_TOKEN", TOKEN),
            ];
            let env = env.map(|(name, value)| (name.into(), value.into()));
            let folder = Path::new("/clone/crates").join(package);
            String::from_utf8(described(&folder, &[path(name)], env.into_iter())).expect("text")
        };
        programs.iter().map(one).collect()
    }

    /// The steps where Cargo built `built` and lists `text`.
    fn listed(
        built: &str,
        text: &str,
        threads: u32,
    ) -> (tempfile::TempDir, Result<Vec<Step>, Unlisted>) {
        listed_without(built, text, threads, &[])
    }

    /// The same for a run that leaves out some tests.
    fn listed_without(
        built: &str,
        text: &str,
        threads: u32,
        left_out: &[Mark],
    ) -> (tempfile::TempDir, Result<Vec<Step>, Unlisted>) {
        let home = tempfile::tempdir().expect("home");
        let messages = home.path().join("built.json");
        fs::write(&messages, built).expect("messages");
        let suite = Suite {
            root: home.path(),
            packages: None,
            built: &messages,
            threads,
            left_out,
        };
        let steps = suite.programs(text);
        (home, steps)
    }

    /// A step's own settings are set after the credentials were taken out.
    #[test]
    fn each_new_program_of_a_build_is_started_once_the_smallest_first() {
        let _alone = starts();
        let home = tempfile::tempdir().expect("home");
        let root = home.path();
        let runner = root.join(RUNNER);
        fs::create_dir_all(runner.parent().expect("parent")).expect("directory");
        let script = "#!/bin/sh\necho \"${1##*/} $2 $LLVM_PROFILE_FILE\" >> started\nexit 1\n";
        fs::write(&runner, script).expect("a runner");
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        fs::set_permissions(&runner, mode).expect("mode");
        fs::create_dir(root.join("debug")).expect("directory");
        let mut messages = String::new();
        for (name, size, test, fresh) in [
            ("large", 30, true, false),
            ("small", 10, true, false),
            ("old", 1, true, true),
            ("tool", 1, false, false),
            ("larch", 20, false, false),
        ] {
            let file = root.join("debug").join(name);
            fs::write(&file, vec![0_u8; size]).expect("a program");
            let _ = writeln!(
                messages,
                r#"{{"target":{{"test":true}},"profile":{{"test":{test}}},"executable":"{}","fresh":{fresh}}}"#,
                file.display()
            );
        }
        assert_eq!(new_programs(messages.trim_end()).len(), 2, "a cut line");
        messages.push_str(ENDED);
        let built = root.join("built.json");
        fs::write(&built, messages).expect("messages");
        let arguments = [built.display().to_string(), "profile".to_owned()];
        first_starts(root, &arguments).expect("an end");
        let started = fs::read_to_string(root.join("started")).expect("starts");
        assert_eq!(
            started,
            "small --list profile\nlarch --version profile\nlarge --list profile\n"
        );
    }

    #[test]
    fn no_passed_on_setting_is_a_credential() {
        for name in SETTINGS {
            assert!(!crate::credential_names::is_credential(name), "{name}");
        }
    }

    /// How many tests at a time the program is told to run.
    fn threads_of(step: &Step) -> &str {
        let at = step.argv.iter().position(|word| word == "--test-threads");
        &step.argv[at.expect("a number of threads") + 1]
    }

    #[test]
    fn a_program_starts_as_cargo_would_start_it_and_the_longest_first() {
        let all = [
            "core/core-1",
            "larch-cli/integration-2",
            "larch-cli/larch_cli-3",
            "larch-validate/main-4",
            "larch-adapters/integration-5",
        ];
        let (home, steps) = listed(&messages(&all), &printed(&all), 16);
        let steps = steps.expect("programs");
        let started: Vec<(&str, u32, &str)> = steps
            .iter()
            .map(|step| (step.name.as_str(), step.kind.places(), threads_of(step)))
            .collect();
        assert_eq!(
            started,
            [
                ("doctests", 0, "4"),
                ("larch-cli/larch_cli-3", 8, "8"),
                ("larch-cli/integration-2", 8, "8"),
                ("larch-validate/main-4", 1, "4"),
                ("larch-adapters/integration-5", 2, "8"),
                ("core/core-1", 4, "4"),
            ]
        );
        assert_eq!(steps[1].cwd, Path::new("/clone/crates/larch-cli"));
        let runner = home.path().join(RUNNER).display().to_string();
        let words = [&runner, &path(all[2]), "--test-threads", "8"];
        assert_eq!(steps[1].argv, words);
        let pair = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        let env = [
            pair("CARGO_PKG_NAME", "larch-cli"),
            pair("LLVM_PROFILE_FILE", "/clone/%4m.profraw"),
        ];
        assert_eq!(steps[1].env, env);
        let doctests = steps[0].argv.join(" ");
        let own = own_compiler().join(" ");
        assert!(doctests.ends_with(&format!("--no-fail-fast {own} --doc -- --test-threads 4")));
        assert!(!doctests.contains("runner"), "a doctest is started");
        // The runner cleans nothing beside the tests.
        let mark = home.path().join("target/test-home");
        assert!(mark.join(std::process::id().to_string()).is_dir());
    }

    #[test]
    fn only_the_program_of_a_test_that_is_left_out_skips_it() {
        let all = ["larch-cli/larch_cli-3", "larch-cli/integration-2"];
        let mark = |program, test| Mark {
            program,
            test,
            on_mac: false,
        };
        let marks = [
            mark("larch-cli/larch_cli", "a::b"),
            mark("larch-cli/larch_cli", "c"),
        ];
        let (_home, steps) = listed_without(&messages(&all), &printed(&all), 8, &marks);
        let steps = steps.expect("programs");
        let words = "--test-threads 8 --exact --skip a::b --skip c";
        assert!(steps[1].argv.join(" ").ends_with(words));
        let left_out: Vec<_> = steps
            .iter()
            .map(|step| match step.kind {
                Kind::Tests { left_out, .. } => left_out,
                _ => panic!("{} is no program of tests", step.name),
            })
            .collect();
        assert_eq!(left_out, [None, Some(2), Some(0)]);
        let mut others = steps[2..].iter().flat_map(|step| &step.argv);
        assert!(others.all(|word| word != "--skip"));

        let gone = [mark("larch-cli/gone", "a::b")];
        let (_home, steps) = listed_without(&messages(&all), &printed(&all), 8, &gone);
        assert!(matches!(steps, Err(Unlisted::Failed(why)) if why.contains("larch-cli/gone")));
        let twice = ["larch-cli/larch_cli-3", "larch-cli/larch_cli-4"];
        let marks = [
            mark("larch-cli/gone", "a"),
            mark("larch-cli/larch_cli", "c"),
        ];
        let (_home, steps) = listed_without(&messages(&twice), &printed(&twice), 8, &marks);
        assert!(matches!(steps, Err(Unlisted::Failed(why)) if why.contains("twice")));
    }

    #[test]
    fn whoever_wants_one_test_at_a_time_gets_that() {
        let all = ["larch-cli/larch_cli-3", "core/core-1"];
        let (_home, steps) = listed(&messages(&all), &printed(&all), 1);
        let steps = steps.expect("programs");
        assert_eq!(steps.len(), 3);
        for step in &steps {
            assert_eq!((step.kind.places(), threads_of(step)), (1, "1"));
        }
    }

    #[test]
    fn a_link_in_place_of_the_homes_is_left_to_the_runner() {
        let home = tempfile::tempdir().expect("home");
        let elsewhere = home.path().join("elsewhere");
        fs::create_dir_all(home.path().join("target")).expect("target");
        fs::create_dir(&elsewhere).expect("elsewhere");
        let homes = home.path().join("target/test-home");
        std::os::unix::fs::symlink(&elsewhere, homes).expect("a link");
        let suite = Suite {
            root: home.path(),
            packages: None,
            built: home.path(),
            threads: 8,
            left_out: &[],
        };
        assert_eq!(suite.mark_as_cleaned(), Ok(()));
        assert_eq!(fs::read_dir(&elsewhere).expect("elsewhere").count(), 0);
    }

    #[test]
    fn no_other_setting_of_the_caller_is_passed_on_or_told() {
        let all = ["core/core-1"];
        let text = printed(&all);
        assert!(!text.contains(TOKEN) && text.contains("CARGO_PKG_NAME\0core\0"));
        // What a list that failed printed is told to nobody, nor kept.
        let broken = format!("error: LARCH_GH_TOKEN={TOKEN}\n");
        let whole = |folder: &str, program: &str, setting: &str| {
            format!("{folder}\x001\0{program}\x001\0{setting}\0")
        };
        let (core, package) = (path("core/core-1"), "CARGO_PKG_NAME\0core");
        for text in [
            &broken,
            &format!("{text}{broken}"),
            &whole("/a", &core, &format!("LARCH_GH_TOKEN\0{TOKEN}")),
            &whole("/a", TOKEN, package),
            &whole(TOKEN, &format!("{core}{TOKEN}"), package),
            &whole("/a", &core, &format!("CARGO_PKG_NAME\0a {TOKEN}")),
        ] {
            let (home, steps) = listed(&messages(&all), text, 8);
            let steps = steps.expect_err("no list");
            assert!(matches!(steps, Unlisted::Failed(_)));
            let told = format!("{steps:?}");
            assert!(!told.contains(TOKEN), "{told}");
            let files = fs::read_dir(home.path()).expect("files");
            let names: Vec<_> = files
                .map(|file| file.expect("a file").file_name())
                .collect();
            assert_eq!(names, ["built.json"]);
        }
    }

    #[test]
    fn a_list_that_is_cut_off_is_none() {
        let text = printed(&["core/core-1", "lint/lint-2"]);
        assert_eq!(recorded(&text).expect("whole").len(), 2);
        let first = printed(&["core/core-1"]).len();
        for end in (1..text.len()).filter(|end| *end != first) {
            assert_eq!(recorded(&text[..end]), None, "{end}");
        }
    }

    #[test]
    fn no_program_is_left_out_or_run_twice() {
        type Case = (
            &'static [&'static str],
            &'static [&'static str],
            &'static str,
        );
        let cases: [Case; 5] = [
            (&["a/a-1", "b/b-2"], &["a/a-1"], "b/b-2 would not run"),
            (
                &["a/a-1"],
                &["a/a-1", "b/b-2"],
                "a listed program is not in",
            ),
            (&["a/a-1"], &["a/a-1", "a/a-1"], "would run twice"),
            (&["a/a-1"], &[], "a/a-1 would not run"),
            (&[], &[], "no test program"),
        ];
        for (built, run, why) in cases {
            let (_home, steps) = listed(&messages(built), &printed(run), 8);
            let Err(Unlisted::Failed(told)) = steps else {
                panic!("another list: {steps:?}");
            };
            assert!(told.contains(why), "{told}");
        }
        let cut = messages(&["a/a-1"]).replace("build-finished", "");
        assert!(test_programs(&cut).is_err());
        let unclear = messages(&["a/a\\\"-1"]);
        let why = test_programs(&unclear).expect_err("a name");
        assert!(why.contains("unclearly"));
    }

    #[test]
    fn a_program_passes_only_if_it_reports_all_its_tests_as_passed() {
        let nested = "running 9 tests\nrunning 1 test\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 8 filtered out\ntest result: ok. 7 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 1s\n";
        assert_eq!(all_tests(nested, 0), Ok(9));
        let cases = [
            (
                nested.replace("0 filtered out; fin", "1 filtered out; fin"),
                "leave out 0 tests",
            ),
            (
                nested.replace("ok. 7 passed; 0", "ok. 6 passed; 1"),
                "all its tests",
            ),
            (nested.replace("ok. 7", "FAILED. 7"), "it did not pass"),
            (nested.replace("7 passed", "6 passed"), "it has 9 tests"),
            ("running 9 tests\n".to_owned(), "no result"),
            (String::new(), "nowhere"),
        ];
        for (output, why) in cases {
            let told = all_tests(&output, 0).expect_err("no pass");
            assert!(told.contains(why), "{why}: {told}");
        }
        let some = nested.replace("0 filtered out; fin", "2 filtered out; fin");
        assert_eq!(all_tests(&some, 2), Ok(9));
        // A name that is no test's leaves out nothing.
        assert!(all_tests(&some, 3).is_err() && all_tests(&some, 1).is_err());
    }

    #[test]
    fn the_end_of_the_log_names_what_failed_however_much_was_said() {
        let bad = |name: &str, tests: u32| {
            let mut output = String::new();
            for number in 0..tests {
                let _ = writeln!(output, "test a::t{number} ... FAILED");
            }
            output.push_str(&"noise\n".repeat(400));
            Bad {
                name: name.to_owned(),
                why: "failed after 2 s: exit 101".to_owned(),
                output,
            }
        };
        let text = told(&[bad("one", 1), bad("two", 2)]);
        assert!(text.lines().count() <= 200);
        for line in [
            "one failed after 2 s: exit 101",
            "two failed after 2 s: exit 101",
            "  a::t0 of one",
            "  a::t1 of two",
        ] {
            assert!(text.lines().any(|told| told == line), "{line}");
        }
        for number in 1..=29 {
            let all: Vec<Bad> = (0..number).map(|_| bad("one", 9)).collect();
            assert!(told(&all).lines().count() <= 200, "{number}");
        }
        let many = told(&[bad("one", 500), bad("two", 1)]);
        assert!(many.lines().count() <= 200);
        assert!(many.contains("two failed after"));
        assert!(many.ends_with("and 433 more, see the logs of the programs\n"));
    }
}
