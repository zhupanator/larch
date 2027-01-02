//! Deleting a merged step's clones and their build output.
//!
//! Every worker of a step clones into a directory `brief` or `clone` makes
//! under the step's `clones/` directory. Once the step is merged, `clean` deletes each
//! entry of `steps/<step>/clones/` in this run and in every earlier session's
//! run of the same epic beside it (the run's scratch roots), and keeps the
//! step's records. It follows no symlink, deletes no clone that a running
//! process works in, and `checkpoint` and `loop-end` retry what is left, a
//! dropped step's clones too (#9995). Work a clone alone holds is saved first
//! (`leftover.rs`); a clone that can't be judged or saved loses its build
//! output alone. What goes is what was looked at, whatever takes its path
//! meanwhile (`removing.rs`).
//!
//! While the step is open, only the build output of a clone whose agent has
//! ended goes (#9467): `fixer-check` and `checkpoint` free a fixer's once its
//! hand-back was taken in, and `checkpoint` an owner's once it handed back or
//! was replaced. The clone itself stays. In this run an owner's build output
//! waits while a successor may go on in the clone: it goes only once the
//! newest owner handed back anything but `more`.

use super::{
    CleanArgs, Outcome, Run, Verb,
    attempts::newest_landing,
    binding::with_forge,
    bindings, check_pin,
    clone::{Git, changed_names, failed, git_ref},
    fixing, ledger,
    leftover::{self, Item},
    recovering::CLONES_LEFT,
    removing::{Entry, Opened},
    replying, reviewing, round_inputs,
};
use larch_adapters::{GitLsRemoteTarget, GitRemote, GixRepository, LsRemoteRequest};
use larch_core::{
    Head, HeldFile, ObjectId, ReferenceTarget, RepositoryError, RepositoryRead as _, Revision,
    StatusOptions,
    implement_epic::{
        elsewhere,
        forge::{ChangeRequest, ChangeState, RunForge},
        handback::{Verdict, v2::parse_owner_v2},
        identity::step_prs,
        inputs, is_token,
        reread::forget,
        table::{Step, StepState, is_sha, one_line, parse_list},
        unreviewed,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs, io,
    os::unix::{ffi::OsStrExt as _, fs::MetadataExt as _},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

/// Why a cleaning stops the jobs a settled step left running in its clones.
const CLEAN_STOP_REASON: &str = "left running in a clone of a finished step";
/// How long `loop-end` starts deleting before it leaves the rest and says so.
const END_BUDGET: Duration = Duration::from_secs(200);
/// How long a cleaning waits for others of the same clones.
const LOCK_WAIT: Duration = Duration::from_mins(1);

/// The directory under a step directory that holds its workers' clones.
pub const CLONES: &str = "clones";

/// The step directory's `clones/`, made when it is not there.
///
/// # Errors
/// Names one that could not be made, and refuses a symlink: a clone made
/// through it would lie outside the run.
pub fn clones_dir(step_dir: &Path) -> Result<PathBuf, String> {
    let clones = step_dir.join(CLONES);
    fs::create_dir_all(&clones).map_err(|error| format!("{}: {error}", clones.display()))?;
    if fs::symlink_metadata(&clones).is_ok_and(|meta| meta.file_type().is_dir()) {
        Ok(clones)
    } else {
        Err(format!("{} is no directory of the run", clones.display()))
    }
}

/// Make a new empty clone directory for a worker: `clones/<word>-<n>`, with
/// the first `n` not taken.
///
/// # Errors
/// Names the directory that could not be made.
pub fn new_clone_dir(step_dir: &Path, word: &str) -> Result<PathBuf, String> {
    let parent = clones_dir(step_dir)?;
    for number in 1_u32.. {
        let path = parent.join(format!("{word}-{number}"));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("{}: {error}", path.display())),
        }
    }
    Err(format!("{}: no free clone name", parent.display()))
}

#[cfg(test)]
thread_local! {
    /// How many times this thread listed the runs of an epic.
    pub static ROOTS_LISTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The run directories that may hold this step's clones: this run and every
/// other run of protocol 2 beside it whose `epic` file names the same epic.
pub(super) fn scratch_roots(run: &Run) -> Vec<PathBuf> {
    let own = fs::canonicalize(&run.dir).unwrap_or_else(|_| run.dir.clone());
    let mut roots = vec![run.dir.clone()];
    if let Some(parent) = run.dir.parent() {
        let (mut siblings, _) = roots_in(parent, &run.epic());
        siblings.retain(|path| {
            fs::canonicalize(path).is_ok_and(|real| real != own) && check_pin(path).is_ok()
        });
        roots.extend(siblings);
    }
    roots
}

/// The directories in `parent` whose `epic` file names `epic`, by name, and a
/// line for each place that could not be read, so may be one.
pub(super) fn roots_in(parent: &Path, epic: &str) -> (Vec<PathBuf>, Vec<String>) {
    #[cfg(test)]
    ROOTS_LISTED.set(ROOTS_LISTED.get() + 1);
    let (mut roots, mut unread) = (Vec::new(), Vec::new());
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) => return (roots, vec![format!("{} {error}", parent.display())]),
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                unread.push(format!("{} {error}", parent.display()));
                continue;
            }
        };
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => {}
            Ok(_) => continue,
            Err(error) => {
                unread.push(format!("{} {error}", path.display()));
                continue;
            }
        }
        match fs::read_to_string(path.join("epic")) {
            Ok(text) if text.trim() == epic => roots.push(path),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                unread.extend(lost_epic(&path, epic));
            }
            Err(error) => unread.push(format!("{} {error}", path.display())),
        }
    }
    roots.sort();
    (roots, unread)
}

/// The line of a directory with no `epic` file whose `run.tsv` names `epic`, or
/// can't be read, so may.
fn lost_epic(path: &Path, epic: &str) -> Option<String> {
    let named = match fs::read_to_string(path.join(ledger::RUN_TSV)) {
        Ok(text) => text
            .lines()
            .any(|line| line.split_once('\t') == Some(("epic", epic)))
            .then(|| "it is a run of the epic with no `epic` file".to_owned()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => Some(error.to_string()),
    };
    named.map(|why| format!("{} {why}", path.display()))
}

/// What to delete, and the lines saying why a place was kept.
#[derive(Default)]
pub(super) struct Found {
    pub(super) entries: Vec<Entry>,
    kept: Vec<String>,
}

impl Found {
    fn add(&mut self, entry: Result<Entry, String>) {
        match entry {
            Ok(entry) => self.entries.push(entry),
            Err(kept) => self.kept.push(kept),
        }
    }
}

/// The entries of the step's clone directory under one scratch root, by name;
/// none without one. The helper never leaves the run's scratch roots.
///
/// # Errors
/// The `kept` line of a directory on the way that is a symlink or no
/// directory, or that cannot be read.
fn clones_under(root: &Path, step: &str) -> Result<Vec<PathBuf>, String> {
    clones_in(root, step, CLONES)
}

/// [`clones_under`], of the `folder` of the step's directory.
fn clones_in(root: &Path, step: &str, folder: &str) -> Result<Vec<PathBuf>, String> {
    let mut path = root.to_path_buf();
    for part in ["steps", step, folder] {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_dir() => {}
            Ok(_) => {
                return Err(format!(
                    "kept {} not a directory of the run",
                    path.display()
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(format!("kept {} {error}", path.display())),
        }
    }
    let mut names = fs::read_dir(&path)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| entry.path()))
                .collect::<io::Result<Vec<PathBuf>>>()
        })
        .map_err(|error| format!("kept {} {error}", path.display()))?;
    names.sort();
    Ok(names)
}

/// The clones of `step` in this run and in every other session's run of the epic,
/// and the places that can't be read: a successor goes on in the clone of the owner
/// before it.
pub(super) fn clones_of(run: &Run, step: &str) -> (Vec<PathBuf>, Vec<String>) {
    clones_among(scratch_roots(run), step)
}

/// The clones of `step` under `roots`, and the places there that can't be read.
fn clones_among(roots: Vec<PathBuf>, step: &str) -> (Vec<PathBuf>, Vec<String>) {
    let (mut clones, mut unread) = (Vec::new(), Vec::new());
    for root in roots {
        match clones_under(&root, step) {
            Ok(found) => clones.extend(found),
            Err(kept) => unread.push(kept.trim_start_matches("kept ").to_owned()),
        }
    }
    clones.retain(|path| !path.is_symlink());
    (clones, unread)
}

