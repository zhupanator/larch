//! Safe compatibility owner for `cleanup run`.
//!
//! Cleanup deliberately treats every filesystem entry as hostile.  The only
//! recursive removals are direct children of canonical session roots, after a
//! fresh containment/symlink check.  One place, [`Cleaning::stays`], decides
//! whether an entry may go, for its age as for an abandoned setup.  It is asked
//! before an entry is taken up and again right before it is removed.

use crate::child_process::run_host_utility;
use larch_adapters::{
    PathIntent, SessionSetupOwnerObserver, SessionSetupOwnerProbe, SessionSetupState,
    SystemProcessIdentityHost, TemporaryRoot, UNCOMMITTED_SESSION_SETUP_MARKER,
    lock_session_activity, probe_working_directories, progress_state, read_utf8,
    remove_session_tmpdir_if, session_setup_state,
};
use larch_core::{
    HostUtilityProgram, KeyPolicy, cleanup_cache_sessions_root, parse_allowlisted_env_line,
    probe_process_identity, session_pointer_root,
};
use std::{
    collections::BTreeSet,
    env,
    ffi::OsString,
    fs, io,
    os::unix::fs::{MetadataExt as _, OpenOptionsExt as _},
    path::{Path, PathBuf},
    process::ExitCode,
    thread,
    time::{Duration, SystemTime},
};

const DEFAULT_RETENTION_DAYS: u64 = 7;
const SECONDS_PER_DAY: u64 = 86_400;
const MAX_ACTIVITY_ENTRIES: usize = 10_000;
/// The most entries of a root that are named as removed, and as kept.
const MAX_NAMES: usize = 20;
const TMP_FALLBACK: &str = "/tmp";
const TEST_PAUSE_BEFORE_REMOVAL: &str = "LARCH_TEST_CLEANUP_PAUSE_BEFORE_REMOVAL";
const TEST_REMOVAL_PAUSE_MARKER: &str = ".larch-cleanup-removal-paused";
const TEST_PAUSE_INTERVAL: Duration = Duration::from_millis(10);
const TMP_PATTERNS: &[&str] = &[
    "claude-implement-*",
    "claude-fix-issue-*",
    "claude-review-*",
    "claudin-review-*",
    "claude-issue-test",
    "wait-reviewers-*",
    "test-health-empty-caller-env-*",
    "test-health-explicit-false-*",
    "test-health-explicit-true-*",
    "test-session-setup-*",
    "larch-*",
    "larch3-fresh",
    "larch3-plan-review-prompts.sh",
    "larch4-review.diff",
    "check-review-bogus.err",
    "commit-msg-*-review.txt",
    "commit-msg-review-*.txt",
    "cr-debug-design",
    "issue-*-design-comment.md",
];

/// Run the session cleanup and preserve its legacy stdout envelope.
pub fn run(arguments: &[OsString]) -> ExitCode {
    if !arguments.is_empty() {
        eprintln!(
            "Warning: cleanup run ignores arguments: {}",
            arguments
                .iter()
                .map(|value| value.to_string_lossy())
                .collect::<Vec<_>>()
                .join(" ")
        );
    }
    let retention = retention_days();
    println!("SESSION_COUNT={}", claude_session_count());

    let cache_root = cache_sessions_root();
    let pointer_root = pointer_sessions_root();
    let observer = SystemSetupOwnerObserver {
        host: SystemProcessIdentityHost::new(),
    };
    let cleaning = |temporary| Cleaning {
        pointers: &pointer_root,
        observer: &observer,
        cutoff: cutoff(retention),
        user: nix::unistd::geteuid().as_raw(),
        temporary,
    };
    let cache_removed = cleaning(false).clean_and_tell(&cache_root);
    println!("CACHE_REMOVED={cache_removed}");

    let tmp_removed = temporary_roots()
        .iter()
        .map(|root| cleaning(true).clean_and_tell(root))
        .sum::<usize>();
    println!("TMP_REMOVED={tmp_removed}");

    let links_removed = reap_design_links(&pointer_root);
    println!("SYMLINKS_REMOVED={links_removed}");
    let pointers_removed = reap_implement_pointers(&pointer_root);
    println!("IMPLEMENT_POINTERS_REMOVED={pointers_removed}");

    let progress_removed = progress_cleanup(retention);
    println!("PROGRESS_REMOVED={progress_removed}");
    eprintln!();
    eprintln!("Cleanup complete:");
    eprintln!("  ~/.cache/larch/sessions/: {cache_removed} entries removed");
    eprintln!("  /tmp (larch patterns):    {tmp_removed} entries removed");
    eprintln!("  dangling design-env links: {links_removed} removed");
    eprintln!("  stale implement-env files: {pointers_removed} removed");
    eprintln!("  progress breadcrumbs:      {progress_removed} removed");
    ExitCode::SUCCESS
}

fn retention_days() -> u64 {
    let raw = env::var("LARCH_CLEANUP_RETENTION_DAYS").unwrap_or_else(|_| "7".to_owned());
    match raw.parse::<u64>() {
        Ok(days) if days > 0 => days,
        _ => {
            eprintln!("Warning: invalid LARCH_CLEANUP_RETENTION_DAYS='{raw}'; using 7.");
            DEFAULT_RETENTION_DAYS
        }
    }
}

fn claude_session_count() -> usize {
    let Ok(output) = run_host_utility(
        HostUtilityProgram::Pgrep,
        [OsString::from("-x"), OsString::from("claude")],
        Duration::from_secs(3),
    ) else {
        return 0;
    };
    if !output.status().success() {
        return 0;
    }
    String::from_utf8_lossy(output.stdout())
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count()
}

fn cache_sessions_root() -> PathBuf {
    cleanup_cache_sessions_root(
        env::var_os("XDG_CACHE_HOME").as_deref(),
        env::var_os("HOME").as_deref(),
    )
}

fn pointer_sessions_root() -> PathBuf {
    session_pointer_root(env::var_os("HOME").as_deref())
}

fn temporary_roots() -> Vec<PathBuf> {
    temporary_roots_of(env::var_os("LARCH_TEST_TMP_ROOT"), env::var_os("TMPDIR"))
}

/// The temporary directory and `/tmp`, or a test's root alone.
fn temporary_roots_of(test_root: Option<OsString>, tmpdir: Option<OsString>) -> Vec<PathBuf> {
    let (roots, skipped) = temporary_roots_with(test_root, tmpdir, Path::new(TMP_FALLBACK));
    for (root, why) in skipped {
        eprintln!(
            "Warning: skipped the temporary root '{}': {}.",
            on_one_line(&root.display()),
            on_one_line(&why)
        );
    }
    roots
}

/// `text` without control characters: a name in `/tmp` can hold any.
fn on_one_line(text: &dyn std::fmt::Display) -> String {
    text.to_string().replace(char::is_control, " ")
}

/// The roots to sweep, with `fixed` for `/tmp`, and those that are skipped, each
/// with the reason.
fn temporary_roots_with(
    test_root: Option<OsString>,
    tmpdir: Option<OsString>,
    fixed: &Path,
) -> (Vec<PathBuf>, Vec<(PathBuf, String)>) {
    if let Some(root) = test_root.filter(|value| !value.is_empty()) {
        let root = PathBuf::from(root);
        if let Some(root) = canonical_directory(&root) {
            return (vec![root], Vec::new());
        }
        return (Vec::new(), vec![(root, "it is no directory".to_owned())]);
    }
    let mut roots = BTreeSet::new();
    let mut skipped = Vec::new();
    // `TMPDIR` may name the fixed root too, which is then resolved once.
    let tmpdir = tmpdir
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path != fixed);
    for (raw, path) in tmpdir
        .map(|path| (path.clone(), path))
        .into_iter()
        .chain([(fixed.to_path_buf(), behind_fixed_link(fixed))])
    {
        let resolved = absolute_path(&path)
            .ok_or_else(|| "the current directory can't be read".to_owned())
            .and_then(|path| {
                TemporaryRoot::resolve(Some(&path)).map_err(|error| error.to_string())
            });
        match resolved {
            Ok(root) => {
                roots.insert(root.path().to_owned());
            }
            Err(why) => skipped.push((raw, why)),
        }
    }
    (roots.into_iter().collect(), skipped)
}

