//! The part of `make push-check` that compiles: Clippy and the fast tests of what changed.
//! It uses the Mac while that has room, and is left out when it hasn't: CI judges.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use crate::checks::{COMPILER_STATE_MIB, old_compiler_state};
use crate::children;
use crate::git::Git;
use crate::host::{Host, Step};
use crate::queue::{lock, try_lock};
use crate::quick::packages;
use crate::run::{End, Report, Run, is_its_own};
use crate::sets::{Tests, left_out};
use crate::suite::failed_tests;

/// How long the part may take, and how long in a clone without any state of the compiler:
/// stopped at the first, that one would never have it.
const LIMIT_S: u64 = 90;
const FIRST_LIMIT_S: u64 = 300;
/// How long the tests may take that run because there is time.
const MORE_S: u64 = 20;
/// Of larch-cli's modules this one needs three times as long as all others together.
const LONG: &str = "implement_epic_commands::";

/// Processors that one run needs, and the memory in GB, by the measurements of #10056.
const PROCESSORS: u32 = 4;
const MEMORY_GB: u64 = 10;
/// What the system and everything else has.
const OTHERS_GB: u64 = 24;
const FREE_DISK_GB: u64 = 40;
/// How many run at once at most. `LARCH_PUSH_RUNS` sets another number.
const RUNS: u64 = 5;
/// So long a run doesn't show yet in what is idle.
const NEW: Duration = Duration::from_secs(10);

/// The pressure on the memory (1 is none), the memory, the processors, the free disk in KiB
/// and what the processors had idle in the last second, in percent. The first sample of
/// `top` is the time since the start of the Mac.
const LOOK: &str = "sysctl -n kern.memorystatus_vm_pressure_level hw.memsize hw.logicalcpu
    df -k . | awk 'NR == 2 { print $4 }'
    top -l 2 -n 0 -s 1 | awk '/^CPU usage/ { idle = $7 } END { print int(idle) }'";

/// Everything wrong with the code, each told once with its output.
pub fn faults(
    host: &(impl Host + Sync),
    root: &Path,
    state: &Path,
    wanted: &(impl Fn() -> bool + Sync),
) -> Vec<String> {
    match compile(host, root, state, wanted) {
        Ok(faults) => faults,
        Err(why) => {
            println!("compile part left out: {why}. CI runs it");
            Vec::new()
        }
    }
}

fn compile(
    host: &(impl Host + Sync),
    root: &Path,
    state: &Path,
    wanted: &(impl Fn() -> bool + Sync),
) -> Result<Vec<String>, String> {
    let changed = Git::new(host, root).changed()?;
    let packages = affected(&changed, &packages(root)?);
    if packages.is_empty() {
        return Err("no crate has changed".to_owned());
    }
    let directory = root.join("target/validate/push");
    fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    let alone = try_lock(&directory.join("lock"))?;
    let _alone = alone.ok_or("another push-check compiles in this clone")?;
    let (_place, threads) = room(host, root, state)?;
    let built = directory.join("built");
    let limit = if built.exists() {
        LIMIT_S
    } else {
        println!("the first build in this clone takes minutes; {FIRST_LIMIT_S} s at most");
        FIRST_LIMIT_S
    };
    let began = Instant::now();
    let left = || limit.saturating_sub(began.elapsed().as_secs());
    let part = Part {
        host,
        root,
        directory: &directory,
        wanted,
    };
    let of = |command: &[&str]| {
        let named = packages.iter().flat_map(|name| ["--package", name]);
        let words = command.iter().copied().chain(named).chain(["--locked"]);
        words.map(ToOwned::to_owned).collect::<Vec<_>>()
    };
    let faults = std::thread::scope(|scope| {
        let clippy = scope.spawn(|| {
            let mut words = of(&["cargo", "clippy", "--keep-going"]);
            words.extend(CLIPPY.map(ToOwned::to_owned));
            part.run("clippy", &words, limit).1
        });
        let mut test = of(&["cargo", "test", "--no-fail-fast", "--lib"]);
        let no_run = [test.clone(), vec!["--no-run".to_owned()]].concat();
        let (passed, mut faults) = part.run("test-build", &no_run, left());
        if passed {
            let _ = fs::write(&built, "");
            let own = own_filters(&changed);
            test.extend(["--", "--test-threads", threads].map(ToOwned::to_owned));
            for test_left_out in left_out(Tests::Mac).unwrap_or_default() {
                test.extend(["--skip".to_owned(), test_left_out.test.to_owned()]);
            }
            if !own.is_empty() {
                let own = [test.clone(), own.iter().cloned().collect()].concat();
                faults.extend(part.run("tests-of-the-change", &own, left()).1);
            }
            for one in own.iter().map(String::as_str).chain([LONG]) {
                test.extend(["--skip".to_owned(), one.to_owned()]);
            }
            faults.extend(part.run("more-tests", &test, left().min(MORE_S)).1);
        }
        let clippy = clippy
            .join()
            .unwrap_or_else(|_| vec!["clippy broke off".to_owned()]);
        [clippy, faults].concat()
    });
    for build in ["target/debug", OWN_BUILD] {
        let mut old = old_compiler_state(root, build, COMPILER_STATE_MIB);
        old.within = Some(Duration::from_secs(20));
        // What stays is tried again at the next push.
        let _ = host.capture(&old);
    }
    Ok(faults)
}

