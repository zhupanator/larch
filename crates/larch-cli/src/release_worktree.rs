//! Worktrees that release commands build in.
//!
//! Most work runs in a temporary worktree that is removed right after. The one
//! exception is the kept worktree, which carries compiled work from one command
//! to the next. `release prebuild` compiles the release branch commit there while
//! the release PR's CI runs. `release build-assets` later moves that same worktree
//! to the tagged commit and builds in it, and leaves it for its next call when the
//! build fails or is stopped. A build in another directory could not reuse the
//! work, because the compiler flags contain the path.

use std::{
    env, fs, io,
    os::unix::fs::{DirBuilderExt as _, MetadataExt as _},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use larch_adapters::{
    CheckoutRequest, GitCli, GitCliPolicy, GitRef, GixRepository, SecureTempDir, TemporaryRoot,
    WorktreePath, WorktreeRequest,
    runtime::{Cancellation, LarchRuntime},
};
use larch_core::{
    HeldFile, IndexFlags, RepositoryRead as _, RepositoryStatus, Revision, StatusOptions,
    cleanup_cache_sessions_root,
};

use crate::programs::Programs;
use crate::release_build::{BuildFailure, timed};

/// How long one try at the lock lasts. A child started between fork and exec
/// shares a released lock for a moment.
const LOCK_WAIT: Duration = Duration::from_secs(1);
const CLAIM_POLL: Duration = Duration::from_secs(5);
/// How long a claim waits for a running build. The rest of the asset job's
/// budget must cover a build from scratch and the signing workflow.
const CLAIM_WAIT: Duration = Duration::from_mins(40);
const BUILD_PREFIX: &str = "build-";
const WORKTREE: &str = "worktree";
const READY: &str = "ready";

/// Git worktree operations on one repository.
pub struct Worktrees<'a> {
    pub repo_root: &'a Path,
    pub runtime: &'a LarchRuntime,
    pub cancellation: &'a Cancellation,
    pub runner: &'a Programs,
}

impl Worktrees<'_> {
    fn git(&self, directory: &Path) -> Result<GitCli<'_, Programs>, String> {
        let policy =
            GitCliPolicy::new(directory.to_path_buf()).map_err(|error| error.to_string())?;
        Ok(GitCli::new(self.runner, policy))
    }

    fn change(&self, request: WorktreeRequest, cancellation: &Cancellation) -> Result<(), String> {
        self.runtime
            .block_on(self.git(self.repo_root)?.worktree(request, cancellation))
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    fn add(&self, path: &Path, commit: &str) -> Result<(), String> {
        let request = WorktreeRequest::Add {
            branch: None,
            detach: true,
            path: WorktreePath::new(path.to_path_buf()).map_err(|error| error.to_string())?,
            start_point: Some(GitRef::new(commit).map_err(|error| error.to_string())?),
        };
        self.change(request, self.cancellation)
    }

    /// Have a worktree at `path` with the files of `commit`, a new one if none is there.
    pub fn keep_at(&self, path: &Path, commit: &str) -> Result<(), String> {
        let found = fs::symlink_metadata(path);
        if matches!(&found, Err(error) if error.kind() == io::ErrorKind::NotFound) {
            // Git may still know one that is gone.
            let _unknown = self.remove(path);
            return self.add(path, commit);
        }
        let moved = || {
            let found = found.map_err(|error| error.to_string())?;
            if !found.is_dir() || !path.join(".git").is_file() {
                return Err("it is no worktree".to_owned());
            }
            let target = GitRef::new(commit).map_err(|error| error.to_string())?;
            let move_there = CheckoutRequest::DetachKeepingIgnored { target };
            self.runtime
                .block_on(self.git(path)?.checkout(move_there, self.cancellation))
                .map_err(|error| error.to_string())?;
            require_pristine(path)
        };
        moved().map_err(|error| {
            format!(
                "{} can't be used: {error}. Look at it, move it away, and repeat this.",
                path.display()
            )
        })
    }

    /// Remove a worktree, also after a cancellation. Git's own time limit
    /// still applies.
    fn remove(&self, path: &Path) -> Result<(), String> {
        let request = WorktreeRequest::Remove {
            force: true,
            path: WorktreePath::new(path.to_path_buf()).map_err(|error| error.to_string())?,
        };
        self.change(request, &Cancellation::new())
    }

    /// Bring a kept worktree of `kept` to the tagged commit, or prove that it is
    /// there already.
    ///
    /// An early build is moved only if its commit has the merged sources.
    /// Cargo alone cannot be trusted across different sources: a crate that
    /// lists its modules with `automod::dir!` is not compiled again when a file
    /// is added. The tagged commit adds only the generated `plugin/`, which
    /// `release stage` proves, so equal trees mean equal compiler input.
    fn move_to_tagged(
        &self,
        worktree: &Path,
        kept: &str,
        commits: ReleaseCommits<'_>,
    ) -> Result<(), String> {
        if kept == commits.tagged {
            return require_unchanged(worktree, kept);
        }
        let repository = GixRepository::open(self.repo_root).map_err(|error| error.to_string())?;
        let tree = |commit: &str| {
            repository
                .resolve_revision(&Revision::new(format!("{commit}^{{tree}}").into_bytes()))
                .map_err(|error| error.to_string())
        };
        if tree(kept)? != tree(commits.merged)? {
            return Err("it was built from other files than the merged commit".to_owned());
        }
        let target = GitRef::new(commits.tagged).map_err(|error| error.to_string())?;
        self.runtime
            .block_on(
                self.git(worktree)?
                    .checkout(CheckoutRequest::Detach { target }, self.cancellation),
            )
            .map_err(|error| error.to_string())?;
        require_pristine(worktree)
    }

    /// Run `operate` in a detached temporary worktree checked out at `commit`.
    ///
    /// The worktree is always removed, whether or not `operate` succeeds.
    pub fn with_temporary<T>(
        &self,
        commit: &str,
        prefix: &str,
        operate: impl FnOnce(&Path) -> Result<T, String>,
    ) -> Result<T, String> {
        let temporary_root =
            TemporaryRoot::resolve(Some(&env::temp_dir())).map_err(|error| error.to_string())?;
        let temporary =
            SecureTempDir::create(&temporary_root, prefix).map_err(|error| error.to_string())?;
        let worktree = temporary.path().join("worktree");
        let result = self
            .add(&worktree, commit)
            .and_then(|()| operate(&worktree));
        if result.is_err() && !worktree.exists() {
            return result;
        }
        let removed = self.remove(&worktree).map_err(|error| {
            // The temporary directory is reclaimed on drop, but a failed removal
            // leaves the repository's worktree administrative entry behind; name
            // the path so an operator can `git worktree prune` it.
            format!(
                "failed to remove temporary release worktree {}: {error}",
                worktree.display()
            )
        });
        if let (Err(_), Err(error)) = (&result, &removed) {
            eprintln!("release build: {error}");
        }
        // Surface an operation failure first; otherwise a cleanup failure fails closed.
        result.and_then(|value| removed.map(|()| value))
    }
}

