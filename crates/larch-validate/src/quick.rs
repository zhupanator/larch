//! `make validate-quick`: at the same time the linters on the changed files, and
//! Clippy and the build of the tests of what a change affects; then these tests, whose
//! programs run side by side as in `make validate`.
//! It gives no receipt. What compiles waits for a turn in the queue of the Mac, which
//! up to four quick runs share.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::Path;

use crate::checks::{self, BUILT, Places};
use crate::children;
use crate::git::Git;
use crate::host::{Host, Kind, Step};
use crate::pins::{TEST_THREADS, TURN_LIMIT_S};
use crate::queue::{Class, QUICK, Queue, Request, Turn, try_lock};
use crate::run::{End, Failure, Report, Run, Shown, TURN, late, tell};
use crate::sets::{Mark, Tests, left_out};
use crate::suite::{self, Suite};

/// The list of the test sets.
const TEST_SETS: &str = "crates/larch-validate/test-sets.tsv";

/// The packages whose tests check the names in it.
const MARKED: [&str; 3] = ["larch-adapters", "larch-cli", "larch-test-support"];

/// Files that every package is built or tested with.
fn is_for_all(path: &str) -> bool {
    [
        "Cargo.toml",
        "Cargo.lock",
        "clippy.toml",
        "rust-toolchain.toml",
    ]
    .contains(&path)
        || [".cargo/", "fixtures/", "test_data/"]
            .iter()
            .any(|directory| path.starts_with(directory))
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The packages that the changed files affect, and the changed files that
/// affect none. A package is affected by its own files, by a file outside
/// `crates/` that its Rust files name, and by the packages it is built on.
/// `packages` is each package with the workspace packages it depends on, and
/// `named` is what `Git::named` found.
pub fn affected(
    changed: &[String],
    packages: &[(String, Vec<String>)],
    named: &[(String, String)],
) -> (BTreeSet<String>, Vec<String>) {
    let mut affected = BTreeSet::new();
    let mut untested = Vec::new();
    for path in changed {
        let outside = !path.starts_with("crates/");
        let before = untested.len();
        untested.push(path.clone());
        for (package, _) in packages {
            let directory = format!("crates/{package}/");
            // Where one name is a part of another, git reports the longer one.
            let is_named = || {
                named.iter().any(|(file, name)| {
                    file.starts_with(&directory) && name.contains(file_name(path))
                })
            };
            if is_for_all(path) || path.starts_with(&directory) || outside && is_named() {
                affected.insert(package.clone());
                untested.truncate(before);
            }
        }
    }
    loop {
        let before = affected.len();
        for (name, dependencies) in packages {
            if dependencies.iter().any(|one| affected.contains(one)) {
                affected.insert(name.clone());
            }
        }
        if affected.len() == before {
            // Only their own tests read the list, not what is built on them.
            if changed.iter().any(|path| path == TEST_SETS) {
                let marked = packages.iter().map(|(name, _)| name);
                affected.extend(
                    marked
                        .filter(|name| MARKED.contains(&name.as_str()))
                        .cloned(),
                );
            }
            return (affected, untested);
        }
    }
}

/// The packages of the workspace, from the manifests in `crates/`. Each names
/// a workspace package it depends on at the start of a line.
pub fn packages(root: &Path) -> Result<Vec<(String, Vec<String>)>, String> {
    let mut packages = Vec::new();
    let entries = fs::read_dir(root.join("crates")).map_err(|error| error.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let Ok(manifest) = fs::read_to_string(entry.path().join("Cargo.toml")) else {
            continue;
        };
        let dependencies = manifest
            .lines()
            .filter(|line| line.starts_with("larch-"))
            .filter_map(|line| line.split(['.', ' ', '=']).next())
            .map(ToOwned::to_owned)
            .collect();
        packages.push((
            entry.file_name().to_string_lossy().into_owned(),
            dependencies,
        ));
    }
    Ok(packages)
}

/// How often the queue is looked at, and how often a waiting run says that it waits.
const LOOK_S: u64 = 2;
const SAYS_S: u64 = 60;

/// The place of a quick run in the queue. It ends with this process, however that ends.
struct Place<'a> {
    host: &'a dyn Host,
    queue: &'a Queue,
    request: Request,
    _alive: File,
    waits: RefCell<Waits>,
}

/// What a waiting run has done so far.
struct Waits {
    since: u64,
    look_at: u64,
    say_at: u64,
    told: String,
}

impl<'a> Place<'a> {
    fn ask(host: &'a dyn Host, queue: &'a Queue, class: Class) -> Result<Self, String> {
        let _adding = queue.lock()?;
        let since = host.now();
        let name = format!("{QUICK}{}", std::process::id());
        let (request, alive) = queue.add(&name, class, since)?;
        Ok(Self {
            host,
            queue,
            request,
            _alive: alive,
            waits: RefCell::new(Waits {
                since,
                look_at: 0,
                say_at: 0,
                told: String::new(),
            }),
        })
    }