/// Cargo lets one program at a time into a build directory, so the tests have one of their
/// own.
const OWN_BUILD: &str = "target/push";

const CLIPPY: [&str; 6] = ["--lib", "--bins", "--tests", "--", "-D", "warnings"];

struct Part<'a, H, W> {
    host: &'a H,
    root: &'a Path,
    directory: &'a Path,
    wanted: &'a W,
}

impl<H: Host, W: Fn() -> bool> Part<'_, H, W> {
    /// Run one command, stopped with all that it started after `limit_s`. Whether it
    /// passed, and what it found wrong with the code, also when it was stopped.
    fn run(&self, name: &str, words: &[String], limit_s: u64) -> (bool, Vec<String>) {
        let logs = self.directory.join(name);
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let step = Step::new(name, self.root, &words).with_env(&settings(self.root, name));
        let before = fs::create_dir_all(&logs)
            .map_err(|error| error.to_string())
            .and_then(|()| children::stop(self.host, &logs));
        if let Err(why) = before {
            println!("no result of {name}: {why}");
            return (false, Vec::new());
        }
        let Report {
            failures,
            end,
            left,
        } = Run {
            host: self.host,
            directory: &logs,
            logs: logs.clone(),
            memory_limit_kib: crate::pins::MEMORY_LIMIT_KIB,
            limit_s,
            say: &|_| (),
            programs: &|_| Err("no step here lists test programs".to_owned().into()),
            places: &Cell::new(0),
            goes_on: &|_| (self.wanted)(),
            has_turn: &|| Ok(true),
        }
        .all(&[step]);
        let log = fs::read(logs.join(format!("{name}.log"))).unwrap_or_default();
        let log = String::from_utf8_lossy(&log);
        let own_fault = failures.iter().any(|failure| is_its_own(failure.code));
        if own_fault || failed_tests(&log).next().is_some() {
            return (false, vec![format!("{name}\n{}", log.trim_end())]);
        }
        let passed = failures.is_empty() && end.is_none() && left.is_none();
        match end {
            _ if passed => println!("ok {name}"),
            Some(End::Late { .. }) => {
                println!("{name} unfinished after {limit_s} s, without a fault so far");
            }
            _ => println!("no result of {name}: {failures:?} {end:?} {left:?}"),
        }
        (passed, Vec::new())
    }
}