/// Where release commands keep work between runs, one directory per user.
pub fn release_cache_root() -> PathBuf {
    cleanup_cache_sessions_root(
        env::var_os("XDG_CACHE_HOME").as_deref(),
        env::var_os("HOME").as_deref(),
    )
    .with_file_name("release-build")
}

/// Create `root` for this user alone, or prove that it already is.
///
/// # Errors
/// Returns a message for a link, a directory others can enter, or a failure.
pub fn require_private(root: &Path) -> Result<(), String> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(root)
        .map_err(|error| failed(root, &error))?;
    let metadata = fs::symlink_metadata(root).map_err(|error| failed(root, &error))?;
    if metadata.is_dir() && metadata.mode() & 0o777 == 0o700 {
        Ok(())
    } else {
        Err(format!("{} is not a private directory", root.display()))
    }
}

/// The commits of a release: the tagged one, and its first parent on `main`.
#[derive(Clone, Copy)]
pub struct ReleaseCommits<'a> {
    pub tagged: &'a str,
    pub merged: &'a str,
}

/// The one kept worktree, held under an exclusive system lock on its root.
///
/// Every new one gets a new directory below the root, so a compiler that outlived
/// its killed parent can never write into a later one. The `ready` file names the
/// commit whose compiled work the worktree holds. It exists only while no build
/// runs there, and only if the last one ended with every process below it.
pub struct KeptWorktree<'a> {
    worktrees: &'a Worktrees<'a>,
    root: &'a Path,
    directory: PathBuf,
    /// The commit that the checkout is at, or that a move to the tagged commit
    /// starts from.
    commit: String,
    lock: HeldFile,
}

impl<'a> KeptWorktree<'a> {
    /// Replace any kept worktree with an early build of `commit` made by
    /// `compile`.
    ///
    /// # Errors
    /// Returns a message when another process holds the kept worktree, or when the
    /// checkout or `compile` fails. A failure leaves no worktree behind.
    pub fn create(
        root: &'a Path,
        worktrees: &'a Worktrees<'a>,
        commit: &str,
        compile: impl FnOnce(&Path) -> Result<(), BuildFailure>,
    ) -> Result<(), String> {
        let lock = lock(root)?
            .ok_or_else(|| "another process is using the kept release worktree".to_owned())?;
        let build = Self::fresh(root, worktrees, commit, lock)?;
        let made = compile(&build.worktree())
            .map_err(|failure| failure.message)
            .and_then(|()| build.mark_ready());
        if made.is_err() {
            build.discard();
        }
        made
    }

    /// Take the kept worktree, at the tagged commit.
    ///
    /// It continues from an early build with the merged sources, or from an
    /// earlier build of the tagged commit that failed or was stopped. `compile`
    /// must succeed there again, which proves the compiled output usable. Without
    /// such work this replaces what is there with a new worktree.
    ///
    /// While another process holds the kept worktree, `wait` runs between tries,
    /// for [`CLAIM_WAIT`] at most. When the kept worktree cannot be had, this
    /// returns `None`, and the caller builds elsewhere.
    ///
    /// # Errors
    /// Returns an error from `wait`, or from `compile` when the command was
    /// stopped. The worktree then stays for the next call.
    pub fn claim(
        root: &'a Path,
        worktrees: &'a Worktrees<'a>,
        commits: ReleaseCommits<'_>,
        compile: impl FnOnce(&Path) -> Result<(), BuildFailure>,
        mut wait: impl FnMut(Duration) -> Result<(), String>,
    ) -> Result<Option<Self>, String> {
        let mut waited = Duration::ZERO;
        let lock = timed("wait for the kept worktree", || -> Result<_, String> {
            loop {
                match lock(root) {
                    Ok(Some(lock)) => return Ok(Some(lock)),
                    Ok(None) if waited < CLAIM_WAIT => {
                        if waited.is_zero() {
                            eprintln!("release build: waiting for another release build to finish");
                        }
                        wait(CLAIM_POLL)?;
                        waited += CLAIM_POLL + LOCK_WAIT;
                    }
                    Ok(None) => {
                        eprintln!("release build: another build is still running, not waiting");
                        return Ok(None);
                    }
                    Err(error) => {
                        eprintln!("release build: cannot use the kept worktree: {error}");
                        return Ok(None);
                    }
                }
            }
        })?;
        let Some(mut lock) = lock else {
            return Ok(None);
        };
        let reason = match take_ready(root) {
            Ok((directory, commit)) => {
                let mut kept = Self {
                    worktrees,
                    root,
                    directory,
                    commit,
                    lock,
                };
                match kept.prepare(commits, compile) {
                    Ok(()) => {
                        eprintln!(
                            "release build: continuing from the compiled work in {}",
                            kept.worktree().display()
                        );
                        return Ok(Some(kept));
                    }
                    // A stop says nothing against the compiled work.
                    Err(failure) if worktrees.cancellation.is_cancelled() => {
                        return Err(kept.leave(failure));
                    }
                    Err(failure) => {
                        lock = kept.lock;
                        failure.message
                    }
                }
            }
            Err(error) => error,
        };
        match Self::fresh(root, worktrees, commits.tagged, lock) {
            Ok(new) => {
                eprintln!(
                    "release build: starting afresh in {}: {reason}",
                    new.worktree().display()
                );
                Ok(Some(new))
            }
            Err(error) => {
                eprintln!("release build: starting afresh: {reason}");
                eprintln!("release build: cannot use the kept worktree: {error}");
                Ok(None)
            }
        }
    }