/// Where the fixed root `/tmp` is. macOS makes it a link to `private/tmp` beside
/// it: that one link is followed. Any other stays a link, which is refused.
fn behind_fixed_link(fixed: &Path) -> PathBuf {
    let private = fixed.with_file_name("private").join("tmp");
    match fs::read_link(fixed) {
        Ok(target)
            if fixed
                .parent()
                .is_some_and(|root| root.join(&target) == private) =>
        {
            private
        }
        _ => fixed.to_path_buf(),
    }
}

fn canonical_directory(path: &Path) -> Option<PathBuf> {
    let path = absolute_path(path)?;
    TemporaryRoot::resolve(Some(&path))
        .ok()
        .map(|root| root.path().to_owned())
}

/// Production identity observer for uncommitted setup recovery.
///
/// Missing PIDs are stale. Any inability to prove a live identity remains
/// unverifiable so cleanup retains the directory rather than guessing.
struct SystemSetupOwnerObserver {
    host: SystemProcessIdentityHost,
}

impl SessionSetupOwnerObserver for SystemSetupOwnerObserver {
    fn probe(&self, pid: u32) -> SessionSetupOwnerProbe {
        let Ok(pid) = i32::try_from(pid) else {
            return SessionSetupOwnerProbe::Unverifiable;
        };
        match probe_process_identity(&self.host, pid, "") {
            larch_core::ProcessIdentityProbeResult {
                identity: Some(identity),
                ..
            } => {
                let Some(birth_identity) = identity.birth_identity else {
                    return SessionSetupOwnerProbe::Unverifiable;
                };
                SessionSetupOwnerProbe::Live {
                    start_time: identity.start_time,
                    birth_identity,
                }
            }
            larch_core::ProcessIdentityProbeResult { failure_reason, .. }
                if failure_reason == "missing-pid" =>
            {
                SessionSetupOwnerProbe::Missing
            }
            larch_core::ProcessIdentityProbeResult { .. } => SessionSetupOwnerProbe::Unverifiable,
        }
    }
}

fn absolute_path(path: &Path) -> Option<PathBuf> {
    if path.is_absolute() {
        Some(path.to_path_buf())
    } else {
        env::current_dir().ok().map(|cwd| cwd.join(path))
    }
}

/// The directories of the sessions that live, from the environment and the
/// sessions' pointers in `pointers`.
///
/// # Errors
/// Names a pointer that can't be read, or whose directory can't be told.
fn live_sessions(pointers: &Path) -> Result<BTreeSet<PathBuf>, PathBuf> {
    let mut named: Vec<(PathBuf, Vec<OsString>)> = Vec::new();
    for key in ["IMPLEMENT_TMPDIR", "DESIGN_TMPDIR", "SESSION_TMPDIR"] {
        if let Some(value) = env::var_os(key).filter(|value| !value.is_empty()) {
            named.push((PathBuf::from(key), vec![value]));
        }
    }
    let entries = match fs::read_dir(pointers) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        entries => Some(entries.map_err(|_| pointers.to_owned())?),
    };
    for entry in entries.into_iter().flatten() {
        let path = entry.map_err(|_| pointers.to_owned())?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let values = if is_design_pointer_name(&name) {
            match fs::canonicalize(&path) {
                Ok(target) => read_env_key(&target, "DESIGN_TMPDIR")
                    .or_else(|| read_env_key(&target, "SESSION_TMPDIR"))
                    .into_iter()
                    .collect(),
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => Vec::new(),
            }
        } else if is_implement_pointer_name(&name) {
            read_plain_key(&path, "IMPLEMENT_TMPDIR")
        } else if is_complete_umbrella_pointer_name(&name) {
            read_plain_key(&path, "COMPLETE_UMBRELLA_TMPDIR")
        } else {
            continue;
        };
        // A value that is no whole path tells no directory, so the pointer is damaged.
        if values.is_empty() || !values.iter().all(|value| Path::new(value).is_absolute()) {
            // Its session may just have ended.
            if fs::symlink_metadata(&path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
                continue;
            }
            return Err(path);
        }
        named.push((path, values.into_iter().map(OsString::from).collect()));
    }
    let mut live = BTreeSet::new();
    for (pointer, values) in named {
        for value in values {
            // A pointer may name a link: what it leads to is in use.
            match fs::canonicalize(&value) {
                Ok(directory) => {
                    live.insert(directory);
                }
                Err(error) if is_absent(&error) => {}
                Err(_) => return Err(pointer),
            }
        }
    }
    Ok(live)
}

