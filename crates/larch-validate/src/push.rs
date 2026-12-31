//! `make push-check`: what a Mac finds before CI does, after the push. It takes no turn in
//! the queue. CI judges everything before the merge.

use std::cell::Cell;
use std::cmp::Reverse;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use crate::checks::{KEPT, Places, linters};
use crate::children;
use crate::compile::{self, TEST_BUILD};
use crate::git::Git;
use crate::host::{Host, Step};
use crate::pins::MEMORY_LIMIT_KIB;
use crate::publish::closed;
use crate::queue::{Queue, try_lock, write_whole};
use crate::run::{End, Report, Run, tell};
use crate::trees;

/// How long the linters and the policy scan may take.
const LIMIT: Duration = Duration::from_secs(60);
/// So many last lines of each part with a fault are shown whole.
const SHOWN: usize = 100;

/// Whether the larch `$2` was built from the files `$3` and on that the working directory has.
/// `$1` is the root of the files that it was built from. Git gives a file that it changes the
/// present time, so a doubtful case is a no.
const SAME_FILES: &str = r#"from="$1"; larch="$2"; shift 2
for one in "$@"; do
    newer="$(find "$from/$one" -newer "$larch" -print -quit)" && [ -z "$newer" ] \
        && diff -rq "$from/$one" "$one" > /dev/null || exit 1
done"#;

/// Where the push-check of a clone has its lock, its marks and its logs.
pub const DIRECTORY: &str = "target/validate/push";
/// How long the end of an older run may take.
const HANDS_OVER: Duration = Duration::from_secs(60);

/// Look at the commit that the clone is at, after its push and beside CI: always with the
/// linters on the changed files and larch's own rules, and with Clippy and the fast tests of
/// the change while the Mac has room. It has a checkout of its own, so whoever has pushed can
/// go on in the clone. A later run in the clone ends it.
///
/// A fault of the first two ends all of it, since its repair is pushed at once.
pub fn check(
    host: &(impl Host + Sync),
    clone: &Path,
    state: &Path,
    asked: &(impl Fn() -> bool + Sync),
) -> Result<(), String> {
    let git = Git::new(host, clone);
    let commit = git.head()?;
    let directory = clone.join(DIRECTORY);
    fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    let latest = directory.join("latest");
    let mine = format!("{commit} {}", std::process::id());
    write_whole(&latest, &mine)?;
    let is_latest = || fs::read_to_string(&latest).is_ok_and(|latest| latest == mine);
    let wanted = || asked() && is_latest();
    let Some(_alone) = alone(host, &directory, asked, &is_latest)? else {
        break_off(&commit);
        return Ok(());
    };
    // What one that was killed has left would hold Cargo's lock.
    for one in fs::read_dir(&directory).into_iter().flatten().flatten() {
        if one.path().is_dir() {
            children::stop(host, &one.path())?;
        }
    }
    let began = Instant::now();
    tell(&format!("checking {commit}"));
    // The look comes first, since the other parts keep the processors busy too.
    let changed = git.changed_by(&commit)?;
    let room = if changed.iter().any(|path| compile::is_code(path)) {
        compile::room(host, clone, state)
    } else {
        Err("no crate has changed".to_owned())
    };
    let seen = match &room {
        Ok(room) => room.seen(),
        Err(why) => {
            tell(&format!("clippy and tests left out: {why}. CI runs them"));
            why.clone()
        }
    };
    let queue = Queue::open(state.to_owned())?;
    let tree = trees::prepare_pushed(host, &queue, clone, &commit)?;
    let plan = room.map(|room| compile::plan(&tree, &changed, room));
    let plan = plan.ok().transpose()?;
    let ends = AtomicBool::new(false);
    let wanted = || wanted() && !ends.load(Ordering::Relaxed);
    let limit = compile::limit(clone);
    let parts = Parts::new(host, (&tree, clone), &directory, &wanted, (began, limit));
    let (faults, is_quick) = faults(&parts, state, &commit, plan, &ends);
    let names = faults.iter().filter_map(|fault| fault.lines().next());
    let names = names.collect::<Vec<_>>().join(", ");
    let ended = if is_latest() {
        ""
    } else {
        "ended by a later one"
    };
    parts.note(state, &commit, &seen, &names, ended);
    compile::tidy(&parts);
    if names.is_empty() {
        if is_latest() {
            tell(&format!(
                "push-check has found nothing in {commit}. CI judges the rest"
            ));
        } else {
            break_off(&commit);
        }
        return Ok(());
    }
    let then = if is_quick {
        "Repair it and push at once"
    } else {
        "Repair it now, and push it with all that CI names"
    };
    Err(format!("{names} at {commit}. {then}"))
}