    /// Whether its turn has come. It says what it waits for.
    fn has_turn(&self) -> Result<bool, String> {
        let mut waits = self.waits.borrow_mut();
        let now = self.host.now();
        // The clock can be set back.
        if (now + 1..=now + LOOK_S).contains(&waits.look_at) {
            return Ok(false);
        }
        waits.look_at = now + LOOK_S;
        match self.queue.turn(&self.request, now)? {
            Turn::Begun(_) => {
                let waited = now.saturating_sub(waits.since);
                tell(&format!("its turn has come after {waited} s"));
                return Ok(true);
            }
            Turn::Ended => {
                let status = self.request.status().unwrap_or_default();
                return Err(format!("it got no turn: {}", status.trim_end()));
            }
            Turn::Left(dead) => {
                for one in dead {
                    children::stop(self.host, &one.directory)?;
                }
            }
            Turn::Waits(_) if self.queue.is_within_a_turn(self.host)? => return Ok(true),
            Turn::Waits(words) => {
                if words != waits.told || now >= waits.say_at {
                    tell(&words);
                    waits.told = words;
                    waits.say_at = now + SAYS_S;
                }
            }
        }
        Ok(false)
    }
}

/// The packages that the `changed` files affect. It tells of those that affect none.
fn affected_by(git: &Git, root: &Path, changed: &[String]) -> Result<BTreeSet<String>, String> {
    let outside: BTreeSet<&str> = changed
        .iter()
        .filter(|path| !path.starts_with("crates/") && !is_for_all(path))
        .map(|path| file_name(path))
        .collect();
    let named = if outside.is_empty() {
        Vec::new()
    } else {
        git.named(&outside.into_iter().collect::<Vec<_>>())?
    };
    let (affected, untested) = affected(changed, &packages(root)?, &named);
    if !untested.is_empty() {
        tell(&format!(
            "no test is run for these, which no package holds or names: {}",
            untested.join(", ")
        ));
    }
    Ok(affected)
}

/// Those of the marked tests that this run leaves out.
fn slow_ones<'a>(
    mut left_out: Vec<Mark<'a>>,
    affected: &BTreeSet<String>,
    changed: &[String],
) -> Vec<Mark<'a>> {
    left_out.retain(|mark| affected.iter().any(|name| is_of(mark, name)));
    let slow = left_out.len();
    left_out.retain(|mark| !goes_with(mark, changed));
    if slow > 0 {
        let near = slow - left_out.len();
        tell(&format!(
            "slow tests: {near} run, of what is changed; {} are \
             left to GitHub, see docs/validate.md; TESTS=all runs them",
            left_out.len()
        ));
    }
    left_out
}

pub fn run(
    host: &dyn Host,
    root: &Path,
    queue: &Queue,
    memory_limit_kib: u64,
    tests: Tests,
    class: Class,
    wanted: &dyn Fn() -> bool,
) -> Result<(), String> {
    let git = Git::new(host, root);
    let changed = git.changed()?;
    let affected = affected_by(&git, root, &changed)?;
    let directory = root.join("target/validate/quick");
    fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    // The lock ends with this process, however that ends.
    let Some(_alone) = try_lock(&directory.join("lock"))? else {
        return Err("another `make validate-quick` runs in this clone".to_owned());
    };
    // What a quick run that was killed has left would hold the build directory.
    children::stop(host, &directory)?;
    remove_logs(&directory)?;
    // What a killed run leaves is on record at its place in the queue, and is stopped
    // before anything else begins.
    let place = if affected.is_empty() {
        None
    } else {
        Some(Place::ask(host, queue, class)?)
    };
    let places = Places {
        root,
        request: &directory,
    };
    let mut steps = vec![checks::linters(&places, true)];
    let list: Vec<&str> = affected.iter().map(String::as_str).collect();
    let mut left_out = left_out(tests)?;
    if affected.is_empty() {
        tell("no changed file affects a package, so there is nothing to compile");
    } else {
        tell(&format!("affected packages: {}", list.join(", ")));
        left_out = slow_ones(left_out, &affected, &changed);
        steps.extend(compiled(&places, &list));
    }
    let share = Cell::new(TEST_THREADS);
    let run = Run {
        host,
        directory: place
            .as_ref()
            .map_or(&directory, |one| &one.request.directory),
        logs: directory.clone(),
        memory_limit_kib,
        limit_s: TURN_LIMIT_S,
        // Some thirty test programs pass in a run, which are in the log of the tests.
        say: &|line| {
            if !is_passed_program(line) {
                tell(line);
            }
        },
        programs: &|printed| {
            Suite {
                root,
                packages: Some(&list),
                built: &directory.join(BUILT),
                threads: TEST_THREADS,
                left_out: &left_out,
            }
            .programs(printed)
        },
        places: &share,
        goes_on: &|_| {
            // Without an answer it stays as it is.
            if let Ok(Some(runs)) = queue.quick_runs() {
                share.set(places_of(runs));
            }
            wanted()
        },
        has_turn: &|| {
            if !wanted() {
                return Err("nobody waits for it any more".to_owned());
            }
            place.as_ref().map_or(Ok(true), Place::has_turn)
        },
    };
    tell(&format!("logs: {}", directory.display()));
    let Report {
        failures,
        end,
        left,
        ..
    } = run.all(&steps);
    // Without a result the next one waits for this process to end, and then stops
    // what is left.
    if let Some(place) = &place
        && left.is_none()
    {
        place.request.end("a quick run ended\n")?;
    }
    let why = wrong(&failures, end, left);
    if !why.is_empty() {
        return Err(why.join("\n\n"));
    }
    let ran = if affected.is_empty() {
        "ran no tests".to_owned()
    } else {
        let log = fs::read(directory.join("tests.log")).unwrap_or_default();
        counted(&String::from_utf8_lossy(&log))
    };
    tell(&format!(
        "PASS: {ran}. This is no full validation and gives no receipt; run `make validate`"
    ));
    Ok(())
}

