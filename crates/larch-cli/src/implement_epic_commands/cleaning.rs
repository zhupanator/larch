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
//! output alone.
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
    clone::{Git, changed_names, failed, git_ref},
    fixing, ledger, leftover, replying, reviewing, round_inputs,
};
use larch_adapters::{
    GitLsRemoteTarget, GitRemote, GixRepository, LsRemoteRequest, NoopProcessObserver,
    TokioProcessRunner, probe_working_directories, runtime::Cancellation,
};
use larch_core::{
    ObjectId, ReferenceTarget, RepositoryError, RepositoryRead as _, Revision, StatusOptions,
    implement_epic::{
        elsewhere,
        forge::{ChangeRequest, ChangeState, RunForge},
        handback::{Verdict, v2::parse_owner_v2},
        identity::step_prs,
        inputs, is_token,
        table::{Step, StepState, is_sha, one_line},
    },
};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs, io,
    os::unix::ffi::OsStrExt as _,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

/// Why a cleaning stops the jobs a settled step left running in its clones.
const CLEAN_STOP_REASON: &str = "left running in a clone of a finished step";
/// How long `loop-end` starts deleting before it leaves the rest and says so.
const END_BUDGET: Duration = Duration::from_secs(200);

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

/// The run directories that may hold this step's clones: this run and every
/// directory beside it whose `epic` file names the same epic.
pub(super) fn scratch_roots(run: &Run) -> Vec<PathBuf> {
    let own = fs::canonicalize(&run.dir).unwrap_or_else(|_| run.dir.clone());
    let mut roots = vec![run.dir.clone()];
    if let Some(parent) = run.dir.parent() {
        let (mut siblings, _) = roots_in(parent, &run.epic());
        siblings.retain(|path| fs::canonicalize(path).is_ok_and(|real| real != own));
        roots.extend(siblings);
    }
    roots
}

/// The directories in `parent` whose `epic` file names `epic`, by name, and a
/// line for each place that could not be read, so may be one.
fn roots_in(parent: &Path, epic: &str) -> (Vec<PathBuf>, Vec<String>) {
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
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        match fs::read_to_string(entry.path().join("epic")) {
            Ok(text) if text.trim() == epic => roots.push(entry.path()),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => unread.push(format!("{} {error}", entry.path().display())),
        }
    }
    roots.sort();
    (roots, unread)
}

/// What to delete, and the lines saying why a place was kept.
#[derive(Default)]
struct Found {
    entries: Vec<Entry>,
    kept: Vec<String>,
}

/// A path to delete, and the clone it is or is in, under the scratch root it
/// was found in: a process working anywhere in the clone keeps it.
#[derive(Clone)]
struct Entry {
    root: PathBuf,
    clone: PathBuf,
    path: PathBuf,
}