    /// Run `operate` in the worktree. After a failure or a stop, the worktree
    /// stays for the next call if its compiled work is reusable. After a success,
    /// the caller removes it with [`Self::discard`] once the result is safe, or
    /// leaves it with [`Self::leave_ready`].
    ///
    /// # Errors
    /// Returns the error of `operate`.
    pub fn run<T>(
        &self,
        operate: impl FnOnce(&Path) -> Result<T, BuildFailure>,
    ) -> Result<T, String> {
        operate(&self.worktree()).map_err(|failure| self.leave(failure))
    }

    /// Remove the worktree. A failure is only a warning: the next build here
    /// removes what is left.
    pub fn discard(&self) {
        if let Err(error) = discard_all(self.root, self.worktrees) {
            eprintln!("release build: the kept worktree was not removed: {error}");
        }
    }

    /// Make a new worktree at `commit`, in place of every earlier one.
    fn fresh(
        root: &'a Path,
        worktrees: &'a Worktrees<'a>,
        commit: &str,
        lock: HeldFile,
    ) -> Result<Self, String> {
        discard_all(root, worktrees)?;
        let directory = tempfile::Builder::new()
            .prefix(BUILD_PREFIX)
            .tempdir_in(root)
            .map_err(|error| failed(root, &error))?
            .keep();
        let new = Self {
            worktrees,
            root,
            directory,
            commit: commit.to_owned(),
            lock,
        };
        if let Err(error) = worktrees.add(&new.worktree(), commit) {
            new.discard();
            return Err(error);
        }
        Ok(new)
    }

    /// Bring the worktree to the tagged commit and prove its compiled output
    /// usable there.
    fn prepare(
        &mut self,
        commits: ReleaseCommits<'_>,
        compile: impl FnOnce(&Path) -> Result<(), BuildFailure>,
    ) -> Result<(), BuildFailure> {
        self.worktrees
            .move_to_tagged(&self.worktree(), &self.commit, commits)?;
        commits.tagged.clone_into(&mut self.commit);
        compile(&self.worktree())
    }

    /// Leave the worktree for the next call if its compiled work is reusable, or
    /// remove it. Returns the message of `failure`.
    fn leave(&self, failure: BuildFailure) -> String {
        if failure.reusable {
            self.leave_ready();
        } else {
            self.discard();
        }
        failure.message
    }

    /// Leave the worktree for the next call.
    pub fn leave_ready(&self) {
        match self.mark_ready() {
            Ok(()) => eprintln!(
                "release build: the compiled work stays for the next try in {}",
                self.worktree().display()
            ),
            Err(error) => {
                eprintln!("release build: the compiled work is not kept: {error}");
            }
        }
    }

    fn mark_ready(&self) -> Result<(), String> {
        let ready = self.directory.join(READY);
        fs::write(&ready, &self.commit).map_err(|error| failed(&ready, &error))
    }

    fn worktree(&self) -> PathBuf {
        self.directory.join(WORKTREE)
    }
}

fn failed(path: &Path, error: &io::Error) -> String {
    format!("{}: {error}", path.display())
}

/// Try briefly to lock `root`. `None` means another process holds it.
pub fn lock(root: &Path) -> Result<Option<HeldFile>, String> {
    #[cfg(test)]
    let limit = tests::LOCK_LIMIT.get().unwrap_or(LOCK_WAIT);
    #[cfg(not(test))]
    let limit = LOCK_WAIT;
    lock_within(root, "lock", limit)
}

/// Take the lock of the one attempt that may write to a draft from this Mac.
///
/// # Errors
/// Fails while another attempt holds it.
pub fn lock_attempt(root: &Path) -> Result<HeldFile, String> {
    lock_within(root, "attempt-lock", Duration::ZERO)?
        .ok_or_else(|| "another release build-assets is still running on this Mac".to_owned())
}

/// Try to lock `root` until `limit` has passed, and at least once.
fn lock_within(root: &Path, name: &str, limit: Duration) -> Result<Option<HeldFile>, String> {
    require_private(root)?;
    let path = root.join(name);
    let mut file = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .map_err(|error| failed(&path, &error))?;
    let start = Instant::now();
    loop {
        match HeldFile::try_lock(file) {
            Ok(held) => return Ok(Some(held)),
            Err((again, fs::TryLockError::WouldBlock)) if start.elapsed() < limit => {
                file = again;
                thread::sleep(Duration::from_millis(10));
            }
            Err((_, fs::TryLockError::WouldBlock)) => return Ok(None),
            Err((_, fs::TryLockError::Error(error))) => return Err(failed(&path, &error)),
        }
    }
}