/// Whether `error` proves that nothing is at a path. Any other tells nothing.
fn is_absent(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// Whether there is proven to be no directory at `value`, a pointer's. A value that
/// is no whole path proves nothing.
fn names_no_directory(value: &str) -> bool {
    let path = Path::new(value);
    path.is_absolute()
        && match fs::metadata(path) {
            Ok(metadata) => !metadata.is_dir(),
            Err(error) => is_absent(&error),
        }
}

fn is_implement_pointer_name(name: &str) -> bool {
    name.strip_prefix("current-implement-env-")
        .is_some_and(|rest| rest.strip_suffix(".sh").is_some())
}

fn is_design_pointer_name(name: &str) -> bool {
    name == "current-design-env.sh"
        || (name.starts_with("current-design-env-") && name.strip_suffix(".sh").is_some())
}

fn is_complete_umbrella_pointer_name(name: &str) -> bool {
    name.strip_prefix("current-complete-umbrella-")
        .and_then(|value| value.strip_suffix(".env"))
        .is_some_and(|pid| !pid.is_empty() && pid.bytes().all(|byte| byte.is_ascii_digit()))
}

/// The value of `key` in an environment file in the shell's form.
fn read_env_key(path: &Path, key: &str) -> Option<String> {
    let text = read_pointer(path)?;
    text.lines().find_map(|line| {
        parse_allowlisted_env_line(line, &[key], Some(KeyPolicy::Environment), true)
            .map(|(_key, value)| value)
    })
}

/// What `key` can say in a pointer that larch writes as plain `KEY=value`: the
/// value as it stands, and the one in the shell's form, which older ones may have.
fn read_plain_key(path: &Path, key: &str) -> Vec<String> {
    let plain = read_pointer(path).and_then(|text| {
        text.lines().find_map(|line| {
            let value = line.strip_prefix(key)?.strip_prefix('=')?;
            value.starts_with('/').then(|| value.to_owned())
        })
    });
    let mut values: Vec<String> = plain.into_iter().collect();
    values.extend(read_env_key(path, key).filter(|value| !values.contains(value)));
    values
}

fn read_pointer(path: &Path) -> Option<String> {
    let path = absolute_path(path)?;
    let parent = path.parent()?;
    let file_name = path.file_name()?;
    let root = TemporaryRoot::resolve(Some(parent)).ok()?;
    let confined = root.confine(file_name, PathIntent::Read).ok()?;
    read_utf8(&confined).ok()
}

/// What a test says of where processes work, each time it is asked.
#[cfg(test)]
type TestPlaces = Box<dyn FnMut() -> Option<Vec<PathBuf>>>;

#[cfg(test)]
thread_local! {
    /// What answers this test in place of the machine's processes.
    static TEST_PLACES: std::cell::RefCell<Option<TestPlaces>> =
        const { std::cell::RefCell::new(None) };
    /// The job registry of this test. The tests of one process share its
    /// environment, and none may write to the home there.
    static TEST_REGISTRY: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Where all processes work, this one too, or `None` when that can't be told.
///
/// Read anew each time, which takes a few milliseconds: an answer that is kept
/// would miss who came since its scan began.
fn working_directories() -> Option<Vec<PathBuf>> {
    #[cfg(test)]
    if let Some(places) = TEST_PLACES.with(|slot| slot.borrow_mut().as_mut().map(|ask| ask())) {
        return places;
    }
    let mut places = probe_working_directories()?;
    places.extend(env::current_dir());
    Some(places)
}

/// How one kind of root is cleaned.
struct Cleaning<'a> {
    /// Where the pointers of the sessions are.
    pointers: &'a Path,
    /// Who tells whether the owner of a setup lives.
    observer: &'a dyn SessionSetupOwnerObserver,
    /// What is older may go.
    cutoff: SystemTime,
    /// Whose entries may go: `/tmp` is shared.
    user: u32,
    /// Whether the root is a temporary one, where larch's names may be on what a
    /// person put there, or the sessions' cache.
    temporary: bool,
}

/// Why an entry stays.
#[derive(Debug)]
enum Stay {
    /// It is new, or none of larch's: nothing to tell.
    Quiet,
    /// It belongs to another user.
    Others,
    /// It is old, but may still be needed.
    Needed(String),
}

impl Stay {
    fn needed(why: impl Into<String>) -> Result<(), Self> {
        Err(Self::Needed(why.into()))
    }
}

/// What the cleaning of one root did.
#[derive(Debug, Default)]
struct Cleaned {
    /// What is gone, and whether it was an abandoned setup.
    removed: Vec<(PathBuf, bool)>,
    kept: Vec<(PathBuf, String)>,
    /// How many old entries of other users there are.
    others: usize,
    /// Why the root, or the rest of it, was skipped.
    skipped: Option<String>,
}

impl Cleaning<'_> {
    /// Clean `root`, and name on stderr what went and what stayed. Returns how
    /// much went.
    fn clean_and_tell(&self, root: &Path) -> usize {
        let cleaned = self.clean(root);
        for line in cleaned.lines(root) {
            eprintln!("{line}");
        }
        cleaned.removed.len()
    }

    fn clean(&self, root: &Path) -> Cleaned {
        let mut cleaned = Cleaned::default();
        // Without a session there is no cache yet.
        if self.temporary || fs::symlink_metadata(root).is_ok() {
            cleaned.skipped = self.clean_into(root, &mut cleaned).err();
        }
        cleaned
    }

    /// # Errors
    /// Why the root, or the rest of it, is skipped.
    fn clean_into(&self, root: &Path, cleaned: &mut Cleaned) -> Result<(), String> {
        let root = absolute_path(root).ok_or("the current directory can't be read")?;
        let root = TemporaryRoot::resolve(Some(&root)).map_err(|error| error.to_string())?;
        live_sessions(self.pointers).map_err(|pointer| unread_pointer(&pointer))?;
        let entries = fs::read_dir(root.path()).map_err(|error| error.to_string())?;
        for entry in entries {
            let path = entry.map_err(|error| error.to_string())?.path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let setup = session_setup_state(&root, &path, self.observer);
            let abandoned = setup == SessionSetupState::Abandoned;
            if !(abandoned || !self.temporary || matches_temporary_pattern(&name)) {
                continue;
            }
            let stays = || self.stays(&root, &path);
            let result = stays().and_then(|()| {
                if !test_pause_before_removal(self.pointers) {
                    return Err(Stay::Quiet);
                }
                root.revalidate().map_err(|_| Stay::Quiet)?;
                self.remove(&root, &path, stays)
            });
            // A root that is another one by now, or gone, isn't looked into further.
            root.revalidate().map_err(|error| error.to_string())?;
            match result {
                Ok(()) => cleaned.removed.push((path, abandoned)),
                Err(Stay::Quiet) => {}
                Err(Stay::Others) => cleaned.others += 1,
                Err(Stay::Needed(why)) => cleaned.kept.push((path, why)),
            }
        }
        Ok(())
    }

    /// Whether `path`, which lies directly below `root`, may go. This alone decides
    /// it.
    ///
    /// # Errors
    /// Why it stays.
    fn stays(&self, root: &TemporaryRoot, path: &Path) -> Result<(), Stay> {
        let setup = session_setup_state(root, path, self.observer);
        let abandoned = setup == SessionSetupState::Abandoned;
        let metadata = fs::symlink_metadata(path).map_err(|_| Stay::Quiet)?;
        if !(metadata.is_dir() || (metadata.is_file() && self.temporary)) {
            return Err(Stay::Quiet);
        }
        // An abandoned setup may go at any age.
        let cutoff = (!abandoned).then_some(self.cutoff);
        if cutoff.is_some_and(|cutoff| !older_than(&metadata, cutoff)) {
            return Err(Stay::Quiet);
        }
        if metadata.uid() != self.user {
            return Err(Stay::Others);
        }
        if path
            .extension()
            .is_some_and(|extension| extension == "lock")
        {
            return Stay::needed("it is a lock, and may be held");
        }
        if metadata.is_file() {
            return Ok(());
        }
        let unfinished = |directory: &Path| {
            session_setup_state(root, directory, self.observer) == SessionSetupState::Unfinished
        };
        match look_into(path, cutoff, self.temporary || abandoned, &unfinished) {
            Look::Old => {}
            Look::Fresh => return Err(Stay::Quiet),
            Look::Unsure(why) => return Stay::needed(why),
        }
        if setup == SessionSetupState::Unfinished {
            return Stay::needed(
                "a session's setup in it isn't finished, and isn't known to have ended",
            );
        }
        let live = live_sessions(self.pointers)
            .map_err(|pointer| Stay::Needed(unread_pointer(&pointer)))?;
        if live.iter().any(|directory| directory.starts_with(path)) {
            return Stay::needed("a session's pointer names it, or a directory in it");
        }
        match working_directories() {
            None => Stay::needed("whether a process works in it can't be told"),
            Some(places) if places.iter().any(|place| place.starts_with(path)) => {
                Stay::needed("a process works in it")
            }
            Some(_) => Ok(()),
        }
    }

    /// Remove `path`, unless `stays` refuses at the very end.
    ///
    /// # Errors
    /// Why it stays.
    fn remove(
        &self,
        root: &TemporaryRoot,
        path: &Path,
        stays: impl Fn() -> Result<(), Stay>,
    ) -> Result<(), Stay> {
        // No session can publish a pointer meanwhile.
        let _activity = lock_session_activity(self.pointers).map_err(Stay::Needed)?;
        let confined = root
            .confine(path, PathIntent::Cleanup)
            .map_err(|error| Stay::Needed(error.to_string()))?;
        confined
            .revalidate()
            .map_err(|error| Stay::Needed(error.to_string()))?;
        if fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file()) {
            stays()?;
            return fs::remove_file(confined.path())
                .map_err(|error| Stay::Needed(error.to_string()));
        }
        #[cfg(test)]
        let registry = TEST_REGISTRY.with(|registry| registry.borrow().clone());
        #[cfg(not(test))]
        let registry: Option<PathBuf> = None;
        let mut last = Ok(());
        let removed = remove_session_tmpdir_if(confined.path(), registry.as_deref(), || {
            last = stays();
            last.is_ok()
        });
        match last {
            // It was old at the first look.
            Err(Stay::Quiet) if fs::symlink_metadata(path).is_ok() => Stay::needed(
                "something in it is new since the first look, which can be the end of a background job recorded for it",
            ),
            Err(stay) => Err(stay),
            Ok(()) => removed.map_err(Stay::Needed),
        }
    }
}

fn unread_pointer(pointer: &Path) -> String {
    format!(
        "whether a session lives can't be told from '{}'",
        pointer.display()
    )
}

impl Cleaned {
    /// What is told of the cleaning of `root`.
    fn lines(&self, root: &Path) -> Vec<String> {
        let root = on_one_line(&root.display());
        let mut lines = Vec::new();
        for (path, abandoned) in self.removed.iter().take(MAX_NAMES) {
            let path = on_one_line(&path.display());
            let what = if *abandoned {
                ", a session's setup that never finished"
            } else {
                ""
            };
            lines.push(format!("Removed '{path}'{what}."));
        }
        if let Some(more @ 1..) = self.removed.len().checked_sub(MAX_NAMES) {
            lines.push(format!("Removed {more} more in '{root}'."));
        }
        for (path, why) in self.kept.iter().take(MAX_NAMES) {
            let path = on_one_line(&path.display());
            lines.push(format!("Warning: kept '{path}': {}.", on_one_line(why)));
        }
        if let Some(more @ 1..) = self.kept.len().checked_sub(MAX_NAMES) {
            lines.push(format!("Warning: kept {more} more in '{root}'."));
        }
        if self.others > 0 {
            let others = self.others;
            lines.push(format!(
                "Warning: kept {others} old entries of other users in '{root}'."
            ));
        }
        if let Some(why) = &self.skipped {
            let why = on_one_line(why);
            lines.push(format!(
                "Warning: skipped '{root}', or the rest of it: {why}."
            ));
        }
        lines
    }
}

