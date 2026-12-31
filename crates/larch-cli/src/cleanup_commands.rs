//! Safe compatibility owner for `cleanup run`.
//!
//! Cleanup deliberately treats every filesystem entry as hostile.  The only
//! recursive removals are direct children of canonical session roots, after a
//! fresh containment/symlink check and a bounded activity scan.  Active
//! session pointers are collected before the sweep so an old top-level mtime
//! cannot erase a live run.

use crate::child_process::run_host_utility;
use larch_adapters::{
    PathIntent, SessionSetupOwnerObserver, SessionSetupOwnerProbe, SystemProcessIdentityHost,
    TemporaryRoot, lock_session_activity, probe_working_directories, progress_state, read_utf8,
    recover_uncommitted_session_setups, remove_session_tmpdir,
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
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
    process::ExitCode,
    thread,
    time::{Duration, Instant, SystemTime},
};

const DEFAULT_RETENTION_DAYS: u64 = 7;
const SECONDS_PER_DAY: u64 = 86_400;
const MAX_ACTIVITY_ENTRIES: usize = 10_000;
/// The most entries that a sweep names as kept.
const MAX_KEPT_NAMES: usize = 20;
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
    let active = active_session_directories(&pointer_root);
    if active.uncertain {
        eprintln!(
            "Warning: a live session pointer could not be validated; skipping age-based cleanup."
        );
    }
    let cache_removed = recover_uncommitted_setups(&cache_root)
        + sweep_cache_root(&cache_root, &pointer_root, retention, &active);
    println!("CACHE_REMOVED={cache_removed}");

    let tmp_removed = temporary_roots()
        .iter()
        .map(|root| {
            recover_uncommitted_setups(root)
                + sweep_temporary_root(root, &pointer_root, retention, &active)
        })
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
        return (
            canonical_directory(&PathBuf::from(root))
                .into_iter()
                .collect(),
            Vec::new(),
        );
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