/// Run the command of `step` in a shared turn, and show its output. It is for what compiles
/// or tests a part of larch, see `docs/heavy-runs.md`.
pub fn command(
    host: &dyn Host,
    queue: &Queue,
    memory_limit_kib: u64,
    class: Class,
    step: Step,
    wanted: &dyn Fn() -> bool,
) -> Result<(), String> {
    let place = Place::ask(host, queue, class)?;
    let logs = place.request.path("logs");
    let log = logs.join(format!("{}.log", step.name));
    // Not before the turn: till then it says what it waits for.
    let shown = RefCell::new(None);
    let Report {
        failures,
        end,
        left,
        ..
    } = Run {
        host,
        directory: &place.request.directory,
        logs,
        memory_limit_kib,
        limit_s: TURN_LIMIT_S,
        say: &|_| (),
        programs: &|_| Err("no step here lists test programs".to_owned().into()),
        places: &Cell::new(0),
        goes_on: &|_| wanted(),
        has_turn: &|| {
            if !wanted() {
                return Err("nobody waits for it any more".to_owned());
            }
            let begins = place.has_turn()?;
            if begins {
                shown.replace(Some(Shown::of(&log)?));
            }
            Ok(begins)
        },
    }
    .all(&[step.after(&[TURN])]);
    if left.is_none() {
        place.request.end("a quick run ended\n")?;
    }
    drop(shown);
    let mut why: Vec<String> = failures
        .iter()
        .map(|failure| {
            failure.code.map_or_else(
                || "the command was ended by a signal".to_owned(),
                |code| format!("the command ended with {code}"),
            )
        })
        .collect();
    why.extend(wrong(&[], end, left));
    if why.is_empty() {
        Ok(())
    } else {
        Err(why.join("; "))
    }
}

/// All that kept a run from passing.
fn wrong(failures: &[Failure], end: Option<End>, left: Option<String>) -> Vec<String> {
    let mut why: Vec<String> = failures
        .iter()
        .map(|one| {
            let log = fs::read(&one.log).unwrap_or_default();
            let log = String::from_utf8_lossy(&log);
            format!("{} failed\n{}", one.step, log.trim_end())
        })
        .collect();
    why.extend(end.map(|end| match end {
        End::Cancelled { during } => format!("nobody waits for it any more, during {during}"),
        End::Memory { during, .. } => {
            format!("{during} was stopped to protect the machine, not for a fault of the code")
        }
        End::Late { during } => late(&during),
        End::Trouble(why) => why,
    }));
    why.extend(left);
    why
}

/// Whether the test is one of the package.
fn is_of(mark: &Mark, package: &str) -> bool {
    mark.program.split('/').next() == Some(package)
}

/// Of these packages all slow tests run when a file of these folders is changed.
const SLOW_OF: [(&str, &str); 3] = [
    ("larch-adapters", "crates/larch-adapters/src/git/"),
    ("larch-test-support", "crates/larch-test-support/"),
    ("larch-test-support", "test_data/git-answers/"),
];

