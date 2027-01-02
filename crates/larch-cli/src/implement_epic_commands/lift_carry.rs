//! `lift-carry` (#9202): whether the operator's lift of a PR at `--from`
//! carries to a conflict round's head `--to`.
//!
//! The rules live in [`larch_core::implement_epic::lift_carry`]. This verb
//! reads the PR's target from the forge, makes a bare clone of the target
//! project in a throwaway directory, fetches the PR's head ref (GitHub's
//! `refs/pull/<n>/head`, GitLab's `refs/merge-requests/<n>/head`, so a fork
//! PR is read from its target) and the target branch, and runs `git
//! range-diff` and `git merge-tree` there with no system or user
//! configuration. Whenever both heads can be read it writes
//! `<run>/steps/<step>/carry-<i>.txt`: the verdict line, then the
//! range-diff.

use super::{
    Outcome, Run, Verb,
    binding::with_forge,
    bindings,
    cleaning::CLONES,
    clone, evidence_gate, locks,
    merge_target::change_and_url,
    programs,
    restricting::DIRECTORY,
    rows,
    same::{LocalGit, id, is_ancestor},
    steps::settle_files,
};
use clap::Args;
use larch_adapters::{
    FetchMode, FetchRequest, GitCliError, GitCliResult, GitPath, GitRef, GitRefspec, GitRemote,
    GitUrl, GixRepository, InitRequest, MergeTreeRequest, RangeDiffRequest, RemoteMutationRequest,
    unified_blob_diff,
};
use larch_core::{
    RepositoryRead as _, Revision, StatusOptions,
    implement_epic::{
        forge::RunForge,
        identity::{ObjectSource, Target, head_ref},
        is_token,
        landed::{FileChange, LandedGit},
        lift_carry::{CarryGit, after_check, decide},
        operator_answers::Carry,
        protocol,
        reviewed::HandMerge,
        same::{self, Verdict},
        table::project_of,
        timeline::is_full_sha,
    },
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs,
    path::{Path, PathBuf},
};

/// `lift-carry`'s arguments.
#[derive(Args)]
pub struct LiftCarryArgs {
    #[arg(long)]
    pub(super) run: PathBuf,
    /// The step whose PR it is; its directory gets the carry record.
    #[arg(long)]
    step: String,
    #[arg(long)]
    pr: String,
    /// The head the lift was given at.
    #[arg(long)]
    from: String,
    /// The conflict round's head.
    #[arg(long)]
    to: String,
}

/// Most commits of one PR the own-commit walk reads.
const OWN_LIMIT: usize = 10_000;
/// What git says of a commit that the other side hasn't got, or gives to nobody.
const NO_COMMIT: [&str; 2] = ["not our ref", "unadvertised object"];

/// Whether a fetch failed with `why` since the other side hasn't got the commit.
pub(super) fn lacks_commit(why: &str) -> bool {
    NO_COMMIT.iter().any(|it| why.contains(it))
}

/// How many commits of a history are read at once: each read opens the
/// repository anew.
const READ_AT_ONCE: usize = 2_000;

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// A worker's clone whose objects a bare clone reads in place, and a new clone
/// of a step copies, so that only what it lacks is fetched (#10045, #10100): a
/// whole history took minutes. The shared lock keeps a cleaning from deleting it meanwhile.
pub(super) struct Lender {
    git: PathBuf,
    lock: fs::File,
}

/// Unlocked by name: a child that another thread is starting has a copy of the
/// open file until it becomes its program, and the lock would last as long.
impl Drop for Lender {
    fn drop(&mut self) {
        let _ = self.lock.unlock();
    }
}

impl Lender {
    /// The clone's own repository, its `.git`.
    pub(super) fn repository(&self) -> &Path {
        &self.git
    }