/// The lock of this clone's push-check, once an older one has given way. Nothing if a later
/// one has begun.
fn alone(
    host: &impl Host,
    directory: &Path,
    asked: &impl Fn() -> bool,
    is_latest: &impl Fn() -> bool,
) -> Result<Option<fs::File>, String> {
    let until = Instant::now() + HANDS_OVER;
    loop {
        let alone = try_lock(&directory.join("lock"))?;
        if !is_latest() {
            return Ok(None);
        }
        if alone.is_some() {
            return Ok(alone);
        }
        if !asked() || Instant::now() > until {
            return Err("another push-check of this clone doesn't end".to_owned());
        }
        host.sleep(Duration::from_millis(200));
    }
}

/// Everything that was found, and whether the linters or the rules have found any of it.
/// `ends` is set when they have.
fn faults<H: Host + Sync, W: Fn() -> bool + Sync>(
    parts: &Parts<'_, H, W>,
    state: &Path,
    commit: &str,
    plan: Option<compile::Plan>,
    ends: &AtomicBool,
) -> (Vec<String>, bool) {
    let builds = plan
        .as_ref()
        .is_some_and(compile::Plan::has_room_for_builds)
        && larch(parts, state).is_none_or(|(_, _, same)| !same);
    let (mut faults, mut scanned) = std::thread::scope(|scope| {
        scope.spawn(|| {
            if let Ok(Some(behind)) = Git::new(parts.host, parts.clone).behind(commit) {
                tell(&behind);
            }
        });
        let compiled = scope.spawn(|| {
            let faults = plan.as_ref().map(|plan| compile::faults(parts, plan));
            faults.unwrap_or_default()
        });
        let scan = (!builds).then(|| scope.spawn(|| policy(parts, state)));
        let linted = lint(parts);
        let scanned = scan.and_then(|scan| scan.join().ok().flatten());
        if !linted.is_empty() || scanned.as_ref().is_some_and(|found| !found.is_empty()) {
            ends.store(true, Ordering::Relaxed);
        }
        let compiled = compiled.join();
        let compiled =
            compiled.unwrap_or_else(|_| vec!["a part of push-check broke off".to_owned()]);
        ([linted, compiled].concat(), scanned)
    });
    if builds && !parts.has_fault() {
        tell("larch is built for its own rules, since none on this Mac has those of this commit");
        compile::larch(parts);
        scanned = policy(parts, state);
    }
    // The place is free for another.
    drop(plan);
    if scanned.is_none() {
        tell(
            "larch's own rules were NOT checked: no larch that has them gave a result. CI checks them",
        );
    }
    let is_quick =
        ends.load(Ordering::Relaxed) || scanned.as_ref().is_some_and(|all| !all.is_empty());
    faults.extend(scanned.unwrap_or_default());
    (faults, is_quick)
}

fn break_off(commit: &str) {
    tell(&format!("a later push-check has ended that of {commit}"));
}

/// What the parts of a check have in common.
pub struct Parts<'a, H, W> {
    pub host: &'a H,
    /// The files that are checked.
    pub root: &'a Path,
    /// The clone, which has the builds.
    pub clone: &'a Path,
    /// When the last command has to end.
    pub end: Instant,
    began: Instant,
    /// After how many seconds the first fault was told.
    found: OnceLock<u64>,
    directory: &'a Path,
    wanted: &'a W,
    /// A program of ours couldn't be stopped, so no other may start.
    stuck: AtomicBool,
    /// How each command ended, and after how long.
    took: Mutex<Vec<String>>,
}

fn seconds(since: Instant) -> String {
    format!("{} s", since.elapsed().as_secs())
}