/// The entries of the step's clone directory under one scratch root, by name;
/// none without one. The helper never leaves the run's scratch roots.
///
/// # Errors
/// The `kept` line of a directory on the way that is a symlink or no
/// directory, or that cannot be read.
fn clones_under(root: &Path, step: &str) -> Result<Vec<PathBuf>, String> {
    let mut path = root.to_path_buf();
    for part in ["steps", step, CLONES] {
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

/// The step's clones under every scratch root, each to delete whole.
fn find(run: &Run, step: &str) -> Found {
    let mut found = Found::default();
    for root in scratch_roots(run) {
        match clones_under(&root, step) {
            Ok(clones) => found.entries.extend(clones.into_iter().map(|clone| Entry {
                root: root.clone(),
                path: clone.clone(),
                clone,
            })),
            Err(kept) => found.kept.push(kept),
        }
    }
    found
}

/// The files cargo writes at the top of a `target` directory it builds in.
const CARGO_MARKS: [&str; 2] = ["CACHEDIR.TAG", ".rustc_info.json"];

/// Whether the directory at `target` has one of cargo's marks.
fn cargo_marked(target: &Path) -> bool {
    let kind = |path: &Path| fs::symlink_metadata(path).map(|meta| meta.file_type());
    kind(target).is_ok_and(|kind| kind.is_dir())
        && CARGO_MARKS
            .iter()
            .any(|mark| kind(&target.join(mark)).is_ok_and(|kind| kind.is_file()))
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

/// Whether `path`, in a marked `target`, is a directory cargo builds in: one
/// it always names so, one with a profile's files, or a target triple's, which
/// has such profiles in it.
fn cargo_dir(path: &Path) -> bool {
    let is_dir =
        |path: &Path| fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_dir());
    let profile = |path: &Path| is_dir(path) && is_dir(&path.join(".fingerprint"));
    let named = path
        .file_name()
        .is_some_and(|name| CARGO_DIRS.iter().any(|known| name == *known));
    is_dir(path)
        && (named
            || profile(path)
            || fs::read_dir(path).is_ok_and(|entries| {
                entries
                    .filter_map(Result::ok)
                    .any(|entry| profile(&entry.path()))
            }))
}

/// The clone's build output to delete, and a line for each part that stays.
#[derive(Default)]
struct Built {
    entries: Vec<Entry>,
    kept: Vec<String>,
}

/// The clone's build output: its own `target` directory, when cargo marked it
/// and git tracks nothing in it. A symlink is none, nor is a `target` that
/// something else made. With anything in it that cargo did not make, only the
/// directories cargo builds in go, and its mark stays with the rest.
fn build_output(root: &Path, clone: &Path) -> Built {
    let path = clone.join("target");
    let entry = |path: PathBuf| Entry {
        root: root.to_path_buf(),
        clone: clone.to_path_buf(),
        path,
    };
    let kept = |path: &Path, why: &str| Built {
        kept: vec![format!("kept {} {why}", path.display())],
        ..Built::default()
    };
    let is_dir = fs::symlink_metadata(clone).is_ok_and(|meta| meta.file_type().is_dir());
    if !is_dir || !cargo_marked(&path) {
        return Built::default();
    }
    let tracked = GixRepository::open_ignoring_environment(clone)
        .and_then(|repository| repository.tracked_paths());
    match tracked {
        // A file system may fold case: `Target/` is `target/` there.
        Ok(paths)
            if paths.iter().any(|path| {
                path.as_bytes()
                    .split(|byte| *byte == b'/')
                    .next()
                    .is_some_and(|top| top.eq_ignore_ascii_case(b"target"))
            }) =>
        {
            return Built::default();
        }
        Ok(_) => {}
        Err(error) => {
            return kept(
                &path,
                &format!("what git tracks in it can't be read: {error}"),
            );
        }
    }
    let inside = fs::read_dir(&path).and_then(|entries| {
        entries
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<Vec<_>>>()
    });
    let mut inside = match inside {
        Ok(inside) => inside,
        Err(error) => return kept(&path, &error.to_string()),
    };
    inside.sort();
    let (dirs, rest): (Vec<_>, Vec<_>) = inside.into_iter().partition(|path| cargo_dir(path));
    let foreign: Vec<PathBuf> = rest
        .into_iter()
        .filter(|path| {
            let is_file = fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file());
            !(is_file
                && path
                    .file_name()
                    .is_some_and(|name| CARGO_FILES.iter().any(|known| name == *known)))
        })
        .collect();
    if foreign.is_empty() {
        return Built {
            entries: vec![entry(path)],
            kept: Vec::new(),
        };
    }
    Built {
        entries: dirs.into_iter().map(entry).collect(),
        kept: foreign
            .iter()
            .map(|path| {
                format!(
                    "kept {} nothing shows that cargo made it",
                    path.display().to_string().escape_debug()
                )
            })
            .collect(),
    }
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
    let at_work = run.lists().running.iter().any(|name| name == step);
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
            let built = build_output(&root, &clone);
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

/// Why a directory with no `.git` that can be read is kept: it holds anything
/// but build output cargo marked. `None` for one that doesn't.
fn unknown_work(clone: &Path) -> Option<String> {
    let names: Result<Vec<_>, _> = fs::read_dir(clone).and_then(|entries| {
        entries
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect()
    });
    match names {
        Ok(names) if names.iter().all(|name| name == "target") => (!names.is_empty()
            && !cargo_marked(&clone.join("target")))
        .then(|| "a `target` cargo did not mark, and no `.git`".to_owned()),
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
/// branches, and the tags whose commit is no saved tip, each with its own
/// object, which an annotated tag has beside its commit's.
#[derive(Default)]
struct OpenTips {
    saved: Vec<ObjectId>,
    /// Name and commit.
    tips: Vec<(String, ObjectId)>,
    /// Name, object and commit.
    tags: Vec<(String, ObjectId, ObjectId)>,
}

/// Whether something may be at `path`: only its absence, told for sure, is none.
fn may_exist(path: &Path) -> bool {
    fs::symlink_metadata(path).map_or_else(
        |error| {
            !matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            )
        },
        |_| true,
    )
}

/// Whether the clone holds a change not committed. Git itself compares the
/// tracked files with the index (#9973): the typed read refuses to where an
/// attribute converts line endings, an encoding or a keyword, or a filter
/// applies. No such conversion touches the staged and the untracked files,
/// which that read tells. Both look at this clone alone, whatever the caller's
/// `GIT_*` variables name.
///
/// # Errors
/// That git can't tell, as for a file there that is marked assume-unchanged or
/// skip-worktree: git compares none.
async fn uncommitted(clone: &Path) -> Result<bool, String> {
    let status = GixRepository::open_ignoring_environment(clone)
        .and_then(|repository| repository.local_status(&StatusOptions::default()))
        .map_err(|error| unread(&error))?;
    if !(status.tree_to_index.is_empty()
        && status.untracked.is_empty()
        && status.unmerged.is_empty())
    {
        return Ok(true);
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
    let git = Git::new(clone);
    let changed = git
        .cli()?
        .exact_diff(changed_names(), &git.cancellation)
        .await
        .map_err(|error| unread(&failed("compare its files with its index", &error)))?;
    Ok(!changed.output().stdout().is_empty())
}

/// What a clone alone holds.
enum Own {
    Nothing,
    /// Work found nowhere else, which can be saved.
    Work(String),
    /// Why it can't be told.
    Unknown(String),
}

/// The first look at the clone at `clone` for work found nowhere else (#9788):
/// a change not committed. It leaves the commits on none of the remote branches
/// as last fetched nor under a head in `pushed`, which a tag of the remote's
/// may hold. An entry that is no directory, a symlink among them, is no clone,
/// and what it leads to is not looked at.
///
/// # Errors
/// Why the clone is kept: what it holds, or that git can't tell.
async fn unsaved(clone: &Path, pushed: &[String]) -> Result<OpenTips, Own> {
    if !fs::symlink_metadata(clone).is_ok_and(|meta| meta.file_type().is_dir()) {
        return Ok(OpenTips::default());
    }
    if fs::symlink_metadata(clone.join(".git")).is_err() {
        return unknown_work(clone)
            .map_or_else(|| Ok(OpenTips::default()), |why| Err(Own::Unknown(why)));
    }
    if uncommitted(clone).await.map_err(Own::Unknown)? {
        return Err(Own::Work("uncommitted changes".to_owned()));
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
                match commit(name) {
                    Ok(tip) if saved.contains(&tip) => {}
                    Ok(tip) => tags.push((shown, object, tip)),
                    // One of a tree or a file holds no commit.
                    Err(_) if repository.object(&object)?.is_some() => {}
                    Err(error) => return Err(error),
                }
            } else if !name.starts_with(b"refs/remotes/") {
                tips.push((shown, resolve(name)?));
            }
        }
        // An empty repository has a HEAD that names no commit.
        match resolve(b"HEAD") {
            Ok(head) => tips.push(("HEAD".to_owned(), head)),
            Err(_) if references.is_empty() => {}
            Err(error) => return Err(error),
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

/// What the clone at `clone` alone holds ([`unsaved`]). A commit under a tag
/// that a remote has too is not the clone's own.
async fn own_work(clone: &Path, pushed: &[String]) -> Own {
    let mut open = match unsaved(clone, pushed).await {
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
                .partition(|(name, object, _)| {
                    there.contains(&format!("{}\t{name}", object.to_hex()))
                });
            open.tags = own;
            open.saved.extend(theirs.into_iter().map(|(_, _, tip)| tip));
            String::new()
        }
        Err(why) => format!(", and its remotes' tags can't be read: {why}"),
    };
    let first = || -> Result<Own, RepositoryError> {
        let repository = GixRepository::open_ignoring_environment(clone)?;
        let tags = open.tags.iter().map(|(name, _, tip)| (name, tip));
        let tips = open.tips.iter().map(|(name, tip)| (name, tip));
        for (name, tip) in tips.chain(tags) {
            if !held(&repository, tip, &open.saved)? {
                return Ok(Own::Work(format!("commits not pushed on {name}{unlisted}")));
            }
        }
        Ok(Own::Nothing)
    };
    first().unwrap_or_else(|error| Own::Unknown(unread(&error)))
}

/// Why a write to the clone may be under way: a lock of git's, or one cargo
/// holds while it builds.
fn write_pending(clone: &Path) -> Option<String> {
    let names = |dir: &Path| -> Vec<PathBuf> {
        fs::read_dir(dir).map_or_else(
            |_| Vec::new(),
            |entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.path())
                    .collect()
            },
        )
    };
    let locked = names(&clone.join(".git")).into_iter().find(|path| {
        path.extension()
            .is_some_and(|extension| extension == "lock")
    });
    if let Some(lock) = locked {
        return Some(format!("a git write may be under way: {}", lock.display()));
    }
    let target = clone.join("target");
    let is_dir =
        |path: &PathBuf| fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_dir());
    if !is_dir(&target) {
        return None;
    }
    let tops: Vec<PathBuf> = names(&target).into_iter().filter(is_dir).collect();
    let below: Vec<PathBuf> = tops
        .iter()
        // A profile's own directories hold no lock, and one can be huge.
        .filter(|top| !top.join(".fingerprint").exists())
        .flat_map(|top| names(top))
        .filter(is_dir)
        .collect();
    std::iter::once(&target)
        .chain(&tops)
        .chain(&below)
        .flat_map(|dir| [dir.join(".cargo-lock"), dir.join(".build-lock")])
        .find(|lock| {
            fs::symlink_metadata(lock).is_ok_and(|meta| meta.file_type().is_file())
                && !fs::File::open(lock).is_ok_and(|file| file.try_lock().is_ok())
        })
        .map(|lock| format!("a build may be under way: {}", lock.display()))
}

/// One cleaning of a step's clones, its lines and the bytes it freed.
struct Pass<'a> {
    run: &'a Run,
    step: &'a str,
    /// Whether the step is over, so a job of its own left in a clone is
    /// stopped.
    settled: bool,
    /// When to start no further deletion.
    until: Option<Instant>,
    /// Whether the running processes could not be listed.
    unlisted: bool,
    lines: Vec<String>,
    freed: u64,
}