    /// The first clone of `url`, by the names of the run and the step, in a step
    /// of a run beneath `runs` that no cleaning holds. A clone that lacks objects of its own lends none.
    pub(super) fn find(runs: &Path, url: &str) -> Option<Self> {
        let below = |dir: &Path| {
            let mut names = super::file_names(dir);
            names.sort();
            let names = names.into_iter();
            names.map(|name| dir.join(name)).collect::<Vec<_>>()
        };
        let steps = below(runs)
            .into_iter()
            .flat_map(|run| below(&run.join("steps")));
        steps.map(|step| step.join(CLONES)).find_map(|clones| {
            if !fs::symlink_metadata(&clones).is_ok_and(|meta| meta.is_dir()) {
                return None;
            }
            let lock = fs::File::open(&clones).ok()?;
            lock.try_lock_shared().ok()?;
            let git = clones
                .join(clone::finished_clone(&clones, url)?)
                .join(".git");
            let objects = git.join("objects");
            let partial = below(&objects.join("pack"))
                .iter()
                .any(|pack| pack.extension().is_some_and(|ext| ext == "promisor"));
            (objects.is_dir() && !partial && !git.join("shallow").exists())
                .then_some(Self { git, lock })
        })
    }
}

/// Where the skill keeps this machine's runs: `loop-start`'s `--scratch` is
/// the temporary directory.
fn runs_dir() -> PathBuf {
    bindings::temp_dir().join("implement-epic")
}

/// A bare clone of the target project, with the PR's head at
/// `refs/larch/head` and an open PR's target branch at `refs/larch/target`.
pub(super) struct Bare {
    /// Deleted with it; none for the repository of a clone that stays.
    _scratch: Option<tempfile::TempDir>,
    _lender: Option<Lender>,
    dir: PathBuf,
    git: rows::Git,
    /// Git with the user's configuration, for the fetches alone.
    remote: clone::Git,
}

impl Bare {
    /// With the objects of a clone of the project that a run on this machine
    /// has, and without them when there is none or the fetch fails with them.
    pub(super) fn fetch(target: &ObjectSource) -> Result<Self, String> {
        Self::fetch_beside(target, &runs_dir())
    }

    pub(super) fn fetch_beside(target: &ObjectSource, runs: &Path) -> Result<Self, String> {
        if let Some(lender) = Lender::find(runs, &target.url)
            && let Ok(bare) = Self::fetch_with(target, Some(lender))
        {
            return Ok(bare);
        }
        Self::fetch_with(target, None)
    }

    fn fetch_with(target: &ObjectSource, lender: Option<Lender>) -> Result<Self, String> {
        let scratch = tempfile::Builder::new()
            .prefix("implement-epic-carry-")
            .tempdir()
            .map_err(text)?;
        let git = rows::Git::new()?;
        let init = InitRequest {
            directory: Some(GitPath::new("carry.git").map_err(text)?),
            initial_branch: None,
            bare: true,
        };
        git.runtime
            .block_on(git.cli(scratch.path())?.init(init, &git.cancellation))
            .map_err(|error| clone::failed("make a bare clone", &error))?;
        let dir = scratch.path().join("carry.git");
        // Git runs a hook of the user's `core.hooksPath` in any repository
        // that sets none of its own.
        git.set_config(&dir, "core.hooksPath", "/dev/null")
            .map_err(|error| format!("the bare clone's {error}"))?;
        if let Some(lender) = &lender {
            let list = dir.join("objects/info/alternates");
            fs::write(&list, format!("{}\n", lender.git.join("objects").display()))
                .map_err(|error| format!("{}: {error}", list.display()))?;
        }
        let add = RemoteMutationRequest::Add {
            name: GitRemote::new("origin").map_err(text)?,
            url: GitUrl::new(target.url.as_str()).map_err(text)?,
        };
        git.runtime
            .block_on(git.cli(&dir)?.remote_mutation(add, &git.cancellation))
            .map_err(|error| clone::failed("add the target's remote", &error))?;
        // The fetch reads the forge as `clone` does, with the user's
        // configuration for its transport and credentials alone, so it
        // reaches a private project.
        let bare = Self {
            _scratch: Some(scratch),
            _lender: lender,
            remote: clone::Git::in_bare(&dir),
            dir,
            git,
        };
        bare.fetch_ref(&target.head_ref, "refs/larch/head")?;
        if let Target::Branch(branch) = &target.target {
            bare.fetch_ref(&format!("refs/heads/{branch}"), "refs/larch/target")?;
        }
        Ok(bare)
    }