/// As in `make rust-check`, so that Clippy uses the same state of the compiler here.
fn settings(root: &Path, name: &str) -> Vec<(String, String)> {
    let mut settings = vec![
        ("CARGO_INCREMENTAL", "1".to_owned()),
        ("CARGO_PROFILE_DEV_DEBUG", "0".to_owned()),
        ("CARGO_PROFILE_TEST_DEBUG", "0".to_owned()),
        ("CARGO_BUILD_JOBS", PROCESSORS.to_string()),
    ];
    if name != "clippy" {
        let own = root.join(OWN_BUILD).display().to_string();
        settings.push(("CARGO_TARGET_DIR", own));
    }
    let named = settings.into_iter();
    named
        .map(|(name, value)| (name.to_owned(), value))
        .collect()
}

/// The packages with a library that have a changed file, and larch-cli if it is built on
/// one of them. A change of the workspace's own files is a change of larch-cli.
fn affected(changed: &[String], packages: &[(String, Vec<String>)]) -> BTreeSet<String> {
    const CLI: &str = "larch-cli";
    let is_changed = |name: &str| {
        let directory = format!("crates/{name}/");
        changed.iter().any(|path| path.starts_with(&directory))
    };
    let mut affected: BTreeSet<String> = packages
        .iter()
        .map(|(name, _)| name.clone())
        // The driver of this check has no library. Its own tests need the Mac's sandbox.
        .filter(|name| name != "larch-validate" && is_changed(name))
        .collect();
    let of_cli = packages.iter().find(|(name, _)| name == CLI);
    let below = of_cli.is_some_and(|(_, below)| below.iter().any(|name| affected.contains(name)));
    let workspace = ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml"];
    if below
        || changed
            .iter()
            .any(|path| workspace.contains(&path.as_str()))
    {
        affected.insert(CLI.to_owned());
    }
    affected
}

/// What names the unit tests of the changed files: `src/a/b.rs` has them in `b::`, and those
/// of `src/a/tests/b.rs` are in it too.
fn own_filters(changed: &[String]) -> BTreeSet<String> {
    let module = |path: &String| {
        let (_, inside) = path.strip_suffix(".rs")?.split_once("/src/")?;
        let mut parts = inside.rsplit('/');
        let own = parts.find(|part| !["mod", "lib", "main", "tests"].contains(part))?;
        Some(format!("{own}::"))
    };
    changed.iter().filter_map(module).collect()
}

/// A place among the runs of all clones, until the file is closed, and how many test
/// threads there is room for. Who looks at the Mac holds a lock, so that no two take the
/// same room.
fn room(host: &impl Host, root: &Path, state: &Path) -> Result<(File, &'static str), String> {
    let places = state.join("push");
    fs::create_dir_all(&places).map_err(|error| error.to_string())?;
    let _looks = lock(&places.join("look"))?;
    let mut look = Step::new("look", root, &["sh", "-c", LOOK]);
    look.within = Some(Duration::from_secs(15));
    let (_, said) = host.capture(&look)?;
    let free = Free::of(&said).ok_or("what the Mac has free can't be read")?;
    let runs = std::env::var("LARCH_PUSH_RUNS").ok();
    let runs = runs.and_then(|runs| runs.parse().ok());
    let runs =
        runs.unwrap_or_else(|| RUNS.min(free.memory_gb.saturating_sub(OTHERS_GB) / MEMORY_GB));
    let (mut mine, mut new) = (None, 0);
    for number in 1..=runs {
        let path = places.join(number.to_string());
        if let Some(place) = try_lock(&path)? {
            mine = mine.or(Some(place));
        } else if fs::metadata(&path)
            .and_then(|file| file.modified())
            .is_ok_and(|at| at.elapsed().is_ok_and(|age| age < NEW))
        {
            new += 1;
        }
    }
    let mine = mine.ok_or_else(|| format!("{runs} others compile already"))?;
    let threads = free.threads(new)?;
    mine.set_modified(SystemTime::now())
        .map_err(|error| error.to_string())?;
    Ok((mine, threads))
}