impl<'a> Pass<'a> {
    const fn new(run: &'a Run, step: &'a str) -> Self {
        Self {
            run,
            step,
            settled: false,
            until: None,
            unlisted: false,
            lines: Vec::new(),
            freed: 0,
        }
    }

    /// Whether a running process works in `clone`: `None` with no list of
    /// working directories.
    async fn worked_in(&mut self, clone: &Path) -> Option<bool> {
        if self.unlisted {
            return None;
        }
        let real = fs::canonicalize(clone).unwrap_or_else(|_| clone.to_path_buf());
        let runner = TokioProcessRunner::new(Arc::new(NoopProcessObserver));
        let listed = probe_working_directories(&runner, &self.run.dir, &Cancellation::new()).await;
        // A failed probe takes its whole time limit, so it is not repeated for
        // each clone.
        self.unlisted = listed.is_none();
        listed.map(|paths| paths.iter().any(|path| path.starts_with(&real)))
    }

    /// The last checks before a deletion: the clone is still one of this
    /// step's, no process works in it and no write to it is under way. The
    /// jobs a settled step left are stopped first, each by its registry entry
    /// as `stop-jobs` does.
    ///
    /// # Errors
    /// The line of what stays.
    async fn may_go(&mut self, entry: &Entry) -> Result<(), String> {
        let shown = entry.path.display();
        if self.until.is_some_and(|until| Instant::now() >= until) {
            return Err(format!("kept {shown} no time was left for it"));
        }
        if !clones_under(&entry.root, self.step)?.contains(&entry.clone) {
            return Err(format!("kept {shown} no longer a clone of the step"));
        }
        if !fs::symlink_metadata(&entry.path).is_ok_and(|meta| meta.file_type().is_dir()) {
            return Ok(());
        }
        let mut busy = self.worked_in(&entry.clone).await;
        if busy == Some(true) && self.settled {
            let dir = entry.root.join("steps").join(self.step);
            let stopped = replying::stop_step_jobs(
                self.run,
                &[(self.step.to_owned(), dir)],
                CLEAN_STOP_REASON,
            )
            .map_err(|why| format!("busy {shown} process, and its jobs can't be stopped: {why}"))?;
            if !stopped.is_empty() {
                self.lines.extend(stopped);
                busy = self.worked_in(&entry.clone).await;
            }
        }
        match busy {
            None => return Err(format!("busy {shown} unknown")),
            Some(true) => return Err(format!("busy {shown} process")),
            Some(false) => {}
        }
        write_pending(&entry.clone).map_or(Ok(()), |why| Err(format!("kept {shown} {why}")))
    }

