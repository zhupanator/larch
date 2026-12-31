//! The part of `make push-check` that compiles: Clippy and the fast tests of what changed.
//! It uses the Mac while that has room, and is left out when it hasn't: CI judges.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use crate::checks::{COMPILER_STATE_MIB, old_compiler_state};
use crate::git::Git;
use crate::host::{Host, Step};
use crate::push::Parts;
use crate::queue::{lock, try_lock};
use crate::quick::packages;
use crate::run::tell;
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
    disk=\"$(df -k .)\"; top=\"$(top -l 2 -n 0 -s 1)\"
    echo \"$disk\" | awk 'NR == 2 { print $4 }'
    echo \"$top\" | awk '/^CPU usage/ { seen++; idle = $7 } END { if (seen == 2) print int(idle) }'";

/// Everything wrong with the code, each told once with its output.
pub fn faults<H: Host + Sync, W: Fn() -> bool + Sync>(
    parts: &Parts<'_, H, W>,
    state: &Path,
) -> Vec<String> {
    compile(parts, state).unwrap_or_else(|why| {
        tell(&format!("clippy and tests left out: {why}. CI runs them"));
        Vec::new()
    })
}

fn compile<H: Host + Sync, W: Fn() -> bool + Sync>(
    parts: &Parts<'_, H, W>,
    state: &Path,
) -> Result<Vec<String>, String> {
    let (host, root) = (parts.host, parts.root);
    let changed = Git::new(host, root).changed()?;
    let affected = affected(&changed, &packages(root)?);
    if affected.is_empty() {
        return Err("no crate has changed".to_owned());
    }
    let mut skips = Vec::new();
    for mark in left_out(Tests::Mac)? {
        // The others are of integration tests.
        let program = mark.program.replace('-', "_");
        if program
            .split_once('/')
            .is_some_and(|(package, target)| package == target)
        {
            skips.extend(["--skip", mark.test]);
        }
    }
    let (_place, threads) = room(host, root, state)?;
    let built = root.join(OWN_BUILD).join("built");
    let limit_s = if built.exists() {
        LIMIT_S
    } else {
        tell(&format!(
            "the first build in this clone takes minutes, {FIRST_LIMIT_S} s at most"
        ));
        FIRST_LIMIT_S
    };
    let end = Instant::now() + Duration::from_secs(limit_s);
    let with = [&["--", "--test-threads", threads], &skips[..]].concat();
    let faults = std::thread::scope(|scope| {
        let clippy = scope.spawn(|| {
            let more = ["--all-targets", "--", "-D", "warnings"];
            let step = cargo(
                root,
                "clippy",
                &["clippy", "--keep-going"],
                &affected,
                &more,
            );
            parts.run(&step, end, is_compile_fault).faults
        });
        let mut faults = Vec::new();
        let passed = build(parts, &affected, end, &mut faults);
        if !passed.is_empty() {
            let _ = fs::write(&built, "");
            test(
                parts,
                &passed,
                &own_filters(&changed),
                &with,
                end,
                &mut faults,
            );
        }
        let clippy = clippy.join();
        let clippy = clippy.unwrap_or_else(|_| vec!["clippy broke off".to_owned()]);
        [clippy, faults].concat()
    });
    for folder in ["target", OWN_BUILD] {
        // Cargo holds this while it builds. What stays is tried again at the next push.
        if let Ok(Some(_idle)) = try_lock(&root.join(folder).join("debug/.cargo-lock")) {
            let mut old = old_compiler_state(root, folder, COMPILER_STATE_MIB);
            old.within = Some(Duration::from_secs(20));
            let _ = host.capture(&old);
        }
    }
    Ok(faults)
}

/// The call of Cargo for these packages.
fn cargo(root: &Path, name: &str, command: &[&str], of: &BTreeSet<String>, more: &[&str]) -> Step {
    let mut words = [&["cargo"], command, &["--locked"]].concat();
    words.extend(of.iter().flat_map(|one| ["--package", one]));
    words.extend(more);
    Step::new(name, root, &words).with_env(&settings(root, name))
}

/// Build the unit tests of the packages that have a library. The packages that it built.
fn build<H: Host, W: Fn() -> bool>(
    parts: &Parts<'_, H, W>,
    affected: &BTreeSet<String>,
    end: Instant,
    faults: &mut Vec<String>,
) -> BTreeSet<String> {
    let root = parts.root;
    let mut of = affected.clone();
    of.retain(|one| has_library(root, one));
    if of.is_empty() {
        return of;
    }
    let command = ["test", "--lib", "--no-run", "--no-fail-fast"];
    let whole = parts.run(
        &cargo(root, "test-build", &command, &of, &[]),
        end,
        is_compile_fault,
    );
    faults.extend(whole.faults);
    if !whole.passed && of.len() == 1 {
        of.clear();
    } else if !whole.passed {
        // The tests of the others run all the same.
        of.retain(|one| {
            let name = format!("test-build-of-{one}");
            let one = BTreeSet::from([one.clone()]);
            parts
                .run(&cargo(root, &name, &command, &one, &[]), end, |_, _| false)
                .passed
        });
    }
    of
}