/// The directories of all kept worktrees below `root`, live or left behind.
///
/// Links are not followed, here or in an entry, so nothing outside is touched.
fn builds(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut found = Vec::new();
    for entry in fs::read_dir(root).map_err(|error| failed(root, &error))? {
        let entry = entry.map_err(|error| failed(root, &error))?;
        let kind = entry.file_type().map_err(|error| failed(root, &error))?;
        if kind.is_dir()
            && !entry.path().join(WORKTREE).is_symlink()
            && entry
                .file_name()
                .as_encoded_bytes()
                .starts_with(BUILD_PREFIX.as_bytes())
        {
            found.push(entry.path());
        }
    }
    Ok(found)
}

/// Consume the `ready` file. Returns its directory and the compiled commit.
///
/// # Errors
/// Returns the reason why there is no compiled work to continue from.
fn take_ready(root: &Path) -> Result<(PathBuf, String), String> {
    let builds = builds(root)?;
    let found = !builds.is_empty();
    for directory in builds {
        let ready = directory.join(READY);
        if ready.is_file() {
            let commit = fs::read_to_string(&ready).map_err(|error| failed(&ready, &error))?;
            fs::remove_file(&ready).map_err(|error| failed(&ready, &error))?;
            return Ok((directory, commit));
        }
    }
    Err(if found {
        "the earlier build was cut off".to_owned()
    } else {
        "no earlier build left compiled work".to_owned()
    })
}

fn discard_all(root: &Path, worktrees: &Worktrees<'_>) -> Result<(), String> {
    for directory in builds(root)? {
        discard_build(&directory, worktrees)?;
    }
    Ok(())
}

fn discard_build(directory: &Path, worktrees: &Worktrees<'_>) -> Result<(), String> {
    // Git refuses when the worktree is gone or belongs to another clone.
    // That clone then drops its own record when it prunes worktrees.
    let _refused = worktrees.remove(&directory.join(WORKTREE));
    fs::remove_dir_all(directory).map_err(|error| failed(directory, &error))
}

/// Remove the worktree kept for the `tagged` commit, which is published, and any
/// that a killed command left. One that is ready for another commit stays.
///
/// This tries the lock only once. A build that ends during a longer try could
/// leave its worktree ready just in time to lose it here.
///
/// # Errors
/// Returns a message when a removal fails, or when another process is using the
/// kept worktree. Then nothing is removed.
pub fn discard_finished(
    root: &Path,
    worktrees: &Worktrees<'_>,
    tagged: &str,
) -> Result<(), String> {
    let _lock = lock_within(root, "lock", Duration::ZERO)?
        .ok_or_else(|| "another process is using it".to_owned())?;
    for directory in builds(root)? {
        let ready = directory.join(READY);
        if !ready.is_file()
            || fs::read_to_string(&ready).map_err(|error| failed(&ready, &error))? == tagged
        {
            discard_build(&directory, worktrees)?;
        }
    }
    Ok(())
}

/// Require a checkout at `commit` with nothing else in it but `target/`.
///
/// # Errors
/// Returns a message when it is at another commit or holds other files.
pub fn require_unchanged(worktree: &Path, commit: &str) -> Result<(), String> {
    let head = GixRepository::open(worktree)
        .and_then(|repository| repository.resolve_revision(&Revision::new("HEAD")))
        .map_err(|error| error.to_string())?;
    if head.to_hex() != commit {
        return Err("its checkout is at another commit".to_owned());
    }
    require_pristine(worktree)
}

/// Whether the index has a file that Git reports no change in, because it
/// carries a flag.
pub fn has_unchecked(status: &RepositoryStatus) -> bool {
    status
        .tracked
        .iter()
        .any(|entry| entry.flags != IndexFlags::default())
}

/// The status of a checkout with its untracked and ignored files.
pub fn whole_status(worktree: &Path) -> Result<RepositoryStatus, String> {
    GixRepository::open(worktree)
        .and_then(|repository| {
            repository.local_status(&StatusOptions {
                pathspecs: Vec::new(),
                include_untracked: true,
                include_ignored: true,
            })
        })
        .map_err(|error| error.to_string())
}

