//! The claim on the repair of a red default branch in a GitLab project (#10537).
//!
//! GitLab's API changes no ref only if it is still as it was read, but a push
//! with a lease does. So the record is the message of an empty commit under
//! [`CLAIM_REF`], written with the person's own Git and its login.

use crate::{
    CheckoutRequest, CommitMessage, CommitRequest, ConfigMutationRequest, FetchMode, FetchRequest,
    ForceWithLease, GitCli, GitCliError, GitCliPolicy, GitConfigKey, GitFilePath,
    GitLsRemoteTarget, GitPushTarget, GitRef, GitRefspec, GitRemote, GitUrl, GixRepository,
    InitRequest, LsRemoteRequest, NoopProcessObserver, PushRequest, RemoteMutationRequest,
    TokioProcessRunner,
    runtime::{Cancellation, LarchRuntime},
};
use larch_core::{
    ProcessOutput, RepositoryRead as _, Revision,
    implement_epic::forge::{Failure, FailureKind},
    red_main::claim::{CLAIM_REF, ClaimStore, ClaimWrite, StoredClaim},
};
use std::{fmt::Display, fs, sync::Arc, thread};
use tempfile::TempDir;

/// Where the record is in the repository of one call.
const HERE: &str = "refs/larch/claim";
/// What Git says when the project takes no push of the ref from this login. Any
/// other failure may pass.
const REFUSALS: [&str; 6] = [
    "[remote rejected]",
    "denied",
    "not allowed",
    "403",
    "protected",
    "authentication failed",
];

/// The records of the projects by the URL of their repository.
pub const CLAIMS: ClaimStore = ClaimStore { read, write };

fn read(url: &str) -> Result<Option<StoredClaim>, Failure> {
    on_its_thread(url, async |repository| {
        if repository.tip().await?.is_none() {
            return Ok(None);
        }
        repository.fetch().await.map(Some)
    })
}

/// Replace the record that `before` names by `after`, or remove it.
fn write(url: &str, before: Option<&str>, after: Option<&str>) -> Result<ClaimWrite, Failure> {
    on_its_thread(url, async |repository| {
        let now = repository.tip().await?;
        if now.as_deref() != before {
            return Ok(if now.is_none() && after.is_none() {
                ClaimWrite::Gone
            } else {
                ClaimWrite::Lost
            });
        }
        let next = match after {
            None => None,
            Some(text) => match repository.commit(before, text).await? {
                Ok(commit) => Some(commit),
                Err(write) => return Ok(write),
            },
        };
        let Err(error) = repository.push(before, next.is_some()).await? else {
            return Ok(ClaimWrite::Written);
        };
        // The answer was a refusal or was lost. The ref itself says who won.
        let now = repository.tip().await?;
        let why = printed(&error);
        Ok(if now == next {
            if next.is_some() {
                ClaimWrite::Written
            } else {
                ClaimWrite::Gone
            }
        } else if now.as_deref() != before {
            ClaimWrite::Lost
        } else if is_refusal(&why) {
            ClaimWrite::Refused(format!("{CLAIM_REF} can't be pushed: {why}"))
        } else {
            return Err(failed(why));
        })
    })
}

fn is_refusal(why: &str) -> bool {
    let why = why.to_ascii_lowercase();
    REFUSALS.iter().any(|text| why.contains(text))
}

fn failed(error: impl Display) -> Failure {
    Failure::new(FailureKind::Other, error.to_string())
}

/// A caller's runtime can't start another one, so each call has its own thread.
fn on_its_thread<T: Send>(
    url: &str,
    work: impl AsyncFnOnce(&Repository) -> Result<T, Failure> + Send,
) -> Result<T, Failure> {
    thread::scope(|scope| {
        let done = scope
            .spawn(|| {
                let runtime = LarchRuntime::current_thread().map_err(failed)?;
                runtime.block_on(async {
                    let repository = Repository::new(url).await?;
                    work(&repository).await
                })
            })
            .join();
        done.map_err(|_| failed("the claim's thread panicked"))?
    })
}

/// An empty repository whose `origin` is the project's.
struct Repository {
    root: TempDir,
    runner: TokioProcessRunner,
    cancellation: Cancellation,
}

impl Repository {
    async fn new(url: &str) -> Result<Self, Failure> {
        let repository = Self {
            root: tempfile::tempdir().map_err(failed)?, // lint-tempfile-dir: ok gone with the call
            runner: TokioProcessRunner::new(Arc::new(NoopProcessObserver)),
            cancellation: Cancellation::new(),
        };
        let init = InitRequest {
            directory: None,
            initial_branch: Some(reference("claim")?),
            bare: false,
        };
        let git = repository.git()?;
        let stop = &repository.cancellation;
        git.init(init, stop).await.map_err(|error| told(&error))?;
        repository
            .set(&[("core.hooksPath", "/dev/null"), ("commit.gpgsign", "false")])
            .await?;
        let add = RemoteMutationRequest::Add {
            name: origin()?,
            url: GitUrl::new(url).map_err(failed)?,
        };
        git.remote_mutation(add, stop)
            .await
            .map_err(|error| told(&error))?;
        Ok(repository)
    }