/// Pause after selecting an eligible directory but before taking the activity
/// lease. The marker is test-only and lives beside the pointer authority, not
/// inside the candidate whose age scan must remain stable.
fn test_pause_before_removal(pointer_root: &Path) -> bool {
    if env::var(TEST_PAUSE_BEFORE_REMOVAL).as_deref() != Ok("true") {
        return true;
    }
    let marker = pointer_root.join(TEST_REMOVAL_PAUSE_MARKER);
    if larch_adapters::write_confined_file(
        &marker,
        "paused\n",
        0o600,
        "cleanup removal test marker",
    )
    .is_err()
    {
        return false;
    }
    while fs::symlink_metadata(&marker).is_ok() {
        thread::sleep(TEST_PAUSE_INTERVAL);
    }
    true
}

fn cutoff(retention: u64) -> SystemTime {
    let duration = Duration::from_secs(retention.saturating_mul(SECONDS_PER_DAY));
    SystemTime::now()
        .checked_sub(duration)
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

fn older_than(metadata: &fs::Metadata, cutoff: SystemTime) -> bool {
    metadata.modified().is_ok_and(|modified| modified < cutoff)
}

/// What a bounded look into a directory finds.
enum Look {
    /// Nothing in it is newer than the cutoff.
    Old,
    Fresh,
    /// It may still be needed, for this reason.
    Unsure(String),
}

/// Look through `path` for what is newer than `cutoff`. Below it a lock that is
/// held makes it unsure, and so does a directory whose session setup is
/// `unfinished`: `TMPDIR` or the cache of a session may lie in `path`. With
/// `spare_git` a git repository does too: a clone with a name of larch's may be a
/// person's, and hold work.
fn look_into(
    path: &Path,
    cutoff: Option<SystemTime>,
    spare_git: bool,
    unfinished: &dyn Fn(&Path) -> bool,
) -> Look {
    look_through(path, cutoff, spare_git, unfinished)
        .unwrap_or_else(|error| Look::Unsure(format!("it can't be read: {error}")))
}

fn look_through(
    path: &Path,
    cutoff: Option<SystemTime>,
    spare_git: bool,
    unfinished: &dyn Fn(&Path) -> bool,
) -> Result<Look, io::Error> {
    let mut unsure = None;
    let mut pending = vec![path.to_path_buf()];
    let mut scanned = 0;
    while let Some(current) = pending.pop() {
        let below = current != path;
        scanned += 1;
        if scanned > MAX_ACTIVITY_ENTRIES {
            return Ok(Look::Unsure(format!(
                "more than {MAX_ACTIVITY_ENTRIES} entries are in it"
            )));
        }
        let metadata = fs::symlink_metadata(&current)?;
        if metadata.file_type().is_symlink() {
            unsure = Some("a symbolic link is in it");
        }
        if cutoff.is_some_and(|cutoff| !older_than(&metadata, cutoff)) {
            return Ok(Look::Fresh);
        }
        if below && may_be_held(&current, &metadata)? {
            unsure = Some("a lock that may be held is in it");
        }
        if !metadata.is_dir() {
            continue;
        }
        let mut names = BTreeSet::new();
        for child in fs::read_dir(&current)? {
            let child = child?;
            names.insert(child.file_name());
            pending.push(child.path());
        }
        let has = |name: &str| names.contains(std::ffi::OsStr::new(name));
        // A bare one has its parts side by side.
        if spare_git && (has(".git") || ["HEAD", "objects", "refs"].into_iter().all(has)) {
            unsure = Some("a git repository is in it");
        }
        if below && has(UNCOMMITTED_SESSION_SETUP_MARKER) && unfinished(&current) {
            unsure = Some("a session's setup below it isn't finished");
        }
    }
    Ok(unsure.map_or(Look::Old, |why| Look::Unsure(why.to_owned())))
}

/// Whether `path` is a lock that somebody may hold.
///
/// Sessions leave their lock files behind, so the name alone would keep nearly all
/// of them. Whether one is locked by `flock` can be asked. The other kind of larch's
/// lock files names its holder and is written when it is taken, so its age tells.
/// A directory that is a lock is held as long as it is there.
fn may_be_held(path: &Path, metadata: &fs::Metadata) -> Result<bool, io::Error> {
    let name = path.file_name().unwrap_or_default().as_encoded_bytes();
    if !name.ends_with(b".lock") || metadata.is_symlink() {
        return Ok(false);
    }
    if !metadata.is_file() {
        return Ok(true);
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)?;
    match file.try_lock_shared() {
        Ok(()) => Ok(false),
        Err(fs::TryLockError::WouldBlock) => Ok(true),
        Err(fs::TryLockError::Error(error)) => Err(error),
    }
}

fn matches_temporary_pattern(name: &str) -> bool {
    TMP_PATTERNS
        .iter()
        .any(|pattern| wildcard_match(pattern, name))
}

fn wildcard_match(pattern: &str, value: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    if !value.starts_with(first) {
        return false;
    }
    let mut remaining = &value[first.len()..];
    let mut trailing_star = pattern.ends_with('*');
    for part in parts {
        if part.is_empty() {
            continue;
        }
        let Some(index) = remaining.find(part) else {
            return false;
        };
        remaining = &remaining[index + part.len()..];
        trailing_star = false;
    }
    trailing_star || remaining.is_empty()
}

fn reap_design_links(cache_root: &Path) -> usize {
    let Some(root) = canonical_directory(cache_root) else {
        return 0;
    };
    let Ok(_activity_lock) = lock_session_activity(&root) else {
        return 0;
    };
    let Ok(root_guard) = TemporaryRoot::resolve(Some(&root)) else {
        return 0;
    };
    let Ok(entries) = fs::read_dir(root_guard.path()) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            is_design_pointer_name(&name)
        })
        .filter(|entry| {
            let path = entry.path();
            fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.file_type().is_symlink())
                && stale_design_link(&path)
                && root_guard.revalidate().is_ok()
                && fs::symlink_metadata(&path)
                    .is_ok_and(|metadata| metadata.file_type().is_symlink())
                && fs::remove_file(path).is_ok()
        })
        .count()
}

/// A design pointer is stale when its target is proven gone, or a verified env file
/// names a session directory that is.
///
/// The check intentionally happens again immediately before unlinking the
/// pointer. We never follow a target for removal; only the link itself can be
/// unlinked below the canonical cache root.
fn stale_design_link(path: &Path) -> bool {
    let target = match fs::canonicalize(path) {
        Ok(target) => target,
        Err(error) => return is_absent(&error),
    };
    let Some(tmpdir) =
        read_env_key(&target, "DESIGN_TMPDIR").or_else(|| read_env_key(&target, "SESSION_TMPDIR"))
    else {
        // An existing pointer whose contents cannot be validated may still
        // name a live session. Retain it; only a missing target is dangling.
        return false;
    };
    names_no_directory(&tmpdir)
}

fn reap_implement_pointers(cache_root: &Path) -> usize {
    let Some(root) = canonical_directory(cache_root) else {
        return 0;
    };
    let Ok(_activity_lock) = lock_session_activity(&root) else {
        return 0;
    };
    let Ok(root_guard) = TemporaryRoot::resolve(Some(&root)) else {
        return 0;
    };
    let Ok(entries) = fs::read_dir(root_guard.path()) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            is_implement_pointer_name(&name)
        })
        .filter(|entry| {
            let path = entry.path();
            let regular_file = fs::symlink_metadata(&path)
                .is_ok_and(|metadata| metadata.is_file() && !metadata.file_type().is_symlink());
            if !regular_file {
                return false;
            }
            let named = read_plain_key(&path, "IMPLEMENT_TMPDIR");
            let Ok(confined) = root_guard.confine(&path, PathIntent::Cleanup) else {
                return false;
            };
            !named.is_empty()
                && named.iter().all(|tmpdir| names_no_directory(tmpdir))
                && confined.revalidate().is_ok()
                && fs::remove_file(confined.path()).is_ok()
        })
        .count()
}