/// Run the tests of the changed files, and then others while there is time.
fn test<H: Host, W: Fn() -> bool>(
    parts: &Parts<'_, H, W>,
    of: &BTreeSet<String>,
    own: &BTreeSet<String>,
    with: &[&str],
    end: Instant,
    faults: &mut Vec<String>,
) {
    let own: Vec<&str> = own.iter().map(String::as_str).collect();
    let command = ["test", "--lib", "--no-fail-fast"];
    let step = |name, more: &[&str]| cargo(parts.root, name, &command, of, &[with, more].concat());
    if !own.is_empty() {
        let step = step("tests-of-the-change", &own);
        faults.extend(parts.run(&step, end, is_test_fault).faults);
    }
    let others: Vec<&str> = own
        .iter()
        .chain([&LONG])
        .flat_map(|one| ["--skip", one])
        .collect();
    let end = end.min(Instant::now() + Duration::from_secs(MORE_S));
    let step = step("more-tests", &others);
    faults.extend(parts.run(&step, end, is_test_fault).faults);
}

/// Whether the compiler has found something: it names the place in the line after its
/// message. What Cargo says by itself can be a download that failed.
fn is_compile_fault(_: Option<i32>, log: &str) -> bool {
    let lines: Vec<&str> = log.lines().collect();
    lines
        .windows(2)
        .any(|pair| pair[0].starts_with("error") && pair[1].trim_start().starts_with("--> "))
}

fn is_test_fault(_: Option<i32>, log: &str) -> bool {
    failed_tests(log).next().is_some()
}

fn has_library(root: &Path, package: &str) -> bool {
    let package = root.join("crates").join(package);
    let manifest = fs::read_to_string(package.join("Cargo.toml")).unwrap_or_default();
    package.join("src/lib.rs").exists() || manifest.lines().any(|line| line == "[lib]")
}

/// Cargo lets one program at a time into a build directory, so the tests have one of their
/// own.
const OWN_BUILD: &str = "target/push";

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

/// The packages that have a changed file, and larch-cli if it is built on one of them. A change of the workspace's own files is a change of larch-cli.
fn affected(changed: &[String], packages: &[(String, Vec<String>)]) -> BTreeSet<String> {
    const CLI: &str = "larch-cli";
    let is_changed = |name: &str| {
        let directory = format!("crates/{name}/");
        changed.iter().any(|path| path.starts_with(&directory))
    };
    let mut affected: BTreeSet<String> = packages
        .iter()
        .map(|(name, _)| name.clone())
        .filter(|name| is_changed(name))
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
    let mut look = Step::new("look", root, &["sh", "-ec", LOOK]);
    look.within = Some(Duration::from_secs(15));
    let (code, said) = host.capture(&look)?;
    let free = Free::of(&said).filter(|_| code == Some(0));
    let free = free.ok_or("what the Mac has free can't be read")?;
    let runs = std::env::var("LARCH_PUSH_RUNS").ok();
    let runs = runs.and_then(|runs| runs.parse().ok());
    let runs =
        runs.unwrap_or_else(|| RUNS.min(free.memory_gb.saturating_sub(OTHERS_GB) / MEMORY_GB));
    let (mut mine, mut new) = (None, 0);
    for number in 1..=runs {
        let path = places.join(number.to_string());
        if let Some(place) = try_lock(&path)? {
            mine = mine.or(Some(place));
        } else {
            let began = fs::metadata(&path).and_then(|file| file.modified());
            let shows = began.is_ok_and(|at| at.elapsed().is_ok_and(|age| age >= NEW));
            new += u32::from(!shows);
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
            "larch-validate"
        );
        assert_eq!(affected(&["docs/a.md"]), "");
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
    fn only_what_the_compiler_says_of_a_file_is_a_fault() {
        let fault = |log| is_compile_fault(Some(101), log);
        assert!(fault(
            "error[E0308]: mismatched types\n   --> crates/a/src/b.rs:1:2\n"
        ));
        assert!(!fault(
            "warning: unused\n --> a.rs:1:2\nerror: failed to download `a`\n"
        ));
        assert!(is_test_fault(None, "test a::b ... FAILED\n"));
        assert!(!is_test_fault(Some(101), "test a::b ... ok\n"));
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