    /// The repository of the clone of `url`, of `project`, at `dir`, which has
    /// `head` checked out on no branch: the one that is there while it is so and
    /// nothing in it was changed, else a new one.
    ///
    /// # Errors
    /// Why there is no such clone.
    pub(super) fn checked_out(
        (url, project): (Result<&str, &str>, &str),
        dir: &Path,
        head: &str,
    ) -> Result<Self, String> {
        let git = rows::Git::new()?;
        let kept = is_as_made(dir, head);
        if !kept {
            let url = url?;
            if dir.exists() {
                fs::remove_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
            }
            let (beneath, name) = dir
                .parent()
                .zip(dir.file_name().and_then(|name| name.to_str()))
                .ok_or_else(|| format!("{} is no place for a clone", dir.display()))?;
            fs::create_dir_all(beneath)
                .map_err(|error| format!("{}: {error}", beneath.display()))?;
            let lender = Lender::find(&runs_dir(), url);
            let lent = lender.as_ref().map(Lender::repository);
            let make = |lent| {
                let made = clone::Git::new(beneath);
                git.runtime
                    .block_on(async { made.clone_into(url, name, project, lent).await })
            };
            // The other clone may have been repacked or deleted meanwhile.
            if lent.is_none() || make(lent).is_err() {
                let _ = fs::remove_dir_all(dir);
                make(None)?;
            }
            git.set_config(dir, "core.hooksPath", "/dev/null")
                .map_err(|error| format!("the clone's {error}"))?;
        }
        let repository = dir.join(".git");
        let bare = Self {
            _scratch: None,
            _lender: None,
            remote: clone::Git::in_bare(&repository),
            dir: repository,
            git,
        };
        if !kept {
            bare.read(head)
                .ok_or_else(|| format!("the commit {head} can't be read"))?;
            let tree = clone::Git::new(dir);
            bare.git.runtime.block_on(tree.detach(head))?;
        }
        Ok(bare)
    }

    pub(super) fn dir(&self) -> &Path {
        &self.dir
    }

    /// The commit the target stands at, as a full id.
    pub(super) fn target(&self, source: &ObjectSource) -> Result<String, String> {
        let name = match &source.target {
            Target::Branch(_) => "refs/larch/target",
            Target::Commit(commit) => commit,
        };
        self.read(name)
            .ok_or_else(|| format!("the target {name} can't be read"))
    }

    pub(super) fn fetch_ref(&self, source: &str, into: &str) -> Result<(), String> {
        let request = FetchRequest {
            remote: GitRemote::new("origin").map_err(text)?,
            refspec: Some(GitRefspec::new(format!("+{source}:{into}")).map_err(text)?),
            quiet: true,
            no_tags: true,
            mode: FetchMode::Standard,
        };
        self.git
            .runtime
            .block_on(self.remote.fetch(&format!("fetch {source}"), request))
    }

    fn repository(&self) -> Result<GixRepository, String> {
        GixRepository::open_ignoring_environment(&self.dir).map_err(text)
    }

    /// [`Self::find`], where it makes no difference why a commit can't be read.
    pub(super) fn read(&self, commit: &str) -> Option<String> {
        self.find(commit).ok().flatten()
    }

