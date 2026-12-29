//! Runs the test programs of the coverage build side by side.
//!
//! `cargo test` runs one after another, and two of them take most of the time:
//! one computes, the other waits for what it starts. Several `cargo test` at
//! once won't do: on a Mac each replaces `debug/larch`, which the tests of
//! another one run. So Cargo says what it would start, by a runner that only
//! writes it down, and the programs are started from here.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::children;
use crate::host::{Ended, Host, Running, Step};

/// Starts each test program, as `.cargo/config.toml` says.
pub const RUNNER: &str = "crates/larch-test-support/isolation/run-test.sh";

/// The programs that take long, the longest first. They get all threads that a
/// program may have. A name that no longer fits costs time and nothing else.
const LONGEST: [&str; 3] = [
    "larch-cli/larch",
    "larch-cli/integration",
    "larch-adapters/integration",
];
const POLL: Duration = Duration::from_millis(100);
/// How much of the end of the log tells of the programs that failed. A report
/// shows 200 lines.
const TOLD: usize = 160;

/// What `cargo test --workspace` runs is named alike in the build.
const CARGO: [&str; 6] = [
    "cargo",
    "test",
    "--workspace",
    "--all-features",
    "--locked",
    "--no-fail-fast",
];

pub struct Suite<'a> {
    pub host: &'a dyn Host,
    pub root: &'a Path,
    /// What Cargo said about the build, see `REPORT_OF_ONE_BUILD`.
    pub built: &'a Path,
    /// A directory for this run alone.
    pub directory: &'a Path,
    /// How many tests one program may run at a time. Two programs may do so.
    pub threads: u32,
    /// This program, which Cargo starts as its runner.
    pub recorder: &'a Path,
    /// The settings of this process. Cargo and the tests get them all.
    pub env: Vec<(String, String)>,
}

/// One program to run.
struct Program {
    name: String,
    step: Step,
    threads: u32,
    /// Whether the end of its output counts its tests.
    counts: bool,
}

struct Active {
    program: Program,
    log: PathBuf,
    began: u64,
    running: Box<dyn Running>,
}

/// What Cargo and rustup set for a test program themselves: paths, and what a
/// `Cargo.toml` says. Only these are written down. All else a program gets from
/// this process, so no setting of the caller, such as a token, reaches a file.
fn set_by_cargo(name: &str) -> bool {
    const NAMES: [&str; 7] = [
        "CARGO",
        "CARGO_HOME",
        "CARGO_MANIFEST_DIR",
        "CARGO_MANIFEST_PATH",
        "PATH",
        "RUSTUP_HOME",
        "RUSTUP_TOOLCHAIN",
    ];
    NAMES.contains(&name) || name.starts_with("CARGO_PKG_") || name.starts_with("CARGO_BIN_EXE_")
}

/// The start of a program: its directory, its command line and what Cargo set,
/// with a null byte after each.
fn described(
    cwd: &Path,
    command: &[String],
    env: impl Iterator<Item = (OsString, OsString)>,
) -> Vec<u8> {
    let mut parts: Vec<OsString> = vec![cwd.into(), command.len().to_string().into()];
    parts.extend(command.iter().map(OsString::from));
    for (name, value) in env {
        if name.to_str().is_some_and(set_by_cargo) {
            let mut pair = name;
            pair.push("=");
            pair.push(value);
            parts.push(pair);
        }
    }
    let mut bytes = Vec::new();
    for part in parts {
        bytes.extend(part.into_vec());
        bytes.push(0);
    }
    bytes
}

/// Write down the test program that Cargo asks for, and start nothing. Cargo
/// asks for one after another.
pub fn record(arguments: &[String]) -> Result<(), String> {
    let [directory, command @ ..] = arguments else {
        return Err("a recorder is started by `tests` alone".to_owned());
    };
    let here = std::env::current_dir().map_err(|error| error.to_string())?;
    let bytes = described(&here, command, std::env::vars_os());
    for number in 0..10_000 {
        let path = Path::new(directory).join(format!("{number:04}"));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path);
        match file {
            Ok(mut file) => return file.write_all(&bytes).map_err(|error| told(&path, &error)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(told(&path, &error)),
        }
    }
    Err("too many test programs".to_owned())
}

fn told(path: &Path, error: &io::Error) -> String {
    format!("{}: {error}", path.display())
}

/// What `record` wrote.
struct Recorded {
    cwd: String,
    command: Vec<String>,
    env: Vec<(String, String)>,
}