    fn git(&self) -> Result<GitCli<'_, TokioProcessRunner>, Failure> {
        let policy = GitCliPolicy::new(self.root.path()).map_err(failed)?;
        Ok(GitCli::new(&self.runner, policy))
    }

    async fn set(&self, settings: &[(&str, &str)]) -> Result<(), Failure> {
        for (key, value) in settings {
            let set = ConfigMutationRequest::Set {
                key: GitConfigKey::new(*key).map_err(failed)?,
                value: (*value).into(),
            };
            let set = self.git()?.config_mutation(set, &self.cancellation).await;
            set.map_err(|error| told(&error))?;
        }
        Ok(())
    }

    /// The commit that the project's ref names now.
    async fn tip(&self) -> Result<Option<String>, Failure> {
        let list = LsRemoteRequest {
            remote: GitLsRemoteTarget::Configured(origin()?),
            patterns: vec![reference(CLAIM_REF)?],
            heads: false,
            exit_code: false,
        };
        let listed = self.git()?.ls_remote(list, &self.cancellation).await;
        let listed = listed.map_err(|error| told(&error))?;
        let listed = String::from_utf8_lossy(listed.output().stdout()).into_owned();
        let own = listed.lines().filter_map(|line| line.split_once('\t'));
        Ok(own
            .filter(|(_, name)| *name == CLAIM_REF)
            .map(|(id, _)| id.to_owned())
            .next())
    }

    /// The record, which is then at [`HERE`].
    async fn fetch(&self) -> Result<StoredClaim, Failure> {
        let fetch = FetchRequest {
            remote: origin()?,
            refspec: Some(refspec(&format!("+{CLAIM_REF}:{HERE}"))?),
            quiet: true,
            no_tags: true,
            mode: FetchMode::Standard,
        };
        let fetched = self.git()?.fetch(fetch, &self.cancellation).await;
        fetched.map_err(|error| told(&error))?;
        self.record(HERE)
    }

    /// The commit that `name` names, and its message.
    fn record(&self, name: &str) -> Result<StoredClaim, Failure> {
        let repository =
            GixRepository::open_ignoring_environment(self.root.path()).map_err(failed)?;
        let id = repository
            .resolve_revision(&Revision::new(name))
            .map_err(failed)?;
        let commit = repository.object(&id).map_err(failed)?;
        let commit = commit.ok_or_else(|| failed(format!("{CLAIM_REF} names no commit")))?;
        let commit = String::from_utf8_lossy(&commit.data).into_owned();
        let (_, text) = commit
            .split_once("\n\n")
            .ok_or_else(|| failed(format!("{CLAIM_REF} names a commit without a message")))?;
        Ok(StoredClaim {
            commit: id.to_hex(),
            text: text.to_owned(),
        })
    }

    /// Make the commit of `text`, whose parent is `before`.
    async fn commit(
        &self,
        before: Option<&str>,
        text: &str,
    ) -> Result<Result<String, ClaimWrite>, Failure> {
        let git = self.git()?;
        if let Some(before) = before {
            if self.fetch().await?.commit != before {
                return Ok(Err(ClaimWrite::Lost));
            }
            let target = reference(before)?;
            let checkout = CheckoutRequest::Detach { target };
            let checkout = git.checkout(checkout, &self.cancellation).await;
            checkout.map_err(|error| told(&error))?;
        }
        let message = self.root.path().join(".git/claim");
        fs::write(&message, text).map_err(failed)?;
        let commit = CommitRequest {
            message: Some(CommitMessage::File(
                GitFilePath::new(message).map_err(failed)?,
            )),
            amend: false,
            no_edit: false,
            allow_empty: true,
            only: false,
            pathspec_from_file: None,
            pathspec_file_nul: false,
            paths: Vec::new(),
        };
        let mut made = git.commit(commit.clone(), &self.cancellation).await;
        if made.is_err() {
            // This machine may have no name and address for commits.
            self.set(&[("user.name", "larch"), ("user.email", "larch@localhost")])
                .await?;
            made = git.commit(commit, &self.cancellation).await;
        }
        if let Err(error) = made {
            let why = format!("git can't commit the claim: {}", printed(&error));
            return Ok(Err(ClaimWrite::Refused(why)));
        }
        self.record("HEAD").map(|own| Ok(own.commit))
    }

    /// Push the new commit, or without one remove the ref, if it is still at
    /// `before`.
    async fn push(
        &self,
        before: Option<&str>,
        has_next: bool,
    ) -> Result<Result<(), GitCliError>, Failure> {
        let claim = reference(CLAIM_REF)?;
        let update = if has_next {
            refspec(&format!("HEAD:{CLAIM_REF}"))?
        } else {
            GitRefspec::deletion(&claim)
        };
        let lease = match before {
            None => ForceWithLease::ExpectingAbsent { reference: claim },
            Some(before) => ForceWithLease::Expecting {
                reference: claim,
                oid: reference(before)?,
            },
        };
        let push = PushRequest {
            remote: GitPushTarget::Configured(origin()?),
            refspecs: vec![update],
            force_with_lease: Some(lease),
            set_upstream: false,
            prune: false,
        };
        let pushed = self.git()?.push(push, &self.cancellation).await;
        Ok(pushed.map(|_| ()))
    }
}

/// What git printed, in one line.
fn printed(error: &GitCliError) -> String {
    let output = match error {
        GitCliError::Failed(result) => Some(result.output()),
        GitCliError::Process(process) => process.output(),
        GitCliError::Input(_) | GitCliError::Request(_) => None,
    };
    let text = output.map(ProcessOutput::safe_stderr);
    let text = text.iter().flat_map(|text| text.as_str().lines());
    let lines: Vec<_> = text
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        error.to_string()
    } else {
        lines.join("; ")
    }
}

fn told(error: &GitCliError) -> Failure {
    failed(printed(error))
}

fn origin() -> Result<GitRemote, Failure> {
    GitRemote::new("origin").map_err(failed)
}

fn reference(name: &str) -> Result<GitRef, Failure> {
    GitRef::new(name).map_err(failed)
}

fn refspec(text: &str) -> Result<GitRefspec, Failure> {
    GitRefspec::new(text).map_err(failed)
}
