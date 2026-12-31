//! `clone`: a fresh clone of a step for one agent (#9169).
//!
//! The clone goes to `<run>/steps/<step>/clones/<step>-<n>`, a directory
//! claimed by creating it exclusively, and is never reused or removed here;
//! `clean` deletes it once the step merges. It is checked out at the step's
//! last unmerged PR's branch. Each unmerged PR's branch is
//! read from its source project, the fork for a fork PR; one with none, as
//! for a deleted fork, is refused before anything is cloned. Every other
//! unmerged PR's branch is a local branch: tracking `origin` when its source
//! is the cloned project, else fetched untracked from a remote `project-<n>`,
//! `n` counting the other projects in order of appearance.
//!
//! The objects another clone of the step has already, or with none a clone of
//! any run beside this one, are copied from it, not fetched again; the new
//! clone doesn't depend on it afterwards.
//!
//! A clone or a fetch may take as long as it needs while its repository grows.
//! One that writes nothing for [`GIT_TIMEOUT`] is ended (#10100).

use super::{
    CloneArgs, Outcome, Run, Verb,
    binding::with_forge,
    cleaning::clones_dir,
    file_names,
    lift_carry::Lender,
    programs::{Programs, programs},
};
use larch_adapters::{
    BranchMutationRequest, CheckoutRequest, CloneRequest, ExactDiffRequest, FetchMode,
    FetchRequest, GitCli, GitCliError, GitCliPolicy, GitPath, GitRef, GitRefspec, GitRemote,
    GitUrl, GixRepository, InitRequest, RemoteMutationRequest, runtime::Cancellation,
};
use larch_core::{
    ExternalProcessRunner, ProcessOutput, RepositoryRead as _, Revision,
    implement_epic::{
        clone::{clone_name, cloned_line, parse_prs, plan, pr_line},
        forge::{ChangeState, RunForge},
        is_token,
    },
};
use std::{
    io::ErrorKind,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::{Instant, sleep};

/// Longest a command may run, or for a clone or a fetch, write nothing.
pub(super) const GIT_TIMEOUT: Duration = Duration::from_secs(600);

/// The runner wants a limit; a transfer's own is [`GIT_TIMEOUT`] of silence,
/// and its caller's job ends far sooner than this.
const TRANSFER_TIMEOUT: Duration = Duration::from_hours(24);

/// How often a transfer's repository is measured.
const MEASURE_EVERY: Duration = Duration::from_secs(10);

pub fn clone_verb(args: &CloneArgs) -> Verb {
    let run = Run::open(&args.run)?;
    with_forge(&run.epic(), async |forge, _| {
        Ok(Outcome::ok(
            clone_step(
                forge,
                &run,
                &args.step,
                args.prs.as_deref(),
                args.branch.as_deref(),
            )
            .await?,
        ))
    })
}

/// Clone a step for one agent and print where, and each PR's line.
///
/// # Errors
/// Refuses a malformed `--prs`, a step with no issue, a PR the forge cannot
/// read or names no branch for, an unmerged PR it names no source project
/// for, and a clone or fetch git refuses.
pub async fn clone_step(
    forge: &dyn RunForge,
    run: &Run,
    name: &str,
    prs: Option<&str>,
    branch: Option<&str>,
) -> Result<Vec<String>, String> {
    let named = prs.map(|text| parse_prs(text, forge.kind())).transpose()?;
    if !is_token(name) {
        return Err(format!("`{name}` is not a step name"));
    }
    let table = run.table()?;
    let step = table.get(name).ok_or_else(|| format!("no step `{name}`"))?;
    let issue = step
        .issue
        .clone()
        .ok_or_else(|| format!("step {name} has no issue, so no project to clone"))?;
    let prs = named.unwrap_or_else(|| step.mr.clone());
    let mut changes = Vec::with_capacity(prs.len());
    for pr in &prs {
        changes.push(
            forge
                .read_change(pr)
                .await
                .map_err(|error| format!("cannot read {pr}: {error}"))?,
        );
    }
    let plan = plan(&issue, &changes, branch)?;
    let settings = forge
        .settings(&plan.project)
        .await
        .map_err(|error| format!("cannot read {}'s settings: {error}", plan.project))?;
    let checkout = plan.checkout.unwrap_or(settings.default_branch);
    let clones = clones_dir(&run.step_dir(name)?)?;
    let runs = run.dir.parent().unwrap_or(&run.dir);
    let dir = clone_beside(&clones, name, &settings.clone_url, &plan.project, runs).await?;
    let git = Git::new(&dir);
    git.check_out(&checkout).await?;
    let mut remotes: Vec<&str> = Vec::new();
    for other in &plan.fetch {
        if other.project == plan.project {
            git.fetch_tracking(&other.branch).await?;
            continue;
        }
        let number =
            if let Some(index) = remotes.iter().position(|project| *project == other.project) {
                index + 1
            } else {
                let url = forge
                    .settings(&other.project)
                    .await
                    .map_err(|error| format!("cannot read {}'s settings: {error}", other.project))?
                    .clone_url;
                remotes.push(&other.project);
                git.add_remote(remotes.len(), &other.project, &url).await?;
                remotes.len()
            };
        git.fetch_from(&format!("project-{number}"), &other.branch)
            .await?;
    }
    let repository = GixRepository::open(&dir).map_err(|error| error.to_string())?;
    let resolve = |revision: &str| {
        repository
            .resolve_revision(&Revision::new(revision))
            .map(|id| id.to_hex())
            .map_err(|error| format!("cannot resolve {revision}: {error}"))
    };
    let mut lines = vec![cloned_line(&dir.display().to_string(), &resolve("HEAD")?)];
    for (pr, change) in prs.iter().zip(&changes) {
        let head = if change.state == ChangeState::Merged {
            None
        } else {
            Some(resolve(&format!("refs/heads/{}", change.branch))?)
        };
        lines.push(pr_line(pr, change, head.as_deref()));
    }
    Ok(lines)
}

/// Clone `url` into a directory claimed in `clones`, with the objects of a
/// clone of it already there, else of one that a run beneath `runs` has. A
/// clone that fails with those is made again without them, in a directory of
/// its own: the other clone may have been repacked or deleted meanwhile.
async fn clone_beside(
    clones: &Path,
    step: &str,
    url: &str,
    project: &str,
    runs: &Path,
) -> Result<PathBuf, String> {
    let git = Git::new(clones);
    let sibling = finished_clone(clones, url);
    // Held until the objects are copied.
    let lender = match sibling {
        Some(_) => None,
        None => Lender::find(runs, url),
    };
    let lent = || Some(lender.as_ref()?.repository().to_path_buf());
    if let Some(reference) = sibling.map(PathBuf::from).or_else(lent) {
        let (dir, directory) = claim(clones, step)?;
        let borrowed = git
            .clone_into(url, &directory, project, Some(&reference))
            .await;
        if borrowed.is_ok() {
            return Ok(dir);
        }
    }
    let (dir, directory) = claim(clones, step)?;
    git.clone_into(url, &directory, project, None).await?;
    Ok(dir)
}

/// The name of a clone of `url` in `clones` that has its objects: `url` is
/// its `origin` and its HEAD names a commit, which it does only once fetched.
/// Of several it is the first by name: the order of a directory differs between
/// file systems (#10146).
pub(super) fn finished_clone(clones: &Path, url: &str) -> Option<String> {
    let mut names = file_names(clones);
    names.sort();
    names.into_iter().find(|name| {
        let dir = clones.join(name);
        std::fs::symlink_metadata(&dir).is_ok_and(|meta| meta.is_dir())
            && GixRepository::open(&dir).is_ok_and(|repository| {
                repository.resolve_revision(&Revision::new("HEAD")).is_ok()
                    && repository.remotes().is_ok_and(|remotes| {
                        remotes.iter().any(|remote| {
                            remote.name == b"origin"
                                && remote
                                    .fetch_url
                                    .as_ref()
                                    .is_some_and(|fetch| fetch == url.as_bytes())
                        })
                    })
            })
    })
}

/// Claim `<clones>/<step>-<n>` for the first `n` whose directory does not
/// exist, by creating it exclusively; returns the path and its name.
///
/// # Errors
/// Names the directory that could not be created.
pub fn claim(clones: &Path, step: &str) -> Result<(PathBuf, String), String> {
    for number in 1.. {
        let name = clone_name(step, number);
        let dir = clones.join(&name);
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok((dir, name)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("{}: {error}", dir.display())),
        }
    }
    Err(format!("no free clone directory in {}", clones.display()))
}