fn recorded(text: &str) -> Option<Recorded> {
    let mut parts = text.strip_suffix('\0')?.split('\0');
    let cwd = parts.next()?.to_owned();
    let words: usize = parts.next()?.parse().ok()?;
    let command: Vec<String> = parts.by_ref().take(words).map(ToOwned::to_owned).collect();
    if words == 0 || command.len() != words {
        return None;
    }
    let env = parts
        .map(|pair| pair.split_once('='))
        .map(|pair| pair.map(|(name, value)| (name.to_owned(), value.to_owned())))
        .collect::<Option<_>>()?;
    Some(Recorded { cwd, command, env })
}

/// The test programs of a build, from Cargo's own messages.
fn test_programs(messages: &str) -> Result<Vec<String>, String> {
    if !messages
        .lines()
        .any(|line| line == r#"{"reason":"build-finished","success":true}"#)
    {
        return Err("the list of the build has no end".to_owned());
    }
    let mut programs = Vec::new();
    for line in messages.lines() {
        // The target has a `test` of its own: whether it can be tested.
        let profile = line
            .split_once(r#""profile":{"#)
            .and_then(|(_, rest)| rest.split_once('}'));
        if !profile.is_some_and(|(profile, _)| profile.contains(r#""test":true"#)) {
            continue;
        }
        let program = line
            .split_once(r#""executable":""#)
            .and_then(|(_, rest)| rest.split_once('"'))
            .map(|(program, _)| program)
            .filter(|program| !program.is_empty() && !program.contains('\\'))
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
    wrong.extend(
        started
            .difference(&named)
            .map(|one| format!("{one} is not in the build")),
    );
    if started.len() != run.len() || named.len() != built.len() {
        wrong.push("a test program would run twice".to_owned());
    }
    if wrong.is_empty() {
        Ok(())
    } else {
        Err(wrong.join("; "))
    }
}

/// How many tests a program ran, if it reports all it has. A test can start
/// the program again, whose own lines then stand between the first and the last.
fn all_tests(output: &str) -> Result<u64, String> {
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
        Some(failed),
        Some(ignored),
        Some(measured),
        Some(0),
    ] = counts
    else {
        return Err(format!("it did not run all its tests: {last}"));
    };
    if passed + failed + ignored + measured == has {
        Ok(has)
    } else {
        Err(format!("it has {has} tests, but reports: {last}"))
    }
}

/// `package/target`, for a program of Cargo's `target-hash`.
fn name_of(one: &Recorded) -> Result<String, String> {
    let package = one.env.iter().find(|(name, _)| name == "CARGO_PKG_NAME");
    let file = Path::new(&one.command[0])
        .file_name()
        .and_then(|name| name.to_str());
    match (package, file) {
        (Some((_, package)), Some(file)) => Ok(format!("{package}/{file}")),
        _ => Err(format!("Cargo names no package for {}", one.command[0])),
    }
}

/// Its place among the long ones.
fn rank(name: &str) -> usize {
    let target = name.rsplit_once('-').map_or(name, |(target, _hash)| target);
    let place = LONGEST.iter().position(|long| *long == target);
    place.unwrap_or(LONGEST.len())
}

impl Suite<'_> {
    /// Run every test program of the build, and the doctests. What each says
    /// goes to standard output once it has ended, and the end of it all says
    /// what failed.
    pub fn run(&self) -> Result<(), String> {
        let out = |text: &str| {
            io::stdout()
                .write_all(text.as_bytes())
                .map_err(|error| error.to_string())
        };
        self.run_to(&out)
    }

    fn run_to(&self, out: &dyn Fn(&str) -> Result<(), String>) -> Result<(), String> {
        let programs = self.programs()?;
        // The first program of a run would remove the homes of ended ones,
        // unless the run is marked with the pid of what starts it.
        let mark = self
            .root
            .join("target/test-home")
            .join(std::process::id().to_string());
        fs::create_dir_all(&mark).map_err(|error| told(&mark, &error))?;
        let mut active = Vec::new();
        let ended = self.side_by_side(programs, &mut active, out);
        for one in &active {
            // Each has its own group, so nobody else would find it.
            if let Err(why) = children::stop_family(self.host, one.running.pid()) {
                out(&format!("{} may still run: {why}\n", one.program.name))?;
            }
        }
        let failed = ended?;
        if failed.is_empty() {
            return out("\nevery test program passed\n");
        }
        for (name, output) in &failed {
            let lines: Vec<&str> = output.lines().collect();
            let shown = lines.len().saturating_sub(TOLD / failed.len());
            out(&format!(
                "\n== the end of {name}\n{}\n",
                lines[shown..].join("\n")
            ))?;
        }
        let names: Vec<&str> = failed.iter().map(|(name, _)| name.as_str()).collect();
        Err(format!("failed: {}", names.join(", ")))
    }

    /// What Cargo would run, in the order in which to start it.
    fn programs(&self) -> Result<Vec<Program>, String> {
        let records = self.directory.join("programs");
        let programs = self.listed(&records);
        // Nobody needs them any more, whatever came of it.
        if records.exists() {
            fs::remove_dir_all(&records).map_err(|error| told(&records, &error))?;
        }
        programs
    }

    fn listed(&self, records: &Path) -> Result<Vec<Program>, String> {
        // Cargo parts the runner's setting at each space.
        let runner = format!("{} record {}", self.recorder.display(), records.display());
        if runner.split_whitespace().count() != 3 {
            return Err(format!("a path with a space can't name a runner: {runner}"));
        }
        // Nothing of a run that was broken off may count.
        if records.exists() {
            fs::remove_dir_all(records).map_err(|error| told(records, &error))?;
        }
        fs::create_dir_all(self.directory).map_err(|error| told(self.directory, &error))?;
        let made = DirBuilder::new().mode(0o700).create(records);
        made.map_err(|error| told(records, &error))?;
        let rustc = Step::new("rustc", self.root, &["rustc", "-vV"]).with_env(&self.env);
        let (_, version) = self.host.capture(&rustc)?;
        let triple = version
            .lines()
            .find_map(|line| line.strip_prefix("host: "))
            .ok_or("rustc names no host")?;
        let setting = format!(
            "CARGO_TARGET_{}_RUNNER",
            triple.to_uppercase().replace(['-', '.'], "_")
        );
        let mut list = Step::new("list", self.root, &CARGO)
            .with_env(&self.env)
            .with_env(&[(setting, runner)]);
        list.argv.push("--tests".to_owned());
        let (code, text) = self.host.capture(&list)?;
        if code != Some(0) {
            return Err(format!("Cargo did not list the test programs:\n{text}"));
        }

        let mut programs = Vec::new();
        let mut started = Vec::new();
        let entries = fs::read_dir(records).map_err(|error| told(records, &error))?;
        let mut files: Vec<PathBuf> = entries
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<Result<_, _>>()
            .map_err(|error| told(records, &error))?;
        files.sort();
        for file in files {
            let text = fs::read_to_string(&file).map_err(|error| told(&file, &error))?;
            let one = recorded(&text).ok_or_else(|| format!("{} is not whole", file.display()))?;
            let name = name_of(&one)?;
            started.push(one.command[0].clone());
            let threads = if rank(&name) < LONGEST.len() {
                self.threads
            } else {
                (self.threads / 2).max(1)
            };
            let runner = self.root.join(RUNNER).display().to_string();
            let mut step = Step::new(&name, Path::new(&one.cwd), &[&runner])
                .with_env(&self.env)
                .with_env(&one.env);
            step.argv.extend(one.command);
            step.argv
                .extend(["--test-threads".to_owned(), threads.to_string()]);
            programs.push(Program {
                name,
                step,
                threads,
                counts: true,
            });
        }
        let built = fs::read_to_string(self.built).map_err(|error| told(self.built, &error))?;
        compare(&test_programs(&built)?, &started)?;
        programs.sort_by_key(|program| rank(&program.name));

        let threads = (self.threads / 2).max(1);
        let mut step = Step::new("doctests", self.root, &CARGO).with_env(&self.env);
        let doctests =
            ["--doc", "--", "--test-threads", &threads.to_string()].map(ToOwned::to_owned);
        step.argv.extend(doctests);
        programs.push(Program {
            name: "doctests".to_owned(),
            step,
            threads,
            counts: false,
        });
        Ok(programs)
    }

    /// Start each as soon as its threads are free, and give back those that
    /// failed, with their output. What still runs after an error is in `active`.
    fn side_by_side(
        &self,
        mut waiting: Vec<Program>,
        active: &mut Vec<Active>,
        out: &dyn Fn(&str) -> Result<(), String>,
    ) -> Result<Vec<(String, String)>, String> {
        let mut free = self.threads.saturating_mul(2);
        let mut failed = Vec::new();
        loop {
            let mut at = 0;
            while at < waiting.len() {
                if waiting[at].threads > free {
                    at += 1;
                    continue;
                }
                let program = waiting.remove(at);
                free -= program.threads;
                let log = self
                    .directory
                    .join(format!("{}.log", program.name.replace('/', "-")));
                active.push(Active {
                    running: self.host.start(&program.step, &log)?,
                    began: self.host.now(),
                    program,
                    log,
                });
            }
            if active.is_empty() {
                return Ok(failed);
            }
            let running = active.len();
            let mut at = 0;
            while at < active.len() {
                let Some(ended) = active[at].running.ended()? else {
                    at += 1;
                    continue;
                };
                let one = active.remove(at);
                free += one.program.threads;
                let seconds = self.host.now().saturating_sub(one.began);
                let bytes = fs::read(&one.log).map_err(|error| told(&one.log, &error))?;
                let output = String::from_utf8_lossy(&bytes).into_owned();
                let name = one.program.name;
                let mut end = String::new();
                let tests = match ended {
                    _ if !one.program.counts => Ok(String::new()),
                    Ended::Passed => all_tests(&output).map(|tests| format!(", {tests} tests")),
                    Ended::Failed(_) => Ok(String::new()),
                };
                let result = match (ended, tests) {
                    (Ended::Passed, Ok(tests)) => format!("passed in {seconds} s{tests}"),
                    (Ended::Passed, Err(why)) => format!("failed after {seconds} s: {why}"),
                    (Ended::Failed(Some(code)), _) => {
                        format!("failed after {seconds} s: exit {code}")
                    }
                    (Ended::Failed(None), _) => {
                        format!("failed after {seconds} s: ended by a signal")
                    }
                };
                let _ = write!(end, "\n== {name}\n{output}\n== {name} {result}\n");
                out(&end)?;
                if !result.starts_with("passed") {
                    failed.push((name, format!("{output}\n{result}")));
                }
            }
            if active.len() == running {
                self.host.sleep(POLL);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeHost;
    use std::cell::RefCell;
    use std::os::unix::fs::PermissionsExt;

    const TOKEN: &str = "made-up-token-of-a-test";
    const BINARIES: &str = "/clone/target/debug/build";

    fn pair(name: &str, value: &str) -> (String, String) {
        (name.to_owned(), value.to_owned())
    }

    fn path(name: &str) -> String {
        format!("{BINARIES}/{name}")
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

    fn ran(tests: u32) -> String {
        format!(
            "\nrunning {tests} tests\n\ntest result: ok. {tests} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n"
        )
    }

    struct Scene {
        home: tempfile::TempDir,
        host: FakeHost,
        said: RefCell<String>,
    }

    impl Scene {
        /// Cargo built `built`, and would run `run`. `answer` is what a program
        /// does; none is a pass of 3 tests.
        fn new(
            built: &[&str],
            run: &'static [&'static str],
            answer: impl Fn(&str) -> Option<(Option<i32>, String)> + 'static,
        ) -> Self {
            let home = tempfile::tempdir().expect("home");
            fs::write(home.path().join("built.json"), messages(built)).expect("messages");
            let host = FakeHost::default();
            let records = home.path().join("tests/programs");
            host.answers(move |line| {
                if line == "rustc -vV" {
                    return Some((Some(0), "rustc 1\nhost: aarch64-apple-darwin\n".to_owned()));
                }
                if line.ends_with("--tests") {
                    let mode = fs::metadata(&records).expect("a directory").permissions();
                    assert_eq!(mode.mode() & 0o777, 0o700);
                    for (number, name) in run.iter().enumerate() {
                        let package = name.split('/').next().expect("a package");
                        let env = [("CARGO_PKG_NAME", package), ("GH_TOKEN", TOKEN)];
                        let env = env.map(|(name, value)| (name.into(), value.into()));
                        let folder = Path::new("/clone/crates").join(package);
                        let bytes = described(&folder, &[path(name)], env.into_iter());
                        fs::write(records.join(number.to_string()), bytes).expect("a record");
                    }
                    return Some((Some(0), String::new()));
                }
                answer(line).or_else(|| Some((Some(0), ran(3))))
            });
            Self {
                home,
                host,
                said: RefCell::default(),
            }
        }

        fn run(&self) -> Result<(), String> {
            let suite = Suite {
                host: &self.host,
                root: self.home.path(),
                built: &self.home.path().join("built.json"),
                directory: &self.home.path().join("tests"),
                threads: 8,
                recorder: Path::new("/clone/larch-validate"),
                env: vec![
                    pair("GH_TOKEN", TOKEN),
                    pair("CARGO_TARGET_DIR", "/clone/target"),
                ],
            };
            suite.run_to(&|text| {
                self.said.borrow_mut().push_str(text);
                Ok(())
            })
        }

        /// The programs that ran, in order, with their number of threads.
        fn started(&self) -> Vec<String> {
            let asked = self.host.asked.borrow();
            let lines = asked.iter().filter(|line| line.contains("--test-threads"));
            lines
                .map(|line| {
                    let words: Vec<&str> = line.split(' ').collect();
                    let name = words[1].strip_prefix(BINARIES).unwrap_or("/doctests");
                    format!("{} {}", &name[1..], words[words.len() - 1])
                })
                .collect()
        }
    }

    #[test]
    fn the_long_programs_run_side_by_side_and_the_small_ones_in_the_gaps() {
        let all = &[
            "core/core-1",
            "larch-cli/integration-2",
            "larch-cli/larch-3",
            "lint/lint-4",
        ];
        let scene = Scene::new(all, all, |_| None);
        scene.host.lasting.replace(vec![
            ("larch-3", 100),
            ("integration-2", 70),
            ("core-1", 5),
            ("lint-4", 5),
        ]);
        scene.run().expect("a pass");
        assert_eq!(
            scene.started(),
            [
                "larch-cli/larch-3 8",
                "larch-cli/integration-2 8",
                "core/core-1 4",
                "lint/lint-4 4",
                "doctests 4"
            ]
        );
        // The small ones didn't wait for the longest, nor add to its time.
        assert!((100..105).contains(&scene.host.clock.get()));
        let said = scene.said.borrow();
        assert!(
            said.contains("== larch-cli/larch-3 passed in 100 s, 3 tests"),
            "{said}"
        );
    }

    #[test]
    fn a_program_starts_as_cargo_would_start_it() {
        let all = &["larch-cli/larch-3"];
        let scene = Scene::new(all, all, |_| None);
        let programs = {
            let suite = Suite {
                host: &scene.host,
                root: scene.home.path(),
                built: &scene.home.path().join("built.json"),
                directory: &scene.home.path().join("tests"),
                threads: 8,
                recorder: Path::new("/clone/larch-validate"),
                env: vec![pair("GIVEN", "1"), pair("CARGO_PKG_NAME", "another")],
            };
            suite.programs().expect("programs")
        };
        let step = &programs[0].step;
        assert_eq!(step.cwd, Path::new("/clone/crates/larch-cli"));
        let runner = scene.home.path().join(RUNNER).display().to_string();
        assert_eq!(step.argv, [&runner, &path(all[0]), "--test-threads", "8"]);
        // The last value of a name counts.
        assert_eq!(
            step.env,
            [
                pair("GIVEN", "1"),
                pair("CARGO_PKG_NAME", "another"),
                pair("CARGO_PKG_NAME", "larch-cli")
            ]
        );
        // The recorder is for the list alone: a test may run Cargo itself.
        assert!(programs.iter().all(|one| {
            one.step
                .env
                .iter()
                .all(|(name, _)| !name.ends_with("_RUNNER"))
        }));
    }

    #[test]
    fn no_setting_of_the_caller_is_written_or_told() {
        let all = &["core/core-1", "lint/lint-4"];
        for (list, fails) in [(all, false), (all, true)] {
            let scene = Scene::new(list, all, move |line| {
                (fails && line.contains("core-1"))
                    .then(|| (Some(101), "test a ... FAILED\n".to_owned()))
            });
            let ended = scene.run();
            assert_eq!(ended.is_err(), fails);
            // Even a list that was refused leaves no record.
            fs::write(
                scene.home.path().join("built.json"),
                messages(&["core/core-1"]),
            )
            .expect("messages");
            let refused = scene.run().expect_err("another list");
            let directory = scene.home.path().join("tests");
            assert!(!directory.join("programs").exists());
            for entry in fs::read_dir(&directory).expect("logs") {
                let text = fs::read_to_string(entry.expect("a log").path()).expect("text");
                assert!(!text.contains(TOKEN));
            }
            assert!(!scene.said.borrow().contains(TOKEN));
            assert!(!format!("{ended:?}{refused}").contains(TOKEN));
        }
        let env = [
            ("CARGO_REGISTRY_TOKEN", TOKEN),
            ("LARCH_GH_TOKEN", TOKEN),
            ("CARGO_PKG_NAME", "core"),
        ];
        let env = env.map(|(name, value)| (name.into(), value.into()));
        let bytes = described(Path::new("/here"), &["/a b".to_owned()], env.into_iter());
        assert_eq!(bytes, b"/here\x001\0/a b\0CARGO_PKG_NAME=core\0");
    }

    #[test]
    fn no_program_is_left_out_or_run_twice() {
        type Case = (
            &'static [&'static str],
            &'static [&'static str],
            &'static str,
        );
        let cases: [Case; 4] = [
            (&["a/a-1", "b/b-2"], &["a/a-1"], "b/b-2 would not run"),
            (&["a/a-1"], &["a/a-1", "b/b-2"], "b/b-2 is not in the build"),
            (&["a/a-1"], &["a/a-1", "a/a-1"], "would run twice"),
            (&[], &[], "no test program"),
        ];
        for (built, run, why) in cases {
            let scene = Scene::new(built, run, |_| None);
            let error = scene.run().expect_err("another list");
            assert!(error.contains(why), "{error}");
            assert!(scene.started().is_empty(), "nothing ran");
        }
        let cut = messages(&["a/a-1"]).replace("build-finished", "");
        assert!(test_programs(&cut).is_err());
        let unclear = messages(&["a/a\\\"-1"]);
        assert!(
            test_programs(&unclear)
                .expect_err("a name")
                .contains("unclearly")
        );
    }

    #[test]
    fn a_failure_hides_no_other_and_the_end_names_them_all() {
        let all = &["core/core-1", "lint/lint-4", "test/test-5"];
        let scene = Scene::new(all, all, |line| {
            if line.contains("core-1") {
                let lines =
                    (0..400).fold(String::new(), |all, line| all + &format!("line {line}\n"));
                Some((Some(101), format!("{lines}failures:\n    a::b\n")))
            } else if line.contains("lint-4") {
                Some((None, "broken off\n".to_owned()))
            } else {
                None
            }
        });
        let why = scene.run().expect_err("a failure");
        assert_eq!(why, "failed: core/core-1, lint/lint-4");
        assert_eq!(scene.started().len(), 4, "all ran");
        let said = scene.said.borrow();
        // Whole, and the ends once more where a report looks.
        assert!(said.contains("line 0\n"));
        let end: Vec<&str> = said.lines().rev().take(190).collect();
        for part in [
            "    a::b",
            "failed after 0 s: exit 101",
            "broken off",
            "failed after 0 s: ended by a signal",
        ] {
            assert!(end.contains(&part), "{part}");
        }
    }

    #[test]
    fn a_program_that_reports_fewer_tests_than_it_has_fails() {
        let nested = "running 9 tests\nrunning 1 test\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 8 filtered out\ntest result: ok. 7 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 1s\n";
        assert_eq!(all_tests(nested), Ok(9));
        for (output, why) in [
            (
                nested.replace("0 filtered out; fin", "1 filtered out; fin"),
                "did not run all",
            ),
            (nested.replace("7 passed", "6 passed"), "it has 9 tests"),
            ("running 9 tests\n".to_owned(), "no result"),
            (String::new(), "nowhere"),
        ] {
            assert!(
                all_tests(&output).expect_err("too few").contains(why),
                "{why}"
            );
        }
        let scene = Scene::new(&["a/a-1"], &["a/a-1"], |line| {
            line.contains("a-1")
                .then(|| (Some(0), "running 2 tests\n".to_owned()))
        });
        assert_eq!(scene.run().expect_err("no result"), "failed: a/a-1");
    }

    #[test]
    fn what_still_runs_after_trouble_is_stopped() {
        let all = &[
            "larch-cli/larch-3",
            "larch-cli/integration-2",
            "core/core-1",
        ];
        let scene = Scene::new(all, all, |_| None);
        scene
            .host
            .lasting
            .replace(vec![("larch-3", 100), ("integration-2", 5)]);
        // The log of the first that ends can't be read.
        let log = scene.home.path().join("tests/larch-cli-integration-2.log");
        fs::create_dir_all(log.parent().expect("a directory")).expect("directory");
        std::os::unix::fs::symlink("/dev/null/no", &log).expect("symlink");
        let why = scene.run().expect_err("trouble");
        assert!(why.contains("Not a directory"), "{why}");
        assert_eq!(scene.host.signalled(), [100], "the one that ran");
    }
}
