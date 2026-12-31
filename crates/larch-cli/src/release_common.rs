use std::{env, path::Path, process::ExitCode};

use larch_adapters::{
    FetchRequest, GitCli, GitCliPolicy, GitRef, GitRefspec, GitRemote, GixRepository,
    LsRemoteRequest, PushRequest,
    github::{
        OctocrabReleaseService, OctocrabReleaseTransport, ReleaseCandidatePullRequest,
        ReleaseCandidatePullRequestState, ReleaseOperations, RepoSlug,
    },
    runtime::{Cancellation, LarchRuntime},
};
use larch_core::{
    GitPath, ObjectId, ProcessOutput, ReleaseTag, RepositoryRead, Revision, SafeText,
    resolve_tag_object_id,
};

use crate::programs::Programs;
use crate::{git_command_runtime::GitCommandRuntime, github_repository_resolution};

/// What was fetched as `origin`'s `main`. A tag or a local branch can have the
/// short name `origin/main`, and Git would take that first.
pub const ORIGIN_MAIN: &str = "refs/remotes/origin/main";

pub struct ProductionReleaseServices {
    pub(crate) runtime: LarchRuntime,
    pub(crate) cancellation: Cancellation,
    pub(crate) github: OctocrabReleaseService,
    pub(crate) repository: GixRepository,
    git_policy: GitCliPolicy,
    runner: Programs,
}

/// Resolve the commit GitHub recorded for a merged release PR.
///
/// A squash merge deliberately gives this commit a different identity from the
/// candidate branch head. Every authoritative release operation must therefore
/// use this value, not `head_oid`.
pub fn merged_release_commit(pull_request: &ReleaseCandidatePullRequest) -> Result<&str, String> {
    if pull_request.state != ReleaseCandidatePullRequestState::Merged {
        return Err("release candidate PR is not merged".to_owned());
    }
    pull_request
        .merge_commit_oid
        .as_deref()
        .ok_or_else(|| "merged release candidate PR has no merge commit".to_owned())
}

/// Common read-only operations required to verify a post-merge release commit.
///
/// Both staging and publication must prove their candidate against the same
/// GitHub merge record and freshly fetched default branch.
pub trait PostMergeReleaseServices {
    fn origin_repo(&self) -> Result<String, String>;
    fn fetch_main(&self) -> Result<(), String>;
    fn pull_request(
        &self,
        repo: &RepoSlug,
        number: u64,
    ) -> Result<ReleaseCandidatePullRequest, String>;
    fn is_ancestor(&self, ancestor: &str, descendant: &str) -> Result<bool, String>;
    fn plugin_version_at(&self, revision: &str) -> Result<String, String>;
    /// Refuse a commit whose files have not passed all tests on this Mac.
    fn require_mac_tests(&self, commit: &str) -> Result<(), String>;
}

impl ProductionReleaseServices {
    /// Delete what a broken upload left in the draft of `tag`.
    pub fn remove_unfinished_assets(&self, repo: &RepoSlug, tag: &str) -> Result<(), String> {
        let transport = OctocrabReleaseTransport::new(&self.github, &self.cancellation);
        self.runtime
            .block_on(transport.remove_unfinished_assets(repo, tag))
            .map_err(|error| error.to_string())
    }

    pub fn new() -> Result<Self, String> {
        let cwd = env::current_dir().map_err(|error| error.to_string())?;
        let repository = GixRepository::discover(&cwd).map_err(|error| error.to_string())?;
        let git = GitCommandRuntime::for_repository(&cwd)?;
        let github = git
            .runtime
            .block_on(OctocrabReleaseService::from_gh(
                &git.runner,
                &cwd,
                &git.cancellation,
            ))
            .map_err(|error| error.to_string())?;
        let GitCommandRuntime {
            runtime,
            cancellation,
            policy: git_policy,
            runner,
        } = git;
        Ok(Self {
            runtime,
            cancellation,
            github,
            repository,
            git_policy,
            runner,
        })
    }

