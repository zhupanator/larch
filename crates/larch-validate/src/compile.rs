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
const LIMIT_S: u64 = 120;
const FIRST_LIMIT_S: u64 = 300;
/// How long the tests may take that run because there is time.
const MORE_S: u64 = 20;
/// Of larch-cli's modules this one needs three times as long as all others together.
const LONG: &str = "implement_epic_commands::";

/// Processors that one run needs, and the memory in GB, by the measurements of #10056.
const PROCESSORS: u64 = 4;
const MEMORY_GB: u64 = 10;
/// The load average up to which there is room, for each processor. macOS shares them fairly:
/// Clippy took 28 s and the build 26 s at a load of 30 on 18 processors, with none idle, and
/// 23 s and 21 s at a load of 17.
const LOAD: u64 = 2;
/// The same for Clippy alone, which finds the most of what fails in CI and needs the least.
const CLIPPY_LOAD: u64 = 3;
/// What the system and everything else has.
const OTHERS_GB: u64 = 24;
const FREE_DISK_GB: u64 = 40;
/// How many run at once at most. `LARCH_PUSH_RUNS` sets another number.
const RUNS: u64 = 5;
/// So long a run doesn't show yet in the load average.
const NEW: Duration = Duration::from_secs(30);

/// The pressure on the memory (1 is none), the memory, the processors, the free disk in KiB
/// and the load average of the last minute.
const LOOK: &str = "sysctl -n kern.memorystatus_vm_pressure_level hw.memsize hw.logicalcpu
    df -k . | awk 'NR == 2 { print $4 }'
    sysctl -n vm.loadavg | awk '{ print int($2) }'";

/// What a run compiles and tests, and its place on the Mac.
pub struct Plan {
    pub affected: BTreeSet<String>,
    own: BTreeSet<String>,
    /// What the test programs get, or nothing if there is room for Clippy alone.
    with: Option<Vec<String>>,
    /// What the look at the Mac has found.
    pub seen: String,
    _place: File,
}

impl Plan {
    pub const fn has_room_for_builds(&self) -> bool {
        self.with.is_some()
    }
}

/// larch, for its own rules. The code has been judged already, so a failure is no fault.
pub fn larch<H: Host, W: Fn() -> bool>(parts: &Parts<'_, H, W>) {
    let of = BTreeSet::from(["larch-cli".to_owned()]);
    let step = cargo(
        parts.root,
        "larch-build",
        &["build", "--bin", "larch"],
        &of,
        &[],
    );
    // The dependencies can be missing yet. What is done by then stays for the next push.
    let end = Instant::now() + Duration::from_secs(FIRST_LIMIT_S);
    parts.run(&step, end, |_, _| false);
}

/// Look what there is to do, and if the Mac has room for it. This is before the other parts
/// begin, since they keep the processors busy too.
pub fn plan(host: &impl Host, root: &Path, state: &Path) -> Result<Plan, String> {
    let changed = Git::new(host, root).changed()?;
    let affected = affected(&changed, &packages(root)?);
    if affected.is_empty() {
        return Err("no crate has changed".to_owned());
    }
    let marks = left_out(Tests::Mac)?;
    let (place, load, threads) = room(host, root, state)?;
    let with = threads.map(|threads| {
        let mut with = vec!["--", "--test-threads", threads];
        for mark in marks {
            let program = mark.program.replace('-', "_");
            // The others are of integration tests.
            if program
                .split_once('/')
                .is_some_and(|(package, target)| package == target)
            {
                with.extend(["--skip", mark.test]);
            }
        }
        with.into_iter().map(ToOwned::to_owned).collect()
    });
    let alone = if with.is_none() { ", Clippy alone" } else { "" };
    Ok(Plan {
        affected,
        own: own_filters(&changed),
        with,
        seen: format!("load {load}{alone}"),
        _place: place,
    })
}