    /// A commit the clone holds, as a full id; else one more fetch of it
    /// by its id, which a forge may serve for a head no ref names now. `None`
    /// where the forge says that it hasn't got it.
    ///
    /// # Errors
    /// A clone or a forge that can't be read: nobody knows whether it is there.
    pub(super) fn find(&self, commit: &str) -> Result<Option<String>, String> {
        let repository = self.repository()?;
        let revision = Revision::new(format!("{commit}^{{commit}}"));
        if let Ok(id) = repository.resolve_revision(&revision) {
            return Ok(Some(id.to_hex()));
        }
        match self.fetch_ref(commit, &format!("refs/larch/{commit}")) {
            Ok(()) => {}
            Err(why) if lacks_commit(&why) => return Ok(None),
            Err(why) => return Err(why),
        }
        let id = self.repository()?.resolve_revision(&revision);
        id.map(|id| Some(id.to_hex())).map_err(text)
    }
}

/// Whether the clone at `dir` stands at `head`, on no branch. git says so once it has
/// checked out all of it.
pub(super) fn is_detached_at(dir: &Path, head: &str) -> bool {
    let at = fs::read_to_string(dir.join(".git/HEAD"));
    at.is_ok_and(|at| at.trim_end() == head)
}

/// Whether the clone at `dir` has `head` checked out, whole and unchanged.
fn is_as_made(dir: &Path, head: &str) -> bool {
    let Ok(repository) = GixRepository::open(dir) else {
        return false;
    };
    let at = repository.resolve_revision(&Revision::new("HEAD"));
    let status = || repository.local_status(&StatusOptions::default());
    at.is_ok_and(|at| at.to_hex() == head)
        && status().is_ok_and(|status| {
            status.tree_to_index.entries().is_empty()
                && status.index_to_worktree.entries().is_empty()
                && status.unmerged.is_empty()
                && status.untracked.is_empty()
        })
}

/// Exit code and stdout of a call whose nonzero exit can be an answer.
fn answer(result: Result<GitCliResult, GitCliError>, what: &str) -> Result<(i32, String), String> {
    match result {
        Ok(result) | Err(GitCliError::Failed(result)) => {
            let output = result.output();
            let code = output.status().code().unwrap_or(-1);
            if code != 0 && code != 1 {
                return Err(format!(
                    "{what} failed (exit {code}): {}",
                    String::from_utf8_lossy(output.stderr()).trim()
                ));
            }
            Ok((code, String::from_utf8_lossy(output.stdout()).into_owned()))
        }
        Err(error) => Err(format!("{what} failed: {error}")),
    }
}

/// The tree a [`MergeTreeRequest`] wrote, and the paths it left in conflict.
///
/// # Errors
/// A call that failed or wrote no tree.
pub(super) fn merged_tree(
    result: Result<GitCliResult, GitCliError>,
) -> Result<(String, Vec<String>), String> {
    let (_, stdout) = answer(result, "git merge-tree")?;
    let mut parts = stdout.split('\0').filter(|part| !part.is_empty());
    let tree = parts
        .next()
        .map(str::trim)
        .filter(|tree| is_full_sha(tree))
        .ok_or_else(|| "git merge-tree wrote no tree".to_owned())?
        .to_owned();
    Ok((tree, parts.map(str::to_owned).collect()))
}

/// Whether `change` is one of a file: a folder's is told by those in it.
fn is_file(change: &larch_core::Change) -> bool {
    [change.old_mode, change.new_mode]
        .into_iter()
        .flatten()
        .any(|mode| mode.raw() != DIRECTORY)
}

/// [`CarryGit`] over the bare clone.
pub(super) struct BareGit<'a> {
    bare: &'a Bare,
    repository: GixRepository,
    /// The commits read so far. None of them can change.
    commits: RefCell<BTreeMap<String, Known>>,
    /// The patches between two trees read so far, by their ids.
    patches: RefCell<BTreeMap<[String; 2], Vec<FileChange>>>,
}

/// What is kept of a commit.
#[derive(Clone)]
struct Known {
    parents: Vec<String>,
    tree: String,
}

impl<'a> BareGit<'a> {
    pub(super) fn open(bare: &'a Bare) -> Result<Self, String> {
        Ok(Self {
            bare,
            repository: bare.repository()?,
            commits: RefCell::default(),
            patches: RefCell::default(),
        })
    }
}