/// Git in one directory, through larch's git layer, run by `R`.
pub struct Git<R = Programs> {
    dir: PathBuf,
    /// Whether `dir` is a bare repository, named to Git as such.
    bare: bool,
    runner: R,
    pub cancellation: Cancellation,
    /// Most bytes of a command's output kept; the git layer's own default
    /// when `None`.
    output_limit: Option<NonZeroUsize>,
}

/// A git refusal with git's last line quoted.
pub fn failed(what: &str, error: &GitCliError) -> String {
    let last = match error {
        GitCliError::Failed(result) => result
            .safe_stderr()
            .as_str()
            .lines()
            .map(str::trim)
            .rfind(|line| !line.is_empty())
            .map(str::to_owned),
        _ => None,
    }
    .unwrap_or_else(|| error.to_string());
    format!("git cannot {what}: \"{last}\"")
}

/// All that git printed for a refusal, in one line: its last line is often
/// advice, such as after an unreadable remote or a failed checkout, and the
/// cause is above it. For a git that was interrupted, as at its timeout, the
/// reason comes first.
pub fn printed(error: &GitCliError) -> String {
    let (reason, output) = match error {
        GitCliError::Failed(result) => (None, Some(result.output())),
        GitCliError::Process(process) => (Some(error.to_string()), process.output()),
        GitCliError::Input(_) | GitCliError::Request(_) => (None, None),
    };
    let stderr = output.map(ProcessOutput::safe_stderr);
    let lines: Vec<&str> = stderr
        .iter()
        .flat_map(|text| text.as_str().lines())
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        return error.to_string();
    }
    reason
        .as_deref()
        .into_iter()
        .chain(lines)
        .collect::<Vec<_>>()
        .join("; ")
}