/// Whether a slow test runs for this change: by `SLOW_OF`, and an integration test of
/// larch-cli when its file is changed, or is named after a changed command.
/// `src/git_commands.rs` runs those of `tests/git.rs` and `tests/git_*.rs`.
fn goes_with(mark: &Mark, changed: &[String]) -> bool {
    let file = mark.test.split("::").next().unwrap_or_default();
    let of_package = SLOW_OF.iter().any(|(package, folder)| {
        is_of(mark, package) && changed.iter().any(|path| path.starts_with(folder))
    });
    of_package
        || mark.program == "larch-cli/integration"
            && changed.iter().any(|path| {
                let of = |directory: &str| {
                    let inside = path.strip_prefix(directory)?;
                    inside.split(['/', '.']).next()
                };
                let command = of("crates/larch-cli/src/")
                    .and_then(|module| module.split("_commands").next())
                    .and_then(|command| file.strip_prefix(command));
                of("crates/larch-cli/tests/") == Some(file)
                    || command.is_some_and(|rest| rest.is_empty() || rest.starts_with('_'))
            })
}

/// What the quick runs of a turn have together. A validation has more, which nobody has
/// measured with several quick runs at once.
const ALL_PLACES: u32 = 16;

/// How many places for test programs a quick run has beside others: they divide them, and
/// each has at least what one program can take.
fn places_of(runs: u32) -> u32 {
    (ALL_PLACES / runs.max(1)).max(TEST_THREADS)
}

/// A program is named `package/target`, and no step has such a name.
fn is_passed_program(line: &str) -> bool {
    line.split_once(" passed in ")
        .is_some_and(|(name, _)| name.contains('/'))
}

/// The logs of an earlier run. Each new build of a test program has a name of its own.
fn remove_logs(directory: &Path) -> Result<(), String> {
    for entry in fs::read_dir(directory).map_err(|error| error.to_string())? {
        let path = entry.map_err(|error| error.to_string())?.path();
        if path.extension().is_some_and(|end| end == "log") {
            fs::remove_file(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        }
    }
    Ok(())
}

/// How many unit and integration tests there are, by what the log of a passed step says
/// of each program.
fn counted(log: &str) -> String {
    let (mut tests, mut left_out) = (0_u64, 0_u64);
    for line in log.lines().filter(|line| is_passed_program(line)) {
        for part in line.split(", ") {
            let number = |what| {
                part.strip_suffix(what)
                    .and_then(|it| it.parse::<u64>().ok())
            };
            tests += number(" tests").unwrap_or(0);
            left_out += number(" left out").unwrap_or(0);
        }
    }
    format!(
        "ran the {tests} tests of the affected packages, the ignored ones counted, and left \
         out {left_out} slow ones"
    )
}

/// Clippy, and the build and the run of the tests of the affected packages. Cargo lets one
/// program at a time into a build directory, so Clippy has one of its own, and the tests
/// start beside it.
fn compiled(places: &Places, affected: &[&str]) -> [Step; 3] {
    let of = |command| {
        let mut words = vec!["cargo", command];
        words.extend(affected.iter().flat_map(|name| ["--package", name]));
        words.extend(["--all-features", "--locked"]);
        words
    };
    let clippy = [of("clippy"), vec!["--all-targets", "--", "-D", "warnings"]].concat();
    let of_clippy = places.root.join("target/validate/clippy");
    let of_clippy = of_clippy.display().to_string();
    // As a setting of Cargo's it doesn't reach the tests, nor what they build.
    let [config, own] = &checks::own_compiler();
    // The list of the programs goes to `$1`. What is wrong with the code is still shown.
    let script = "list=\"$1\"; shift
         exec \"$@\" --message-format=json-render-diagnostics > \"$list\"";
    let list = places.request.join(BUILT).display().to_string();
    let build = [
        vec!["sh", "-ec", script, "build", &list],
        of("test"),
        vec!["--no-run", config, own],
    ]
    .concat();
    let tests = suite::list(Some(affected));
    let tests: Vec<&str> = tests.iter().map(String::as_str).collect();
    [
        Step::new("clippy", places.root, &clippy)
            .with_env(&[("CARGO_TARGET_DIR".to_owned(), of_clippy)])
            .after(&[TURN]),
        checks::in_parallel("build", places.root, &build).after(&[TURN]),
        Step::new("tests", places.root, &tests)
            .of_kind(Kind::Lists)
            .after(&["build"]),
    ]
}

#[cfg(test)]
#[expect(
    clippy::significant_drop_tightening,
    reason = "a test keeps its Home, and so the lock in it, to its end"
)]
mod tests {
    use super::*;
    use crate::fake::{FakeHost, Home, process};
    use std::rc::Rc;

    fn queue(root: &Path) -> Queue {
        Queue::open(root.join("state")).expect("queue")
    }

    fn go(host: &FakeHost, root: &Path) -> Result<(), String> {
        let queue = queue(root);
        run(host, root, &queue, 1, Tests::Mac, Class::Quick, &|| true)
    }