/// What came of a command. One without a result has neither passed nor a fault, and one that
/// passed can have told of a fault.
#[derive(Default)]
pub struct Ended {
    pub passed: bool,
    pub faults: Vec<String>,
}

impl<'a, H: Host, W: Fn() -> bool> Parts<'a, H, W> {
    fn new(
        host: &'a H,
        (root, clone): (&'a Path, &'a Path),
        directory: &'a Path,
        wanted: &'a W,
        (began, limit): (Instant, Duration),
    ) -> Self {
        Self {
            host,
            root,
            clone,
            end: began + limit,
            began,
            found: OnceLock::new(),
            directory,
            wanted,
            stuck: AtomicBool::new(false),
            took: Mutex::new(Vec::new()),
        }
    }

    /// Tell of these faults at once: CI's end comes nearer.
    pub fn told(&self, faults: Vec<String>) -> Vec<String> {
        for fault in &faults {
            self.found.get_or_init(|| self.began.elapsed().as_secs());
            tell(&format!("\nFAIL {fault}"));
        }
        faults
    }

    pub fn has_fault(&self) -> bool {
        self.found.get().is_some()
    }

    /// A line for each run, over all clones: when it ended, where, what the look at the Mac
    /// has found or why nothing was compiled, how long all took and each command, the faults,
    /// the commit, when the first fault was told, and whether a later run has ended this one.
    /// They tell whether this check is worth its time.
    fn note(&self, state: &Path, commit: &str, seen: &str, names: &str, ended: &str) {
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let now = now.map_or(0, |now| now.as_secs());
        let took = self
            .took
            .lock()
            .map_or_else(|_| String::new(), |took| took.join(", "));
        let first = self.found.get().map(|after_s| format!("{after_s} s"));
        let fields = [
            &now.to_string(),
            &self.clone.display().to_string(),
            seen,
            &seconds(self.began),
            &took,
            names,
            commit,
            &first.unwrap_or_default(),
            ended,
        ];
        let line = format!("{}\n", fields.join("\t").replace('\n', " "));
        let file = state.join("push-checks.tsv");
        let file = fs::File::options().create(true).append(true).open(file);
        // Without it only a figure is missing.
        let _ = file.and_then(|mut file| file.write_all(line.as_bytes()));
    }

    /// Whether somebody waits still, and nothing is left that couldn't be stopped.
    pub fn may_go_on(&self) -> bool {
        (self.wanted)() && !self.stuck.load(Ordering::Relaxed)
    }

    /// Run a command, and stop it `at` that time with all that it has started, or when
    /// nobody waits any more. `is_fault` judges its exit code, if it ended by itself, and
    /// its output, which can show a fault before the end.
    pub fn run(&self, step: &Step, at: Instant, is_fault: fn(Option<i32>, &str) -> bool) -> Ended {
        let name = &step.name;
        let limit_s = at.saturating_duration_since(Instant::now()).as_secs();
        if limit_s == 0 || !self.may_go_on() {
            tell(&format!("{name} not started. CI runs it"));
            return Ended::default();
        }
        // Each has its own record of the programs that it has started.
        let logs = self.directory.join(name);
        if let Err(why) = fs::create_dir_all(&logs) {
            tell(&format!("no result of {name}, which CI runs too: {why}"));
            return Ended::default();
        }
        let began = Instant::now();
        let Report {
            failures,
            end,
            left,
            before_stop,
        } = Run {
            host: self.host,
            directory: &logs,
            logs: logs.clone(),
            memory_limit_kib: MEMORY_LIMIT_KIB,
            limit_s,
            say: &|_| (),
            programs: &|_| Err("no step here lists test programs".to_owned().into()),
            places: &Cell::new(0),
            goes_on: &|_| (self.wanted)(),
            has_turn: &|| Ok(true),
        }
        .all(std::slice::from_ref(step));
        if let Some(left) = &left {
            self.stuck.store(true, Ordering::Relaxed);
            tell(&format!("{name}: {left}"));
        }
        let took = seconds(began);
        let unfinished = if end.is_some() { " unfinished" } else { "" };
        if let Ok(mut all) = self.took.lock() {
            all.push(format!("{name} {took}{unfinished}"));
        }
        let passed = failures.is_empty() && end.is_none() && left.is_none();
        let code = if passed {
            Some(0)
        } else {
            failures.first().and_then(|one| one.code)
        };
        let mut log = fs::read(logs.join(format!("{name}.log"))).unwrap_or_default();
        // What it says after that comes of the stop.
        log.truncate(
            before_stop.map_or(usize::MAX, |bytes| bytes.try_into().unwrap_or(usize::MAX)),
        );
        let log = String::from_utf8_lossy(&log);
        let lines: Vec<&str> = log.trim_end().lines().collect();
        // What the linters say is all of faults, each in its own form.
        let shown = if step.argv.first().is_some_and(|program| program == "cargo") {
            shown(&lines, &logs.join(format!("{name}.log")))
        } else {
            lines.join("\n")
        };
        let shown = if end.is_some() {
            format!("{shown}\n({name} was stopped before its end, so it can lack the reason)")
        } else {
            shown
        };
        if is_fault(code, &log) {
            return Ended {
                passed,
                faults: vec![format!("{name}\n{shown}")],
            };
        }
        if passed {
            tell(&format!("ok {name}, {took}"));
            return Ended {
                passed,
                faults: Vec::new(),
            };
        }
        let why = match end {
            Some(End::Late { .. }) => format!("not finished in {limit_s} s"),
            Some(end) => format!("{end:?}"),
            None => shown,
        };
        tell(&format!("no result of {name}, which CI runs too: {why}"));
        Ended::default()
    }