/// Require a checkout with nothing in it but its commit and `target/`.
///
/// A new worktree is like this by construction, so a reused one must prove it.
fn require_pristine(worktree: &Path) -> Result<(), String> {
    let status = whole_status(worktree)?;
    let stray = status.ignored.iter().any(|entry| {
        let path = entry.path.as_bytes();
        path != b"target" && !path.starts_with(b"target/")
    });
    if status.is_dirty() || stray || has_unchecked(&status) {
        return Err("its checkout holds files that are not in its commit".to_owned());
    }
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use larch_test_support::{
        AnsweringRunner, ProcessOutputBuilder, RunFolder, git, git_try, prepared,
    };
    use std::{
        cell::Cell,
        os::unix::fs::{PermissionsExt as _, symlink},
        sync::Arc,
        time::SystemTime,
    };

    thread_local! {
        /// How long this thread's tries at a lock last, when not
        /// [`LOCK_WAIT`].
        pub(super) static LOCK_LIMIT: Cell<Option<Duration>> = const { Cell::new(None) };
    }

    /// While a test holds a lock that others must be refused, let their tries
    /// at it last a moment, not [`LOCK_WAIT`].
    pub fn short_lock_waits(short: bool) {
        LOCK_LIMIT.set(short.then_some(Duration::from_millis(20)));
    }

    /// What the scripted compile makes.
    const LIBRARY: &str = "target/release/library";

    pub struct Fixture {
        pub directory: RunFolder,
        runtime: LarchRuntime,
        pub cancellation: Cancellation,
        runner: Programs,
        /// The release branch commit.
        early: String,
        /// The squash-merged commit: the same files under another identity.
        pub merged: String,
        /// The tagged commit: `merged` plus a tracked `plugin/`, which the
        /// ignore file names.
        pub tagged: String,
    }

    impl Fixture {
        pub fn new() -> Self {
            Self::with(git_in_process())
        }

        /// One whose `git` commands `answers` carries out.
        fn with(answers: AnsweringRunner) -> Self {
            let (directory, (early, merged, tagged)) = prepared("", build);
            Self {
                directory,
                runtime: LarchRuntime::new().expect("runtime"),
                cancellation: Cancellation::new(),
                runner: Programs::asking(Arc::new(answers)),
                early,
                merged,
                tagged,
            }
        }

        pub fn repo(&self) -> PathBuf {
            self.directory.path().join("repo")
        }

        pub fn root(&self) -> PathBuf {
            self.directory.path().join("cache/release-build")
        }

        fn commits(&self) -> ReleaseCommits<'_> {
            ReleaseCommits {
                tagged: &self.tagged,
                merged: &self.merged,
            }
        }

        /// The worktree of the one early build that exists.
        pub fn worktree(&self) -> PathBuf {
            let found = builds(&self.root()).expect("early builds");
            assert_eq!(found.len(), 1);
            found[0].join(WORKTREE)
        }

        pub fn worktrees<'a>(&'a self, repo_root: &'a Path) -> Worktrees<'a> {
            Worktrees {
                repo_root,
                runtime: &self.runtime,
                cancellation: &self.cancellation,
                runner: &self.runner,
            }
        }

        /// Wait until no child that another test just started shares the released
        /// lock, because [`discard_finished`] does not wait for that.
        pub fn wait_until_unlocked(&self) {
            assert!(lock(&self.root()).expect("lock").is_some());
        }

        /// Only the root's `lock` file and the main worktree are left.
        pub fn assert_nothing_left(&self) {
            let left: Vec<_> = fs::read_dir(self.root())
                .expect("early build root")
                .map(|entry| entry.expect("entry").file_name())
                .collect();
            assert_eq!(left, ["lock"]);
            let list = git(&self.repo(), &["worktree", "list", "--porcelain"]);
            assert_eq!(list.matches("worktree ").count(), 1, "{list}");
        }
    }

    /// Whether these are the arguments of one of the three commands that
    /// [`Worktrees`] gives `git`.
    pub fn of_worktrees(arguments: &[&str]) -> bool {
        matches!(
            arguments,
            ["worktree", "add", "--detach", _, _]
                | ["worktree", "remove", "--force", _]
                | ["checkout", "--detach", _]
        )
    }

    fn git_in_process() -> AnsweringRunner {
        AnsweringRunner::git_in_process(of_worktrees)
    }

    /// `repo` with the commits of a [`Fixture`]: early, merged and tagged.
    fn build(directory: &Path) -> (String, String, String) {
        let repo = directory.join("repo");
        fs::create_dir(&repo).expect("repository directory");
        git(&repo, &["init", "--quiet"]);
        fs::write(repo.join(".gitignore"), "/target/\n/plugin/\n").expect("ignore file");
        fs::write(repo.join("same.rs"), "same\n").expect("source");
        fs::write(repo.join("LICENSE"), "license\n").expect("license");
        git(&repo, &["add", "--all"]);
        git(&repo, &["commit", "--quiet", "-m", "release"]);
        let early = git(&repo, &["rev-parse", "HEAD"]);
        let empty = ["commit", "--quiet", "--allow-empty", "-m", "squash merge"];
        git(&repo, &empty);
        let merged = git(&repo, &["rev-parse", "HEAD"]);
        fs::create_dir(repo.join("plugin")).expect("plugin directory");
        fs::write(repo.join("plugin/plugin.json"), "{}\n").expect("projection");
        git(&repo, &["add", "--all", "--force"]);
        git(&repo, &["commit", "--quiet", "-m", "projection"]);
        (early, merged, git(&repo, &["rev-parse", "HEAD"]))
    }

    fn compile(worktree: &Path) -> Result<(), BuildFailure> {
        fs::create_dir_all(worktree.join("target/release")).map_err(|error| error.to_string())?;
        fs::write(worktree.join(LIBRARY), "compiled").map_err(|error| error.to_string().into())
    }

    /// Whether a claim gives a worktree that continues from compiled work. Any
    /// other claim must give a new one, at the tagged commit too.
    fn continues(
        fixture: &Fixture,
        commits: ReleaseCommits<'_>,
        compile: impl FnOnce(&Path) -> Result<(), BuildFailure>,
    ) -> bool {
        let (repo, root) = (fixture.repo(), fixture.root());
        let worktrees = fixture.worktrees(&repo);
        let claimed = KeptWorktree::claim(&root, &worktrees, commits, compile, no_wait)
            .expect("claim")
            .expect("worktree");
        let worktree = claimed.worktree();
        assert_eq!(fixture.worktree(), worktree);
        assert_eq!(git(&worktree, &["rev-parse", "HEAD"]), commits.tagged);
        let continues = worktree.join(LIBRARY).is_file();
        claimed.discard();
        fixture.assert_nothing_left();
        continues
    }

    fn no_wait(_: Duration) -> Result<(), String> {
        Err("nothing holds the early build".to_owned())
    }

    fn modified(path: &Path) -> SystemTime {
        fs::metadata(path)
            .and_then(|metadata| metadata.modified())
            .expect("modification time")
    }

    #[test]
    fn two_attempts_at_once_are_refused() {
        let directory = RunFolder::new();
        let root = directory.path().join("root");
        let first = lock_attempt(&root).expect("the first attempt");
        lock_attempt(&root).expect_err("the second attempt");
        drop(first);
        lock_attempt(&root).expect("the next attempt");
    }

    #[test]
    fn a_claimed_early_build_moves_to_the_tagged_commit_and_is_used_once() {
        let fixture = Fixture::new();
        let (repo, root) = (fixture.repo(), fixture.root());
        let worktrees = fixture.worktrees(&repo);
        KeptWorktree::create(&root, &worktrees, &fixture.early, compile).expect("early build");
        let worktree = fixture.worktree();
        assert_eq!(git(&worktree, &["rev-parse", "HEAD"]), fixture.early);
        let before = modified(&worktree.join("same.rs"));

        let claimed = KeptWorktree::claim(&root, &worktrees, fixture.commits(), compile, no_wait)
            .expect("claim")
            .expect("usable early build");
        claimed
            .run(|used| {
                assert_eq!(used, worktree);
                assert_eq!(git(used, &["rev-parse", "HEAD"]), fixture.tagged);
                assert!(used.join("plugin/plugin.json").is_file());
                assert!(used.join("target/release/library").is_file());
                // Cargo compares modification times, so an unchanged source
                // must keep its own.
                assert_eq!(modified(&used.join("same.rs")), before);
                Ok(())
            })
            .expect("run");
        claimed.discard();
        drop(claimed);
        fixture.assert_nothing_left();
        assert!(!continues(&fixture, fixture.commits(), compile));
    }

    /// Fail a build in a new worktree after it compiled. Returns the worktree.
    fn fail_after_compile(fixture: &Fixture) -> PathBuf {
        let (repo, root) = (fixture.repo(), fixture.root());
        let worktrees = fixture.worktrees(&repo);
        let claimed = KeptWorktree::claim(&root, &worktrees, fixture.commits(), compile, no_wait)
            .expect("claim")
            .expect("worktree");
        let failed = claimed.run(|worktree| {
            compile(worktree)?;
            Err::<(), _>("check failed".to_owned().into())
        });
        assert_eq!(failed, Err("check failed".to_owned()));
        claimed.worktree()
    }

    #[test]
    fn a_failed_build_leaves_its_worktree_for_the_next_call_of_its_commit() {
        let fixture = Fixture::new();
        let worktree = fail_after_compile(&fixture);
        assert_eq!(fixture.worktree(), worktree);
        let before = modified(&worktree.join("same.rs"));
        assert!(continues(&fixture, fixture.commits(), |used| {
            assert_eq!(used, worktree);
            assert_eq!(modified(&used.join("same.rs")), before);
            Ok(())
        }));

        // The release was staged again, so its tag names another commit.
        fail_after_compile(&fixture);
        let repo = fixture.repo();
        git(
            &repo,
            &["commit", "--quiet", "--amend", "-m", "staged again"],
        );
        let retagged = ReleaseCommits {
            tagged: &git(&repo, &["rev-parse", "HEAD"]),
            ..fixture.commits()
        };
        let unused = |_: &Path| panic!("another commit");
        assert!(!continues(&fixture, retagged, unused));

        // An early build of another commit replaces it.
        let worktree = fail_after_compile(&fixture);
        let (repo, root) = (fixture.repo(), fixture.root());
        KeptWorktree::create(&root, &fixture.worktrees(&repo), &fixture.early, compile)
            .expect("early build");
        assert_ne!(fixture.worktree(), worktree);
    }

    #[test]
    fn a_failed_build_with_changed_sources_or_unusable_output_is_not_used() {
        let fixture = Fixture::new();
        let changes: [fn(&Path); 5] = [
            |worktree| fs::write(worktree.join("same.rs"), "foreign\n").expect("modified"),
            |worktree| fs::write(worktree.join("new.rs"), "foreign\n").expect("untracked"),
            |worktree| fs::write(worktree.join("plugin/new"), "foreign\n").expect("ignored"),
            |worktree| {
                git(worktree, &["update-index", "--skip-worktree", "same.rs"]);
                fs::write(worktree.join("same.rs"), "hidden\n").expect("hidden");
            },
            |worktree| {
                git(worktree, &["checkout", "--quiet", "--detach", "HEAD^"]);
            },
        ];
        for (index, change) in changes.iter().enumerate() {
            change(&fail_after_compile(&fixture));
            let unused = |_: &Path| panic!("change {index}");
            assert!(!continues(&fixture, fixture.commits(), unused));
        }
        fail_after_compile(&fixture);
        let damaged = |_: &Path| Err("damaged target".to_owned().into());
        assert!(!continues(&fixture, fixture.commits(), damaged));
    }

    #[test]
    fn a_stopped_build_leaves_its_worktree_unless_a_process_may_outlive_it() {
        let mut fixture = Fixture::new();
        for early in [true, false] {
            // The stop meets the first compile after an early or a failed build.
            let worktree = if early {
                let (repo, root) = (fixture.repo(), fixture.root());
                KeptWorktree::create(&root, &fixture.worktrees(&repo), &fixture.early, compile)
                    .expect("early build");
                fixture.worktree()
            } else {
                fail_after_compile(&fixture)
            };
            let (repo, root) = (fixture.repo(), fixture.root());
            let worktrees = fixture.worktrees(&repo);
            let stopped = KeptWorktree::claim(
                &root,
                &worktrees,
                fixture.commits(),
                |_| {
                    fixture.cancellation.cancel();
                    Err("the build was cancelled".to_owned().into())
                },
                no_wait,
            );
            let stopped = stopped.err();
            assert_eq!(stopped, Some("the build was cancelled".to_owned()));
            fixture.cancellation = Cancellation::new();
            assert_eq!(fixture.worktree(), worktree);
            assert!(continues(&fixture, fixture.commits(), compile));
        }

        let (repo, root) = (fixture.repo(), fixture.root());
        let worktrees = fixture.worktrees(&repo);
        let claimed = KeptWorktree::claim(&root, &worktrees, fixture.commits(), compile, no_wait)
            .expect("claim")
            .expect("worktree");
        claimed
            .run(|worktree| {
                compile(worktree)?;
                Err::<(), _>(BuildFailure {
                    message: "still running".to_owned(),
                    reusable: false,
                })
            })
            .expect_err("failure");
        fixture.assert_nothing_left();
    }

    #[test]
    fn a_published_release_leaves_only_a_worktree_of_another_commit() {
        let fixture = Fixture::new();
        let (repo, root) = (fixture.repo(), fixture.root());
        let worktrees = fixture.worktrees(&repo);
        let finish_now = || discard_finished(&root, &worktrees, &fixture.tagged);
        let finish = || {
            fixture.wait_until_unlocked();
            finish_now()
        };
        finish().expect("nothing to remove");

        // A stop between keeping the archive and removing the worktree.
        let worktree = fail_after_compile(&fixture);
        fs::remove_file(worktree.with_file_name(READY)).expect("stopped");
        fs::remove_dir_all(worktree.join("target")).expect("partly removed");
        finish().expect("cut off");
        fixture.assert_nothing_left();

        fail_after_compile(&fixture);
        let held = lock(&root).expect("lock");
        assert!(held.is_some());
        // A retried lock takes at least `LOCK_WAIT` every time. One slow call on a
        // busy machine proves nothing.
        assert!((0..5).any(|_| {
            let start = Instant::now();
            finish_now().expect_err("held");
            start.elapsed() < LOCK_WAIT
        }));
        assert!(fixture.worktree().exists());
        drop(held);
        finish().expect("ready");
        fixture.assert_nothing_left();

        KeptWorktree::create(&root, &worktrees, &fixture.early, compile).expect("early build");
        finish().expect("another commit");
        assert!(continues(&fixture, fixture.commits(), |_| Ok(())));
    }

    #[test]
    fn a_missing_failed_or_interrupted_early_build_is_not_used() {
        let fixture = Fixture::new();
        let (repo, root) = (fixture.repo(), fixture.root());
        let worktrees = fixture.worktrees(&repo);
        let claim = || continues(&fixture, fixture.commits(), |_| Ok(()));
        assert!(!claim());

        KeptWorktree::create(&root, &worktrees, &fixture.early, |_| {
            Err("compile failed".to_owned().into())
        })
        .expect_err("failed compile");
        fixture.assert_nothing_left();
        assert!(!claim());

        // A killed process leaves its worktree but never the `ready` file.
        KeptWorktree::create(&root, &worktrees, &fixture.early, compile).expect("early build");
        let worktree = fixture.worktree();
        fs::remove_file(worktree.with_file_name(READY)).expect("unfinished");
        assert!(!claim());

        // A compiler that outlived it never meets a later early build.
        KeptWorktree::create(&root, &worktrees, &fixture.early, compile).expect("early build");
        assert_ne!(fixture.worktree(), worktree);
    }

    #[test]
    fn an_early_build_of_other_sources_or_with_unusable_output_is_not_used() {
        let fixture = Fixture::new();
        let (repo, root) = (fixture.repo(), fixture.root());
        let worktrees = fixture.worktrees(&repo);
        fs::write(repo.join("moved.rs"), "main moved\n").expect("source");
        git(&repo, &["add", "moved.rs"]);
        git(&repo, &["commit", "--quiet", "-m", "main moved"]);
        let moved = ReleaseCommits {
            merged: &git(&repo, &["rev-parse", "HEAD"]),
            ..fixture.commits()
        };
        KeptWorktree::create(&root, &worktrees, &fixture.early, compile).expect("early build");
        let unused = |_: &Path| panic!("the sources differ");
        assert!(!continues(&fixture, moved, unused));

        KeptWorktree::create(&root, &worktrees, &fixture.early, compile).expect("early build");
        let damaged = |_: &Path| Err("damaged target".to_owned().into());
        assert!(!continues(&fixture, fixture.commits(), damaged));
    }

    #[test]
    fn an_early_build_with_foreign_files_is_not_used() {
        let fixture = Fixture::new();
        let (repo, root) = (fixture.repo(), fixture.root());
        let worktrees = fixture.worktrees(&repo);
        for (path, kind) in [
            ("same.rs", "modified"),
            ("untracked.rs", "untracked"),
            ("plugin/ignored.json", "ignored"),
        ] {
            KeptWorktree::create(&root, &worktrees, &fixture.early, |worktree| {
                let file = worktree.join(path);
                fs::create_dir_all(file.parent().expect("parent"))
                    .and_then(|()| fs::write(file, "foreign\n"))
                    .map_err(|error| error.to_string().into())
            })
            .expect("early build");
            let unused = |_: &Path| panic!("{kind}");
            assert!(!continues(&fixture, fixture.commits(), unused));
        }
        for flag in ["--assume-unchanged", "--skip-worktree"] {
            KeptWorktree::create(&root, &worktrees, &fixture.early, |worktree| {
                git(worktree, &["update-index", flag, "same.rs"]);
                fs::write(worktree.join("same.rs"), "hidden\n")
                    .map_err(|error| error.to_string().into())
            })
            .expect("early build");
            let unused = |_: &Path| panic!("{flag}");
            assert!(!continues(&fixture, fixture.commits(), unused));
        }
    }

    #[test]
    fn a_running_early_build_is_waited_for_and_never_shared() {
        let fixture = Fixture::new();
        let (repo, root) = (fixture.repo(), fixture.root());
        let worktrees = fixture.worktrees(&repo);
        KeptWorktree::create(&root, &worktrees, &fixture.early, compile).expect("early build");

        let running = lock(&root).expect("lock");
        assert!(running.is_some());
        short_lock_waits(true);
        KeptWorktree::create(&root, &worktrees, &fixture.early, |_| {
            panic!("two builds share a directory")
        })
        .expect_err("held");
        assert_eq!(
            KeptWorktree::claim(&root, &worktrees, fixture.commits(), compile, |_| {
                Err("cancelled".to_owned())
            })
            .err(),
            Some("cancelled".to_owned())
        );

        let running = Cell::new(running);
        let waits = Cell::new(0);
        let claimed = KeptWorktree::claim(&root, &worktrees, fixture.commits(), compile, |_| {
            waits.set(waits.get() + 1);
            drop(running.take());
            Ok(())
        })
        .expect("claim");
        assert!(claimed.is_some());
        assert_ne!(waits.get(), 0);
    }

    #[test]
    fn a_new_early_build_replaces_one_that_was_left_behind() {
        let fixture = Fixture::new();
        let (repo, root) = (fixture.repo(), fixture.root());
        let worktrees = fixture.worktrees(&repo);
        KeptWorktree::create(&root, &worktrees, &fixture.early, compile).expect("abandoned");
        // Someone deletes the directory, which leaves Git's own record of it.
        fs::remove_dir_all(fixture.worktree()).expect("delete");
        KeptWorktree::create(&root, &worktrees, &fixture.early, compile).expect("replacement");

        // Another clone's early build is replaced too.
        let other = fixture.directory.path().join("other");
        let addresses = [&repo, &other].map(|path| path.to_string_lossy());
        git(&repo, &["clone", "--quiet", &addresses[0], &addresses[1]]);
        let others = fixture.worktrees(&other);
        KeptWorktree::create(&root, &others, &fixture.early, compile).expect("other clone");
        let claimed = KeptWorktree::claim(&root, &others, fixture.commits(), compile, no_wait)
            .expect("claim")
            .expect("usable early build");
        claimed.discard();
        assert_eq!(builds(&root).expect("early builds").len(), 0);
    }

    #[test]
    fn a_failed_checkout_leaves_no_worktree_behind() {
        // As with a hook that fails: `git` has made and recorded the worktree. The
        // test in `tests/release_worktree_git.rs` has the real one.
        let fixture = Fixture::with(AnsweringRunner::new(|asked| {
            let line = asked.line();
            let arguments = line.strip_prefix(&["git"])?;
            of_worktrees(arguments).then_some(())?;
            git_try(&asked.directory, arguments).expect("git");
            Some(match arguments[1] {
                "add" => ProcessOutputBuilder::failure(1).build(),
                _ => ProcessOutputBuilder::success().build(),
            })
        }));
        let repo = fixture.repo();
        let unused = |_: &Path| -> Result<(), String> { panic!("no checkout") };
        fixture
            .worktrees(&repo)
            .with_temporary(&fixture.tagged, "larch-test-", unused)
            .expect_err("failed hook");
        let list = git(&repo, &["worktree", "list", "--porcelain"]);
        assert_eq!(list.matches("worktree ").count(), 1, "{list}");
    }

    #[test]
    fn a_shared_or_linked_cache_directory_is_not_used() {
        let fixture = Fixture::new();
        let repo = fixture.repo();
        let worktrees = fixture.worktrees(&repo);
        let shared = fixture.directory.path().join("shared");
        fs::create_dir(&shared).expect("shared directory");
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o755)).expect("mode");
        let private = fixture.directory.path().join("private");
        require_private(&private).expect("private directory");
        let linked = fixture.directory.path().join("linked");
        symlink(&private, &linked).expect("link");
        for root in [shared, linked] {
            KeptWorktree::create(&root, &worktrees, &fixture.early, compile).expect_err("refused");
            assert!(
                KeptWorktree::claim(&root, &worktrees, fixture.commits(), compile, no_wait)
                    .expect("claim")
                    .is_none()
            );
        }
    }

    #[test]
    fn links_below_the_cache_directory_are_not_followed() {
        let fixture = Fixture::new();
        let (repo, root) = (fixture.repo(), fixture.root());
        let worktrees = fixture.worktrees(&repo);
        let foreign = fixture.directory.path().join("foreign");
        fs::create_dir(&foreign).expect("foreign directory");
        fs::write(foreign.join(READY), &fixture.early).expect("foreign file");
        require_private(&root).expect("root");
        symlink(&foreign, root.join("build-linked")).expect("link");
        fs::create_dir(root.join("build-inner")).expect("directory");
        fs::write(root.join("build-inner").join(READY), &fixture.early).expect("ready");
        symlink(&foreign, root.join("build-inner").join(WORKTREE)).expect("link");
        KeptWorktree::claim(&root, &worktrees, fixture.commits(), compile, no_wait)
            .expect("claim")
            .expect("new worktree")
            .run(|worktree| {
                assert!(!worktree.starts_with(root.join("build-inner")));
                assert!(!worktree.join(LIBRARY).exists());
                Ok(())
            })
            .expect("run");
        KeptWorktree::create(&root, &worktrees, &fixture.early, compile).expect("early build");
        assert!(foreign.join(READY).is_file());
        assert_eq!(fs::read_dir(&foreign).expect("foreign").count(), 1);
    }
}