    /// Delete the entry, which passed [`Self::may_go`].
    fn delete(&mut self, Entry { path, .. }: &Entry) {
        let is_dir = fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_dir());
        let (bytes, _) = tree_bytes(path);
        let removed = if is_dir {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        };
        self.lines.push(match removed {
            Ok(()) => {
                self.freed += bytes;
                format!("removed {} {bytes}", path.display())
            }
            Err(error) => format!("kept {} {error}", path.display()),
        });
    }

    /// Delete each entry that may go.
    async fn remove(&mut self, entries: &[Entry]) {
        for entry in entries {
            match self.may_go(entry).await {
                Ok(()) => self.delete(entry),
                Err(kept) => self.lines.push(kept),
            }
        }
    }

    /// Delete the build output of a clone that stays, or is still to be saved.
    async fn remove_build(&mut self, entry: &Entry) {
        let built = build_output(&entry.root, &entry.clone);
        self.lines.extend(built.kept);
        self.remove(&built.entries).await;
    }

    /// Save the work the clone alone holds, then delete the clone.
    ///
    /// # Errors
    /// Why it stays.
    async fn save_and_remove(&mut self, entry: &Entry, why: &str) -> Result<(), String> {
        self.may_go(entry).await?;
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
        self.may_go(entry).await?;
        saved.unchanged(&entry.clone).map_err(kept)?;
        let archive = saved.keep().map_err(kept)?;
        self.lines.push(format!(
            "saved {} {} {why}",
            entry.path.display(),
            archive.display()
        ));
        self.delete(entry);
        Ok(())
    }

    /// Delete each clone of a settled step, saving first what it alone holds.
    /// One that can't be judged or saved loses its build output alone.
    async fn remove_clones(&mut self, found: Found, heads: &[String]) {
        self.lines.extend(found.kept);
        for entry in &found.entries {
            let mut own = own_work(&entry.clone, heads).await;
            if matches!(own, Own::Work(_)) {
                // Build output git doesn't ignore reads as untracked files.
                self.remove_build(entry).await;
                own = own_work(&entry.clone, heads).await;
            }
            match own {
                Own::Nothing => self.remove(std::slice::from_ref(entry)).await,
                Own::Work(why) => {
                    if let Err(kept) = self.save_and_remove(entry, &why).await {
                        self.lines.push(kept);
                    }
                }
                Own::Unknown(why) => {
                    self.lines
                        .push(format!("kept {} {why}", entry.path.display()));
                    self.remove_build(entry).await;
                }
            }
        }
    }

    /// The lines, the last `freed <step> <bytes>`.
    fn end(mut self) -> Vec<String> {
        self.lines
            .push(format!("freed {} {}", self.step, self.freed));
        self.lines
    }
}