/// Everything wrong with the code, each told once with its output.
pub fn faults<H: Host + Sync, W: Fn() -> bool + Sync>(
    parts: &Parts<'_, H, W>,
    plan: &Plan,
) -> Vec<String> {
    let root = parts.root;
    std::thread::scope(|scope| {
        let clippy = scope.spawn(|| {
            let command = ["clippy", "--keep-going", "--all-targets"];
            let step = cargo(root, "clippy", &command, &plan.affected, &[]);
            let ended = parts.run(&step, end_of(root, CLIPPY_BUILD), is_lint);
            if ended.passed {
                has_built(root, CLIPPY_BUILD);
            }
            ended.faults
        });
        let mut faults = Vec::new();
        if let Some(with) = &plan.with {
            let end = end_of(root, TEST_BUILD);
            let passed = build(parts, &plan.affected, end, &mut faults);
            if !passed.is_empty() {
                has_built(root, TEST_BUILD);
                let with: Vec<&str> = with.iter().map(String::as_str).collect();
                test(parts, &passed, &plan.own, &with, end, &mut faults);
            }
        } else {
            tell("the tests are left out: the Mac has room for Clippy alone. CI runs them");
        }
        let clippy = clippy.join();
        let clippy = clippy.unwrap_or_else(|_| vec!["clippy broke off".to_owned()]);
        [clippy, faults].concat()
    })
}

/// Remove old builds of this clone: the state of the compiler in the folders of this check and
/// in the `target/debug` of the developer, and there the oldest of larch's own programs and
/// libraries too, which are most of it. Nobody else removes them.
pub fn tidy<H: Host, W: Fn() -> bool>(parts: &Parts<'_, H, W>) {
    let root = parts.root;
    let state = |build| {
        (
            "incremental",
            old_compiler_state(root, build, COMPILER_STATE_MIB),
        )
    };
    for (folder, (inside, old)) in [
        (CLIPPY_BUILD, state(CLIPPY_BUILD)),
        (TEST_BUILD, state(TEST_BUILD)),
        ("target", state("target")),
        ("target", ("build", old_programs(root, PROGRAMS_MIB))),
    ] {
        let debug = root.join(folder).join("debug");
        // Cargo holds this while it builds. What stays is tried again at the next push.
        if let Ok(Some(_idle)) = try_lock(&debug.join(".cargo-lock"))
            && is_inside(root, &debug.join(inside))
            && parts.may_go_on()
        {
            let old = Step {
                within: Some(Duration::from_secs(20)),
                ..old
            };
            let ended = parts.host.capture(&old);
            if !matches!(ended, Ok((Some(0), _))) {
                tell(&format!(
                    "not all old builds of {folder}/debug are removed, which is no fault"
                ));
            }
        }
    }
}

/// Whether no link leads out of the clone on the way to this folder.
fn is_inside(root: &Path, folder: &Path) -> bool {
    let real = (root.canonicalize(), folder.canonicalize());
    matches!((real, folder.strip_prefix(root)), ((Ok(root), Ok(real)), Ok(below)) if real == root.join(below))
}

/// How much of larch's own programs and libraries `target/debug` keeps.
const PROGRAMS_MIB: u64 = 15_000;