impl Git {
    pub fn new(dir: &Path) -> Self {
        Self::run_by(programs(), dir)
    }

    /// Git in the bare repository `dir`, which it is told of rather than
    /// left to discover: a user's `safe.bareRepository` can forbid that.
    pub fn in_bare(dir: &Path) -> Self {
        Self {
            bare: true,
            ..Self::new(dir)
        }
    }
}

impl<R: ExternalProcessRunner> Git<R> {
    /// Git in `dir`, each command run by `runner`.
    pub fn run_by(runner: R, dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
            bare: false,
            runner,
            cancellation: Cancellation::new(),
            output_limit: None,
        }
    }

    /// Keep at most `limit` bytes of a command's output.
    pub const fn with_output_limit(mut self, limit: NonZeroUsize) -> Self {
        self.output_limit = Some(limit);
        self
    }

    /// Make the directory a repository.
    ///
    /// # Errors
    /// What git refuses.
    pub async fn init(&self) -> Result<(), String> {
        let init = InitRequest {
            directory: None,
            initial_branch: None,
            bare: false,
        };
        let made = self.cli()?.init(init, &self.cancellation).await;
        made.map(drop)
            .map_err(|error| failed("make a repository", &error))
    }

    pub fn cli(&self) -> Result<GitCli<'_, R>, String> {
        self.cli_within(GIT_TIMEOUT)
    }

    fn cli_within(&self, timeout: Duration) -> Result<GitCli<'_, R>, String> {
        let mut policy = GitCliPolicy::new(&self.dir)
            .map_err(|error| error.to_string())?
            .with_timeout(timeout);
        if let Some(limit) = self.output_limit {
            policy = policy.with_output_limit(limit);
        }
        if self.bare {
            policy = policy.with_git_dir(&self.dir);
        }
        Ok(GitCli::new(&self.runner, policy))
    }

    /// Run `call`, which fetches into the repository at `git_dir`, until it
    /// ends or that has not grown for [`GIT_TIMEOUT`].
    async fn transfer<T>(
        &self,
        what: &str,
        git_dir: &Path,
        call: impl AsyncFnOnce(GitCli<'_, R>, &Cancellation) -> Result<T, GitCliError>,
    ) -> Result<(), String> {
        let stop = self.cancellation.child();
        let call = call(self.cli_within(TRANSFER_TIMEOUT)?, &stop);
        tokio::pin!(call);
        let (mut had, mut since) = (written(git_dir), Instant::now());
        let mut stalled = false;
        loop {
            tokio::select! {
                biased;
                ended = &mut call => return match ended {
                    Ok(_) => Ok(()),
                    Err(_) if stalled => Err(format!(
                        "git cannot {what}: it wrote nothing for {} s",
                        GIT_TIMEOUT.as_secs()
                    )),
                    Err(error) => Err(failed(what, &error)),
                },
                () = sleep(MEASURE_EVERY), if !stalled => {
                    let has = written(git_dir);
                    if has != had {
                        (had, since) = (has, Instant::now());
                    } else if since.elapsed() >= GIT_TIMEOUT {
                        stalled = true;
                        stop.cancel();
                    }
                }
            }
        }
    }

    /// Fetch as `request` says; `what` names it in a refusal.
    pub(super) async fn fetch(&self, what: &str, request: FetchRequest) -> Result<(), String> {
        let git_dir = if self.bare {
            self.dir.clone()
        } else {
            self.dir.join(".git")
        };
        self.transfer(what, &git_dir, async |cli, stop| {
            cli.fetch(request, stop).await
        })
        .await
    }

    pub(super) async fn clone_into(
        &self,
        url: &str,
        directory: &str,
        project: &str,
        reference: Option<&Path>,
    ) -> Result<(), String> {
        let request = CloneRequest {
            url: GitUrl::new(url).map_err(|error| error.to_string())?,
            directory: Some(GitPath::new(directory).map_err(|error| error.to_string())?),
            mirror: false,
            shared: false,
            reference: reference.map(Path::to_path_buf),
        };
        let git_dir = self.dir.join(directory).join(".git");
        self.transfer(&format!("clone {project}"), &git_dir, async |cli, stop| {
            cli.clone_repository(request, stop).await
        })
        .await
    }
}