    /// The same, closed off from the logins, as the steps of a validation.
    fn closed(&self, step: &Step, is_fault: fn(Option<i32>, &str) -> bool) -> Ended {
        match closed(step) {
            Ok(step) => self.run(&step, self.end.min(Instant::now() + LIMIT), is_fault),
            Err(why) => {
                tell(&format!("{} left out: {why}", step.name));
                Ended::default()
            }
        }
    }
}

/// The end of a log of Cargo, and of what is before it the lines that name a fault.
fn shown(lines: &[&str], log: &Path) -> String {
    let (before, end) = lines.split_at(lines.len().saturating_sub(SHOWN));
    if before.is_empty() {
        return end.join("\n");
    }
    let names = |line: &&&str| {
        let starts = ["error", "warning", "FAIL "];
        starts.iter().any(|start| line.starts_with(start))
            || line.trim_start().starts_with("--> ")
            || line.ends_with(" FAILED")
            || line.contains(" panicked at ")
    };
    let mut shown: Vec<&str> = before.iter().filter(names).copied().collect();
    let more = format!("(the whole log is {})", log.display());
    shown.push(&more);
    shown.extend(end);
    shown.join("\n")
}

fn lint<H: Host, W: Fn() -> bool>(parts: &Parts<'_, H, W>) -> Vec<String> {
    let places = Places {
        root: parts.root,
        request: parts.directory,
    };
    parts.told(parts.closed(&linters(&places, true), is_lint_fault).faults)
}

/// 127 is a missing tool, which `make validate-tools` repairs. Above it a signal has ended a
/// linter, but another can have found something: its line says `FAIL`.
fn is_lint_fault(code: Option<i32>, log: &str) -> bool {
    match code {
        Some(0) => false,
        Some(1..=127) => true,
        _ => log.lines().any(|line| line.starts_with("FAIL ")),
    }
}

/// larch's own rules, or nothing if they weren't checked. Only a larch that has them judges.
fn policy<H: Host, W: Fn() -> bool>(parts: &Parts<'_, H, W>, state: &Path) -> Option<Vec<String>> {
    let (host, root) = (parts.host, parts.root);
    let (from, larch, chosen_as_same) = larch(parts, state)?;
    // With another code it has no reliable result.
    let ended = parts.closed(&scan(root, &larch), |code, _| code == Some(1));
    let faults = ended.faults;
    if faults.is_empty() && !ended.passed {
        return None;
    }
    // A validation can have replaced it since it was chosen.
    let judges = chosen_as_same && same_rules(host, root, &from, &larch);
    // The shared one can be replaced meanwhile, so each clone gives only its own.
    for (from, own) in own(parts.clone, state) {
        keep(host, &from, state, &own);
    }
    if judges {
        return Some(parts.told(faults));
    }
    if faults.is_empty() {
        return None;
    }
    tell(&format!(
        "advice only, since this larch was built from other rules than this clone has: {}",
        faults.join("\n")
    ));
    None
}