    pub fn origin_repo(&self) -> Result<String, String> {
        match github_repository_resolution::resolve_remote_repo("origin", Some(&self.repository)) {
            github_repository_resolution::RemoteRepoResult::Ok { repo } => Ok(repo),
            _ => Err("origin repository could not be resolved".to_owned()),
        }
    }

    /// Fetch the current default branch before inspecting a post-merge commit.
    pub fn fetch_origin_main(&self) -> Result<(), String> {
        self.runtime
            .block_on(
                self.git_cli()
                    .fetch(main_fetch_request()?, &self.cancellation),
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// Fetch one commit that `origin` advertises, with its history.
    pub fn fetch_origin_commit(&self, commit: &str) -> Result<(), String> {
        self.runtime
            .block_on(
                self.git_cli()
                    .fetch(commit_fetch_request(commit)?, &self.cancellation),
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// Return whether an ancestor is reachable from a descendant.
    pub fn commit_is_ancestor(&self, ancestor: &str, descendant: &str) -> Result<bool, String> {
        is_ancestor(&self.repository, ancestor, descendant)
    }

    pub fn git_cli(&self) -> GitCli<'_, Programs> {
        GitCli::new(&self.runner, self.git_policy.clone())
    }

    /// The shared process runner backing every typed Git operation.
    pub const fn runner(&self) -> &Programs {
        &self.runner
    }

    /// The absolute repository root this service operates on.
    pub fn repository_root(&self) -> &Path {
        self.git_policy.working_directory()
    }

    pub fn object_id(&self, oid: &str) -> Result<ObjectId, String> {
        self.repository
            .resolve_revision(&larch_core::Revision::new(oid.as_bytes()))
            .map_err(|error| error.to_string())
    }

    pub fn pull_request(
        &self,
        repo: &RepoSlug,
        number: u64,
    ) -> Result<ReleaseCandidatePullRequest, String> {
        self.runtime
            .block_on(self.github.release_candidate_pull_request(
                &self.cancellation,
                repo.owner(),
                repo.repo(),
                number,
            ))
            .map_err(|error| error.to_string())
    }

    pub fn release_operations<T>(
        &self,
        run: impl FnOnce(ReleaseOperations<'_, OctocrabReleaseTransport<'_>>, RepoSlug) -> T,
        repo: &RepoSlug,
    ) -> T {
        let transport = OctocrabReleaseTransport::new(&self.github, &self.cancellation);
        run(ReleaseOperations::new(&transport), repo.clone())
    }

    /// Read `origin`'s advertised refs for the given fully qualified patterns.
    ///
    /// Returns the raw `git ls-remote` text so each caller can apply the
    /// selection its ref kind needs: tags peel, branches do not.
    ///
    /// # Errors
    /// Returns a message when the remote read fails, is truncated, or is not
    /// UTF-8.
    pub fn origin_refs(&self, patterns: &[String]) -> Result<String, String> {
        let patterns = patterns
            .iter()
            .map(|pattern| GitRef::new(pattern).map_err(|error| error.to_string()))
            .collect::<Result<Vec<_>, _>>()?;
        let result = self
            .runtime
            .block_on(self.git_cli().ls_remote(
                LsRemoteRequest {
                    remote: larch_adapters::GitLsRemoteTarget::Configured(origin()?),
                    patterns,
                    heads: false,
                    exit_code: false,
                },
                &self.cancellation,
            ))
            .map_err(|error| error.to_string())?;
        remote_refs_text(result.output())
    }

    /// The commit that `origin`'s release tag names, peeled when it is annotated.
    ///
    /// # Errors
    /// Returns a message when the tag cannot be read or names no object.
    pub fn origin_tag(&self, tag: &str) -> Result<Option<String>, String> {
        let direct = format!("refs/tags/{tag}");
        let peeled = format!("{direct}^{{}}");
        let output = self.origin_refs(&[direct.clone(), peeled.clone()])?;
        let mut direct_oid = None;
        let mut peeled_oid = None;
        for line in output.lines() {
            let mut fields = line.split_ascii_whitespace();
            let oid = fields.next();
            let reference = fields.next();
            if fields.next().is_some() {
                continue;
            }
            match (oid, reference) {
                (Some(oid), Some(reference)) if reference == direct => direct_oid = Some(oid),
                (Some(oid), Some(reference)) if reference == peeled => peeled_oid = Some(oid),
                _ => {}
            }
        }
        resolve_tag_object_id(direct_oid, peeled_oid)
            .map(|oid| oid.map(|value| value.as_str().to_owned()))
            .map_err(|error| error.to_string())
    }

    /// Push one refspec to `origin` with no force and no lease.
    ///
    /// Git itself rejects a non-fast-forward update, so every caller inherits
    /// forward-only semantics for the destination ref.
    ///
    /// # Errors
    /// Returns a message when the refspec is unsafe or the push fails.
    pub fn push_origin_ref(&self, refspec: &str) -> Result<(), String> {
        let request = PushRequest {
            remote: larch_adapters::GitPushTarget::Configured(origin()?),
            refspecs: vec![GitRefspec::new(refspec).map_err(|error| error.to_string())?],
            force_with_lease: None,
            set_upstream: false,
            prune: false,
        };
        self.runtime
            .block_on(self.git_cli().push(request, &self.cancellation))
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

impl PostMergeReleaseServices for ProductionReleaseServices {
    fn origin_repo(&self) -> Result<String, String> {
        Self::origin_repo(self)
    }

    fn fetch_main(&self) -> Result<(), String> {
        self.fetch_origin_main()
    }

    fn pull_request(
        &self,
        repo: &RepoSlug,
        number: u64,
    ) -> Result<ReleaseCandidatePullRequest, String> {
        Self::pull_request(self, repo, number)
    }

    fn is_ancestor(&self, ancestor: &str, descendant: &str) -> Result<bool, String> {
        self.commit_is_ancestor(ancestor, descendant)
    }

    fn plugin_version_at(&self, revision: &str) -> Result<String, String> {
        plugin_version_at(&self.repository, revision)
    }

    fn require_mac_tests(&self, commit: &str) -> Result<(), String> {
        crate::release_mac_tests::require(&self.repository, commit)
    }
}

/// Decode a complete `git ls-remote` answer.
///
/// A cut answer can lack a ref that the remote holds, so it is never returned.
pub fn remote_refs_text(output: &ProcessOutput) -> Result<String, String> {
    if output.stdout_truncated() {
        return Err("remote ref read was truncated".to_owned());
    }
    String::from_utf8(output.stdout().to_vec())
        .map_err(|_| "remote ref read returned non-UTF-8 output".to_owned())
}

fn origin() -> Result<GitRemote, String> {
    GitRemote::new("origin").map_err(|error| error.to_string())
}

pub fn main_fetch_request() -> Result<FetchRequest, String> {
    Ok(FetchRequest {
        remote: origin()?,
        refspec: Some(
            GitRefspec::new("refs/heads/main:refs/remotes/origin/main")
                .map_err(|error| error.to_string())?,
        ),
        quiet: true,
        no_tags: false,
        mode: larch_adapters::FetchMode::Standard,
    })
}

/// Fetch exactly `commit` and update no local ref.
fn commit_fetch_request(commit: &str) -> Result<FetchRequest, String> {
    Ok(FetchRequest {
        remote: origin()?,
        refspec: Some(GitRefspec::new(commit).map_err(|error| error.to_string())?),
        quiet: true,
        no_tags: true,
        mode: larch_adapters::FetchMode::Standard,
    })
}

pub fn is_ancestor(
    repository: &GixRepository,
    ancestor: &str,
    descendant: &str,
) -> Result<bool, String> {
    let ancestor = repository
        .resolve_revision(&Revision::new(ancestor.as_bytes()))
        .map_err(|error| error.to_string())?;
    let descendant = repository
        .resolve_revision(&Revision::new(descendant.as_bytes()))
        .map_err(|error| error.to_string())?;
    repository
        .is_ancestor(&ancestor, &descendant)
        .map_err(|error| error.to_string())
}

pub fn plugin_version_at(repository: &GixRepository, oid: &str) -> Result<String, String> {
    plugin_version_at_path(
        repository,
        oid,
        b".claude-plugin/plugin.json",
        "plugin.json",
    )
}

pub fn projected_plugin_version_at(
    repository: &GixRepository,
    oid: &str,
) -> Result<String, String> {
    plugin_version_at_path(
        repository,
        oid,
        b"plugin/.claude-plugin/plugin.json",
        "projected plugin.json",
    )
}

fn plugin_version_at_path(
    repository: &GixRepository,
    oid: &str,
    path: &[u8],
    label: &str,
) -> Result<String, String> {
    let id = repository
        .resolve_revision(&Revision::new(oid.as_bytes()))
        .map_err(|error| error.to_string())?;
    let bytes = repository
        .blob_at_commit(&id, &GitPath::new(path))
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{label} read at {oid} failed: file is missing"))?;
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| format!("{label} at {oid} is invalid JSON"))?;
    value
        .get("version")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("{label} at {oid} has no version"))
}

pub fn commit_parents_and_tree_at(
    repository: &GixRepository,
    oid: &str,
) -> Result<(Vec<String>, String), String> {
    let id = repository
        .resolve_revision(&Revision::new(oid.as_bytes()))
        .map_err(|error| error.to_string())?;
    let commit = repository
        .walk_commits(&id, 1)
        .map_err(|error| error.to_string())?
        .into_iter()
        .next()
        .ok_or_else(|| format!("commit {oid} was not found"))?;
    let parents = commit.parents.iter().map(ObjectId::to_hex).collect();
    Ok((parents, commit.tree.to_hex()))
}

pub fn command<S, T>(
    services: Result<S, String>,
    run: impl FnOnce(&S) -> Result<T, String>,
    success: impl FnOnce(T),
) -> ExitCode {
    match services.and_then(|services| run(&services)) {
        Ok(value) => {
            success(value);
            ExitCode::SUCCESS
        }
        Err(error) => error_exit(error),
    }
}

pub fn exit(result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => error_exit(error),
    }
}

fn error_exit(error: String) -> ExitCode {
    eprintln!("ERROR={}", SafeText::from_untrusted(error));
    ExitCode::FAILURE
}

pub fn release_tag(version: &str) -> Option<String> {
    let tag = format!("v{version}");
    ReleaseTag::parse(&tag).ok().map(|_| tag)
}

pub fn parse_pr(value: &str) -> Option<u64> {
    value
        .parse::<u64>()
        .ok()
        .filter(|number| *number != 0 && value.bytes().all(|byte| byte.is_ascii_digit()))
}

pub fn repo_slug(repo: &str) -> Option<RepoSlug> {
    let (owner, name) = repo.split_once('/')?;
    (!name.contains('/'))
        .then(|| RepoSlug::parse(owner, name).ok())
        .flatten()
}

pub fn semver(value: &str) -> Option<(u64, u64, u64)> {
    let mut parts = value.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    (parts.next().is_none()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.'))
    .then_some((major, minor, patch))
}

#[cfg(test)]
mod tests {
    use super::*;
    use larch_test_support::{AnsweringRunner, ProcessOutputBuilder, RunFolder, git};

    #[test]
    fn a_remote_commit_absent_locally_is_fetched_before_its_ancestry_is_judged() {
        let directory = RunFolder::new();
        let remote = directory.path().join("remote");
        let clone = directory.path().join("clone");
        std::fs::create_dir(&remote).expect("remote directory");
        git(&remote, &["init", "--quiet", "--initial-branch=main"]);
        let commit = ["commit", "--quiet", "--allow-empty", "-m", "commit"];
        git(&remote, &commit);
        let released = git(&remote, &["rev-parse", "HEAD"]);
        git(directory.path(), &["clone", "--quiet", "remote", "clone"]);
        git(&remote, &["checkout", "--quiet", "-b", "stable"]);
        git(&remote, &commit);
        let newer = git(&remote, &["rev-parse", "HEAD"]);

        // `tests/fetch_by_id_git.rs` has `git` fetch by an id, and refuse one that
        // isn't there. `stable` is at the only one that is.
        let served = newer.clone();
        let absent = "1".repeat(40);
        let nowhere = absent.clone();
        crate::programs::set_test_programs(std::sync::Arc::new(AnsweringRunner::new(
            move |asked| {
                let line = asked.line();
                let [fetch @ .., oid] = line.strip_prefix(&["git"])? else {
                    return None;
                };
                (fetch == ["fetch", "--no-tags", "--quiet", "origin"]).then_some(())?;
                if *oid == nowhere {
                    return Some(ProcessOutputBuilder::failure(128).build());
                }
                assert_eq!(*oid, served);
                Some(asked.git(&[
                    "fetch",
                    "-q",
                    "origin",
                    "+refs/heads/stable:refs/larch/stable",
                ]))
            },
        )));

        // Opened before the fetch, as the release commands open theirs.
        let repository = GixRepository::discover(&clone).expect("clone");
        assert!(is_ancestor(&repository, &newer, &released).is_err());
        let runtime = GitCommandRuntime::for_repository(&clone).expect("git runtime");
        let fetch = |oid: &str| {
            runtime.runtime.block_on(runtime.git_cli().fetch(
                commit_fetch_request(oid).expect("fetch request"),
                &runtime.cancellation,
            ))
        };
        fetch(&newer).expect("fetch the commit");
        assert_eq!(is_ancestor(&repository, &newer, &released), Ok(false));
        assert_eq!(is_ancestor(&repository, &released, &newer), Ok(true));
        assert!(fetch(&absent).is_err());
    }

    #[test]
    fn command_and_exit_preserve_success_and_failure_classes() {
        let mut published = None;
        assert_eq!(
            command(
                Ok::<_, String>(7),
                |value| Ok(value + 1),
                |value| {
                    published = Some(value);
                }
            ),
            ExitCode::SUCCESS
        );
        assert_eq!(published, Some(8));

        assert_eq!(
            command::<(), _>(
                Err("service unavailable\nwith detail".to_owned()),
                |()| Ok(()),
                |()| {}
            ),
            ExitCode::FAILURE
        );
        assert_eq!(exit(Ok(())), ExitCode::SUCCESS);
        assert_eq!(exit(Err("operation failed".to_owned())), ExitCode::FAILURE);
    }

    #[test]
    fn release_identity_parsers_accept_only_the_shared_contract() {
        assert_eq!(release_tag("1.2.3"), Some("v1.2.3".to_owned()));
        assert_eq!(release_tag("01.2.3"), None);
        assert_eq!(parse_pr("42"), Some(42));
        assert_eq!(parse_pr("0"), None);
        assert_eq!(parse_pr("+42"), None);

        let repo = repo_slug("character-ai/larch").expect("repository slug");
        assert_eq!(repo.owner(), "character-ai");
        assert_eq!(repo.repo(), "larch");
        assert_eq!(repo_slug("character-ai/larch/extra"), None);

        assert_eq!(semver("1.2.3"), Some((1, 2, 3)));
        assert_eq!(semver("1.2.3.4"), None);
        assert_eq!(semver("1.2.x"), None);
    }
}