fn recover_uncommitted_setups(path: &Path) -> usize {
    let Some(root) = canonical_directory(path) else {
        return 0;
    };
    let Ok(root) = TemporaryRoot::resolve(Some(&root)) else {
        return 0;
    };
    let observer = SystemSetupOwnerObserver {
        host: SystemProcessIdentityHost::new(),
    };
    recover_uncommitted_session_setups(&root, &observer)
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

#[derive(Default)]
struct ActiveSessions {
    directories: BTreeSet<PathBuf>,
    uncertain: bool,
}

fn active_session_directories(cache_root: &Path) -> ActiveSessions {
    let mut active = ActiveSessions::default();
    for key in ["IMPLEMENT_TMPDIR", "DESIGN_TMPDIR", "SESSION_TMPDIR"] {
        if let Some(value) = env::var_os(key).filter(|value| !value.is_empty()) {
            add_active_path(&mut active.directories, Path::new(&value));
        }
    }
    let Ok(entries) = fs::read_dir(cache_root) else {
        if cache_root.exists() {
            active.uncertain = true;
        }
        return active;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let path = entry.path();
        if is_design_pointer_name(&name) {
            match fs::canonicalize(&path) {
                Ok(target) => match read_env_key(&target, "DESIGN_TMPDIR")
                    .or_else(|| read_env_key(&target, "SESSION_TMPDIR"))
                {
                    Some(value) => add_active_path(&mut active.directories, Path::new(&value)),
                    None => active.uncertain = true,
                },
                Err(error) if error.kind() != io::ErrorKind::NotFound => active.uncertain = true,
                Err(_) => {}
            }
        } else if name.starts_with("current-implement-env-") && name.ends_with(".sh") {
            match read_env_key(&path, "IMPLEMENT_TMPDIR") {
                Some(value) => add_active_path(&mut active.directories, Path::new(&value)),
                None => active.uncertain = true,
            }
        } else if is_complete_umbrella_pointer_name(&name) {
            match read_env_key(&path, "COMPLETE_UMBRELLA_TMPDIR") {
                Some(value) => add_active_path(&mut active.directories, Path::new(&value)),
                None => active.uncertain = true,
            }
        }
    }
    active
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

fn add_active_path(active: &mut BTreeSet<PathBuf>, path: &Path) {
    if let Some(path) = canonical_directory(path) {
        active.insert(path);
    }
}

fn read_env_key(path: &Path, key: &str) -> Option<String> {
    let path = absolute_path(path)?;
    let parent = path.parent()?;
    let file_name = path.file_name()?;
    let root = TemporaryRoot::resolve(Some(parent)).ok()?;
    let confined = root.confine(file_name, PathIntent::Read).ok()?;
    let text = read_utf8(&confined).ok()?;
    text.lines().find_map(|line| {
        parse_allowlisted_env_line(line, &[key], Some(KeyPolicy::Environment), true)
            .map(|(_key, value)| value)
    })
}

fn sweep_cache_root(
    root: &Path,
    pointer_root: &Path,
    retention: u64,
    active: &ActiveSessions,
) -> usize {
    sweep_root(
        root,
        pointer_root,
        retention,
        active,
        |_| true,
        None,
        "cache cleanup",
    )
    .removed
}

fn sweep_temporary_root(
    root: &Path,
    pointer_root: &Path,
    retention: u64,
    active: &ActiveSessions,
) -> usize {
    let user = nix::unistd::geteuid().as_raw();
    let swept = swept_temporary_root(root, pointer_root, retention, active, user);
    for (path, why) in swept.kept.iter().take(MAX_KEPT_NAMES) {
        eprintln!(
            "Warning: kept '{}': {}.",
            on_one_line(&path.display()),
            on_one_line(why)
        );
    }
    if let Some(more @ 1..) = swept.kept.len().checked_sub(MAX_KEPT_NAMES) {
        eprintln!(
            "Warning: kept {more} more in '{}'.",
            on_one_line(&root.display())
        );
    }
    swept.removed
}

/// [`sweep_temporary_root`] of what belongs to `user`.
fn swept_temporary_root(
    root: &Path,
    pointer_root: &Path,
    retention: u64,
    active: &ActiveSessions,
    user: u32,
) -> Swept {
    sweep_root(
        root,
        pointer_root,
        retention,
        active,
        matches_temporary_pattern,
        Some(user),
        "tmp-root cleanup",
    )
}

/// What a sweep of one root did.
#[derive(Default)]
struct Swept {
    removed: usize,
    /// Old entries with a name of larch's that may still be somebody's, and why.
    kept: Vec<(PathBuf, String)>,
}

#[cfg(test)]
thread_local! {
    /// Where this test says that processes work, in place of the machine's.
    static TEST_PLACES: std::cell::RefCell<Option<Result<Vec<PathBuf>, ()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Where all processes work, this one too, or `None` when that can't be told.
fn working_directories() -> Option<Vec<PathBuf>> {
    #[cfg(test)]
    if let Some(places) = TEST_PLACES.with(|places| places.borrow().clone()) {
        return places.ok();
    }
    let mut places = probe_working_directories()?;
    places.extend(env::current_dir());
    Some(places)
}

/// Where the processes work, as last read.
#[derive(Default)]
struct Workplaces {
    read: Option<Instant>,
    /// `None` when they can't be told.
    places: Option<Vec<PathBuf>>,
}

impl Workplaces {
    /// Why the directory `path` may be in use by a process: one works in it, or
    /// that can't be told. A sweep can take minutes, so an answer counts for a
    /// second.
    fn use_of(&mut self, path: &Path) -> Option<&'static str> {
        if self
            .read
            .is_none_or(|read| read.elapsed() >= Duration::from_secs(1))
        {
            // Counted from the start of the scan, which can take longer.
            self.read = Some(Instant::now());
            self.places = working_directories();
        }
        let Some(places) = &self.places else {
            return Some("whether a process works in it can't be told");
        };
        let used = places.iter().any(|place| place.starts_with(path));
        used.then_some("a process works in it")
    }
}

/// Sweep `root`: a temporary one of what belongs to `user`, or the cache.
fn sweep_root(
    root: &Path,
    pointer_root: &Path,
    retention: u64,
    active: &ActiveSessions,
    accepted: impl Fn(&str) -> bool,
    user: Option<u32>,
    label: &str,
) -> Swept {
    let temporary = user.is_some();
    let mut swept = Swept::default();
    if active.uncertain {
        return swept;
    }
    let Some(canonical_root) = canonical_directory(root) else {
        return swept;
    };
    let Ok(root_guard) = TemporaryRoot::resolve(Some(&canonical_root)) else {
        eprintln!(
            "Warning: failed to validate '{root}'; skipping {label}.",
            root = root.display()
        );
        return swept;
    };
    let Ok(entries) = fs::read_dir(root_guard.path()) else {
        eprintln!(
            "Warning: failed to enumerate '{}'; skipping {label}.",
            root_guard.path().display()
        );
        return swept;
    };
    let cutoff = cutoff(retention);
    let mut workplaces = Workplaces::default();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if !accepted(&name.to_string_lossy()) || active_contains(active, &path) {
            continue;
        }
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.file_type().is_symlink() || !(metadata.is_file() || metadata.is_dir()) {
            continue;
        }
        if metadata.is_file() && !temporary {
            continue;
        }
        if !older_than(&metadata, cutoff) {
            continue;
        }
        if user.is_some_and(|user| metadata.uid() != user) {
            let why = "it belongs to another user".to_owned();
            swept.kept.push((path, why));
            continue;
        }
        if metadata.is_dir() {
            match look_into(&path, cutoff, temporary) {
                Look::Old => {}
                Look::Fresh => continue,
                Look::Unsure(why) => {
                    swept.kept.push((path, why));
                    continue;
                }
            }
        }
        if !test_pause_before_removal(pointer_root) {
            continue;
        }
        let Ok(_activity_lock) = lock_session_activity(pointer_root) else {
            continue;
        };
        let active = active_session_directories(pointer_root);
        if active.uncertain || active_contains(&active, &path) {
            continue;
        }
        if root_guard.revalidate().is_err() {
            continue;
        }
        let Ok(refreshed_metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if refreshed_metadata.file_type().is_symlink()
            || !(refreshed_metadata.is_file() || refreshed_metadata.is_dir())
            || (refreshed_metadata.is_file() && !temporary)
            || !older_than(&refreshed_metadata, cutoff)
            || user.is_some_and(|user| refreshed_metadata.uid() != user)
            || (refreshed_metadata.is_dir()
                && !matches!(look_into(&path, cutoff, temporary), Look::Old))
        {
            continue;
        }
        if temporary
            && refreshed_metadata.is_dir()
            && let Some(why) = workplaces.use_of(&path)
        {
            swept.kept.push((path, why.to_owned()));
            continue;
        }
        let Ok(confined) = root_guard.confine(&path, PathIntent::Cleanup) else {
            continue;
        };
        if confined.revalidate().is_err() {
            continue;
        }
        swept.remove(confined.path(), refreshed_metadata.is_dir());
    }
    swept
}

impl Swept {
    fn remove(&mut self, path: &Path, directory: bool) {
        let removed = if directory {
            remove_directory(path)
        } else {
            fs::remove_file(path).map_err(|error| error.to_string())
        };
        match removed {
            Ok(()) if fs::symlink_metadata(path).is_err() => self.removed += 1,
            Ok(()) => {}
            Err(why) => self.kept.push((path.to_owned(), why)),
        }
    }
}

#[cfg(test)]
thread_local! {
    /// The job registry of this test. The tests of one process share its
    /// environment, and none may write to the home there.
    static TEST_REGISTRY: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

fn remove_directory(directory: &Path) -> Result<(), String> {
    #[cfg(test)]
    if let Some(registry) = TEST_REGISTRY.with(|registry| registry.borrow().clone()) {
        return larch_adapters::remove_session_tmpdir_in(directory, &registry);
    }
    remove_session_tmpdir(directory)
}

/// Whether `path` is the directory of a live session, or has one below it.
fn active_contains(active: &ActiveSessions, path: &Path) -> bool {
    if !fs::metadata(path).is_ok_and(|metadata| metadata.is_dir()) {
        return false;
    }
    canonical_directory(path).is_none_or(|path| {
        active
            .directories
            .iter()
            .any(|live| live.starts_with(&path))
    })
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

/// Look into `path`, five levels deep. With `temporary` it is looked through
/// whole, and a git repository makes it unsure: a clone with a name of larch's
/// may be a person's, and hold work.
fn look_into(path: &Path, cutoff: SystemTime, temporary: bool) -> Look {
    look_through(path, cutoff, temporary)
        .unwrap_or_else(|error| Look::Unsure(format!("it can't be read: {error}")))
}

fn look_through(path: &Path, cutoff: SystemTime, temporary: bool) -> Result<Look, io::Error> {
    let mut unsure = None;
    let mut pending = vec![(path.to_path_buf(), 0_usize)];
    let mut scanned = 0;
    while let Some((current, depth)) = pending.pop() {
        scanned += 1;
        if scanned > MAX_ACTIVITY_ENTRIES {
            return Ok(Look::Unsure(format!(
                "more than {MAX_ACTIVITY_ENTRIES} entries are in it"
            )));
        }
        let metadata = fs::symlink_metadata(&current)?;
        if metadata.file_type().is_symlink() {
            unsure = Some("a symbolic link is in it");
        } else if temporary && current.file_name().is_some_and(|name| name == ".git") {
            unsure = Some("a git repository is in it");
        }
        if metadata.modified().is_ok_and(|modified| modified >= cutoff) {
            return Ok(Look::Fresh);
        }
        if !metadata.is_dir() || (depth == 5 && !temporary) {
            continue;
        }
        for child in fs::read_dir(&current)? {
            pending.push((child?.path(), depth + 1));
        }
    }
    Ok(unsure.map_or(Look::Old, |why| Look::Unsure(why.to_owned())))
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

/// A design pointer is stale when its target vanished or a verified env file
/// names a session directory that no longer exists.
///
/// The check intentionally happens again immediately before unlinking the
/// pointer. We never follow a target for removal; only the link itself can be
/// unlinked below the canonical cache root.
fn stale_design_link(path: &Path) -> bool {
    let Ok(target) = fs::canonicalize(path) else {
        return true;
    };
    let Some(tmpdir) =
        read_env_key(&target, "DESIGN_TMPDIR").or_else(|| read_env_key(&target, "SESSION_TMPDIR"))
    else {
        // An existing pointer whose contents cannot be validated may still
        // name a live session. Retain it; only a missing target is dangling.
        return false;
    };
    canonical_directory(Path::new(&tmpdir)).is_none()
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
            name.starts_with("current-implement-env-") && name.ends_with(".sh")
        })
        .filter(|entry| {
            let path = entry.path();
            let regular_file = fs::symlink_metadata(&path)
                .is_ok_and(|metadata| metadata.is_file() && !metadata.file_type().is_symlink());
            let Some(tmpdir) = regular_file
                .then(|| read_env_key(&path, "IMPLEMENT_TMPDIR"))
                .flatten()
            else {
                return false;
            };
            let Ok(confined) = root_guard.confine(&path, PathIntent::Cleanup) else {
                return false;
            };
            !Path::new(&tmpdir).is_dir()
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
        ActiveSessions, active_session_directories, matches_temporary_pattern, read_env_key,
        reap_design_links, reap_implement_pointers, sweep_cache_root, sweep_temporary_root,
        swept_temporary_root, temporary_roots_of, temporary_roots_with, wildcard_match,
    };
    use std::{
        collections::BTreeMap,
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
        // One that isn't there stands for no other.
        assert_eq!(
            temporary_roots_of(given(&path.join("none")), given(&tmpdir)),
            [] as [std::path::PathBuf; 0]
        );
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

    /// #10178: what lies in a `/tmp` that no sweep has reached before. Of the old
    /// entries with a name of larch's, those that may be somebody's stay.
    #[test]
    fn a_sweep_behind_the_fixed_link_spares_what_may_be_in_use() {
        let directory = tempfile::tempdir().expect("roots");
        let top = fs::canonicalize(directory.path()).expect("roots");
        let (fixed, temporary) = (top.join("tmp"), top.join("private/tmp"));
        let (registry, pointers) = (top.join("registry"), top.join("pointers"));
        for path in [&temporary, &registry, &pointers] {
            fs::create_dir_all(path).expect("folder");
        }
        symlink("private/tmp", &fixed).expect("link");
        super::TEST_REGISTRY.with(|slot| *slot.borrow_mut() = Some(registry));
        let made = |name: &str| {
            let path = temporary.join(name);
            fs::create_dir_all(path.join("in")).expect("folder");
            fs::write(path.join("in/file"), "text").expect("file");
            path
        };
        // Larch's own, old and unused.
        for name in ["claude-implement-old", "larch-old", "larch-registry-x"] {
            made(name);
        }
        fs::write(temporary.join("larch-old.log"), "text").expect("file");
        // Sessions that live: by the path with the link in it, and below a folder.
        made("claude-implement-live");
        made("larch-outer");
        for (pid, live) in [(1, "claude-implement-live"), (2, "larch-outer/in")] {
            fs::write(
                pointers.join(format!("current-implement-env-{pid}.sh")),
                format!("IMPLEMENT_TMPDIR={}\n", fixed.join(live).display()),
            )
            .expect("pointer");
        }
        // A background job is registered below this one.
        let row = format!("TMPDIR={}\n", made("larch-job").join("gone").display());
        fs::write(top.join("registry/run-step.env"), row).expect("row");
        // Others' folders, which no name of larch's covers.
        for name in ["claude-502", "implement-epic-locks.502", ".tmpAbc", "notes"] {
            made(name);
        }
        // Names of larch's on what may be a person's.
        fs::create_dir(made("larch-clone").join("in/.git")).expect("folder");
        fs::create_dir_all(made("larch-deep").join("1/2/3/4/5/6/.git")).expect("folder");
        fs::write(made("larch-worktree").join(".git"), "gitdir: /x").expect("file");
        let below = made("larch-linked").join("1/2/3/4/5/6");
        fs::create_dir_all(&below).expect("folder");
        symlink("/nowhere", below.join("link")).expect("link");
        symlink(&top, temporary.join("larch-link")).expect("link");
        let used = made("larch-used").join("in");
        age_all(&temporary);
        fs::write(made("larch-fresh").join("in/file"), "new").expect("file");
        age(&temporary.join("larch-fresh"));

        // What the kernel tells of the processes is tested in larch-adapters.
        let places = |places: Result<_, ()>| {
            super::TEST_PLACES.with(|slot| *slot.borrow_mut() = Some(places));
        };
        places(Ok(vec![PathBuf::from("/"), used.clone()]));
        let before = names(&temporary);
        let active = active_session_directories(&pointers);
        assert!(!active.uncertain);
        let (roots, _) = temporary_roots_with(None, None, &fixed);
        assert_eq!(roots, [temporary.as_path()]);
        let own = nix::unistd::geteuid().as_raw();
        let swept = swept_temporary_root(&roots[0], &pointers, 1, &active, own);

        let left = names(&temporary);
        let gone: Vec<_> = before.iter().filter(|name| !left.contains(name)).collect();
        assert_eq!(
            gone,
            [
                "claude-implement-old",
                "larch-old",
                "larch-old.log",
                "larch-registry-x"
            ]
        );
        assert_eq!(swept.removed, 4);
        let mut kept: BTreeMap<_, _> = swept
            .kept
            .iter()
            .map(|(path, why)| (path.file_name().expect("name").to_str(), why.as_str()))
            .collect();
        let job = kept.remove(&Some("larch-job")).expect("the job's");
        assert!(job.contains("run-step.env: "), "{job}");
        assert_eq!(
            kept,
            BTreeMap::from([
                (Some("larch-clone"), "a git repository is in it"),
                (Some("larch-deep"), "a git repository is in it"),
                (Some("larch-linked"), "a symbolic link is in it"),
                (Some("larch-used"), "a process works in it"),
                (Some("larch-worktree"), "a git repository is in it"),
            ])
        );

        // With no list of the processes nothing goes.
        places(Err(()));
        let swept = swept_temporary_root(&temporary, &pointers, 1, &active, own);
        assert_eq!((swept.removed, names(&temporary)), (0, left.clone()));

        // The process ended, so its folder goes, but not with another user's sweep.
        let swept = swept_temporary_root(&temporary, &pointers, 1, &active, own + 1);
        assert_eq!((swept.removed, names(&temporary)), (0, left));
        assert!(
            swept
                .kept
                .iter()
                .all(|(_, why)| why == "it belongs to another user")
        );
        places(Ok(vec![PathBuf::from("/")]));
        let swept = swept_temporary_root(&temporary, &pointers, 1, &active, own);
        assert!(!used.exists());
        assert_eq!((swept.removed, swept.kept.len()), (1, 5));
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

        assert_eq!(
            sweep_cache_root(&cache, &cache, 1, &ActiveSessions::default()),
            1
        );
        assert!(!stale_cache.exists());
        assert!(fresh_child.is_file());
        assert_eq!(
            sweep_temporary_root(&temporary, &cache, 1, &ActiveSessions::default()),
            1
        );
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

        let active = active_session_directories(&cache);
        assert!(active.uncertain);
        assert_eq!(sweep_cache_root(&cache, &cache, 1, &active), 0);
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

        let active = active_session_directories(&cache);

        assert!(!active.uncertain);
        assert_eq!(sweep_cache_root(&cache, &cache, 1, &active), 0);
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

        let active = active_session_directories(&cache);

        assert!(!active.uncertain);
        assert_eq!(sweep_cache_root(&cache, &cache, 1, &active), 0);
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