/// The files that make the rules.
const RULES: [&str; 3] = [
    "crates/larch-lint",
    "crates/larch-core/src/credential_names.rs",
    "crates/larch-core/data/credential-names.mk",
];

/// What the larch of all clones has to share with a clone: the rules, and for the Makefile,
/// which drives Clippy with it, what chooses the changed files and their targets, and the
/// version.
const SHARES: [&str; 8] = [
    RULES[0],
    RULES[1],
    RULES[2],
    "crates/larch-cli/src/checks_rust_clippy_commands.rs",
    "crates/larch-cli/src/changed_files.rs",
    "crates/larch-core/src/implement/relevant_checks.rs",
    "crates/larch-adapters/src/git",
    ".claude-plugin/plugin.json",
];

/// The larch of all clones, below the state, with these files that it was built from. macOS
/// checks each new program at its first start, so one for all is better than one for each.
const SHARED: &str = "push/larch";

/// Keep the larch of this clone for all, if it has the files of main and the one that is kept
/// hasn't. The disk shares the bytes of a copy, and the times stay.
fn keep(host: &impl Host, root: &Path, state: &Path, larch: &Path) {
    const KEEP: &str = r#"new="$1.new"; larch="$2"; kept="$3"; shift 3
        rm -rf "$new"
        for one in "$@"; do mkdir -p "$new/${one%/*}"; cp -Rp "$one" "$new/$one"; done
        mkdir -p "$new/target/debug"
        cp -cp "$larch" "$new/target/debug/larch" 2> /dev/null || cp -p "$larch" "$new/target/debug/larch"
        rm -rf "$kept"; mv "$new" "$kept""#;
    let shared = state.join(SHARED);
    let same = |from: &Path, larch: &Path| same_files(host, root, from, larch, &SHARES);
    if same(&shared, &shared.join(OWN))
        || !same(root, larch)
        || !matches!(Git::new(host, root).differs_from_main(&SHARES), Ok(false))
    {
        return;
    }
    let Ok(Some(_alone)) = fs::create_dir_all(state.join("push"))
        .map_err(|error| error.to_string())
        .and_then(|()| try_lock(&state.join("push/keeps")))
    else {
        return;
    };
    let shared = shared.display().to_string();
    let larch = larch.display().to_string();
    let argv = [
        &["sh", "-ec", KEEP, "keep", &shared, &larch, &shared][..],
        &SHARES,
    ]
    .concat();
    let mut step = Step::new("keep-larch", root, &argv);
    step.within = Some(Duration::from_secs(20));
    // Without it only another clone builds its own.
    let _ = host.capture(&step);
}

/// larch's own rules. It starts the program itself, since `scripts/larch.sh` refuses one
/// of an earlier version.
fn scan(root: &Path, larch: &Path) -> Step {
    let plugin = root.display().to_string();
    Step::new(
        "policy-scan",
        root,
        &[&larch.display().to_string(), "lint", "all"],
    )
    .with_env(&[("CLAUDE_PLUGIN_ROOT".to_owned(), plugin)])
}

/// Where Cargo puts larch.
const OWN: &str = "target/debug/larch";