/// A clone that an owner of a step worked in.
pub(super) struct OwnersClone {
    pub path: PathBuf,
    /// It was put aside, since its agent fell silent.
    pub is_left: bool,
}

/// The clones that `clone` made for the owners of `step`, in this run and in every other
/// session's run of the epic, and the places that can't be read. A reviewer's has
/// another name.
pub(super) fn clones_of_owners(run: &Run, step: &str) -> (Vec<OwnersClone>, Vec<String>) {
    let (mut clones, mut unread) = (Vec::new(), Vec::new());
    let is_owners = |path: &PathBuf| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let number = name
            .strip_prefix(step)
            .and_then(|rest| rest.strip_prefix('-'));
        number.is_some_and(|it| it.chars().all(|one| one.is_ascii_digit() || one == '-'))
            && !path.is_symlink()
    };
    for root in scratch_roots(run) {
        for (folder, is_left) in [(CLONES, false), (CLONES_LEFT, true)] {
            match clones_in(&root, step, folder) {
                Ok(found) => clones.extend(
                    (found.into_iter().filter(is_owners)).map(|path| OwnersClone { path, is_left }),
                ),
                Err(kept) => unread.push(kept.trim_start_matches("kept ").to_owned()),
            }
        }
    }
    (clones, unread)
}

/// The clones of `step` in every run of the epic, also of one whose pin is another's or
/// damaged: to move a clone aside deletes nothing.
///
/// # Errors
/// Names each place that can't be read and may have such a clone: a directory that
/// isn't named as a run of the epic has none.
pub(super) fn clones_to_leave(run: &Run, step: &str) -> Result<Vec<PathBuf>, String> {
    let epic = run.epic();
    let (mut roots, mut unread) = (vec![run.dir.clone()], Vec::new());
    if let Some(parent) = run.dir.parent() {
        let (runs, places) = roots_in(parent, &epic);
        roots.extend(runs.into_iter().filter(|root| *root != run.dir));
        let named = format!("{}-", ledger::run_slug(&epic));
        let beside = format!("{}/", parent.display());
        let may_be = |place: &String| {
            let name = place.strip_prefix(&beside);
            name.is_none_or(|name| name.starts_with(&named))
        };
        unread.extend(places.into_iter().filter(may_be));
    }
    let (clones, places) = clones_among(roots, step);
    unread.extend(places);
    if unread.is_empty() {
        Ok(clones)
    } else {
        Err(unread.join("; "))
    }
}

/// Whether a cleaning of `step` can find anything in `roots`: a clone, or a
/// place it can't look into. It only spares a step with none the reads of a
/// cleaning, which makes each of them anew before it deletes.
fn has_clones(roots: &[PathBuf], step: &str) -> bool {
    roots
        .iter()
        .any(|root| !clones_under(root, step).is_ok_and(|clones| clones.is_empty()))
}

/// Those of `steps` that [`has_clones`], each looked at in its turn. The runs
/// are listed once: a step whose only clone is in a run made since waits for
/// the next checkpoint.
pub(super) fn with_clones<'a>(run: &Run, steps: &'a [Step]) -> impl Iterator<Item = &'a Step> {
    let roots = scratch_roots(run);
    steps
        .iter()
        .filter(move |step| has_clones(&roots, &step.name))
}

/// The step's clones under every scratch root, each to delete whole. Those of
/// a root that `held` doesn't have stay.
fn find(run: &Run, step: &str, held: &Held) -> Found {
    let mut found = Found::default();
    for root in scratch_roots(run) {
        let clones = match clones_under(&root, step) {
            Ok(clones) => clones,
            Err(kept) => {
                found.kept.push(kept);
                continue;
            }
        };
        for clone in clones {
            match held.roots.get(&root) {
                Some(Ok(_)) => found.add(Entry::find(&root, &clone)),
                Some(Err(why)) => found.kept.push(format!("kept {} {why}", clone.display())),
                None => found.kept.push(format!(
                    "kept {} it was made while its step was cleaned",
                    clone.display()
                )),
            }
        }
    }
    found
}

/// The files cargo writes at the top of a `target` directory it builds in.
const CARGO_MARKS: [&str; 2] = ["CACHEDIR.TAG", ".rustc_info.json"];