impl BareGit<'_> {
    /// Each commit that `to` has and `from` hasn't, with its message, the newest first.
    ///
    /// # Errors
    /// Commits that can't be read, or are too many.
    pub(super) fn messages(&self, from: &str, to: &str) -> Result<Vec<(String, String)>, String> {
        let commits = self
            .repository
            .commit_messages(Some(&self.id(from)?), &self.id(to)?, OWN_LIMIT)
            .map_err(text)?;
        if commits.len() >= OWN_LIMIT {
            return Err(format!("{from}..{to} has {OWN_LIMIT} commits or more"));
        }
        let commits = commits.into_iter();
        let commits = commits.map(|(id, told)| {
            let told = String::from_utf8_lossy(&told).into_owned();
            (id.to_hex(), told)
        });
        Ok(commits.collect())
    }

    fn id(&self, name: &str) -> Result<larch_core::ObjectId, String> {
        // A full id needs no look into the repository.
        let digits = |at: usize| u8::from_str_radix(name.get(at..at + 2)?, 16).ok();
        if is_full_sha(name)
            && let Some(digest) = (0..name.len())
                .step_by(2)
                .map(digits)
                .collect::<Option<Vec<_>>>()
        {
            return larch_core::ObjectId::new(larch_core::ObjectHash::Sha1, digest).map_err(text);
        }
        id(&self.repository, name)
    }

    fn keep(&self, commits: &[larch_core::Commit]) {
        let mut kept = self.commits.borrow_mut();
        for commit in commits {
            kept.entry(commit.id.to_hex()).or_insert_with(|| Known {
                parents: commit
                    .parents
                    .iter()
                    .map(larch_core::ObjectId::to_hex)
                    .collect(),
                tree: commit.tree.to_hex(),
            });
        }
    }

    fn commit(&self, name: &str) -> Result<Known, String> {
        if let Some(known) = self.commits.borrow().get(name) {
            return Ok(known.clone());
        }
        let id = self.id(name)?;
        let commits = self
            .repository
            .walk_commits(&id, READ_AT_ONCE)
            .map_err(|error| format!("{name} can't be read: {error}"))?;
        self.keep(&commits);
        let known = self.commits.borrow().get(&id.to_hex()).cloned();
        known.ok_or_else(|| format!("{name} is no commit"))
    }

    /// The lines that differ between the two objects of a file, or both ids
    /// where one is no text.
    fn changed_lines(
        &self,
        ids: [Option<&larch_core::ObjectId>; 2],
    ) -> Result<Vec<String>, String> {
        let mut blobs = [Vec::new(), Vec::new()];
        let mut text_only = true;
        for (id, blob) in ids.into_iter().zip(&mut blobs) {
            let Some(id) = id else { continue };
            match self.repository.object(id).map_err(text)? {
                Some(object) if object.kind == larch_core::ObjectKind::Blob => *blob = object.data,
                // A submodule's commit is none of this repository's objects.
                _ => text_only = false,
            }
            text_only &= !blob.contains(&0) && std::str::from_utf8(blob).is_ok();
        }
        let [before, after] = &blobs;
        if !text_only {
            let named = |id: Option<&larch_core::ObjectId>| {
                id.map_or_else(|| "-".to_owned(), larch_core::ObjectId::to_hex)
            };
            return Ok(ids.into_iter().map(named).collect());
        }
        let diff = unified_blob_diff(before, after).map_err(text)?;
        let changed = diff.lines().filter(|line| line.starts_with(['-', '+']));
        Ok(changed.map(str::to_owned).collect())
    }

    fn reference(name: &str) -> Result<GitRef, String> {
        GitRef::new(name).map_err(text)
    }
}