fn progress_cleanup(retention: u64) -> usize {
    let cache_home = progress_state::progress_cache_home(
        env::var_os("LARCH_TEST_CACHE_HOME").as_deref(),
        env::var_os("XDG_CACHE_HOME").as_deref(),
        env::var_os("HOME").as_deref(),
    );
    progress_state::cleanup_old_progress_files(&cache_home, retention)
}

#[cfg(test)]
mod tests {
    use super::{
        Cleaned, Cleaning, MAX_NAMES, cutoff, live_sessions, matches_temporary_pattern,
        read_env_key, reap_design_links, reap_implement_pointers, temporary_roots_of,
        temporary_roots_with, wildcard_match,
    };
    use larch_adapters::{
        SessionSetupOwner, SessionSetupOwnerObserver, SessionSetupOwnerProbe, TemporaryRoot,
        write_uncommitted_session_setup_marker,
    };
    use larch_core::{ProcessBirthIdentity, kv_text};
    use std::{
        fs,
        os::unix::fs::symlink,
        path::{Path, PathBuf},
        time::{Duration, SystemTime},
    };

    /// What the tests that run a cleanup rely on: it reaches the real `/tmp` only
    /// without a root of theirs (#9944). Nothing is swept here.
    #[test]
    fn a_tests_root_replaces_every_temporary_root() {
        let directory = tempfile::tempdir().expect("roots");
        let path = fs::canonicalize(directory.path()).expect("roots");
        let (test, tmpdir) = (path.join("test"), path.join("tmp"));
        for path in [&test, &tmpdir] {
            fs::create_dir(path).expect("root");
        }
        let given = |path: &std::path::Path| Some(path.as_os_str().to_owned());
        assert_eq!(
            temporary_roots_of(given(&test), given(&tmpdir)),
            [test.as_path()]
        );
        // One that isn't there stands for no other, and is named.
        assert_eq!(
            temporary_roots_of(given(&path.join("none")), given(&tmpdir)),
            [] as [std::path::PathBuf; 0]
        );
        let none = path.join("none");
        let (_, skipped) = temporary_roots_with(given(&none), None, &test);
        assert_eq!(skipped, [(none, "it is no directory".to_owned())]);
        let (roots, skipped) = temporary_roots_with(None, given(&tmpdir), &test);
        assert_eq!((roots, skipped), (vec![test, tmpdir], vec![]));
    }

    /// #10178: macOS has `/tmp` as a link to `private/tmp`. The place of `/tmp` is
    /// passed in, so the real one is never swept here.
    #[test]
    fn the_fixed_root_is_found_behind_its_own_link_and_no_other() {
        let directory = tempfile::tempdir().expect("roots");
        let top = fs::canonicalize(directory.path()).expect("roots");
        let (fixed, private) = (top.join("tmp"), top.join("private/tmp"));
        fs::create_dir_all(&private).expect("root");
        fs::create_dir(top.join("mine")).expect("root");
        let with = |tmpdir: Option<&Path>| {
            let tmpdir = tmpdir.map(|path| path.as_os_str().to_owned());
            let (roots, skipped) = temporary_roots_with(None, tmpdir, &fixed);
            let skipped: Vec<PathBuf> = skipped
                .into_iter()
                .map(|(path, why)| {
                    assert_ne!(why, "");
                    path
                })
                .collect();
            (roots, skipped)
        };
        for target in [Path::new("private/tmp"), &private] {
            symlink(target, &fixed).expect("link");
            for tmpdir in [None, Some(fixed.as_path()), Some(&private)] {
                assert_eq!(with(tmpdir), (vec![private.clone()], vec![]));
            }
            // One made with the link in its path is found, as Claude Code's.
            let below = fixed.join("below");
            fs::create_dir_all(&below).expect("root");
            assert_eq!(
                with(Some(&below)),
                (vec![private.clone(), private.join("below")], vec![])
            );
            fs::remove_file(&fixed).expect("link");
        }
        // Any other link is refused as before, and named.
        for target in ["mine", "private", "private/../mine", "nowhere"] {
            symlink(target, &fixed).expect("link");
            assert_eq!(with(None), (vec![], vec![fixed.clone()]), "{target}");
            fs::remove_file(&fixed).expect("link");
        }
        let link = top.join("link");
        symlink(&private, &link).expect("link");
        fs::create_dir(&fixed).expect("root");
        assert_eq!(with(Some(&link)), (vec![fixed.clone()], vec![link]));
        // So is a link in the place of what the fixed root leads to.
        fs::remove_dir(&fixed).expect("root");
        fs::rename(&private, top.join("moved")).expect("root");
        symlink(top.join("moved"), &private).expect("link");
        symlink("private/tmp", &fixed).expect("link");
        assert_eq!(with(None), (vec![], vec![fixed.clone()]));
    }

    /// Date all in `path` and it back.
    fn age_all(path: &Path) {
        if path.is_symlink() {
            use nix::sys::{stat, time::TimeSpec};
            let old = TimeSpec::new(1_700_000_000, 0);
            let link = stat::UtimensatFlags::NoFollowSymlink;
            stat::utimensat(nix::fcntl::AT_FDCWD, path, &old, &old, link).expect("date");
            return;
        }
        if path.is_dir() {
            for entry in fs::read_dir(path).expect("folder") {
                age_all(&entry.expect("entry").path());
            }
        }
        age(path);
    }

    /// The PIDs of owners of setups: one that is gone, and one that lives.
    const GONE: u32 = 41;
    const LIVES: u32 = 42;

    struct Owners;

    impl SessionSetupOwnerObserver for Owners {
        fn probe(&self, pid: u32) -> SessionSetupOwnerProbe {
            if pid == LIVES {
                SessionSetupOwnerProbe::Unverifiable
            } else {
                SessionSetupOwnerProbe::Missing
            }
        }
    }

    /// A temporary root, with a registry of jobs and pointers of sessions.
    struct Fixture {
        _directory: tempfile::TempDir,
        temporary: PathBuf,
        registry: PathBuf,
        pointers: PathBuf,
    }

    impl Fixture {
        /// `/tmp` is made up as macOS has it, behind its link.
        fn new() -> Self {
            let directory = tempfile::tempdir().expect("roots");
            let top = fs::canonicalize(directory.path()).expect("roots");
            let fixture = Self {
                _directory: directory,
                temporary: top.join("private/tmp"),
                registry: top.join("registry"),
                pointers: top.join("pointers"),
            };
            for path in [&fixture.temporary, &fixture.registry, &fixture.pointers] {
                fs::create_dir_all(path).expect("folder");
            }
            symlink("private/tmp", top.join("tmp")).expect("link");
            let (roots, _) = temporary_roots_with(None, None, &top.join("tmp"));
            assert_eq!(roots, [fixture.temporary.as_path()]);
            let registry = fixture.registry.clone();
            super::TEST_REGISTRY.with(|slot| *slot.borrow_mut() = Some(registry));
            work_in(|| Some(vec![PathBuf::from("/")]));
            fixture
        }

        /// A folder of the root with a file in a folder in it.
        fn made(&self, name: &str) -> PathBuf {
            let path = self.temporary.join(name);
            fs::create_dir_all(path.join("in")).expect("folder");
            fs::write(path.join("in/file"), "text").expect("file");
            path
        }

        /// One whose setup by the process `owner` isn't finished.
        fn setup(&self, name: &str, owner: u32) -> PathBuf {
            let path = self.made(name);
            let root = TemporaryRoot::resolve(Some(&self.temporary)).expect("root");
            let birth = ProcessBirthIdentity::Darwin {
                seconds: 1,
                microseconds: 2,
            };
            let owner = SessionSetupOwner::new(owner, "Mon Jan  1 00:00:00 2024", birth);
            write_uncommitted_session_setup_marker(&root, &path, &owner.expect("owner"))
                .expect("marker");
            path
        }