/// Remove those built longest ago beyond `mebibytes`. Each set of features and dependencies
/// has its own. A test that runs needs its program, so none is removed then.
fn old_programs(root: &Path, mebibytes: u64) -> Step {
    let script = "running=\"$(ps -axww -o args=)\"
        case \"$running\" in *\"${PWD##*/}/target/debug/build/\"*) exit 0 ;; esac
        cd ./target/debug/build
        ls -t larch-*/*/fingerprint/invoked.timestamp | { kept=0; while IFS= read -r built; do
            one=\"${built%/fingerprint/*}\"
            [ ! -L \"./${one%/*}\" ] || continue
            size=\"$(du -sk \"./$one\")\"
            kept=$((kept + ${size%%[!0-9]*}))
            [ \"$kept\" -le \"$1\" ] || rm -rf \"./$one\"
        done; }";
    let kibibytes = (mebibytes * 1024).to_string();
    let argv = ["sh", "-ec", script, "old", &kibibytes];
    Step::new("old-programs", root, &argv)
}

/// When what builds in this folder has to end.
fn end_of(root: &Path, folder: &str) -> Instant {
    let limit_s = if root.join(folder).join("built").exists() {
        LIMIT_S
    } else {
        let what = folder.rsplit('/').next().unwrap_or(folder);
        tell(&format!(
            "the first build for {what} in this clone takes minutes, {FIRST_LIMIT_S} s at most"
        ));
        FIRST_LIMIT_S
    };
    Instant::now() + Duration::from_secs(limit_s)
}

fn has_built(root: &Path, folder: &str) {
    // Without it only the next limit is longer.
    let _ = fs::write(root.join(folder).join("built"), "");
}

/// The call of Cargo for these packages.
fn cargo(root: &Path, name: &str, command: &[&str], of: &BTreeSet<String>, more: &[&str]) -> Step {
    let mut words = [&["cargo"], command, &["--locked"]].concat();
    words.extend(of.iter().flat_map(|one| ["--package", one]));
    words.extend(more);
    Step::new(name, root, &words).with_env(&settings(root, name))
}

/// `cargo test` for the unit tests, which programs can have too. Cargo refuses `--lib` if
/// no package has a library.
fn unit_tests(root: &Path, of: &BTreeSet<String>) -> Vec<&'static str> {
    let has_library = |package: &String| {
        let package = root.join("crates").join(package);
        let manifest = fs::read_to_string(package.join("Cargo.toml")).unwrap_or_default();
        package.join("src/lib.rs").exists() || manifest.lines().any(|line| line == "[lib]")
    };
    let mut command = vec!["test", "--no-fail-fast", "--bins"];
    if of.iter().any(has_library) {
        command.push("--lib");
    }
    command
}

/// Build the unit tests. The packages that it built.
fn build<H: Host, W: Fn() -> bool>(
    parts: &Parts<'_, H, W>,
    affected: &BTreeSet<String>,
    end: Instant,
    faults: &mut Vec<String>,
) -> BTreeSet<String> {
    let attempt = |name: &str, of: &BTreeSet<String>| {
        let command = unit_tests(parts.root, of);
        let step = cargo(parts.root, name, &command, of, &["--no-run"]);
        parts.run(&step, end, is_compile_fault)
    };
    let whole = attempt("test-build", affected);
    if whole.passed {
        return affected.clone();
    }
    let found = whole.faults.join("");
    faults.extend(whole.faults);
    if found.is_empty() || affected.len() == 1 {
        return BTreeSet::new();
    }
    // The tests of the others run all the same. The last first, since larch-cli takes the
    // longest.
    let mut built = BTreeSet::new();
    for one in affected.iter().rev() {
        let name = format!("test-build-of-{one}");
        let one = BTreeSet::from([one.clone()]);
        let alone = attempt(&name, &one);
        if alone.passed {
            built.extend(one);
        }
        // Most are told already.
        let is_new = |fault: &String| {
            fault
                .lines()
                .any(|line| is_place(line) && !found.contains(line))
        };
        faults.extend(alone.faults.into_iter().filter(is_new));
    }
    built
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
    let command = unit_tests(parts.root, of);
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

/// What Cargo and the compiler say when it isn't the code that made them fail.
const NOT_THE_CODE: [&str; 5] = [
    "failed to download",
    "failed to get `",
    "Unable to update",
    "No space left on device",
    "signal: ",
];

/// Whether the build has failed by the code, or was stopped after an error in a file.
fn is_compile_fault(code: Option<i32>, log: &str) -> bool {
    let failed = code.is_some_and(|code| code != 0);
    says_where(log, "error") || failed && !NOT_THE_CODE.iter().any(|one| log.contains(one))
}

/// Clippy has every lint as a warning, see `settings`.
fn is_lint(code: Option<i32>, log: &str) -> bool {
    says_where(log, "warning") || is_compile_fault(code, log)
}

/// Whether a message of this level names a place in a file.
fn says_where(log: &str, level: &str) -> bool {
    log.split("\n\n").any(|message| {
        let mut lines = message.lines().skip_while(|line| !line.starts_with(level));
        lines.any(is_place)
    })
}

fn is_place(line: &str) -> bool {
    line.trim_start().starts_with("--> ")
}

/// A program can fail though all its tests have passed, when one of them has started what
/// it isn't to start.
fn is_test_fault(code: Option<i32>, log: &str) -> bool {
    let failed = |line: &str| line.starts_with("error: test failed");
    failed_tests(log).next().is_some() || code == Some(101) && log.lines().any(failed)
}

/// Cargo lets one program at a time into a build directory, so each has its own.
const CLIPPY_BUILD: &str = "target/push/clippy";
pub const TEST_BUILD: &str = "target/push/test";

fn settings(root: &Path, name: &str) -> Vec<(String, String)> {
    let is_clippy = name == "clippy";
    let build = root.join(if is_clippy { CLIPPY_BUILD } else { TEST_BUILD });
    [
        ("CARGO_INCREMENTAL", "1".to_owned()),
        ("CARGO_PROFILE_DEV_DEBUG", "0".to_owned()),
        ("CARGO_PROFILE_TEST_DEBUG", "0".to_owned()),
        ("CARGO_BUILD_JOBS", PROCESSORS.to_string()),
        ("CARGO_TERM_COLOR", "never".to_owned()),
        ("CARGO_TARGET_DIR", build.display().to_string()),
        // A lint in a library is told, but keeps nobody from checking and testing what is
        // built on it.
        ("RUSTFLAGS", "--cap-lints=warn".to_owned()),
    ]
    .map(|(name, value)| (name.to_owned(), value))
    .into()
}

/// The packages that have a changed file, and larch-cli if it is built on one of them. A
/// change of the workspace's own files is a change of larch-cli.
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
        let path = path.strip_suffix(".rs")?;
        // Those of larch-cli in `tests/in_process` are unit tests too.
        let inside = path
            .split_once("/src/")
            .or_else(|| path.split_once("/in_process/"));
        let (_, inside) = inside?;
        let mut parts = inside.rsplit('/');
        let own = parts.find(|part| !["mod", "lib", "main", "tests"].contains(part))?;
        Some(format!("{own}::"))
    };
    changed.iter().filter_map(module).collect()
}

/// A place among the runs of all clones, until the file is closed, and how many test
/// threads there is room for. Who looks at the Mac holds a lock, so that no two take the
/// same room.
fn room(host: &impl Host, root: &Path, state: &Path) -> Result<(File, u64, Threads), String> {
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
            new += u64::from(!shows);
        }
    }
    let mine = mine.ok_or_else(|| format!("{runs} others compile already"))?;
    let threads = free.threads(new)?;
    mine.set_modified(SystemTime::now())
        .map_err(|error| error.to_string())?;
    Ok((mine, free.load, threads))
}

/// How many threads the tests get, or none if there is room for Clippy alone.
type Threads = Option<&'static str>;

/// What `LOOK` says.
#[derive(Debug, PartialEq, Eq)]
struct Free {
    pressure: u32,
    memory_gb: u64,
    disk_gb: u64,
    processors: u64,
    load: u64,
}

impl Free {
    fn of(said: &str) -> Option<Self> {
        let numbers: Vec<u64> = said
            .lines()
            .map_while(|line| line.trim().parse().ok())
            .collect();
        let [pressure, memory, processors, disk, load] = numbers[..] else {
            return None;
        };
        Some(Self {
            pressure: pressure.try_into().ok()?,
            memory_gb: memory >> 30,
            disk_gb: disk >> 20,
            processors,
            load,
        })
    }

    /// How many test threads there is room for, beside `new` runs that don't show yet.
    fn threads(&self, new: u64) -> Result<Threads, String> {
        let load = self.load + new * PROCESSORS;
        if self.pressure != 1 {
            Err("the Mac is short of memory".to_owned())
        } else if self.disk_gb < FREE_DISK_GB {
            Err(format!("the disk has less than {FREE_DISK_GB} GB free"))
        } else if load > CLIPPY_LOAD * self.processors {
            Err(format!("the Mac is busy, its load is {load}"))
        } else if load > LOAD * self.processors {
            Ok(None)
        } else if load > self.processors {
            Ok(Some("4"))
        } else {
            Ok(Some("8"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::starts;
    use crate::host::{CALL, Machine};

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
            "crates/larch-cli/tests/in_process/h.rs",
            "docs/g.md",
        ]));
        let filters: Vec<String> = filters.into_iter().collect();
        assert_eq!(filters, ["b::", "c::", "d::", "e::", "h::"]);
    }

    #[test]
    fn only_what_the_compiler_says_of_a_file_is_a_fault() {
        let fault = |log| is_compile_fault(Some(101), log);
        assert!(fault(
            "error[E0308]: mismatched types\n   --> crates/a/src/b.rs:1:2\n"
        ));
        let lint = "warning: unused\n --> a.rs:1:2\n\nerror: failed to download `a`\n";
        assert!(!fault(lint) && is_lint(Some(0), lint));
        assert!(!is_lint(
            Some(0),
            "warning: `a` (lib) generated 1 warning\n"
        ));
        assert!(is_test_fault(None, "test a::b ... FAILED\n"));
        assert!(!is_test_fault(Some(101), "test a::b ... ok\n"));
        assert!(is_test_fault(
            Some(101),
            "test a::b ... ok\nerror: test failed, to rerun\n"
        ));
        assert!(fault(
            "error: cannot update the lock file because --locked was passed\n"
        ));
    }

    #[test]
    fn the_programs_built_longest_ago_go_beyond_the_limit() {
        let _alone = starts();
        let home = tempfile::tempdir().expect("home");
        let build = home.path().join("target/debug/build");
        for (name, minutes) in [
            ("larch-a/1", 90),
            ("larch-a/2", 300),
            ("larch-b/3", 5),
            ("other/4", 900),
        ] {
            let fingerprint = build.join(name).join("fingerprint");
            fs::create_dir_all(&fingerprint).expect("directory");
            fs::write(build.join(name).join("program"), vec![1; 900 << 10]).expect("program");
            let stamp = File::create(fingerprint.join("invoked.timestamp")).expect("time");
            let at = SystemTime::now() - Duration::from_secs(minutes * 60);
            stamp.set_modified(at).expect("time");
        }
        let host = Machine {
            own_groups: true,
            answer_within: CALL,
        };
        let left = |mebibytes| {
            let ended = host.capture(&old_programs(home.path(), mebibytes));
            assert_eq!(ended.expect("ended").0, Some(0));
            let names = ["larch-a/1", "larch-a/2", "larch-b/3", "other/4"];
            names.map(|name| build.join(name).exists())
        };
        assert_eq!(left(3), [true; 4]);
        let test = build.join("larch-b/3/test");
        std::os::unix::fs::symlink("/bin/sleep", &test).expect("a test");
        // The same step while the test runs.
        let mut beside = old_programs(home.path(), 0);
        let test = test.display().to_string();
        let script =
            "\"$1\" 60 & test=$!; shift; \"$@\"; ended=$?; kill \"$test\"; exit \"$ended\"";
        let first = ["sh", "-c", script, "beside", &test].map(ToOwned::to_owned);
        beside.argv.splice(0..0, first);
        assert_eq!(host.capture(&beside).expect("ended").0, Some(0));
        assert_eq!(left(3), [true; 4]);
        assert_eq!(left(2), [true, false, true, true]);
        let elsewhere = home.path().join("larch-b");
        fs::rename(build.join("larch-b"), &elsewhere).expect("moved");
        std::os::unix::fs::symlink(&elsewhere, build.join("larch-b")).expect("a link");
        assert_eq!(left(0), [false, false, true, true]);

        assert!(is_inside(home.path(), &build));
        let link = home.path().join("target/link");
        std::os::unix::fs::symlink(&build, &link).expect("a link");
        assert!(!is_inside(home.path(), &link));
    }

    #[test]
    fn a_busy_mac_has_no_room() {
        let said = |pressure, disk: u64, load| {
            let memory = 64_u64 << 30;
            let disk = disk << 20;
            Free::of(&format!("{pressure}\n{memory}\n18\n{disk}\n{load}\n")).expect("numbers")
        };
        assert_eq!(said(1, 700, 14).threads(0), Ok(Some("8")));
        assert_eq!(said(1, 700, 14).threads(2), Ok(Some("4")));
        assert_eq!(said(1, 700, 36).threads(0), Ok(Some("4")));
        assert_eq!(said(1, 700, 36).threads(1), Ok(None));
        assert_eq!(said(1, 700, 54).threads(0), Ok(None));
        assert!(said(1, 700, 54).threads(1).is_err());
        assert!(said(2, 700, 1).threads(0).is_err());
        assert!(said(1, 30, 1).threads(0).is_err());
        assert_eq!(Free::of("1\n64\nno number\n"), None);
    }
}