impl CarryGit for BareGit<'_> {
    fn merge_base(&self, left: &str, right: &str) -> Result<String, String> {
        self.repository
            .merge_base(&self.id(left)?, &self.id(right)?)
            .map(|id| id.to_hex())
            .map_err(|error| format!("no merge base of {left} and {right}: {error}"))
    }

    fn parents(&self, commit: &str) -> Result<Vec<String>, String> {
        Ok(self.commit(commit)?.parents)
    }

    fn tree(&self, commit: &str) -> Result<String, String> {
        Ok(self.commit(commit)?.tree)
    }

    fn is_ancestor(&self, ancestor: &str, descendant: &str) -> Result<bool, String> {
        self.commit(ancestor)?;
        self.commit(descendant)?;
        let mut whole = true;
        let mut seen = BTreeSet::new();
        let mut next = VecDeque::from([descendant.to_owned()]);
        while let Some(commit) = next.pop_front() {
            if commit == ancestor {
                return Ok(true);
            }
            if seen.contains(&commit) {
                continue;
            }
            match self.commits.borrow().get(&commit) {
                Some(known) => next.extend(known.parents.iter().cloned()),
                None => whole = false,
            }
            seen.insert(commit);
        }
        if whole {
            return Ok(false);
        }
        is_ancestor(&self.repository, ancestor, descendant)
    }

    fn own_commits(&self, base: &str, head: &str) -> Result<Vec<String>, String> {
        let commits = self
            .repository
            .walk_commits_range(&self.id(base)?, &self.id(head)?, OWN_LIMIT)
            .map_err(text)?;
        if commits.len() >= OWN_LIMIT {
            return Err(format!("{base}..{head} has {OWN_LIMIT} commits or more"));
        }
        Ok(commits
            .iter()
            .filter(|commit| commit.parents.len() < 2)
            .map(|commit| commit.id.to_hex())
            .collect())
    }

    fn range_diff(
        &self,
        old_base: &str,
        old_head: &str,
        new_base: &str,
        new_head: &str,
    ) -> Result<String, String> {
        let request = RangeDiffRequest {
            old_base: Self::reference(old_base)?,
            old_head: Self::reference(old_head)?,
            new_base: Self::reference(new_base)?,
            new_head: Self::reference(new_head)?,
        };
        let git = &self.bare.git;
        let result = git
            .runtime
            .block_on(
                git.cli(&self.bare.dir)?
                    .range_diff(request, &git.cancellation),
            )
            .map_err(|error| format!("git range-diff failed: {error}"))?;
        Ok(String::from_utf8_lossy(result.output().stdout()).into_owned())
    }

    fn merge_tree(&self, first: &str, second: &str) -> Result<(String, Vec<String>), String> {
        let request = MergeTreeRequest {
            first: Self::reference(first)?,
            second: Self::reference(second)?,
        };
        let git = &self.bare.git;
        merged_tree(
            git.runtime.block_on(
                git.cli(&self.bare.dir)?
                    .merge_tree(request, &git.cancellation),
            ),
        )
    }

    fn changed_paths(&self, old_tree: &str, new_tree: &str) -> Result<Vec<String>, String> {
        let changes = self
            .repository
            .tree_changes(&self.id(old_tree)?, &self.id(new_tree)?)
            .map_err(text)?;
        let files = changes.entries().iter().filter(|change| is_file(change));
        Ok(files
            .flat_map(|change| change.source_path.iter().chain([&change.path]))
            .map(|path| String::from_utf8_lossy(path.as_bytes()).into_owned())
            .collect())
    }
}