    /// A clone in which larch-a is changed.
    fn changed() -> (Home, FakeHost) {
        let root = Home::new(tempfile::tempdir().expect("root"));
        let directory = root.path().join("crates/larch-a");
        fs::create_dir_all(&directory).expect("directory");
        fs::write(directory.join("Cargo.toml"), "").expect("manifest");
        let host = FakeHost::default();
        host.answers(|line| {
            let is_diff = line.starts_with("git diff");
            is_diff
                .then(|| (Some(0), "crates/larch-a/src/lib.rs\n".to_owned()))
                .or_else(|| two_programs(line))
        });
        built(root.path());
        (root, host)
    }

    /// Cargo's messages for a build of two test programs of larch-a.
    fn built(root: &Path) {
        let directory = root.join("target/validate/quick");
        fs::create_dir_all(&directory).expect("directory");
        let one = |name| format!("{{\"profile\":{{\"test\":true}},\"executable\":\"{name}\"}}\n");
        let end = "{\"reason\":\"build-finished\",\"success\":true}\n";
        let messages = one("/one-1") + &one("/two-1") + end;
        fs::write(directory.join(BUILT), messages).expect("the build's messages");
    }

    /// The list of these programs, and their ends.
    fn two_programs(line: &str) -> Option<(Option<i32>, String)> {
        let text = if line.contains(" --tests ") {
            let one = |name| format!("/a\x001\0{name}\x001\0CARGO_PKG_NAME\0larch-a\0");
            one("/one-1") + &one("/two-1")
        } else if line.contains(" /one-1 ") || line.contains(" /two-1 ") {
            "running 1 test\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; \
             0 filtered out\n"
                .to_owned()
        } else {
            return None;
        };
        Some((Some(0), text))
    }

    #[test]
    fn what_compiles_waits_for_its_turn_and_the_linters_do_not() {
        let (root, host) = changed();
        let queue = queue(root.path());
        let (validation, _alive) = queue.add("x", Class::Validation, 0).expect("request");
        assert!(matches!(queue.turn(&validation, 0), Ok(Turn::Begun(_))));
        host.lasting.replace(vec![("validate-linters", 9)]);
        host.appears.replace(Some((50, validation.path("status"))));
        let (before, clock) = (host.take_answer(), Rc::clone(&host.clock));
        let started = Rc::new(RefCell::new(Vec::new()));
        let starts = Rc::clone(&started);
        host.answers(move |line| {
            for name in ["validate-linters", "cargo clippy", "--no-run"] {
                if line.contains(name) {
                    starts.borrow_mut().push((name, clock.get() >= 50));
                }
            }
            before(line)
        });
        assert_eq!(go(&host, root.path()), Ok(()));
        let expected = [
            ("validate-linters", false),
            ("cargo clippy", true),
            ("--no-run", true),
        ];
        assert_eq!(*started.borrow(), expected);
        let requests = queue.requests().expect("requests");
        assert!(requests[1].status().is_some(), "it has left the queue");
    }

    #[test]
    fn a_run_that_nobody_waits_for_leaves_the_queue() {
        let (root, host) = changed();
        let queue = queue(root.path());
        let (validation, _alive) = queue.add("x", Class::Validation, 0).expect("request");
        assert!(matches!(queue.turn(&validation, 0), Ok(Turn::Begun(_))));
        let clock = Rc::clone(&host.clock);
        let wanted = move || clock.get() < 30;
        let mac = Tests::Mac;
        let why = run(&host, root.path(), &queue, 1, mac, Class::Quick, &wanted);
        assert!(why.expect_err("no run").contains("nobody waits"));
        assert!(host.clock.get() < 40 && !host.was_asked("cargo clippy"));
        let requests = queue.requests().expect("requests");
        assert!(requests[1].status().is_some(), "it has left the queue");
    }

    #[test]
    fn a_command_waits_for_its_turn_but_not_within_one() {
        let (root, host) = changed();
        let queue = queue(root.path());
        let (validation, _alive) = queue.add("x", Class::Validation, 0).expect("request");
        assert!(matches!(queue.turn(&validation, 0), Ok(Turn::Begun(_))));
        let ask = |wanted: &dyn Fn() -> bool| {
            let step = Step::new("command", root.path(), &["cargo", "build"]);
            command(&host, &queue, 1, Class::Quick, step, wanted)
        };
        let clock = Rc::clone(&host.clock);
        let why = ask(&move || clock.get() < 30).expect_err("no turn");
        assert!(why.contains("nobody waits") && !host.was_asked("cargo build"));
        let make = process(70, 1, 70, "make");
        children::record(&validation.directory, std::slice::from_ref(&make)).expect("a record");
        host.show(&[make, process(std::process::id(), 70, 70, "x")]);
        assert_eq!(ask(&|| true), Ok(()));
        assert!(host.was_asked("cargo build"));
        assert!(
            validation.status().is_none(),
            "the validation still has its turn"
        );
    }