impl Git {
    /// Check out `commit` on no branch.
    pub(super) async fn detach(&self, commit: &str) -> Result<(), String> {
        let target = git_ref(commit)?;
        self.cli()?
            .checkout(CheckoutRequest::Detach { target }, &self.cancellation)
            .await
            .map(drop)
            .map_err(|error| failed(&format!("check out {commit}"), &error))
    }

    /// Check out `branch` as a local branch at `origin/<branch>`, tracking it.
    async fn check_out(&self, branch: &str) -> Result<(), String> {
        let request = CheckoutRequest::Branch {
            create: true,
            force: true,
            no_track: false,
            name: git_ref(branch)?,
            start_point: Some(git_ref(&format!("origin/{branch}"))?),
        };
        self.cli()?
            .checkout(request, &self.cancellation)
            .await
            .map_err(|error| failed(&format!("check out {branch}"), &error))?;
        self.track(branch).await
    }

    /// Fetch `branch` as a local branch of the same name, tracking `origin`.
    async fn fetch_tracking(&self, branch: &str) -> Result<(), String> {
        self.fetch_from("origin", branch).await?;
        self.track(branch).await
    }

    /// Add the remote `project-<number>` reading `project`: git refuses some
    /// project names, such as `<owner>/x.lock`, as remote names.
    async fn add_remote(&self, number: usize, project: &str, url: &str) -> Result<(), String> {
        let request = RemoteMutationRequest::Add {
            name: GitRemote::new(format!("project-{number}")).map_err(|error| error.to_string())?,
            url: GitUrl::new(url).map_err(|error| error.to_string())?,
        };
        self.cli()?
            .remote_mutation(request, &self.cancellation)
            .await
            .map_err(|error| failed(&format!("add the remote {project}"), &error))?;
        Ok(())
    }