impl LandedGit for BareGit<'_> {
    fn changes(&self, from: &str, to: &str) -> Result<Vec<FileChange>, String> {
        let trees = [self.tree(from)?, self.tree(to)?];
        if let Some(files) = self.patches.borrow().get(&trees) {
            return Ok(files.clone());
        }
        let [from, to] = &trees;
        let changes = self
            .repository
            .tree_changes(&self.id(from)?, &self.id(to)?)
            .map_err(text)?;
        let name =
            |path: &larch_core::GitPath| String::from_utf8_lossy(path.as_bytes()).into_owned();
        let mut files = Vec::new();
        for change in changes.entries().iter().filter(|change| is_file(change)) {
            let modes = [&change.old_mode, &change.new_mode].map(|mode| {
                mode.as_ref()
                    .map_or_else(|| "-".to_owned(), |mode| format!("{mode:?}"))
            });
            files.push(FileChange {
                path: name(&change.path),
                from: change.source_path.as_ref().map(name),
                modes,
                lines: self.changed_lines([change.old_id.as_ref(), change.new_id.as_ref()])?,
            });
        }
        self.patches.borrow_mut().insert(trees, files.clone());
        Ok(files)
    }

    fn files(&self, from: &str, to: &str) -> Result<Vec<String>, String> {
        self.changed_paths(&self.tree(from)?, &self.tree(to)?)
    }

    fn signed(&self, commit: &str) -> Result<[String; 2], String> {
        let object = self.repository.object(&self.id(commit)?).map_err(text)?;
        let object = object.ok_or_else(|| format!("{commit} can't be read"))?;
        let data = String::from_utf8_lossy(&object.data);
        let line = |name: &str| {
            let mut head = data.lines().take_while(|line| !line.is_empty());
            head.find_map(|line| line.strip_prefix(name))
                .ok_or_else(|| format!("{commit} has no {name}line"))
        };
        let maker = line("committer ")?;
        // Its time differs from commit to commit.
        let maker = maker.rsplit_once('>').map_or(maker, |(maker, _)| maker);
        Ok([line("author ")?.to_owned(), maker.to_owned()])
    }

    fn line(&self, from: &str, to: &str) -> Result<Vec<String>, String> {
        let commits = self
            .repository
            .walk_commits_range(&self.id(from)?, &self.id(to)?, OWN_LIMIT)
            .map_err(text)?;
        if commits.len() >= OWN_LIMIT {
            return Err(format!("{from}..{to} has {OWN_LIMIT} commits or more"));
        }
        let parents: BTreeMap<String, Option<String>> = commits
            .iter()
            .map(|commit| {
                let parent = commit.parents.first().map(larch_core::ObjectId::to_hex);
                (commit.id.to_hex(), parent)
            })
            .collect();
        let mut line = Vec::new();
        let mut at = Some(self.id(to)?.to_hex());
        while let Some(commit) = at.filter(|commit| parents.contains_key(commit)) {
            at = parents.get(&commit).cloned().flatten();
            line.push(commit);
        }
        line.reverse();
        Ok(line)
    }
}

/// The paths where each merge differs from what git makes of its parents,
/// those git leaves in conflict among them (#9910).
///
/// # Errors
/// A fetch, a commit or a comparison that failed.
pub(super) fn resolved_paths(
    source: &ObjectSource,
    merges: &[HandMerge],
) -> Result<Vec<String>, String> {
    let bare = Bare::fetch(source)?;
    let git = BareGit::open(&bare)?;
    let mut paths = BTreeSet::new();
    for merge in merges {
        let (made, conflicted) = git.merge_tree(&merge.parent, &merge.target)?;
        paths.extend(conflicted);
        paths.extend(git.changed_paths(&made, &git.tree(&merge.id)?)?);
    }
    Ok(paths.into_iter().collect())
}

/// Rule 4 under protocol 2, where `checks same` gives no `same`: the one check after
/// agreement completed at `to` with no blocking finding open.
fn checked(step_dir: &Path, to: &str) -> Option<String> {
    let files = settle_files(step_dir).and_then(|mut files| {
        // `settle` reads no `exhausted-<m>.md`; rule 4 must.
        for name in super::file_names(step_dir) {
            if name.starts_with("exhausted-")
                && Path::new(&name).extension().is_some_and(|ext| ext == "md")
            {
                let text = super::read_file(&step_dir.join(&name))?;
                files.insert(name, text);
            }
        }
        Ok(files)
    });
    match files {
        Ok(files) => after_check(&files, to),
        Err(why) => Some(format!("the step's round files can't be read: {why}")),
    }
}