    #[test]
    fn a_quick_run_that_hangs_gives_its_turn_away() {
        for command_alone in [true, false] {
            let (root, host) = changed();
            host.lasting
                .replace(vec![("cargo build", 100_000), ("clippy", 100_000)]);
            let queue = queue(root.path());
            let why = if command_alone {
                let step = Step::new("command", root.path(), &["cargo", "build"]);
                command(&host, &queue, 1, Class::Quick, step, &|| true)
            } else {
                go(&host, root.path())
            };
            let why = why.expect_err("no pass");
            assert!(why.contains("stopped after 15 minutes"), "{why}");
            assert!((900..950).contains(&host.clock.get()));
            let (next, _alive) = queue.add("x", Class::Validation, 0).expect("request");
            let now = host.clock.get();
            assert!(matches!(queue.turn(&next, now), Ok(Turn::Begun(_))));
        }
    }

    #[test]
    fn a_failed_linter_gives_the_place_in_the_queue_up_at_once() {
        let (root, host) = changed();
        let queue = queue(root.path());
        let (validation, _alive) = queue.add("x", Class::Validation, 0).expect("request");
        assert!(matches!(queue.turn(&validation, 0), Ok(Turn::Begun(_))));
        let before = host.take_answer();
        host.answers(move |line| {
            if line.contains("validate-linters") {
                return Some((Some(2), "FAIL one".to_owned()));
            }
            before(line)
        });
        let why = go(&host, root.path()).expect_err("a failure");
        assert!(why.starts_with("linters failed"), "{why}");
        assert!(host.clock.get() < 9 && !host.was_asked("cargo clippy"));
        let requests = queue.requests().expect("requests");
        assert!(requests[1].status().is_some(), "it has left the queue");
    }

    /// The affected packages, and the files that affect none.
    fn names(changed: &[&str]) -> (Vec<String>, Vec<String>) {
        let packages = [
            ("core".to_owned(), vec![]),
            ("adapters".to_owned(), vec!["core".to_owned()]),
            ("cli".to_owned(), vec!["adapters".to_owned()]),
            ("lint".to_owned(), vec![]),
        ];
        let changed: Vec<String> = changed.iter().map(|path| (*path).to_owned()).collect();
        let named = [
            ("crates/adapters/src/pins.rs", "Makefile"),
            ("crates/lint/tests/docs.rs", "rust-linting.md"),
        ]
        .map(|(file, name)| (file.to_owned(), name.to_owned()));
        let (affected, untested) = affected(&changed, &packages, &named);
        (affected.into_iter().collect(), untested)
    }

    #[test]
    fn a_change_affects_every_package_built_on_it() {
        assert_eq!(
            names(&["crates/core/src/lib.rs"]).0,
            ["adapters", "cli", "core"]
        );
        assert_eq!(names(&["crates/lint/src/lib.rs"]).0, ["lint"]);
        for path in ["Cargo.lock", "fixtures/plan.md", "test_data/git/refs.tar"] {
            assert_eq!(names(&[path]).0.len(), 4, "{path}");
        }
    }

    #[test]
    fn a_file_that_a_package_names_affects_it_and_what_is_built_on_it() {
        assert_eq!(names(&["Makefile"]).0, ["adapters", "cli"]);
        assert_eq!(names(&["docs/linting.md"]).0, ["lint"]);
        let (affected, untested) = names(&["docs/other.md", "Makefile"]);
        assert_eq!(affected, ["adapters", "cli"]);
        assert_eq!(untested, ["docs/other.md"]);
    }

    #[test]
    fn a_change_of_the_test_sets_affects_what_checks_their_names() {
        let packages = [
            ("larch-adapters", vec!["larch-test-support".to_owned()]),
            ("larch-cli", vec!["larch-adapters".to_owned()]),
            ("larch-core", vec!["larch-test-support".to_owned()]),
            ("larch-test-support", vec![]),
            ("larch-validate", vec![]),
        ];
        let packages = packages.map(|(name, needs)| (name.to_owned(), needs));
        let (affected, _) = affected(&[TEST_SETS.to_owned()], &packages, &[]);
        let checked = [
            "larch-adapters",
            "larch-cli",
            "larch-test-support",
            "larch-validate",
        ];
        assert_eq!(Vec::from_iter(affected), checked);
    }