    /// Fetch `branch` from `remote` as a local branch of the same name.
    async fn fetch_from(&self, remote: &str, branch: &str) -> Result<(), String> {
        let request = FetchRequest {
            remote: GitRemote::new(remote).map_err(|error| error.to_string())?,
            refspec: Some(
                GitRefspec::new(format!("+refs/heads/{branch}:refs/heads/{branch}"))
                    .map_err(|error| error.to_string())?,
            ),
            quiet: true,
            no_tags: true,
            mode: FetchMode::Standard,
        };
        self.fetch(&format!("fetch {branch}"), request).await
    }

    /// Fetch `branch` of the clone at `dir` as the local branch `change-<number>`.
    pub(super) async fn bring(
        &self,
        number: usize,
        dir: &Path,
        branch: &str,
    ) -> Result<(), String> {
        let from = dir.to_string_lossy();
        self.add_remote(number, &from, &from).await?;
        let request = FetchRequest {
            remote: GitRemote::new(format!("project-{number}"))
                .map_err(|error| error.to_string())?,
            refspec: Some(
                GitRefspec::new(format!("+refs/heads/{branch}:refs/heads/change-{number}"))
                    .map_err(|error| error.to_string())?,
            ),
            quiet: true,
            no_tags: true,
            mode: FetchMode::Standard,
        };
        self.fetch(&format!("fetch {branch}"), request).await
    }

    /// Fetch `branch` of the clone at `dir` as the local branch `name`.
    pub(super) async fn bring_as(
        &self,
        dir: &Path,
        branch: &str,
        name: &str,
    ) -> Result<(), String> {
        let from = dir.to_string_lossy();
        self.fetch_refs(&from, &format!("+refs/heads/{branch}:refs/heads/{name}"))
            .await
    }

    /// Fetch every branch of the clone that this one was made of.
    pub(super) async fn bring_all(&self) -> Result<(), String> {
        self.fetch_refs("origin", "+refs/heads/*:refs/remotes/origin/*")
            .await
    }

    async fn fetch_refs(&self, remote: &str, refs: &str) -> Result<(), String> {
        let request = FetchRequest {
            remote: GitRemote::new(remote).map_err(|error| error.to_string())?,
            refspec: Some(GitRefspec::new(refs).map_err(|error| error.to_string())?),
            quiet: true,
            no_tags: true,
            mode: FetchMode::Standard,
        };
        self.fetch(&format!("fetch {refs} of {remote}"), request)
            .await
    }

    async fn track(&self, branch: &str) -> Result<(), String> {
        let request = BranchMutationRequest::SetUpstream {
            name: git_ref(branch)?,
            upstream: git_ref(&format!("origin/{branch}"))?,
        };
        self.cli()?
            .branch_mutation(request, &self.cancellation)
            .await
            .map_err(|error| failed(&format!("track origin/{branch}"), &error))?;
        Ok(())
    }
}

/// How many files are beneath `dir` and their bytes: a transfer that goes on
/// changes one of them. What can't be read counts as nothing.
fn written(dir: &Path) -> (u64, u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (0, 0);
    };
    entries
        .flatten()
        .filter_map(|entry| Some((entry.path(), entry.metadata().ok()?)))
        .fold((0, 0), |(files, bytes), (path, meta)| {
            let (more, size) = if meta.is_dir() {
                written(&path)
            } else {
                (1, meta.len())
            };
            (files + more, bytes + size)
        })
}

pub fn git_ref(name: &str) -> Result<GitRef, String> {
    GitRef::new(name).map_err(|error| format!("`{name}`: {error}"))
}

/// `git diff --name-only`: the tracked files whose content is not the index's.
pub const fn changed_names() -> ExactDiffRequest {
    ExactDiffRequest {
        cached: false,
        binary: false,
        no_ext_diff: true,
        numstat_z_rename_50: false,
        unified_context: None,
        name_only: true,
        name_status: false,
        quiet: false,
        exit_code: false,
        base: None,
        head: None,
        paths: Vec::new(),
    }
}