/// Write the carry record into the first free `carry-<i>.txt` of
/// `step_dir`, created exclusively.
fn write_record(step_dir: &Path, text: &str) -> Result<PathBuf, String> {
    for number in 1.. {
        let path = step_dir.join(format!("carry-{number}.txt"));
        if let Err(error) = locks::link_whole(&path, text)? {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                continue;
            }
            return Err(format!("{}: {error}", path.display()));
        }
        return Ok(path);
    }
    Err(format!("no free carry record in {}", step_dir.display()))
}

/// `lift-carry`: print the carry line, writing the record when both heads
/// can be read.
///
/// # Errors
/// Refuses a step name, PR or head of another form, and a forge or clone
/// failure before either head could be read.
pub fn lift_carry(args: &LiftCarryArgs) -> Verb {
    let run = Run::open(&args.run)?;
    if !is_token(&args.step) {
        return Err(format!("`{}` is not a step name", args.step));
    }
    for (name, head) in [("--from", &args.from), ("--to", &args.to)] {
        if !is_full_sha(head) {
            return Err(format!("{name} `{head}` is no full commit id"));
        }
    }
    let target = with_forge(&run.epic(), async |forge, _| {
        target_of(forge, &args.pr).await
    })?;
    let (line, _) = carry_to(&run, &args.step, &args.pr, &target, &args.from, &args.to)?;
    Ok(Outcome::ok(vec![line.to_string()]))
}

/// The PR's target, as the forge says.
pub(super) async fn target_of(forge: &dyn RunForge, pr: &str) -> Result<ObjectSource, String> {
    let project = project_of(pr).ok_or_else(|| format!("`{pr}` is no PR"))?;
    let (change, url) = change_and_url(forge, pr, project).await?;
    Ok(ObjectSource {
        url,
        target: Target::Branch(change.base),
        head_ref: head_ref(forge.kind(), pr)?,
    })
}

/// `lift-carry` as a landing runs it (#9204): the carry line, and the
/// record it wrote, `None` when a head can't be read.
///
/// # Errors
/// A forge or clone failure before either head could be read.
pub(super) async fn carry(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
    pr: &str,
    from: &str,
    to: &str,
) -> Result<(Carry, Option<PathBuf>), String> {
    let target = target_of(forge, pr).await?;
    // The Git work runs runtimes of its own, so it runs on a thread apart
    // from the landing's.
    let result = std::thread::scope(|scope| {
        scope
            .spawn(programs::handed_on(|| {
                carry_to(run, step, pr, &target, from, to)
            }))
            .join()
    });
    programs::joined(result, "lift-carry's Git work")?
}

/// Decide whether a lift at `from` carries to `to`, writing the record when
/// both heads can be read.
fn carry_to(
    run: &Run,
    step: &str,
    pr: &str,
    target: &ObjectSource,
    from: &str,
    to: &str,
) -> Result<(Carry, Option<PathBuf>), String> {
    let step_dir = run.step_dir(step)?;
    let bare = Bare::fetch(target)?;
    let mut line = Carry {
        pr: pr.to_owned(),
        from: from.to_owned(),
        to: to.to_owned(),
        not_carried: None,
    };
    let (Some(from), Some(to)) = (bare.find(from)?, bare.find(to)?) else {
        line.not_carried = Some("a head can't be read from the target project".to_owned());
        return Ok((line, None));
    };
    let git = BareGit::open(&bare)?;
    let target_commit = git.id("refs/larch/target")?.to_hex();
    let by_evidence = protocol::lands_by_evidence(run.protocol()?);
    let decision = decide(&git, &target_commit, &from, &to, || {
        let judged =
            LocalGit::open(&bare.dir).and_then(|git| same::judge(&git, &target_commit, &from, &to));
        if judged == Ok(Verdict::Same) {
            Ok(None)
        } else if by_evidence {
            evidence_gate::unread_at(run, step, pr, &to)
        } else {
            Ok(checked(&step_dir, &to))
        }
    })?;
    line.not_carried = decision.not_carried;
    let record = format!("{line}\n{}", decision.range_diff);
    let path = write_record(&step_dir, &record)?;
    Ok((line, Some(path)))
}