/// Hold the step's clone directories against another cleaning of them, until
/// what is returned is dropped.
fn hold_clones(run: &Run, step: &str) -> Vec<fs::File> {
    scratch_roots(run)
        .iter()
        .filter(|root| clones_under(root, step).is_ok_and(|clones| !clones.is_empty()))
        .filter_map(|root| fs::File::open(root.join("steps").join(step).join(CLONES)).ok())
        .filter(|clones| clones.lock().is_ok())
        .collect()
}

/// Why the merge of one of `changes` is not known to be of the change agreed
/// on at `heads`, those of `prs`, as a landing judges it: `None` when each
/// merged at its agreed head, at one that makes the same change, or at one the
/// operator settled in `note`. A PR with no head there was agreed on nowhere.
async fn another_change(
    forge: &dyn RunForge,
    (prs, heads): (&[String], &[String]),
    note: &str,
    changes: &[ChangeRequest],
) -> Option<String> {
    let step = step_prs(prs, heads);
    for (pr, agreed) in prs.iter().zip(heads).filter(|(_, at)| is_sha(at)) {
        let Some(change) = changes.iter().find(|change| change.reference == *pr) else {
            continue;
        };
        let merge = (pr.as_str(), agreed.as_str(), change.head.as_str());
        let why = elsewhere::unresolved(forge, &step, note, merge).await;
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
    if let Some(why) = another_change(forge, (&agreed_prs, &agreed), &row.note, &changes).await {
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

/// Why an agent of the dropped `step` may still be at work: the run lists it,
/// or its log says that a fixer started and did not end.
fn still_owned(run: &Run, step: &str) -> Option<&'static str> {
    if run.lists().running.iter().any(|name| name == step) {
        return Some("its owner may be at work");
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

/// [`clean_step`], starting no deletion past `until`.
async fn clean_step_until(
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
    let _held = hold_clones(run, step);
    let found = find(run, step);
    let mut pass = Pass {
        settled: true,
        until,
        ..Pass::new(run, step)
    };
    if found.entries.is_empty() {
        pass.lines = found.kept;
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
            pass.lines.extend(found.kept);
            for entry in &found.entries {
                pass.remove_build(entry).await;
            }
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
pub async fn free_ended(run: &Run, step: &str) -> Result<Vec<String>, String> {
    if !is_token(step) {
        return Err(format!("`{step}` is not a step name"));
    }
    if let Err(why) =
        super::recovering::refuse(run, step).and_then(|()| super::unfinished::refuse(run, step))
    {
        return Ok(vec![format!("kept {step} {why}")]);
    }
    Ok(free(run, step, find_ended(run, step)).await)
}

/// Free the build output of the clones of this run's fixers of `step` whose
/// hand-back was taken in (`fixer-check`). No line without any.
///
/// # Errors
/// Names the runtime that could not start.
pub fn free_fixers(run: &Run, step: &str) -> Result<Vec<String>, String> {
    let fixers = fixing::ended_clones(&run.step_dir(step)?);
    let mut found = Found::default();
    match clones_under(&run.dir, step) {
        Ok(clones) => {
            for clone in clones.into_iter().filter(|clone| fixers.contains(clone)) {
                let built = build_output(&run.dir, &clone);
                found.entries.extend(built.entries);
                found.kept.extend(built.kept);
            }
        }
        Err(kept) => found.kept.push(kept),
    }
    if found.entries.is_empty() && found.kept.is_empty() {
        return Ok(Vec::new());
    }
    Ok(larch_adapters::runtime::LarchRuntime::new()
        .map_err(|error| error.to_string())?
        .block_on(free(run, step, found)))
}

/// Delete what was found of an open step, keeping what a running process works
/// in. The last line is `freed <step> <bytes>`.
async fn free(run: &Run, step: &str, found: Found) -> Vec<String> {
    let mut pass = Pass::new(run, step);
    pass.lines = found.kept;
    pass.remove(&found.entries).await;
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
    let newest = roots
        .iter()
        .filter_map(|root| {
            let mut pairs = ledger::read_pairs(&root.join(ledger::RUN_TSV));
            Some((pairs.remove("started")?, root))
        })
        .max()
        .map(|(_, root)| root);
    // The newest run has the epic's state as it was last known.
    let read = newest
        .ok_or_else(|| "no run of the epic shows the step's state".to_owned())
        .and_then(|root| Run::open(root))
        .and_then(|run| run.table().map(|table| (run, table)));
    let mut cleaned: Vec<(String, Vec<String>)> = Vec::new();
    if let Ok((run, table)) = &read {
        let settled = || table.steps.iter().filter(|step| is_settled(step.state));
        let done = with_forge(epic, async |forge, _| {
            for step in settled() {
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
        for step in steps {
            let clones = match clones_under(root, &step) {
                Ok(clones) => clones,
                Err(kept) => {
                    left.push((0, kept.trim_start_matches("kept ").to_owned()));
                    continue;
                }
            };
            let state = read
                .as_ref()
                .map(|(_, table)| table.get(&step).map(|row| row.state));
            for clone in clones {
                let why = why_left(&step, &clone, &cleaned).unwrap_or_else(|| match &state {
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
            let _held = hold_clones(&run, &step.name);
            let mut pass = Pass::new(&run, &step.name);
            pass.remove_clones(find(&run, &step.name), &heads).await;
            return Ok(Outcome::ok(pass.end()));
        }
        clean_step(forge, &run, &step.name, &args.prs)
            .await
            .map(Outcome::ok)
    })
}