/// Whether the directory at `target` has one of cargo's marks.
fn cargo_marked(target: &Path) -> io::Result<bool> {
    if !is_dir(target)? {
        return Ok(false);
    }
    for mark in CARGO_MARKS {
        if is_file(&target.join(mark))? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// What cargo and its tools write at the top of a `target` directory beside
/// the profile directories, which [`cargo_dir`] knows.
const CARGO_FILES: [&str; 7] = [
    CARGO_MARKS[0],
    CARGO_MARKS[1],
    ".rustdoc_fingerprint.json",
    ".future-incompat-report.json",
    ".cargo-lock",
    ".build-lock",
    ".DS_Store",
];
const CARGO_DIRS: [&str; 7] = [
    "debug",
    "release",
    "doc",
    "package",
    "tmp",
    "nextest",
    "rust-analyzer",
];

/// Whether `path` has one of `names`.
fn named(path: &Path, names: &[&str]) -> bool {
    path.file_name()
        .is_some_and(|name| names.iter().any(|known| name == *known))
}

/// Whether a directory is at `path`, no link to one. What can't be looked at is
/// an error, never none.
fn is_dir(path: &Path) -> io::Result<bool> {
    Ok(leftover::kind_at(path)?.is_some_and(|kind| kind.is_dir()))
}

fn is_file(path: &Path) -> io::Result<bool> {
    Ok(leftover::kind_at(path)?.is_some_and(|kind| kind.is_file()))
}

/// Whether `path`, in a marked `target` or a target triple's directory there,
/// is a directory cargo builds in: one it always names so, or one with a
/// profile's files.
fn cargo_dir(path: &Path) -> io::Result<bool> {
    Ok(is_dir(path)? && (named(path, &CARGO_DIRS) || is_dir(&path.join(".fingerprint"))?))
}

/// Whether `path` is a target triple's directory: one with profiles in it.
fn has_profiles(path: &Path) -> io::Result<bool> {
    if !is_dir(path)? {
        return Ok(false);
    }
    for name in leftover::names_in(path)? {
        let child = path.join(&name);
        // Never what a link there leads to.
        if is_dir(&child)? && is_dir(&child.join(".fingerprint"))? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The clone's build output to delete, and a line for each part that stays.
#[derive(Default)]
struct Built {
    entries: Vec<Entry>,
    kept: Vec<String>,
}

/// Why nothing shows what git tracks in a repository that is no new one.
const INDEX_GONE: &str = "its index is missing";

/// The build output in `dir`, a marked `target` or a directory in it that has
/// profiles but no name of cargo's: `dir` itself when cargo made all of it,
/// else the directories cargo builds in, and a line for each other part.
///
/// # Errors
/// The `kept` line of a part that can't be read.
fn parts_built(dir: Entry, top: bool) -> Result<Built, String> {
    let unread = |path: &Path, error: io::Error| format!("kept {} {error}", path.display());
    let inside = leftover::names_in(&dir.path).map_err(|error| unread(&dir.path, error))?;
    let mut built = Built::default();
    for name in inside {
        let part = dir.part(&name)?;
        let unread = |error| unread(&part.path, error);
        if cargo_dir(&part.path).map_err(unread)? {
            built.entries.push(part);
        } else if top && has_profiles(&part.path).map_err(unread)? {
            let below = parts_built(part, false)?;
            built.entries.extend(below.entries);
            built.kept.extend(below.kept);
        } else if !(named(&part.path, &CARGO_FILES) && is_file(&part.path).map_err(unread)?) {
            built.kept.push(format!(
                "kept {} nothing shows that cargo made it",
                part.path.display().to_string().escape_debug()
            ));
        }
    }
    if built.kept.is_empty() {
        built.entries = vec![dir];
    }
    Ok(built)
}

/// The clone's build output: its own `target` directory, when cargo marked it
/// and git tracks nothing in it. A symlink is none, nor is a `target` that
/// something else made. With anything in it that cargo did not make, only the
/// directories cargo builds in go, and its mark stays with the rest. Where
/// nothing shows what git tracks, all of it stays.
fn build_output(clone: &Entry) -> Built {
    built_in(clone).unwrap_or_else(|kept| Built {
        kept: vec![kept],
        ..Built::default()
    })
}

/// [`build_output`].
///
/// # Errors
/// The `kept` line of a `target` that can't be judged.
fn built_in(clone: &Entry) -> Result<Built, String> {
    let path = clone.clone.join("target");
    let unread = |error: io::Error| format!("kept {} {error}", path.display());
    if !is_dir(&clone.clone).map_err(unread)? || !is_dir(&path).map_err(unread)? {
        return Ok(Built::default());
    }
    // Which directory it is comes first: all that follows is of that one.
    let target = clone.part(OsStr::new("target"))?;
    if !cargo_marked(&path).map_err(unread)? {
        return Ok(Built::default());
    }
    let tracked = GixRepository::open_ignoring_environment(&clone.clone)
        .and_then(|repository| repository.known_tracked_paths())
        .map_err(|error| error.to_string())
        .and_then(|paths| paths.ok_or_else(|| INDEX_GONE.to_owned()))
        .map_err(|why| {
            format!(
                "kept {} what git tracks in it can't be read: {why}",
                path.display()
            )
        })?;
    // A file system may fold case: `Target/` is `target/` there.
    if tracked.iter().any(|path| {
        path.as_bytes()
            .split(|byte| *byte == b'/')
            .next()
            .is_some_and(|top| top.eq_ignore_ascii_case(b"target"))
    }) {
        return Ok(Built::default());
    }
    parts_built(target, true)
}

/// The build output of an open step's clones whose agent has ended, in this
/// run and each earlier session's: a fixer's whose hand-back was taken in,
/// and that of an owner that has handed back or was replaced, its fixers'
/// with it unless one may still run. An owner's clone in this run waits for a
/// successor, which goes on in it, until an owner hands back anything but
/// `more`. A line says why each other one stays, except one of the owner this
/// run lists as at work.
fn find_ended(run: &Run, step: &str) -> Found {
    let mut found = Found::default();
    let at_work = match run.lists() {
        Ok(lists) => lists.running.iter().any(|name| name == step),
        Err(why) => {
            found.kept.push(why);
            return found;
        }
    };
    let dir_of = |root: &Path| root.join("steps").join(step);
    // A place a symlink leads out of tells nothing about the epic's owners.
    let mut places = Vec::new();
    for root in scratch_roots(run) {
        match clones_under(&root, step) {
            Ok(clones) => places.push((root, clones)),
            Err(kept) => found.kept.push(kept),
        }
    }
    // A successor is briefed only once its predecessor has ended, so a clone
    // made before the newest owner's brief is a replaced owner's.
    let newest = places
        .iter()
        .filter_map(|(root, _)| replying::newest_owner(&dir_of(root), step).ok())
        .map(|(_, brief)| brief)
        .max();
    for (root, clones) in places {
        let dir = dir_of(&root);
        let handed_back = replying::handed_back(&dir, step);
        // A hand-back out of form ends no step.
        let last_owner = handed_back
            && fs::read_to_string(dir.join("handback.md")).is_ok_and(|text| {
                parse_owner_v2(&text, step)
                    .is_ok_and(|handback| handback.owner.verdict != Verdict::More)
            });
        let goes_on = root == run.dir && !last_owner;
        let open_fixer = !replying::open_fixers(&dir, step).is_ok_and(|open| open.is_empty());
        let ended_fixers = fixing::ended_clones(&dir);
        for clone in clones {
            let built = match Entry::find(&root, &clone) {
                Ok(entry) => build_output(&entry),
                Err(kept) => {
                    found.kept.push(kept);
                    continue;
                }
            };
            if built.entries.is_empty() && built.kept.is_empty() {
                continue;
            }
            // Where no creation time is kept, the later last change serves.
            let made = fs::symlink_metadata(&clone)
                .and_then(|meta| meta.created().or_else(|_| meta.modified()));
            let owner_ended =
                handed_back || newest.is_some_and(|newest| made.is_ok_and(|made| made < newest));
            // A step named `fix` has both named alike: read as its owner's.
            let fixer_clone = step != "fix" && fixing::is_fixer_clone(&clone);
            let who = if ended_fixers.contains(&clone) {
                None
            } else if !owner_ended {
                Some("its owner")
            } else if goes_on && !fixer_clone {
                Some("a successor")
            } else if open_fixer {
                // In a clone of its own, or in its owner's.
                Some("a fixer")
            } else {
                None
            };
            match who {
                None => {
                    found.entries.extend(built.entries);
                    found.kept.extend(built.kept);
                }
                Some("its owner" | "a successor") if at_work && root == run.dir => {}
                Some(who) => found.kept.push(format!(
                    "kept {} {who} may be at work",
                    clone.join("target").display()
                )),
            }
        }
    }
    found
}

/// The bytes of a tree, counting no symlink's target, and whether all of it
/// could be read.
fn tree_bytes(path: &Path) -> (u64, bool) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return (0, false);
    };
    if !meta.file_type().is_dir() {
        return (meta.len(), true);
    }
    let Ok(entries) = fs::read_dir(path) else {
        return (0, false);
    };
    entries.fold((0, true), |(bytes, whole), entry| {
        let (more, read) = entry.map_or((0, false), |entry| tree_bytes(&entry.path()));
        (bytes + more, whole && read)
    })
}

/// Why a directory with no `.git` that can be read is kept: it holds anything,
/// and nothing shows that git tracks none of it. `None` for an empty one.
fn unknown_work(clone: &Path) -> Option<String> {
    match leftover::names_in(clone) {
        Ok(names) if names.is_empty() => None,
        Ok(_) => Some("files and no `.git` that can be read".to_owned()),
        Err(error) => Some(format!("it can't be read: {error}")),
    }
}

/// Whether one of `saved` holds the commit `tip`.
fn held(
    repository: &GixRepository,
    tip: &ObjectId,
    saved: &[ObjectId],
) -> Result<bool, RepositoryError> {
    if saved.contains(tip) {
        return Ok(true);
    }
    for other in saved {
        if repository.is_ancestor(tip, other)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// What a clone names that none of its saved tips holds yet: HEAD and its
/// branches, and the tags, but one that is no more than a name of a saved tip.
#[derive(Default)]
struct OpenTips {
    saved: Vec<ObjectId>,
    /// Name and commit.
    tips: Vec<(String, ObjectId)>,
    tags: Vec<Tag>,
}

/// A tag of a clone.
struct Tag {
    name: String,
    /// What it names: an annotated tag has an object of its own.
    object: ObjectId,
    /// Its commit; one of a tree or a file has none.
    commit: Option<ObjectId>,
}

/// Whether something may be at `path`: only its absence, told for sure, is none.
fn may_exist(path: &Path) -> bool {
    leftover::kind_at(path).map_or(true, |kind| kind.is_some())
}

/// Whether a file under `dir` was written at `since` or later and is found
/// nowhere else. One with another hard link is held by another repository too,
/// whose own writes can renew its time.
fn written_since(dir: &Path, since: SystemTime) -> io::Result<bool> {
    for name in leftover::names_in(dir)? {
        let path = dir.join(name);
        let meta = fs::symlink_metadata(&path)?;
        let written = if meta.is_dir() {
            written_since(&path, since)?
        } else {
            meta.nlink() == 1 && meta.modified()? >= since
        };
        if written {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether no work was done in a clone without an index since it was made, as
/// in one made only to lend its objects (#10116): it has no file but its
/// `.git`, all that its HEAD's log tells is that it was cloned, and no object
/// was written since. A commit, a checkout and a reset each add a line to that
/// log, but `git clone`'s own checkout adds none, so the log can't tell whether
/// there was one. Staging a file writes an object, or renews the time of one
/// already there.
fn untouched_since_cloned(clone: &Path) -> io::Result<bool> {
    if leftover::names_in(clone)? != [".git"] {
        return Ok(false);
    }
    let log_path = clone.join(".git/logs/HEAD");
    let log = match fs::read(&log_path) {
        Ok(log) => log,
        // A clone may keep no log, which shows nothing.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let log = String::from_utf8_lossy(&log);
    let mut entries = log.lines().map(|line| line.split_once('\t'));
    let only_cloned = matches!(entries.next(), Some(Some((_, what))) if what.starts_with("clone: "))
        && entries.next().is_none();
    if !only_cloned {
        return Ok(false);
    }
    let cloned = fs::symlink_metadata(&log_path)?.modified()?;
    Ok(!written_since(&clone.join(".git/objects"), cloned)?)
}

/// Whether the clone holds a change not committed. The tracked files are compared
/// with the index twice, and a change that either sees keeps the clone. Git itself
/// does it (#9973), and the typed read, which converts as git does where an
/// attribute asks for line endings, an encoding, a keyword or a filter. Git alone
/// compares whole seconds, and misses a change of the same length and second after
/// another program wrote the index (#10218). The typed read also tells the staged
/// and the untracked files. Both look at this clone alone, whatever the caller's
/// `GIT_*` variables name. A file git ignores is one as well, unless it is in a
/// `target` that is build output through and through.
///
/// # Errors
/// That git can't tell, as for a file there that is marked assume-unchanged or
/// skip-worktree: git compares none.
async fn uncommitted(entry: &Entry) -> Result<Option<&'static str>, String> {
    let clone = &entry.clone;
    let edited = Some("uncommitted changes");
    let options = StatusOptions {
        include_ignored: true,
        ..StatusOptions::default()
    };
    // Git takes a missing index for an empty one, so this comes first: the
    // index is still there when it is read below.
    let git = Git::new(clone);
    let changed = git
        .cli()?
        .exact_diff(changed_names(), &git.cancellation)
        .await
        .map_err(|error| unread(&failed("compare its files with its index", &error)))?;
    let status = GixRepository::open_ignoring_environment(clone)
        .and_then(|repository| repository.known_local_status(&options))
        .map_err(|error| unread(&error))?;
    let Some(status) = status else {
        return if untouched_since_cloned(clone).map_err(|error| unread(&error))? {
            Ok(None)
        } else {
            Err(unread(&INDEX_GONE))
        };
    };
    if !(status.tree_to_index.is_empty()
        && status.untracked.is_empty()
        && status.unmerged.is_empty())
    {
        return Ok(edited);
    }
    if let Some(entry) = status.tracked.iter().find(|entry| {
        (entry.flags.assume_valid || entry.flags.skip_worktree)
            && may_exist(&clone.join(OsStr::from_bytes(entry.path.as_bytes())))
    }) {
        // A file name may hold line breaks, and each printed line is read as one.
        return Err(format!(
            "a file marked assume-unchanged or skip-worktree, where git shows no change: {}",
            String::from_utf8_lossy(entry.path.as_bytes()).escape_debug()
        ));
    }
    if !(changed.output().stdout().is_empty() && status.index_to_worktree.is_empty()) {
        return Ok(edited);
    }
    let target = clone.join("target");
    let built = matches!(&build_output(entry).entries[..], [all] if all.path == target);
    let own = status.ignored.iter().any(|ignored| {
        let path = clone.join(OsStr::from_bytes(ignored.path.as_bytes()));
        !(built && path.starts_with(&target))
    });
    Ok(own.then_some("files git ignores"))
}

/// What a clone alone holds.
enum Own {
    Nothing,
    /// Work found nowhere else, which can be saved.
    Work(String),
    /// Why it can't be told.
    Unknown(String),
}

/// The first look at the clone `entry` for work found nowhere else (#9788): a
/// change not committed, or an ignored file. It leaves the commits on none of
/// the remote branches as last fetched nor under a head in `pushed`, which a
/// tag of the remote's may hold. An entry that is no directory, a symlink among
/// them, is no clone, and what it leads to is not looked at.
///
/// # Errors
/// Why the clone is kept: what it holds, or that git can't tell.
async fn unsaved(entry: &Entry, pushed: &[String]) -> Result<OpenTips, Own> {
    let clone = &entry.clone;
    let unknown = |error: io::Error| Own::Unknown(format!("it can't be read: {error}"));
    if !is_dir(clone).map_err(unknown)? {
        return Ok(OpenTips::default());
    }
    if leftover::kind_at(&clone.join(".git"))
        .map_err(unknown)?
        .is_none()
    {
        return unknown_work(clone)
            .map_or_else(|| Ok(OpenTips::default()), |why| Err(Own::Unknown(why)));
    }
    if let Some(what) = uncommitted(entry).await.map_err(Own::Unknown)? {
        return Err(Own::Work(what.to_owned()));
    }
    let read = || -> Result<OpenTips, RepositoryError> {
        let repository = GixRepository::open_ignoring_environment(clone)?;
        let references = repository.references()?;
        let resolve = |name: &[u8]| repository.resolve_revision(&Revision::new(name));
        let commit = |name: &[u8]| resolve(&[name, b"^{commit}"].concat());
        // A remote's HEAD can name a branch that is gone; a head the clone
        // never fetched shows nothing.
        let mut saved: Vec<ObjectId> = references
            .iter()
            .map(|reference| reference.name.as_bytes())
            .filter(|name| name.starts_with(b"refs/remotes/"))
            .filter_map(|name| resolve(name).ok())
            .collect();
        saved.extend(
            pushed
                .iter()
                .filter_map(|head| commit(head.as_bytes()).ok()),
        );
        let (mut tips, mut tags) = (Vec::new(), Vec::new());
        for reference in &references {
            let name = reference.name.as_bytes();
            let shown = String::from_utf8_lossy(name).into_owned();
            if name.starts_with(b"refs/tags/") {
                let object = match &reference.target {
                    ReferenceTarget::Object(id) => id.clone(),
                    ReferenceTarget::Symbolic(_) => resolve(name)?,
                };
                let commit = match commit(name) {
                    // No more than a name of a commit found elsewhere.
                    Ok(tip) if tip == object && saved.contains(&tip) => continue,
                    Ok(tip) => Some(tip),
                    // One of a tree or a file holds no commit.
                    Err(_) if repository.object(&object)?.is_some() => None,
                    Err(error) => return Err(error),
                };
                tags.push(Tag {
                    name: shown,
                    object,
                    commit,
                });
            } else if !name.starts_with(b"refs/remotes/") {
                tips.push((shown, resolve(name)?));
            }
        }
        // An empty repository has a HEAD that names no commit.
        if !(references.is_empty() && matches!(repository.head()?, Head::Unborn { .. })) {
            tips.push(("HEAD".to_owned(), resolve(b"HEAD")?));
        }
        let mut open = Vec::new();
        for (name, tip) in tips {
            if !held(&repository, &tip, &saved)? {
                open.push((name, tip));
            }
        }
        Ok(OpenTips {
            saved,
            tips: open,
            tags,
        })
    };
    read().map_err(|error| Own::Unknown(unread(&error)))
}

fn unread(error: &impl std::fmt::Display) -> String {
    format!("its git state can't be read: {error}")
}

/// Every `<object>\t<tag>` of the clone's remotes as they are now: a clone
/// takes the remote's tags off its branches too, and nothing in it tells them
/// from its own.
async fn remote_tags(clone: &Path) -> Result<BTreeSet<String>, String> {
    let remotes = GixRepository::open_ignoring_environment(clone)
        .and_then(|repository| repository.remotes())
        .map_err(|error| error.to_string())?;
    let git = Git::new(clone);
    let mut tags = BTreeSet::new();
    for remote in remotes {
        let name = String::from_utf8_lossy(&remote.name).into_owned();
        let request = LsRemoteRequest {
            remote: GitLsRemoteTarget::Configured(
                GitRemote::new(&name).map_err(|error| error.to_string())?,
            ),
            patterns: vec![git_ref("refs/tags/*")?],
            heads: false,
            exit_code: false,
        };
        let listed = git
            .cli()?
            .ls_remote(request, &git.cancellation)
            .await
            .map_err(|error| failed(&format!("list the tags of {name}"), &error))?;
        let listed = String::from_utf8_lossy(listed.output().stdout()).into_owned();
        tags.extend(listed.lines().map(str::to_owned));
    }
    Ok(tags)
}

/// What the clone `entry` alone holds ([`unsaved`]). A tag that a remote has
/// too, and a commit under one, is not the clone's own; an annotated tag of its
/// own is, wherever its commit is. A clone that holds nothing of its own but
/// whose repository reaches out of it can't be told: another worktree may need
/// it.
async fn own_work(entry: &Entry, pushed: &[String]) -> Own {
    match own_work_inside(entry, pushed).await {
        Own::Nothing
            if may_exist(&entry.clone.join(".git")) && is_dir(&entry.clone).unwrap_or(true) =>
        {
            leftover::self_contained(&entry.clone).map_or_else(Own::Unknown, |()| Own::Nothing)
        }
        own => own,
    }
}

async fn own_work_inside(entry: &Entry, pushed: &[String]) -> Own {
    let clone = &entry.clone;
    let mut open = match unsaved(entry, pushed).await {
        Ok(open) if open.tags.is_empty() => {
            return open.tips.first().map_or(Own::Nothing, |(name, _)| {
                Own::Work(format!("commits not pushed on {name}"))
            });
        }
        Ok(open) => open,
        Err(own) => return own,
    };
    let unlisted = match remote_tags(clone).await {
        Ok(there) => {
            let (theirs, own): (Vec<_>, Vec<_>) = std::mem::take(&mut open.tags)
                .into_iter()
                .partition(|tag| there.contains(&format!("{}\t{}", tag.object.to_hex(), tag.name)));
            open.tags = own;
            open.saved
                .extend(theirs.into_iter().filter_map(|tag| tag.commit));
            String::new()
        }
        Err(why) => format!(", and its remotes' tags can't be read: {why}"),
    };
    let first = || -> Result<Own, RepositoryError> {
        let repository = GixRepository::open_ignoring_environment(clone)?;
        let tags = (open.tags.iter())
            .filter_map(|tag| tag.commit.as_ref().map(|commit| (&tag.name, commit)));
        let tips = open.tips.iter().map(|(name, tip)| (name, tip));
        for (name, tip) in tips.chain(tags) {
            if !held(&repository, tip, &open.saved)? {
                return Ok(Own::Work(format!("commits not pushed on {name}{unlisted}")));
            }
        }
        // A tag that names its commit itself holds nothing more.
        let own = (open.tags.iter()).find(|tag| tag.commit.as_ref() != Some(&tag.object));
        Ok(own.map_or(Own::Nothing, |tag| {
            Own::Work(format!("a tag not pushed, {}{unlisted}", tag.name))
        }))
    };
    first().unwrap_or_else(|error| Own::Unknown(unread(&error)))
}

/// Why a write to the clone may be under way: a lock of git's, at the top of
/// its `.git` or on a ref, or one cargo holds while it builds; or why that
/// can't be told.
fn write_pending(clone: &Path) -> Option<String> {
    lock_held(clone).unwrap_or_else(|why| {
        Some(format!(
            "whether it is being written to can't be read: {why}"
        ))
    })
}

/// What is in `dir`, nothing without it.
fn paths_in(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let unread = |error: io::Error| format!("{} {error}", dir.display());
    match fs::read_dir(dir) {
        Ok(entries) => entries
            .map(|entry| entry.map(|entry| entry.path()).map_err(unread))
            .collect(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(unread(error)),
    }
}

/// The write that may be under way in `clone`, `None` with no lock.
///
/// # Errors
/// Names a place of a lock that can't be read.
fn lock_held(clone: &Path) -> Result<Option<String>, String> {
    let unread = |path: &Path, error: io::Error| format!("{} {error}", path.display());
    let dirs_in = |dir: &Path| -> Result<Vec<PathBuf>, String> {
        let mut dirs = Vec::new();
        for path in paths_in(dir)? {
            if is_dir(&path).map_err(|error| unread(&path, error))? {
                dirs.push(path);
            }
        }
        Ok(dirs)
    };
    let git = clone.join(".git");
    let mut tops = paths_in(&git)?;
    let mut pending = vec![git.join("refs")];
    while let Some(dir) = pending.pop() {
        pending.extend(dirs_in(&dir)?);
        tops.extend(paths_in(&dir)?);
    }
    if let Some(lock) = tops
        .iter()
        .find(|path| path.extension().is_some_and(|kind| kind == "lock"))
    {
        return Ok(Some(format!(
            "a git write may be under way: {}",
            lock.display()
        )));
    }
    let target = clone.join("target");
    if !is_dir(&target).map_err(|error| unread(&target, error))? {
        return Ok(None);
    }
    let mut dirs = vec![target.clone()];
    for top in dirs_in(&target)? {
        // A profile's own directories hold no lock, and one can be huge.
        let profile = top.join(".fingerprint");
        if !is_dir(&profile).map_err(|error| unread(&profile, error))? {
            dirs.extend(dirs_in(&top)?);
        }
        dirs.push(top);
    }
    for lock in dirs
        .iter()
        .flat_map(|dir| [dir.join(".cargo-lock"), dir.join(".build-lock")])
    {
        if !is_file(&lock).map_err(|error| unread(&lock, error))? {
            continue;
        }
        let probed = fs::File::open(&lock)
            .map_err(fs::TryLockError::Error)
            .and_then(|file| HeldFile::try_lock(file).map_err(|(_, error)| error));
        match probed {
            Ok(_) => {}
            Err(fs::TryLockError::WouldBlock) => {
                return Ok(Some(format!(
                    "a build may be under way: {}",
                    lock.display()
                )));
            }
            Err(fs::TryLockError::Error(error)) => return Err(unread(&lock, error)),
        }
    }
    Ok(None)
}

/// A clone as [`Pass::judge`] found it.
pub(super) struct Judged {
    own: Own,
    /// All that was in it then.
    seen: Result<Vec<Item>, String>,
    /// The lines of the parts of its `target` that cargo didn't make.
    parts: Vec<String>,
}

/// One cleaning of a step's clones, its lines and the bytes it freed.
pub(super) struct Pass<'a> {
    run: &'a Run,
    step: &'a str,
    /// Whether the step is over, so a job of its own left in a clone is
    /// stopped.
    pub(super) settled: bool,
    /// When to start no further deletion.
    pub(super) until: Option<Instant>,
    pub(super) lines: Vec<String>,
    freed: u64,
}

impl<'a> Pass<'a> {
    pub(super) const fn new(run: &'a Run, step: &'a str) -> Self {
        Self {
            run,
            step,
            settled: false,
            until: None,
            lines: Vec::new(),
            freed: 0,
        }
    }

    /// Whether a running process works in `clone`: `None` with no list of
    /// working directories.
    fn worked_in(clone: &Path) -> Option<bool> {
        let real = fs::canonicalize(clone).ok()?;
        bindings::working_directories()
            .map(|paths| paths.iter().any(|path| path.starts_with(&real)))
    }

    /// Refuse to start on `entry` past the time given.
    ///
    /// # Errors
    /// The line of what stays.
    fn in_time(&self, entry: &Entry) -> Result<(), String> {
        if self.until.is_some_and(|until| Instant::now() >= until) {
            return Err(format!(
                "kept {} no time was left for it",
                entry.path.display()
            ));
        }
        Ok(())
    }

    /// The checks before a deletion: no agent may still work on a settled step,
    /// the clone is still one of this step's, no process works in it and no
    /// write to it is under way. With `stop`, the jobs a settled step left in
    /// it are stopped first, each by its registry entry as `stop-jobs` does:
    /// what is in the clone is then judged afterwards.
    ///
    /// # Errors
    /// The line of what stays.
    fn may_go(&mut self, entry: &Entry, stop: bool) -> Result<(), String> {
        let shown = entry.path.display();
        if self.settled
            && let Some(why) = still_owned(self.run, self.step)
        {
            return Err(format!("kept {shown} {why}"));
        }
        if !clones_under(&entry.root, self.step)?.contains(&entry.clone) {
            return Err(format!("kept {shown} no longer a clone of the step"));
        }
        if !is_dir(&entry.path).map_err(|error| format!("kept {shown} {error}"))? {
            return Ok(());
        }
        let mut busy = Self::worked_in(&entry.clone);
        if busy == Some(true) && self.settled && stop {
            let dir = entry.root.join("steps").join(self.step);
            let stopped = replying::stop_step_jobs(
                self.run,
                &[(self.step.to_owned(), dir)],
                CLEAN_STOP_REASON,
            )
            .map_err(|why| format!("busy {shown} process, and its jobs can't be stopped: {why}"))?;
            if !stopped.is_empty() {
                self.lines.extend(stopped);
                busy = Self::worked_in(&entry.clone);
            }
        }
        match busy {
            None => return Err(format!("busy {shown} unknown")),
            Some(true) => return Err(format!("busy {shown} process")),
            Some(false) => {}
        }
        write_pending(&entry.clone).map_or(Ok(()), |why| Err(format!("kept {shown} {why}")))
    }

    /// Delete the entry, which [`Entry::open`] found to be the one looked at; of
    /// a clone, only what `seen` lists.
    fn delete(&mut self, entry: &Entry, opened: Opened, bytes: u64, seen: Option<&[Item]>) {
        let path = entry.path.display();
        self.lines.push(match opened.remove(seen) {
            Ok(()) => {
                self.freed += bytes;
                format!("removed {path} {bytes}")
            }
            Err(error) => format!("kept {path} {error}"),
        });
    }

    /// Delete the entry, build output, if it may go. Its bytes are counted
    /// first, which takes its time, so nothing comes between the checks and the
    /// deletion. That it is build output through and through is checked again.
    ///
    /// # Errors
    /// The line of what stays.
    pub(super) fn remove(&mut self, entry: &Entry) -> Result<(), String> {
        self.in_time(entry)?;
        let (bytes, _) = tree_bytes(&entry.path);
        self.may_go(entry, false)?;
        if !build_output(&entry.whole()).entries.contains(entry) {
            return Err(format!(
                "kept {} it changed meanwhile",
                entry.path.display()
            ));
        }
        self.delete(entry, entry.open()?, bytes, None);
        Ok(())
    }

    /// Delete each entry that may go.
    fn remove_each(&mut self, entries: &[Entry]) {
        for entry in entries {
            if let Err(kept) = self.remove(entry) {
                self.lines.push(kept);
            }
        }
    }

    /// Delete the build output of a clone that stays, or is still to be saved.
    /// The lines of the parts that cargo didn't make.
    fn remove_build(&mut self, clone: &Entry) -> Vec<String> {
        let built = build_output(clone);
        self.remove_each(&built.entries);
        built.kept
    }

    /// Save the work the clone alone holds, then delete the clone. Once the
    /// save is checked, no deadline throws it away.
    ///
    /// # Errors
    /// Why it stays.
    fn save_and_remove(&mut self, entry: &Entry, why: &str) -> Result<(), String> {
        self.in_time(entry)?;
        let kept = |cause: String| {
            format!(
                "kept {} {why}, which can't be saved: {}",
                entry.path.display(),
                one_line(&cause)
            )
        };
        let dir = entry.root.join("steps").join(self.step);
        let saved = leftover::save(&dir, &entry.clone).map_err(kept)?;
        // The save took its time: every check is made again.
        let (bytes, _) = tree_bytes(&entry.path);
        self.may_go(entry, false)?;
        let opened = entry.open()?;
        saved.unchanged(&entry.clone).map_err(kept)?;
        let archive = saved.keep().map_err(kept)?;
        self.lines.push(format!(
            "saved {} {} {why}",
            entry.path.display(),
            archive.display()
        ));
        self.delete(entry, opened, bytes, Some(&saved.listing));
        Ok(())
    }

    /// Look at a clone for work of its own, its build output deleted first, so
    /// that no more than its listing goes with it.
    pub(super) async fn judge(&mut self, entry: &Entry, heads: &[String]) -> Judged {
        let parts = self.remove_build(entry);
        let look = || leftover::listing(&entry.clone);
        let mut seen = look();
        let mut own = own_work(entry, heads).await;
        if matches!(own, Own::Nothing) && look() != seen {
            // Git may have written the file times in its index anew.
            seen = look();
            own = own_work(entry, heads).await;
        }
        Judged { own, seen, parts }
    }

    /// Delete a clone judged to hold no work of its own, once every check is
    /// made again and it is still as it was judged.
    ///
    /// # Errors
    /// Why it stays.
    fn remove_judged(&mut self, entry: &Entry, seen: &[Item]) -> Result<(), String> {
        self.in_time(entry)?;
        let (bytes, _) = tree_bytes(&entry.path);
        self.may_go(entry, false)?;
        let opened = entry.open()?;
        leftover::same(&entry.clone, seen)
            .map_err(|why| format!("kept {} {why}", entry.path.display()))?;
        self.delete(entry, opened, bytes, Some(seen));
        Ok(())
    }

    /// Delete one clone of a settled step, saving first what it alone holds.
    /// One that can't be judged or saved loses its build output alone. It is
    /// judged only once no process works in it.
    ///
    /// # Errors
    /// Why it stays.
    async fn remove_clone(&mut self, entry: &Entry, heads: &[String]) -> Result<(), String> {
        self.in_time(entry)?;
        self.may_go(entry, true)?;
        let judged = self.judge(entry, heads).await;
        self.finish(entry, judged)
    }

    /// Delete the clone, or save it first, or keep it, as it was judged.
    ///
    /// # Errors
    /// Why it stays.
    pub(super) fn finish(&mut self, entry: &Entry, judged: Judged) -> Result<(), String> {
        let Judged { own, seen, parts } = judged;
        match own {
            Own::Nothing => {
                let seen = seen.map_err(|why| format!("kept {} {why}", entry.path.display()))?;
                self.remove_judged(entry, &seen)
            }
            Own::Work(why) => {
                let saved = self.save_and_remove(entry, &why);
                if saved.is_err() {
                    // A clone that was saved has them in its archive.
                    self.lines.extend(parts);
                }
                saved
            }
            Own::Unknown(why) => {
                self.lines
                    .push(format!("kept {} {why}", entry.path.display()));
                self.lines.extend(parts);
                Ok(())
            }
        }
    }

    /// Delete each clone of a settled step ([`Self::remove_clone`]).
    async fn remove_clones(&mut self, found: Found, heads: &[String]) {
        self.lines.extend(found.kept);
        for entry in &found.entries {
            if let Err(kept) = self.remove_clone(entry, heads).await {
                self.lines.push(kept);
            }
        }
    }

    /// Delete the build output alone of each clone of a landed step whose merge
    /// is not shown.
    pub(super) fn remove_builds(&mut self, found: Found) {
        self.lines.extend(found.kept);
        for entry in &found.entries {
            if let Err(kept) = self.in_time(entry) {
                self.lines.push(kept);
                continue;
            }
            let built = build_output(entry);
            if !built.entries.is_empty()
                && let Err(kept) = self.may_go(entry, true)
            {
                self.lines.push(kept);
                continue;
            }
            let parts = self.remove_build(entry);
            self.lines.extend(parts);
        }
    }

    /// The lines, the last `freed <step> <bytes>`.
    fn end(mut self) -> Vec<String> {
        self.lines
            .push(format!("freed {} {}", self.step, self.freed));
        self.lines
    }
}

/// The scratch roots with clones of a step, each with the lock on them, or why
/// they are not this cleaning's.
pub(super) struct Held {
    pub(super) roots: BTreeMap<PathBuf, Result<HeldFile, String>>,
}

/// Hold the step's clone directories against another cleaning of them, until
/// what is returned is dropped. Every cleaning takes them in the order of their
/// real paths, so no two wait for each other, and none waits past `until` or
/// [`LOCK_WAIT`].
pub(super) fn hold_clones(run: &Run, step: &str, until: Option<Instant>) -> Held {
    let last = Instant::now() + LOCK_WAIT;
    let last = until.map_or(last, |until| until.min(last));
    let real = |root: &PathBuf| fs::canonicalize(root).unwrap_or_else(|_| root.clone());
    let mut roots: Vec<PathBuf> = scratch_roots(run)
        .into_iter()
        .filter(|root| clones_under(root, step).is_ok_and(|clones| !clones.is_empty()))
        .collect();
    roots.sort_by_cached_key(real);
    let lock = |root: &Path| -> Result<HeldFile, String> {
        let unheld = |error: &dyn std::fmt::Display| format!("its lock can't be taken: {error}");
        let mut clones = fs::File::open(root.join("steps").join(step).join(CLONES))
            .map_err(|error| unheld(&error))?;
        loop {
            match HeldFile::try_lock(clones) {
                Ok(held) => {
                    forget();
                    return Ok(held);
                }
                Err((again, fs::TryLockError::WouldBlock)) if Instant::now() < last => {
                    clones = again;
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err((_, fs::TryLockError::WouldBlock)) => {
                    return Err("another cleaning is at work on it".to_owned());
                }
                Err((_, fs::TryLockError::Error(error))) => return Err(unheld(&error)),
            }
        }
    };
    Held {
        roots: roots
            .into_iter()
            .map(|root| {
                let held = lock(&root);
                (root, held)
            })
            .collect(),
    }
}

/// Why the merge of one of `changes` is not known to be of the change agreed
/// on at `heads`, those of `prs`, as a landing judges it: `None` when each
/// merged at its agreed head, at one that makes the same change, or at one the
/// operator settled or accepted unreviewed (#10275) in its `row`. A PR with
/// no head there was agreed on nowhere.
async fn another_change(
    forge: &dyn RunForge,
    (prs, heads): (&[String], &[String]),
    row: &Step,
    changes: &[ChangeRequest],
) -> Option<String> {
    // An acceptance of a merge covers its very head, whatever head was agreed on.
    for change in changes {
        let (pr, head) = (&change.reference, &change.head);
        if unreviewed::accepted(row, pr, head) == Some(false) {
            return Some(format!(
                "{pr} merged at {head}, not at the head the operator accepted"
            ));
        }
    }
    let step = step_prs(prs, heads);
    for (pr, agreed) in prs.iter().zip(heads).filter(|(_, at)| is_sha(at)) {
        let Some(change) = changes.iter().find(|change| change.reference == *pr) else {
            continue;
        };
        if unreviewed::accepted(row, pr, &change.head).is_some() {
            continue;
        }
        let merge = (pr.as_str(), agreed.as_str(), change.head.as_str());
        let why = elsewhere::unresolved(forge, &step, &row.note, merge).await;
        if why.is_some() {
            return why;
        }
    }
    None
}

/// The merged PRs `changes` and the head each was agreed on at: the row's.
/// Until a hand-back records what an owner landed, `row` may have a
/// predecessor's heads, or none: those of the step's newest landing count in
/// their place once it merged these very PRs (#9973).
///
/// # Errors
/// Once a landing of this run was tried, names a PR with an agreed head in
/// neither: nothing shows that what merged is what was agreed on.
fn agreed_heads(
    run: &Run,
    row: &Step,
    changes: &[ChangeRequest],
) -> Result<(Vec<String>, Vec<String>), String> {
    let recorded = (row.mr.clone(), row.head.clone());
    if row.state.is_landed() {
        return Ok(recorded);
    }
    let Some(landing) = newest_landing(run, &row.name)? else {
        return Ok(recorded);
    };
    let merged: BTreeSet<&String> = changes.iter().map(|change| &change.reference).collect();
    let agreed = if landing.end.as_ref().is_some_and(|end| end.merged)
        && landing.prs.iter().collect::<BTreeSet<_>>() == merged
    {
        (landing.prs, landing.heads)
    } else {
        recorded
    };
    let has_head = |change: &&ChangeRequest| {
        let mut pairs = agreed.0.iter().zip(&agreed.1);
        pairs.any(|(pr, head)| *pr == change.reference && is_sha(head))
    };
    if let Some(change) = changes.iter().find(|change| !has_head(change)) {
        return Err(format!(
            "{} merged at {}, and neither the step's newest landing nor its row has an agreed head for it",
            change.reference, change.head
        ));
    }
    Ok(agreed)
}

/// The heads of the PRs of `row`, once the forge shows each of them merged now
/// (#9788), as the change agreed on. The PRs are the step's complete set, else
/// the `given` ones when each is shown to be the step's. A step done with no
/// PR recorded or given has none.
///
/// # Errors
/// Why its clones may not go.
async fn merged_heads(
    forge: &dyn RunForge,
    run: &Run,
    row: &Step,
    given: &[String],
) -> Result<Vec<String>, String> {
    let name = &row.name;
    if let Some(merge) = elsewhere::open(&row.note) {
        return Err(format!(
            "{} is still to be settled",
            elsewhere::merged_at(&merge.pr, &merge.head, &merge.agreed)
        ));
    }
    let dir = run.step_dir(name)?;
    let files = round_inputs::verified(forge, run, name, &dir, given).await?;
    let mut prs = round_inputs::complete(forge, run, name, &dir, &files).await?;
    let recorded = !prs.is_empty();
    let set: BTreeSet<&String> = given.iter().collect();
    if set.len() != given.len() {
        return Err(format!("--prs {} names a PR twice", given.join(",")));
    }
    if recorded && !given.is_empty() && set != prs.iter().collect() {
        return Err(format!(
            "--prs {} are not the step's PRs, {}",
            given.join(","),
            prs.join(",")
        ));
    }
    if !recorded {
        prs = given.to_vec();
    }
    if prs.is_empty() {
        if row.state == StepState::Done && round_inputs::known(run, name, &files)?.is_empty() {
            return Ok(Vec::new());
        }
        return Err(format!("`{name}` is {} with no PR", row.state));
    }
    let (changes, _) = reviewing::current(forge, &prs).await?;
    for change in &changes {
        if !recorded
            && let Some(why) = round_inputs::foreign(forge, run, name, &dir, &files, change).await?
        {
            return Err(why);
        }
        if change.state != ChangeState::Merged {
            return Err(format!(
                "`{name}` is {}: {} is not merged",
                row.state, change.reference
            ));
        }
    }
    let (agreed_prs, agreed) = agreed_heads(run, row, &changes)?;
    if let Some(why) = another_change(forge, (&agreed_prs, &agreed), row, &changes).await {
        return Err(why);
    }
    let reviewed = inputs::records(name, &files).flat_map(|record| record.heads());
    let merged = changes.into_iter().map(|change| change.head);
    Ok(merged
        .chain(row.head.clone())
        .chain(agreed)
        .chain(reviewed)
        .collect())
}

/// Why an agent of the settled `step` may still be at work: the run lists it,
/// or its log says that a fixer started and did not end, or neither can be read.
pub(super) fn still_owned(run: &Run, step: &str) -> Option<&'static str> {
    match fs::read_to_string(run.dir.join("running")) {
        Ok(text) if parse_list(&text).iter().any(|name| name == step) => {
            return Some("its owner may be at work");
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Some("the list of owners at work can't be read"),
    }
    let open_fixer = |root: &PathBuf| {
        !replying::open_fixers(&root.join("steps").join(step), step)
            .is_ok_and(|open| open.is_empty())
    };
    scratch_roots(run)
        .iter()
        .any(open_fixer)
        .then_some("a fixer may be at work")
}

/// Whether the step is over, so its clones go: landed or dropped.
pub(super) const fn is_settled(state: StepState) -> bool {
    state.is_landed() || matches!(state, StepState::Dropped)
}

/// Delete one landed step's clones, once the forge shows its PRs merged
/// ([`merged_heads`]), which are the `given` ones if any, or a dropped step's.
/// A clone's own work is saved first ([`own_work`]). The last line is
/// `freed <step> <bytes>`, when no agent may still work on the step.
///
/// # Errors
/// Refuses an unsafe step name.
pub async fn clean_step(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
    given: &[String],
) -> Result<Vec<String>, String> {
    clean_step_until(forge, run, step, given, None).await
}

/// [`clean_step`], starting nothing past `until`.
pub(super) async fn clean_step_until(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
    given: &[String],
    until: Option<Instant>,
) -> Result<Vec<String>, String> {
    if !is_token(step) {
        return Err(format!("`{step}` is not a step name"));
    }
    if let Err(why) =
        super::recovering::refuse(run, step).and_then(|()| super::unfinished::refuse(run, step))
    {
        return Ok(vec![format!("kept {step} {why}")]);
    }
    let held = hold_clones(run, step, until);
    let found = find(run, step, &held);
    let mut pass = Pass {
        settled: true,
        until,
        ..Pass::new(run, step)
    };
    if found.entries.is_empty() {
        pass.lines = found.kept;
        return Ok(pass.end());
    }
    if let Err(kept) = pass.in_time(&found.entries[0]) {
        // The forge takes its time too.
        pass.lines = found.kept;
        pass.lines.push(kept);
        for entry in &found.entries[1..] {
            pass.lines.extend(pass.in_time(entry).err());
        }
        return Ok(pass.end());
    }
    let table = run.table()?;
    let row = table.get(step).ok_or_else(|| format!("no step `{step}`"))?;
    let heads = if row.state == StepState::Dropped {
        if let Some(why) = still_owned(run, step) {
            return Ok(vec![format!("kept {step} {why}")]);
        }
        Ok(Vec::new())
    } else {
        merged_heads(forge, run, row, given).await
    };
    match heads {
        Ok(heads) => pass.remove_clones(found, &heads).await,
        Err(why) => {
            pass.lines.push(format!("kept {step} {why}"));
            pass.remove_builds(found);
            // As before, a step with nothing to free has this line alone.
            if pass.lines.len() == 1 {
                return Ok(pass.lines);
            }
        }
    }
    Ok(pass.end())
}

/// Free the build output of an open step's clones whose agent has ended
/// (`checkpoint`). The last line is `freed <step> <bytes>`.
///
/// # Errors
/// Refuses an unsafe step name.
pub fn free_ended(run: &Run, step: &str) -> Result<Vec<String>, String> {
    if !is_token(step) {
        return Err(format!("`{step}` is not a step name"));
    }
    if let Err(why) =
        super::recovering::refuse(run, step).and_then(|()| super::unfinished::refuse(run, step))
    {
        return Ok(vec![format!("kept {step} {why}")]);
    }
    Ok(free(run, step, find_ended(run, step)))
}

/// Free the build output of the clones of this run's fixers of `step` whose
/// hand-back was taken in (`fixer-check`). No line without any.
///
/// # Errors
/// Refuses an unsafe step name.
pub fn free_fixers(run: &Run, step: &str) -> Result<Vec<String>, String> {
    let fixers = fixing::ended_clones(&run.step_dir(step)?);
    let mut found = Found::default();
    match clones_under(&run.dir, step) {
        Ok(clones) => {
            for clone in clones.into_iter().filter(|clone| fixers.contains(clone)) {
                match Entry::find(&run.dir, &clone) {
                    Ok(entry) => {
                        let built = build_output(&entry);
                        found.entries.extend(built.entries);
                        found.kept.extend(built.kept);
                    }
                    Err(kept) => found.kept.push(kept),
                }
            }
        }
        Err(kept) => found.kept.push(kept),
    }
    if found.entries.is_empty() && found.kept.is_empty() {
        return Ok(Vec::new());
    }
    Ok(free(run, step, found))
}

/// Delete what was found of an open step, keeping what a running process works
/// in. The last line is `freed <step> <bytes>`.
fn free(run: &Run, step: &str, found: Found) -> Vec<String> {
    let mut pass = Pass::new(run, step);
    pass.lines = found.kept;
    pass.remove_each(&found.entries);
    pass.end()
}

/// Clean every landed and dropped step of `epic` at the end of its loop, whose
/// directory is `dir`, and say what stays (#9995): `left nothing`, or `left
/// <n> <bytes>` and a `left-clone <path> <bytes> <why>` line for each clone
/// and each place that can't be read. The paths are this machine's, so the
/// lines are for the operator alone. It never fails: what goes wrong is why a
/// clone stays.
pub(super) fn clean_at_end(dir: &Path, epic: &str) -> Vec<String> {
    let until = Instant::now() + END_BUDGET;
    let Some(parent) = dir.parent() else {
        return vec!["left unknown the loop has no run root".to_owned()];
    };
    let (roots, unread) = roots_in(parent, epic);
    // The run of the session that ended has the epic's state as it was last
    // known: no other run's may stand in for it.
    let read = ledger::concluded_run(dir, epic, &roots, &unread)
        .and_then(|path| {
            // Its real place is beside the loop's still.
            let run = Run::open(&path)?;
            let beside = fs::canonicalize(parent).ok();
            if run.dir.parent().map(Path::to_path_buf) == beside {
                Ok(run)
            } else {
                Err(format!("{} is no run beside the loop", path.display()))
            }
        })
        .and_then(|run| run.table().map(|table| (run, table)))
        .map_err(|why| format!("the state of its step can't be told: {}", one_line(&why)));
    let mut cleaned: Vec<(String, Vec<String>)> = Vec::new();
    if let Ok((run, table)) = &read {
        let settled = || table.steps.iter().filter(|step| is_settled(step.state));
        let done = with_forge(epic, async |forge, _| {
            for step in settled().filter(|step| has_clones(&roots, &step.name)) {
                let lines = clean_step_until(forge, run, &step.name, &[], Some(until))
                    .await
                    .unwrap_or_else(|why| vec![format!("kept {} {why}", step.name)]);
                cleaned.push((step.name.clone(), lines));
            }
            Ok(())
        });
        if let Err(why) = done {
            for step in settled() {
                cleaned.push((step.name.clone(), vec![format!("kept {} {why}", step.name)]));
            }
        }
    }
    let mut left: Vec<(u64, String)> = unread.into_iter().map(|line| (0, line)).collect();
    for root in &roots {
        let steps = match step_names(root) {
            Ok(steps) => steps,
            Err(why) => {
                left.push((0, why));
                continue;
            }
        };
        // Nothing is deleted of a run of another protocol or a damaged pin.
        let foreign = check_pin(root).err();
        for step in steps {
            let clones = clones_under(root, &step).unwrap_or_else(|kept| {
                left.push((0, kept.trim_start_matches("kept ").to_owned()));
                Vec::new()
            });
            let state = read
                .as_ref()
                .map(|(_, table)| table.get(&step).map(|row| row.state));
            for clone in clones {
                let why = foreign
                    .clone()
                    .or_else(|| why_left(&step, &clone, &cleaned));
                let why = why.unwrap_or_else(|| match &state {
                    Ok(Some(state)) => format!("its step {step} is {state}"),
                    Ok(None) => format!("the epic has no step {step}"),
                    Err(why) => (*why).clone(),
                });
                let (bytes, whole) = tree_bytes(&clone);
                let part = if whole { "" } else { "at least, " };
                left.push((
                    bytes,
                    format!("{} {bytes} {part}{}", clone.display(), one_line(&why)),
                ));
            }
            match clones_in(root, &step, CLONES_LEFT) {
                Ok(aside) => left.extend(aside.iter().map(|clone| {
                    let (bytes, whole) = tree_bytes(clone);
                    let part = if whole { "" } else { "at least, " };
                    let why = "its agent fell silent, and it may have work that was never pushed";
                    (bytes, format!("{} {bytes} {part}{why}", clone.display()))
                })),
                Err(kept) => left.push((0, kept.trim_start_matches("kept ").to_owned())),
            }
        }
    }
    if left.is_empty() {
        return vec!["left nothing".to_owned()];
    }
    let bytes: u64 = left.iter().map(|(bytes, _)| bytes).sum();
    let mut lines = vec![format!("left {} {bytes}", left.len())];
    lines.extend(
        left.into_iter()
            .map(|(_, line)| format!("left-clone {line}")),
    );
    lines
}

/// The names in the root's `steps/`, none without one.
///
/// # Errors
/// Names the directory when it can't be read, or is a symlink or none.
fn step_names(root: &Path) -> Result<Vec<String>, String> {
    let steps = root.join("steps");
    let unread = |error: io::Error| format!("{} {error}", steps.display());
    match fs::symlink_metadata(&steps) {
        Ok(meta) if meta.file_type().is_dir() => {}
        Ok(_) => return Err(format!("{} not a directory of the run", steps.display())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(unread(error)),
    }
    let mut names = Vec::new();
    for entry in fs::read_dir(&steps).map_err(unread)? {
        let entry = entry.map_err(unread)?;
        // A file beside the step directories holds no clone.
        if !entry.file_type().map_err(unread)?.is_file() {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    names.sort();
    Ok(names)
}

/// Why the cleaning kept `clone`, by its own line, else its step's.
fn why_left(step: &str, clone: &Path, cleaned: &[(String, Vec<String>)]) -> Option<String> {
    let lines = &cleaned.iter().rev().find(|(name, _)| name == step)?.1;
    let of = |what: &str| {
        lines.iter().find_map(|line| {
            let (word, rest) = line.split_once(' ')?;
            let why = rest.strip_prefix(what)?.strip_prefix(' ')?;
            match word {
                "kept" => Some(why.to_owned()),
                "busy" => Some(format!("busy {why}")),
                _ => None,
            }
        })
    };
    of(&clone.display().to_string()).or_else(|| of(step))
}

/// The `clean` verb: refuse a step that is neither merged nor dropped, then
/// delete its clones.
///
/// # Errors
/// Refuses an unknown step, or one that is neither landed nor merged on the forge.
pub fn clean(args: &CleanArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let step = run
        .table()?
        .get(&args.step)
        .cloned()
        .ok_or_else(|| format!("no step `{}`", args.step))?;
    with_forge(&run.epic(), async |forge, _| {
        if !is_settled(step.state) {
            // An owner that lands its own step cleans before its hand-back
            // moves the table.
            let heads = merged_heads(forge, &run, &step, &args.prs).await?;
            if let Err(why) = super::recovering::refuse(&run, &step.name)
                .and_then(|()| super::unfinished::refuse(&run, &step.name))
            {
                return Ok(Outcome::ok(vec![format!("kept {} {why}", step.name)]));
            }
            // Its owner may still have a job at work, so none is stopped here.
            // The running list still has the owner that asks for this.
            let held = hold_clones(&run, &step.name, None);
            let mut pass = Pass::new(&run, &step.name);
            pass.remove_clones(find(&run, &step.name, &held), &heads)
                .await;
            return Ok(Outcome::ok(pass.end()));
        }
        clean_step(forge, &run, &step.name, &args.prs)
            .await
            .map(Outcome::ok)
    })
}