        /// The pointer of a session in `directory`, written as larch writes it.
        fn session(&self, pid: u32, directory: &Path) {
            let directory = directory.display().to_string();
            let text = kv_text(&[("IMPLEMENT_TMPDIR", directory.as_str())]).expect("pointer");
            let pointer = format!("current-implement-env-{pid}.sh");
            fs::write(self.pointers.join(pointer), text).expect("pointer");
        }

        fn clean_as(&self, user: u32) -> Cleaned {
            let cleaning = Cleaning {
                user,
                ..cleaning(&self.pointers, true)
            };
            cleaning.clean(&self.temporary)
        }

        /// What a cleaning tells, without the root's path.
        fn clean(&self) -> Vec<String> {
            let root = format!("{}/", self.temporary.display());
            let mut lines = self.clean_as(own()).lines(&self.temporary);
            for line in &mut lines {
                *line = line.replace(&root, "");
            }
            lines.sort();
            lines
        }
    }

    fn own() -> u32 {
        nix::unistd::geteuid().as_raw()
    }

    fn cleaning(pointers: &Path, temporary: bool) -> Cleaning<'_> {
        Cleaning {
            pointers,
            observer: &Owners,
            cutoff: cutoff(1),
            user: own(),
            temporary,
        }
    }

    /// What the kernel tells of the processes is tested in larch-adapters.
    fn work_in(places: impl FnMut() -> Option<Vec<PathBuf>> + 'static) {
        super::TEST_PLACES.with(|slot| *slot.borrow_mut() = Some(Box::new(places)));
    }

    /// #10178: what lies in a `/tmp` that no sweep has reached before. Of the old
    /// entries with a name of larch's, those that may be somebody's stay (#10567).
    #[test]
    fn a_sweep_behind_the_fixed_link_spares_what_may_be_in_use() {
        let fixture = Fixture::new();
        let made = |name: &str| fixture.made(name);
        // Larch's own, old and unused.
        for name in ["claude-implement-old", "larch-old", "larch-registry-x"] {
            made(name);
        }
        fs::write(fixture.temporary.join("larch-old.log"), "text").expect("file");
        // A background job is registered below this one.
        let row = format!("TMPDIR={}\n", made("larch-job").join("gone").display());
        fs::write(fixture.registry.join("run-step.env"), row).expect("row");
        // Others' folders, which no name of larch's covers.
        for name in ["claude-502", "implement-epic-locks.502", ".tmpAbc", "notes"] {
            made(name);
        }
        // Names of larch's on what may be a person's.
        fs::create_dir(made("larch-clone").join("in/.git")).expect("folder");
        fs::create_dir_all(made("larch-deep").join("1/2/3/4/5/6/.git")).expect("folder");
        fs::write(made("larch-worktree").join(".git"), "gitdir: /x").expect("file");
        for bare in ["larch-bare.git", "larch-mirrors/1/2/3/4/5/6/x.git"] {
            let bare = fixture.temporary.join(bare);
            for part in ["objects", "refs"] {
                fs::create_dir_all(bare.join(part)).expect("folder");
            }
            fs::write(bare.join("HEAD"), "ref: refs/heads/main").expect("file");
        }
        let below = made("larch-linked").join("1/2/3/4/5/6");
        fs::create_dir_all(&below).expect("folder");
        symlink("/nowhere", below.join("link")).expect("link");
        symlink(&fixture.registry, fixture.temporary.join("larch-link")).expect("link");
        // A lock can be held for as long as it likes, and isn't written to.
        let lock = "larch-codex-login-abc-probe-ada.lock";
        fs::write(fixture.temporary.join(lock), "").expect("file");
        let used = made("larch-used").join("in");
        age_all(&fixture.temporary);
        fs::write(made("larch-fresh").join("in/file"), "new").expect("file");
        age(&fixture.temporary.join("larch-fresh"));

        // With no list of the processes only the file goes.
        fs::write(fixture.temporary.join("larch-first.log"), "").expect("file");
        age(&fixture.temporary.join("larch-first.log"));
        work_in(|| None);
        fs::rename(
            fixture.temporary.join("larch-old.log"),
            fixture.temporary.join("notes.log"),
        )
        .expect("file");
        let before = names(&fixture.temporary);
        let told = fixture.clean();
        let untold = "Warning: kept 'larch-old': whether a process works in it can't be told.";
        assert!(told.contains(&untold.to_owned()), "{told:#?}");
        assert_eq!(names(&fixture.temporary).len(), before.len() - 1);
        fs::rename(
            fixture.temporary.join("notes.log"),
            fixture.temporary.join("larch-old.log"),
        )
        .expect("file");

        let works = used.clone();
        work_in(move || Some(vec![PathBuf::from("/"), works.clone()]));
        let mut told = fixture.clean();
        let job = told.iter().position(|line| line.contains("larch-job"));
        let job = told.remove(job.expect("the job's"));
        assert!(job.contains("run-step.env: "), "{job}");
        assert_eq!(
            told,
            [
                "Removed 'claude-implement-old'.",
                "Removed 'larch-old'.",
                "Removed 'larch-old.log'.",
                "Removed 'larch-registry-x'.",
                "Warning: kept 'larch-bare.git': a git repository is in it.",
                "Warning: kept 'larch-clone': a git repository is in it.",
                "Warning: kept 'larch-codex-login-abc-probe-ada.lock': it is a lock, and may be held.",
                "Warning: kept 'larch-deep': a git repository is in it.",
                "Warning: kept 'larch-linked': a symbolic link is in it.",
                "Warning: kept 'larch-mirrors': a git repository is in it.",
                "Warning: kept 'larch-used': a process works in it.",
                "Warning: kept 'larch-worktree': a git repository is in it.",
            ]
        );
        for name in ["larch-fresh", "larch-link", "larch-used", lock, "notes"] {
            assert!(
                names(&fixture.temporary).contains(&name.to_owned()),
                "{name}"
            );
        }
        // The process ended, so its folder goes.
        work_in(|| Some(vec![PathBuf::from("/")]));
        assert_eq!(fixture.clean()[0], "Removed 'larch-used'.");
        assert!(!used.exists());
    }

    /// #10567: a process may come while another folder is removed, or the
    /// registry of the jobs is waited for. No answer is kept, so its age counts
    /// from the beginning of a scan, and the last one is right before the removal.
    #[test]
    fn a_process_that_comes_after_the_first_look_keeps_its_folder() {
        let fixture = Fixture::new();
        let folder = fixture.made("larch-late");
        age_all(&folder);
        let (asked, late) = (std::rc::Rc::new(std::cell::Cell::new(0)), folder.clone());
        let asks = std::rc::Rc::clone(&asked);
        work_in(move || {
            asks.set(asks.get() + 1);
            Some(if asks.get() == 1 {
                Vec::new()
            } else {
                vec![late.clone()]
            })
        });
        assert_eq!(
            fixture.clean(),
            ["Warning: kept 'larch-late': a process works in it."]
        );
        assert!(folder.is_dir());
        assert_eq!(asked.get(), 2);
    }

    /// #10403: the end of a job that died is written into its old folder, right
    /// before the last look. That it stays is told.
    #[test]
    fn a_folder_that_is_written_to_after_the_first_look_stays_and_is_named() {
        let fixture = Fixture::new();
        let folder = fixture.made("larch-job");
        age_all(&folder);
        let result = folder.join("result.env");
        work_in(move || {
            fs::write(&result, "BGJOB_RC=143").expect("result");
            Some(Vec::new())
        });
        let told = fixture.clean();
        assert_eq!(told.len(), 1, "{told:?}");
        let why = "Warning: kept 'larch-job': something in it is new since the first look, ";
        assert!(told[0].starts_with(why), "{told:?}");
        assert!(folder.is_dir());
        // From now on it is a new one, of which nothing is told.
        assert_eq!(fixture.clean(), [""; 0]);
    }

    /// #10403: `TMPDIR` or the cache of a session can lie in an old folder.
    #[test]
    fn a_held_lock_and_an_unfinished_setup_are_found_at_every_depth() {
        let fixture = Fixture::new();
        let deep = "1/2/3/4/5/6";
        let below = |name: &str| {
            let path = fixture.made(name).join(deep);
            fs::create_dir_all(&path).expect("folder");
            path
        };
        let mut held = Vec::new();
        for (name, lock) in [("larch-held", "x.lock"), ("larch-held-too", ".lock")] {
            let file = fs::File::create(below(name).join(lock)).expect("lock");
            file.lock().expect("lock");
            held.push(file);
        }
        fs::create_dir(below("larch-made").join("x.lock")).expect("lock");
        // What an ended session leaves.
        fs::write(below("larch-free").join("x.lock"), "").expect("lock");
        below("larch-setup");
        fixture.setup(&format!("larch-setup/{deep}/claude-implement-x"), LIVES);
        below("larch-setup-gone");
        fixture.setup(&format!("larch-setup-gone/{deep}/claude-implement-x"), GONE);
        age_all(&fixture.temporary);
        assert_eq!(
            fixture.clean(),
            [
                "Removed 'larch-free'.",
                "Removed 'larch-setup-gone'.",
                "Warning: kept 'larch-held': a lock that may be held is in it.",
                "Warning: kept 'larch-held-too': a lock that may be held is in it.",
                "Warning: kept 'larch-made': a lock that may be held is in it.",
                "Warning: kept 'larch-setup': a session's setup below it isn't finished.",
            ]
        );
        // The sessions' cache is looked through as deep.
        let cached = fixture.registry.with_file_name("cache");
        fs::rename(&fixture.temporary, &cached).expect("folder");
        let cleaned = cleaning(&fixture.pointers, false).clean(&cached);
        assert_eq!((cleaned.removed.len(), cleaned.kept.len()), (0, 4));
        drop(held);
        let cleaned = cleaning(&fixture.pointers, false).clean(&cached);
        assert_eq!((cleaned.removed.len(), cleaned.kept.len()), (2, 2));
    }

    /// #10403: a path that can't be looked up may be a living session's.
    #[test]
    fn a_pointer_goes_only_when_what_it_names_is_proven_gone() {
        let fixture = Fixture::new();
        let looped = fixture.registry.join("loop");
        symlink(&looped, &looped).expect("link");
        let file = fixture.registry.join("file");
        fs::write(&file, "").expect("file");
        // The first two can't be told, the others are gone.
        let named = [
            looped.join("session"),
            PathBuf::from("session"),
            fixture.registry.join("none"),
            file.join("session"),
        ];
        for (pid, directory) in (1..).zip(&named) {
            fixture.session(pid, directory);
            let source = fixture.registry.join(format!("design-{pid}.env"));
            let text = format!("export DESIGN_TMPDIR={}\n", directory.display());
            fs::write(&source, text).expect("design environment");
            let pointer = format!("current-design-env-{pid}.sh");
            symlink(&source, fixture.pointers.join(pointer)).expect("pointer");
        }
        let design = |name: &str| {
            fixture
                .pointers
                .join(format!("current-design-env-{name}.sh"))
        };
        symlink(&looped, design("loop")).expect("pointer");
        symlink(fixture.registry.join("none"), design("none")).expect("pointer");
        assert_eq!(reap_implement_pointers(&fixture.pointers), 2);
        assert_eq!(reap_design_links(&fixture.pointers), 3);
        assert_eq!(
            names(&fixture.pointers)
                .into_iter()
                .filter(|name| !name.starts_with('.'))
                .collect::<Vec<_>>(),
            [
                "current-design-env-1.sh",
                "current-design-env-2.sh",
                "current-design-env-loop.sh",
                "current-implement-env-1.sh",
                "current-implement-env-2.sh",
            ]
        );
    }

    /// #10403: such a value tells no directory, so all stays that it may protect.
    #[test]
    fn an_empty_or_relative_value_makes_a_pointer_unreadable() {
        for value in ["", "session"] {
            for (name, key) in [
                ("current-implement-env-1.sh", "IMPLEMENT_TMPDIR"),
                ("current-design-env-1.sh", "DESIGN_TMPDIR"),
                (
                    "current-complete-umbrella-1.env",
                    "COMPLETE_UMBRELLA_TMPDIR",
                ),
            ] {
                let fixture = Fixture::new();
                age_all(&fixture.made("larch-old"));
                let pointer = fixture.pointers.join(name);
                fs::write(&pointer, format!("{key}={value}\n")).expect("pointer");
                assert_eq!(live_sessions(&fixture.pointers), Err(pointer.clone()));
                assert_eq!(fixture.clean_as(own()).removed, []);
                assert!(pointer.is_file());
            }
        }
    }

    /// #10567: the writer takes any existing folder, by any path to it.
    #[test]
    fn a_session_is_found_behind_a_link_and_by_an_unusual_name() {
        let fixture = Fixture::new();
        let linked = fixture.temporary.join("alias");
        symlink(fixture.made("larch-linked-to"), &linked).expect("link");
        fixture.session(1, &linked);
        let mut kept = vec!["larch-linked-to".to_owned()];
        let odd = [r"in\box", "it's", "a b", "\"x\"", "$HOME", "#x "];
        for (pid, name) in (2..).zip(odd) {
            let outer = format!("larch-outer-{pid}");
            let session = fixture.made(&outer).join(name);
            fs::create_dir(&session).expect("folder");
            fixture.session(pid, &session);
            kept.push(outer);
        }
        age_all(&fixture.temporary);
        let why = "a session's pointer names it, or a directory in it";
        kept.sort();
        let kept: Vec<_> = kept
            .iter()
            .map(|name| format!("Warning: kept '{name}': {why}."))
            .collect();
        assert_eq!(fixture.clean(), kept);
        // The pointers of living sessions stay too.
        assert_eq!(reap_implement_pointers(&fixture.pointers), 0);
        fs::remove_dir_all(fixture.temporary.join("larch-outer-2")).expect("folder");
        assert_eq!(reap_implement_pointers(&fixture.pointers), 1);
    }

    /// #10567: an abandoned setup goes at any age and by any name, but only past
    /// the checks of the sweep, which leaves an unfinished one alone.
    #[test]
    fn a_setup_goes_once_its_owner_is_gone_and_nobody_else_needs_it() {
        let fixture = Fixture::new();
        fixture.setup("abandoned", GONE);
        age_all(&fixture.setup("larch-abandoned", GONE));
        fs::create_dir(fixture.setup("cloned", GONE).join("in/.git")).expect("folder");
        let used = fixture.setup("used", GONE);
        work_in(move || Some(vec![used.clone()]));
        fixture.session(1, &fixture.setup("named", GONE));
        age_all(&fixture.setup("larch-unfinished", LIVES));
        fixture.setup("larch-unfinished-new", LIVES);
        let garbled = fixture.setup("larch-garbled", LIVES);
        fs::write(
            garbled.join(larch_adapters::UNCOMMITTED_SESSION_SETUP_MARKER),
            "?",
        )
        .expect("marker");
        age_all(&garbled);

        // Another user's stay, and none of their names is told.
        let before = names(&fixture.temporary);
        let others = fixture.clean_as(own() + 1);
        assert_eq!((others.removed.len(), others.kept.len()), (0, 0));
        assert_eq!(
            others.lines(Path::new("/x")),
            ["Warning: kept 7 old entries of other users in '/x'."]
        );
        assert_eq!(names(&fixture.temporary), before);

        let unfinished = "a session's setup in it isn't finished, and isn't known to have ended";
        assert_eq!(
            fixture.clean(),
            [
                "Removed 'abandoned', a session's setup that never finished.".to_owned(),
                "Removed 'larch-abandoned', a session's setup that never finished.".to_owned(),
                "Warning: kept 'cloned': a git repository is in it.".to_owned(),
                format!("Warning: kept 'larch-garbled': {unfinished}."),
                format!("Warning: kept 'larch-unfinished': {unfinished}."),
                "Warning: kept 'named': a session's pointer names it, or a directory in it."
                    .to_owned(),
                "Warning: kept 'used': a process works in it.".to_owned(),
            ]
        );
    }

    #[test]
    fn what_is_told_of_a_root_is_bounded_and_names_a_root_that_vanished() {
        let fixture = Fixture::new();
        for number in 0..=MAX_NAMES {
            age_all(&fixture.made(&format!("larch-{number}")));
        }
        let told = fixture.clean();
        assert_eq!(told.len(), MAX_NAMES + 1);
        let root = fixture.temporary.display();
        assert_eq!(told[MAX_NAMES], format!("Removed 1 more in '{root}'."));

        fixture.made("larch-x");
        age_all(&fixture.temporary);
        let (moved, gone) = (fixture.temporary.clone(), fixture.registry.join("moved"));
        work_in(move || {
            let _ = fs::rename(&moved, &gone);
            Some(Vec::new())
        });
        let told = fixture.clean();
        assert!(
            told[0].starts_with(&format!("Warning: skipped '{root}'")),
            "{told:?}"
        );
        assert!(fixture.registry.join("moved/larch-x").is_dir());
        let told = fixture.clean();
        assert!(
            told[0].starts_with(&format!("Warning: skipped '{root}'")),
            "{told:?}"
        );
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(folder)
            .expect("folder")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .into_string()
                    .expect("name")
            })
            .collect();
        names.sort();
        names
    }

    fn age(path: &std::path::Path) {
        let old = SystemTime::now()
            .checked_sub(Duration::from_hours(240))
            .expect("old timestamp");
        fs::File::open(path)
            .expect("open stale fixture")
            .set_times(fs::FileTimes::new().set_modified(old))
            .expect("age stale fixture");
    }

    #[test]
    fn temporary_pattern_matcher_covers_literal_and_wildcard_forms() {
        assert!(matches_temporary_pattern("claude-implement-123"));
        assert!(matches_temporary_pattern("issue-77-design-comment.md"));
        assert!(!matches_temporary_pattern("unrelated"));
        assert!(wildcard_match(
            "commit-msg-*-review.txt",
            "commit-msg-42-review.txt"
        ));
    }

    #[cfg(unix)]
    #[test]
    fn implement_pointer_symlink_is_never_reaped() {
        let root = tempfile::tempdir().expect("cache root");
        let target = root.path().join("outside.env");
        fs::write(&target, "IMPLEMENT_TMPDIR=/missing\n").expect("pointer target");
        let link = root.path().join("current-implement-env-42.sh");
        std::os::unix::fs::symlink(&target, &link).expect("pointer link");

        assert_eq!(reap_implement_pointers(root.path()), 0);
        assert!(link.is_symlink());
        assert!(target.is_file());
    }

    #[test]
    fn stale_regular_implement_pointer_is_reaped() {
        let root = tempfile::tempdir().expect("cache root");
        let pointer = root.path().join("current-implement-env-42.sh");
        fs::write(&pointer, "IMPLEMENT_TMPDIR=/missing\n").expect("stale pointer");

        assert_eq!(reap_implement_pointers(root.path()), 1);
        assert!(!pointer.exists());
    }

    #[test]
    fn stale_cache_and_temporary_entries_are_removed_but_recent_activity_is_kept() {
        let root = tempfile::tempdir().expect("cleanup root");
        let registry = root.path().join("registry");
        fs::create_dir(&registry).expect("registry");
        super::TEST_REGISTRY.with(|slot| *slot.borrow_mut() = Some(registry));
        let cache = root.path().join("cache");
        let stale_cache = cache.join("stale-cache");
        let fresh_child = cache.join("recent-activity/child.txt");
        let temporary = root.path().join("temporary");
        let stale_tmp = temporary.join("larch-stale");
        fs::create_dir_all(&stale_cache).expect("stale cache");
        fs::create_dir_all(fresh_child.parent().expect("fresh parent")).expect("fresh cache");
        fs::write(&fresh_child, "fresh\n").expect("fresh child");
        fs::create_dir_all(&stale_tmp).expect("stale temp");
        age(&stale_cache);
        age(fresh_child.parent().expect("fresh parent"));
        age(&stale_tmp);

        assert_eq!(cleaning(&cache, false).clean(&cache).removed.len(), 1);
        assert!(!stale_cache.exists());
        assert!(fresh_child.is_file());
        assert_eq!(cleaning(&cache, true).clean(&temporary).removed.len(), 1);
        assert!(!stale_tmp.exists());
    }

    #[test]
    fn unreadable_current_pointer_fails_closed_for_age_cleanup() {
        let root = tempfile::tempdir().expect("cleanup root");
        let cache = root.path().join("cache");
        let stale = cache.join("stale");
        fs::create_dir_all(&stale).expect("stale cache");
        age(&stale);
        fs::write(
            cache.join("current-implement-env-42.sh"),
            "not an environment file\n",
        )
        .expect("unreadable pointer fixture");

        let cleaned = cleaning(&cache, false).clean(&cache);
        assert_eq!(cleaned.removed, []);
        let told = cleaned.lines(&cache).join("\n");
        for named in [&cache, &cache.join("current-implement-env-42.sh")] {
            assert!(told.contains(&*named.to_string_lossy()), "{told}");
        }
        assert!(stale.is_dir());
    }

    #[test]
    fn complete_umbrella_pointer_keeps_its_recovery_tmpdir() {
        let root = tempfile::tempdir().expect("cleanup root");
        let cache = root.path().join("cache");
        let live = cache.join("complete-umbrella-session");
        fs::create_dir_all(&live).expect("live session");
        age(&live);
        let pointer = cache.join("current-complete-umbrella-42.env");
        fs::write(
            &pointer,
            format!("COMPLETE_UMBRELLA_TMPDIR={}\n", live.display()),
        )
        .expect("complete-umbrella pointer");
        assert_eq!(
            read_env_key(&pointer, "COMPLETE_UMBRELLA_TMPDIR"),
            Some(live.display().to_string())
        );

        let real = fs::canonicalize(&live).expect("live session");
        assert_eq!(live_sessions(&cache), Ok([real].into()));
        assert_eq!(cleaning(&cache, false).clean(&cache).removed, []);
        assert!(live.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn legacy_design_pointer_keeps_its_live_session_out_of_cleanup() {
        let root = tempfile::tempdir().expect("cleanup root");
        let cache = root.path().join("cache");
        let live = cache.join("live-design-session");
        fs::create_dir_all(&live).expect("live session");
        age(&live);
        let source = cache.join("design.env");
        fs::write(
            &source,
            format!("export DESIGN_TMPDIR={}\n", live.display()),
        )
        .expect("design environment");
        let pointer = cache.join("current-design-env.sh");
        std::os::unix::fs::symlink(&source, &pointer).expect("legacy design pointer");

        let real = fs::canonicalize(&live).expect("live session");
        assert_eq!(live_sessions(&cache), Ok([real].into()));
        assert_eq!(cleaning(&cache, false).clean(&cache).removed, []);
        assert!(live.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn dangling_design_links_are_reaped_and_quoted_live_targets_are_retained() {
        let root = tempfile::tempdir().expect("cleanup root");
        let cache = root.path().join("cache");
        fs::create_dir(&cache).expect("cache root");
        let missing_target = cache.join("design-missing.env");
        fs::write(&missing_target, "export DESIGN_TMPDIR=/missing\n").expect("missing target");
        let missing_link = cache.join("current-design-env-missing.sh");
        std::os::unix::fs::symlink(&missing_target, &missing_link).expect("missing link");
        let live = root.path().join("live design");
        fs::create_dir(&live).expect("live design");
        let live_target = cache.join("design-live.env");
        fs::write(
            &live_target,
            format!("export SESSION_TMPDIR='{}'\n", live.display()),
        )
        .expect("live target");
        let live_link = cache.join("current-design-env-live.sh");
        std::os::unix::fs::symlink(&live_target, &live_link).expect("live link");

        assert_eq!(reap_design_links(&cache), 1);
        assert!(!missing_link.exists());
        assert!(live_link.is_symlink());
    }
}