/// What `LOOK` says.
#[derive(Debug, PartialEq, Eq)]
struct Free {
    pressure: u32,
    memory_gb: u64,
    disk_gb: u64,
    /// Processors without work.
    idle: u32,
}

impl Free {
    fn of(said: &str) -> Option<Self> {
        let numbers: Vec<u64> = said
            .lines()
            .map_while(|line| line.trim().parse().ok())
            .collect();
        let [pressure, memory, processors, disk, idle] = numbers[..] else {
            return None;
        };
        Some(Self {
            pressure: pressure.try_into().ok()?,
            memory_gb: memory >> 30,
            disk_gb: disk >> 20,
            idle: (processors * idle / 100).try_into().ok()?,
        })
    }

    /// How many test threads there is room for, beside `new` runs that don't show yet.
    fn threads(&self, new: u32) -> Result<&'static str, String> {
        let idle = self.idle.saturating_sub(new * PROCESSORS);
        if self.pressure != 1 {
            Err("the Mac is short of memory".to_owned())
        } else if self.disk_gb < FREE_DISK_GB {
            Err(format!("the disk has less than {FREE_DISK_GB} GB free"))
        } else if idle < PROCESSORS {
            Err(format!(
                "the Mac is busy, {idle} of its processors are idle"
            ))
        } else if idle < 2 * PROCESSORS {
            Ok("4")
        } else {
            Ok("8")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(all: &[&str]) -> Vec<String> {
        all.iter().map(|&one| one.to_owned()).collect()
    }

    #[test]
    fn a_library_below_larch_cli_brings_it_along() {
        let of = |name: &str, below: &[&str]| (name.to_owned(), paths(below));
        let packages = [
            of("larch-cli", &["larch-core"]),
            of("larch-core", &[]),
            of("larch-lint", &[]),
            of("larch-validate", &[]),
        ];
        let affected = |changed: &[&str]| {
            let all = affected(&paths(changed), &packages);
            all.into_iter().collect::<Vec<_>>().join(" ")
        };
        assert_eq!(
            affected(&["crates/larch-core/src/a.rs"]),
            "larch-cli larch-core"
        );
        assert_eq!(affected(&["crates/larch-lint/src/a.rs"]), "larch-lint");
        assert_eq!(affected(&["Cargo.lock"]), "larch-cli");
        assert_eq!(
            affected(&["docs/a.md", "crates/larch-validate/src/a.rs"]),
            ""
        );
    }

    #[test]
    fn a_changed_file_names_its_tests() {
        let filters = own_filters(&paths(&[
            "crates/larch-cli/src/a/b.rs",
            "crates/larch-cli/src/a/tests/c.rs",
            "crates/larch-core/src/d/mod.rs",
            "crates/larch-core/src/e/tests.rs",
            "crates/larch-core/src/lib.rs",
            "crates/larch-cli/tests/f.rs",
            "docs/g.md",
        ]));
        let filters: Vec<String> = filters.into_iter().collect();
        assert_eq!(filters, ["b::", "c::", "d::", "e::"]);
    }

    #[test]
    fn a_busy_mac_has_no_room() {
        let said = |pressure, disk: u64, idle| {
            let memory = 64_u64 << 30;
            let disk = disk << 20;
            Free::of(&format!("{pressure}\n{memory}\n18\n{disk}\n{idle}\n")).expect("numbers")
        };
        assert_eq!(said(1, 700, 50).threads(0), Ok("8"));
        assert_eq!(said(1, 700, 50).threads(1), Ok("4"));
        assert!(said(1, 700, 50).threads(2).is_err());
        assert!(said(1, 700, 20).threads(0).is_err());
        assert!(said(2, 700, 90).threads(0).is_err());
        assert!(said(1, 30, 90).threads(0).is_err());
        assert_eq!(Free::of("1\n64\nno number\n"), None);
    }
}