/// The root of the files that a larch was built from, the larch, and whether it has the rules
/// of this clone: the one of all clones if it has them, then the newest, else the newest of all.
fn larch<H: Host, W>(parts: &Parts<'_, H, W>, state: &Path) -> Option<(PathBuf, PathBuf, bool)> {
    let (host, root) = (parts.host, parts.root);
    let shared = state.join(SHARED);
    let mut found = vec![(shared.clone(), shared.join(OWN))];
    found.extend(own(parts.clone, state));
    found.extend(trees::all(state).into_iter().map(|tree| {
        let larch = tree.join(KEPT);
        (tree, larch)
    }));
    let built = |larch: &Path| fs::metadata(larch).and_then(|file| file.modified()).ok();
    found.retain(|(_, larch)| built(larch).is_some());
    found.sort_by_key(|(_, larch)| Reverse(built(larch)));
    let same = |one: &(PathBuf, PathBuf)| same_rules(host, root, &one.0, &one.1);
    let is_shared = |one: &(PathBuf, PathBuf)| one.0 == shared;
    let first = found.iter().position(|one| is_shared(one) && same(one));
    let first = first.or_else(|| found.iter().position(same));
    let (from, larch) = found.into_iter().nth(first.unwrap_or(0))?;
    Some((from, larch, first.is_some()))
}

/// Where this clone can have a larch, each with the root of the files it was built from.
fn own(clone: &Path, state: &Path) -> [(PathBuf, PathBuf); 2] {
    let pushed = clone.join(TEST_BUILD).join("debug/larch");
    [
        (clone.to_owned(), clone.join(OWN)),
        (trees::pushed(state, clone), pushed),
    ]
}

fn same_rules(host: &impl Host, root: &Path, from: &Path, larch: &Path) -> bool {
    same_files(host, root, from, larch, &RULES)
}