    #[test]
    fn a_run_tests_the_package_that_embeds_a_changed_file() {
        let root = Home::new(tempfile::tempdir().expect("root"));
        for name in ["larch-a", "larch-b"] {
            let directory = root.path().join("crates").join(name);
            fs::create_dir_all(&directory).expect("directory");
            fs::write(directory.join("Cargo.toml"), "").expect("manifest");
        }
        let host = FakeHost::default();
        host.answers(|line| {
            let text = match line {
                _ if line.starts_with("git diff") => "ci/ci.yaml\n",
                _ if line.starts_with("git grep") && line.contains("-e ci.yaml --") => {
                    "crates/larch-a/src/pins.rs\0ci.yaml\n"
                }
                _ => return two_programs(line),
            };
            Some((Some(0), text.to_owned()))
        });
        built(root.path());
        go(&host, root.path()).expect("a pass");
        assert!(host.was_asked("cargo test --package larch-a --all-features --locked --no-run"));
        assert!(
            host.was_asked("cargo test --package larch-a --all-features --locked --no-fail-fast")
        );
        assert!(!host.was_asked("larch-b"));
        assert!(host.was_asked("validate-linters VALIDATE_CHANGED=1"));
    }

    #[test]
    fn the_slow_tests_of_a_changed_command_run() {
        let runs = |test: &'static str, changed: &str| {
            let mark = Mark {
                program: "larch-cli/integration",
                test,
                on_mac: false,
            };
            goes_with(&mark, &["docs/validate.md".to_owned(), changed.to_owned()])
        };
        for changed in [
            "crates/larch-cli/src/git_commands.rs",
            "crates/larch-cli/src/git_commands/lease.rs",
        ] {
            assert!(runs("git::a", changed) && runs("git_lease::a::b", changed));
            assert!(!runs("github::a", changed) && !runs("kv_git::a", changed));
        }
        let test = "crates/larch-cli/tests/git_lease.rs";
        assert!(runs("git_lease::a", test) && !runs("git_lease_two::a", test));
        assert!(!runs("git::a", "crates/larch-core/src/git.rs"));
        assert!(!runs("cli::a", "crates/larch-cli/src/main.rs"));
        // A unit test of the same name is left to GitHub.
        let unit = Mark {
            program: "larch-cli/larch_cli",
            test: "git_commands::a",
            on_mac: false,
        };
        assert!(!goes_with(
            &unit,
            &["crates/larch-cli/src/git_commands.rs".to_owned()]
        ));
    }

    #[test]
    fn the_slow_tests_of_another_changed_package_run() {
        let runs = |program: &'static str, changed: &str| {
            let mark = Mark {
                program,
                test: "git::tests::a",
                on_mac: false,
            };
            goes_with(&mark, &[changed.to_owned()])
        };
        let (adapters, support) = ("larch-adapters/larch_adapters", "larch-test-support/a");
        assert!(runs(adapters, "crates/larch-adapters/src/git/ops.rs"));
        assert!(!runs(adapters, "crates/larch-adapters/src/github/mod.rs"));
        assert!(runs(support, "crates/larch-test-support/src/git.rs"));
        assert!(!runs(support, "crates/larch-adapters/src/git/ops.rs"));
        // Nothing else compares an answer with the installed git.
        let answers = "test_data/git-answers/same.json";
        let packages = [("larch-test-support".to_owned(), vec![])];
        let (affected, untested) = affected(&[answers.to_owned()], &packages, &[]);
        assert!(runs(support, answers) && affected.contains("larch-test-support"));
        assert_eq!(untested, [""; 0]);
        for (_, folder) in SLOW_OF {
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            assert!(root.join(folder).is_dir(), "{folder}");
        }
    }

    #[test]
    fn the_tests_are_counted_by_the_lines_of_the_programs() {
        let log = "larch-a/unit-1 passed in 3 s, 6 tests, 4 left out\n\
             doctests passed in 1 s\nlarch-a/main-2 passed in 1 s, 2 tests\n";
        assert_eq!(
            counted(log),
            "ran the 8 tests of the affected packages, the ignored ones counted, and left out 4 slow ones"
        );
        assert!(!is_passed_program(
            "larch-a/unit-1 failed after 3 s: exit 1"
        ));
    }

    #[test]
    fn quick_runs_that_share_a_turn_share_the_places() {
        assert_eq!([0, 1, 2, 3, 4].map(places_of), [16, 16, 8, 8, 8]);
    }

    #[test]
    fn the_tests_wait_for_their_build_alone() {
        let places = Places {
            root: Path::new("/clone"),
            request: Path::new("/logs"),
        };
        let steps = compiled(&places, &["larch-a", "larch-b"]);
        let names: Vec<&str> = steps.iter().map(|step| step.name.as_str()).collect();
        assert_eq!(names, ["clippy", "build", "tests"]);
        // That a step waits for all it needs is a test of `run.rs`.
        assert_eq!(steps[2].needs, ["build"]);
        assert_eq!(steps[2].kind, Kind::Lists);
        assert!(steps[..2].iter().all(|step| step.needs == [TURN]));
        // With another compiler `tests` would build all of larch again.
        let own = checks::own_compiler();
        let has = |step: &Step| step.argv.windows(2).any(|two| *two == own);
        assert_eq!(steps.each_ref().map(has), [false, true, true]);
        let of_both = "--package larch-a --package larch-b --all-features --locked";
        assert!(
            steps
                .iter()
                .all(|step| step.argv.join(" ").contains(of_both))
        );
        let mark = Mark {
            program: "larch-a/larch",
            test: "a::b",
            on_mac: false,
        };
        assert!(is_of(&mark, "larch-a") && !is_of(&mark, "larch"));
    }

    #[test]
    fn a_test_program_that_fails_is_told_with_its_tests_and_ends_no_other() {
        let (root, host) = changed();
        let before = host.take_answer();
        host.answers(move |line| {
            if line.contains(" /two-1 ") {
                let text = "running 1 test\ntest a::b ... FAILED\n".to_owned();
                return Some((Some(101), text));
            }
            before(line)
        });
        let why = go(&host, root.path()).expect_err("a failure");
        assert!(why.starts_with("tests failed"), "{why}");
        assert!(why.contains("a::b of larch-a/two-1"), "{why}");
        assert!(why.contains("larch-a/one-1 passed in"), "{why}");
        // It has no library, so it has no examples.
        assert!(!host.was_asked("--doc"));
        let manifest = root.path().join("crates/larch-a/Cargo.toml");
        fs::write(manifest, "[lib]\npath = \"src/main.rs\"\n").expect("a library");
        go(&host, root.path()).expect_err("it still fails");
        assert!(
            host.was_asked("cargo test --package larch-a --all-features --locked --no-fail-fast")
        );
        assert!(host.was_asked("--doc -- --test-threads"));
        assert!(!host.was_asked("llvm-cov"));
        // The first program is to remove what ended runs left.
        assert!(!root.path().join("target/test-home").exists());
    }

    #[test]
    fn a_second_quick_run_leaves_the_first_alone() {
        let root = Home::new(tempfile::tempdir().expect("root"));
        fs::create_dir(root.path().join("crates")).expect("directory");
        let directory = root.path().join("target/validate/quick");
        fs::create_dir_all(&directory).expect("directory");
        let first = try_lock(&directory.join("lock")).expect("a lock");
        assert!(first.is_some());
        let host = FakeHost::default();
        let why = go(&host, root.path()).expect_err("the first still runs");
        assert!(
            why.starts_with("another `make validate-quick` runs"),
            "{why}"
        );
        assert!(!host.was_asked("validate-linters"));
        drop(first);
        assert_eq!(go(&host, root.path()), Ok(()));
        let requests = queue(root.path()).requests().expect("requests");
        assert!(requests.is_empty(), "it had nothing to compile");
    }

    #[test]
    fn a_failed_linter_ends_what_is_compiled_and_is_shown_whole() {
        let root = Home::new(tempfile::tempdir().expect("root"));
        let directory = root.path().join("crates/larch-a");
        fs::create_dir_all(&directory).expect("directory");
        fs::write(directory.join("Cargo.toml"), "").expect("manifest");
        let host = FakeHost::default();
        host.answers(|line| match line {
            _ if line.starts_with("git diff") => {
                Some((Some(0), "crates/larch-a/src/lib.rs\n".to_owned()))
            }
            _ if line.contains("validate-linters") => Some((
                Some(2),
                format!("FAIL one\n{}FAIL two", "more\n".repeat(300)),
            )),
            _ => None,
        });
        let compiled = vec![("cargo clippy", 60), ("--no-run", 60)];
        host.lasting.replace(compiled);
        let why = go(&host, root.path()).expect_err("a failure");
        assert!(why.starts_with("linters failed\nFAIL one\n"), "{why}");
        assert!(why.ends_with("more\nFAIL two"), "{why}");
        assert_eq!(host.signalled().len(), 2);
        assert!(host.clock.get() < 60);
        assert!(!host.was_asked("--test-threads"));
    }

    #[test]
    fn a_search_that_was_interrupted_is_not_one_that_found_nothing() {
        let root = Home::new(tempfile::tempdir().expect("root"));
        fs::create_dir(root.path().join("crates")).expect("directory");
        let search = |code: Option<i32>| {
            let host = FakeHost::default();
            host.answers(move |line| match line {
                _ if line.starts_with("git diff") => Some((Some(0), "ci/ci.yaml\n".to_owned())),
                _ if line.starts_with("git grep") => Some((code, String::new())),
                _ => None,
            });
            go(&host, root.path())
        };
        assert_eq!(search(Some(1)), Ok(()));
        for code in [None, Some(2), Some(128)] {
            let why = search(code).expect_err("no search");
            assert!(why.starts_with("git grep failed with"), "{why}");
        }
    }
}