fn same_files(host: &impl Host, root: &Path, from: &Path, larch: &Path, files: &[&str]) -> bool {
    let (from, larch) = (from.display().to_string(), larch.display().to_string());
    let argv = [&["sh", "-c", SAME_FILES, "same", &from, &larch][..], files].concat();
    let mut step = Step::new("same-files", root, &argv);
    step.within = Some(Duration::from_secs(5));
    host.capture(&step).is_ok_and(|(code, _)| code == Some(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::starts;
    use crate::host::{CALL, Machine};
    use std::os::unix::fs::PermissionsExt;

    fn file(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().expect("a parent")).expect("directory");
        fs::write(path, text).expect("file");
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("mode");
    }

    fn rules(of: &Path) {
        for part in [
            "lint/rule",
            "core/src/credential_names.rs",
            "core/data/credential-names.mk",
        ] {
            file(&of.join(format!("crates/larch-{part}")), "a rule");
        }
        for one in &SHARES[3..] {
            file(&of.join(one), "a part");
        }
    }

    fn larch_of(host: &Machine, root: &Path, state: &Path) -> Option<(PathBuf, PathBuf, bool)> {
        larch(
            &Parts::new(host, (root, root), root, &|| true, (Instant::now(), LIMIT)),
            state,
        )
    }

    fn git(host: &Machine, root: &Path, arguments: &[&str]) {
        let who = ["user.name=a", "user.email=a", "commit.gpgsign=false"];
        let who = who.iter().flat_map(|one| ["-c", one]);
        let all: Vec<&str> = who.chain(arguments.iter().copied()).collect();
        Git::new(host, root).git(&all).expect("git");
    }

    fn commit(host: &Machine, root: &Path) {
        git(host, root, &["add", "."]);
        git(host, root, &["commit", "--quiet", "--message", "a"]);
    }

    /// A step closed off from the logins needs a sandbox, and a full validation of a Mac
    /// runs this in one, in which macOS starts no other.
    fn in_a_sandbox(host: &Machine) -> bool {
        let step = closed(&Step::new("probe", Path::new("/"), &["true"])).expect("a step");
        host.capture(&step).expect("an end").0 != Some(0)
    }

    #[test]
    fn only_a_larch_with_the_same_rules_judges() {
        let _alone = starts();
        let host = Machine {
            own_groups: true,
            answer_within: CALL,
        };
        let home = tempfile::tempdir().expect("home");
        let (root, state) = (home.path().join("clone"), home.path().join("state"));
        let tree = state.join("trees/one-1/tree");
        for from in [&root, &tree] {
            rules(from);
        }
        let chosen = || {
            let (from, _, same) = larch_of(&host, &root, &state)?;
            Some((from == tree, same))
        };
        assert_eq!(chosen(), None);

        let set = |larch: &Path, time| {
            let larch = fs::File::options().write(true).open(larch);
            larch
                .and_then(|larch| larch.set_modified(time))
                .expect("its time");
        };
        let now = SystemTime::now();
        let kept = tree.join(KEPT);
        file(&kept, "#!/bin/sh\nexit 1\n");
        set(&kept, now - Duration::from_secs(60));
        assert_eq!(chosen(), Some((true, false)), "it is older than the rules");
        set(&kept, now + Duration::from_secs(60));
        assert_eq!(chosen(), Some((true, true)));
        assert!(!same_rules(&host, &root, &tree, &tree.join("gone")));

        // The clone's own is newer, but was built before its rules.
        let own = root.join("target/debug/larch");
        file(&own, "#!/bin/sh\nexit 0\n");
        set(&own, now + Duration::from_secs(90));
        let rule = fs::File::options()
            .write(true)
            .open(root.join("crates/larch-lint/rule"));
        let later = now + Duration::from_secs(120);
        rule.and_then(|rule| rule.set_modified(later))
            .expect("its time");
        assert_eq!(chosen(), Some((true, true)));
        rules(&root);
        file(
            &root.join("crates/larch-core/data/credential-names.mk"),
            "another",
        );
        assert_eq!(chosen(), Some((false, true)));
        fs::remove_file(&own).expect("gone");
        assert_eq!(chosen(), Some((true, false)));
    }

    #[test]
    fn what_a_test_says_as_it_is_stopped_is_no_fault() {
        let _alone = starts();
        let host = Machine {
            own_groups: true,
            answer_within: CALL,
        };
        let home = tempfile::tempdir().expect("home");
        let at = (home.path(), home.path());
        let parts = Parts::new(&host, at, home.path(), &|| true, (Instant::now(), LIMIT));
        // The second test fails since the program that it has started is stopped.
        let faults = |first: &str| {
            let script = format!(
                "echo 'test a ... {first}'; trap 'echo \"test b ... FAILED\"' TERM; sleep 60; sleep 60"
            );
            let step = Step::new("tests", home.path(), &["sh", "-c", &script]);
            let at = Instant::now() + Duration::from_millis(1_900);
            let is_fault = |_, log: &str| log.contains("FAILED");
            parts.run(&step, at, is_fault).faults.concat()
        };
        assert_eq!(faults("ok"), "");
        let log = fs::read_to_string(home.path().join("tests/tests.log")).expect("a log");
        assert!(log.contains("test b ... FAILED"), "{log}");
        let found = faults("FAILED");
        assert!(
            found.contains("test a") && !found.contains("test b"),
            "{found}"
        );
    }

    #[test]
    fn a_larch_with_the_rules_of_main_is_kept_for_all_clones() {
        let _alone = starts();
        let host = Machine {
            own_groups: true,
            answer_within: CALL,
        };
        let home = tempfile::tempdir().expect("home");
        let (root, state) = (home.path().join("clone"), home.path().join("state"));
        rules(&root);
        let git = |arguments: &[&str]| git(&host, &root, arguments);
        git(&["init", "--quiet"]);
        file(&root.join(".gitignore"), "target");
        commit(&host, &root);
        git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        let own = root.join(OWN);
        file(&own, "a larch");

        let rule = root.join("crates/larch-lint/rule");
        file(&rule, "changed here");
        keep(&host, &root, &state, &own);
        assert!(larch_of(&host, &home.path().join("none"), &state).is_none());
        file(&rule, "a rule");
        file(&own, "a larch");
        keep(&host, &root, &state, &own);

        fs::remove_file(&own).expect("gone");
        let kept = || {
            let (from, kept, same) = larch_of(&host, &root, &state).expect("the kept one");
            assert!(same && from == state.join(SHARED));
            fs::read_to_string(kept).expect("a larch")
        };
        assert_eq!(kept(), "a larch");
        file(&own, "another larch");
        keep(&host, &root, &state, &own);
        assert_eq!(kept(), "a larch", "one for all is enough");

        // The next version has the same rules.
        file(&root.join(SHARES[7]), "the next version");
        file(&own, "the next larch");
        commit(&host, &root);
        keep(&host, &root, &state, &own);
        assert_eq!(kept(), "a larch", "main hasn't that version");
        git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        keep(&host, &root, &state, &own);
        assert_eq!(kept(), "the next larch");
    }

    #[test]
    fn a_long_log_hides_no_fault() {
        let mut lines = vec![
            "running",
            "test a::b ... FAILED",
            "error: a",
            " --> a.rs:1:2",
        ];
        lines.resize(4 + SHOWN, "noise");
        let all = shown(&lines, Path::new("a.log"));
        let start =
            "test a::b ... FAILED\nerror: a\n --> a.rs:1:2\n(the whole log is a.log)\nnoise";
        assert!(all.starts_with(start), "{all}");
        assert_eq!(
            shown(&lines[..2], Path::new("a.log")),
            "running\ntest a::b ... FAILED"
        );
    }

    #[test]
    fn a_killed_linter_hides_no_fault_of_another() {
        assert!(is_lint_fault(Some(2), "") && is_lint_fault(Some(127), ""));
        assert!(!is_lint_fault(Some(137), "no result of a") && !is_lint_fault(None, ""));
        assert!(is_lint_fault(Some(137), "ok a\nFAIL b\nwhy"));
    }

    #[test]
    fn a_fault_of_the_pushed_commit_fails() {
        let _alone = starts();
        let host = Machine {
            own_groups: true,
            answer_within: CALL,
        };
        if in_a_sandbox(&host) {
            println!("skipped: this runs in a sandbox already");
            return;
        }
        let home = tempfile::tempdir().expect("home");
        let (root, state) = (home.path().join("clone"), home.path().join("state"));
        rules(&root);
        git(&host, &root, &["init", "--quiet"]);
        git(
            &host,
            &root,
            &["remote", "add", "origin", "https://localhost/x"],
        );
        file(&root.join(".gitignore"), "target");
        file(
            &root.join("Makefile"),
            "validate-linters:\n\t@test ! -e slow || { touch begun; sleep 50; }\n\t@test ! -e fault\n",
        );
        commit(&host, &root);
        git(
            &host,
            &root,
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        // A larch of main's files would be kept for all.
        file(&root.join(SHARES[7]), "the next version");
        commit(&host, &root);
        let checked = || check(&host, &root, &state, &|| true).is_ok();
        assert!(checked(), "without a larch the scan is left out");

        let rule = root.join("crates/larch-lint/rule");
        let larch = root.join(OWN);
        file(&larch, "#!/bin/sh\nexit 1\n");
        assert!(!checked(), "its larch judges");
        let rule = fs::File::options().write(true).open(rule).expect("a rule");
        let later = SystemTime::now() + Duration::from_secs(60);
        rule.set_modified(later).expect("its time");
        assert!(checked(), "a larch of other rules advises");
        // It is replaced by one of the same rules while it runs.
        let touch = format!(
            "#!/bin/sh\ntouch -t 209901010000 '{}'\nexit 1\n",
            larch.display()
        );
        file(&larch, &touch);
        assert!(checked(), "it still only advises");
        fs::remove_file(&larch).expect("gone");

        file(&root.join("fault"), "");
        assert!(checked(), "what isn't committed isn't pushed");
        commit(&host, &root);
        fs::remove_file(root.join("fault")).expect("gone");
        assert!(!checked(), "a fault of the linters fails");

        file(&root.join("slow"), "");
        commit(&host, &root);
        let began = Instant::now();
        let runs = || state.join("push-checks.tsv");
        let lines = || {
            fs::read_to_string(runs())
                .expect("the runs")
                .lines()
                .count()
        };
        let before = lines();
        std::thread::scope(|scope| {
            let older = scope.spawn(checked);
            let slow_runs = trees::pushed(&state, &root).join("begun");
            while !slow_runs.exists() && began.elapsed() < Duration::from_secs(30) {
                std::thread::sleep(Duration::from_millis(20));
            }
            git(&host, &root, &["rm", "--quiet", "slow"]);
            file(&root.join("fault"), "");
            commit(&host, &root);
            assert!(!checked(), "the later one judges");
            assert!(older.join().expect("an end"), "the older one has no fault");
        });
        assert!(began.elapsed() < Duration::from_secs(40), "it didn't wait");
        assert_eq!(lines(), before + 2);
    }
}
