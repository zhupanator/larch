//! Checked draft-release staging and validation over typed Git and GitHub ports.
//!
//! After `release stage` emits `SOURCE_COMMIT`, the release skill runs
//! `release reconcile-notes` over `baseline..SOURCE_COMMIT` so mid-run merges
//! are appended to the still-mutable draft body before validate/finish.

use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    future::{Future as _, poll_fn},
    path::Path,
    process::ExitCode,
    task::Poll,
    time::{Duration, Instant},
};

use larch_adapters::{
    AddRequest, CommitMessage, CommitRequest, FetchMode, FetchRequest, GitCli, GitCliPolicy,
    GitRef, GitRefspec, GitRemote, GixRepository, MergeRequest, RepositoryRoot, SecureTempDir,
    TagMutationRequest, TemporaryRoot,
    clock::TokioClock,
    github::{
        AssetUpload, AttestationOperations, DraftReleaseInput, OctocrabAttestationTransport,
        OctocrabReleaseTransport, ReleaseOperations, RepoSlug,
    },
    runtime::{Cancellation, LarchRuntime, cancel_on_shutdown_signal},
};
use larch_core::{
    ArtifactAttestationRequest, AsyncClock, GitHubActionsService, GitHubRepositoryRef, GitPath,
    HeldFile, ReleaseAssetSubject, ReleaseSourceCommit, ReleaseState, ReleaseTag, RemoteAsset,
    RepositoryErrorKind, RepositoryRead, Revision, SafeText, WorkflowDispatchRequest, WorkflowRun,
    WorkflowRunFilters, emit_kv,
};

use crate::programs::Programs;
use crate::{
    git_command_runtime::{GitCommandRuntime, exact_name_only_request},
    release_assets, release_build, release_common, release_plugin_runtime,
    release_worktree::{self, KeptWorktree, Worktrees, release_cache_root},
};

const ASSET_WORKFLOW: &str = "rust-release-assets.yaml";
const ASSET_RUN_POLL_INTERVAL: Duration = Duration::from_secs(5);
const ASSET_RUN_CANCEL_TIMEOUT: Duration = Duration::from_mins(3);
const ASSET_RUN_COMPLETION_TIMEOUT: Duration = Duration::from_hours(1);
const ASSET_RUN_COMPLETION_INTERVAL: Duration = Duration::from_secs(5);
const ASSET_RUN_NOT_COMPLETED: &str = "asset workflow run did not complete in time";
const ASSET_RUN_WAIT_CANCELLED: &str = "asset workflow run wait cancelled";

pub fn ensure_policy(repo: &str) -> ExitCode {
    release_common::command(
        ProductionServices::new(),
        |services| ensure_policy_with(services, repo),
        |()| {
            emit_kv("IMMUTABLE_RELEASES_ENABLED", "true");
        },
    )
}

pub fn stage(
    version: &str,
    notes_file: Option<&Path>,
    repo: &str,
    pr: &str,
    dry_run: bool,
) -> ExitCode {
    release_common::command(
        ProductionServices::new(),
        |services| stage_with(services, version, notes_file, repo, pr, dry_run),
        |staged| {
            for (key, value) in staged_kv(version, &staged) {
                emit_kv(key, &value);
            }
        },
    )
}

/// The `release stage` stdout rows, in emission order. The release skill reads
/// `SOURCE_COMMIT` and `RELEASE_COMMIT`; the first-release runbook gates its
/// rehearsal on `DRY_RUN` and `DRAFT_READY` and inspects `PROJECTION_PARENTS`.
fn staged_kv(version: &str, staged: &StagedRelease) -> Vec<(&'static str, String)> {
    let flag = |value: bool| if value { "true" } else { "false" }.to_owned();
    vec![
        ("TAG", format!("v{version}")),
        ("SOURCE_COMMIT", staged.source_commit.clone()),
        ("RELEASE_COMMIT", staged.release_commit.clone()),
        ("RELEASE_SOURCE_COMMIT", staged.source_commit.clone()),
        ("PROJECTION_PARENTS", staged.parents.join(" ")),
        ("DRY_RUN", flag(staged.dry_run)),
        ("DRAFT_READY", flag(!staged.dry_run)),
    ]
}

/// Compile `commit` early, so that `release build-assets` starts warm.
pub fn prebuild(commit: &str) -> ExitCode {
    release_common::command(
        Ok(()),
        |()| prebuild_at(commit),
        |()| {
            emit_kv("PREBUILD_COMMIT", commit);
            emit_kv("PREBUILD_READY", "true");
        },
    )
}

fn prebuild_at(commit: &str) -> Result<(), String> {
    if !release_assets::is_commit(commit) {
        return Err("invalid commit".to_owned());
    }
    let current = env::current_dir().map_err(|error| error.to_string())?;
    let git = GitCommandRuntime::for_repository(&current)?;
    let worktrees = Worktrees {
        repo_root: git.policy.working_directory(),
        runtime: &git.runtime,
        cancellation: &git.cancellation,
        runner: &git.runner,
    };
    stop_on_signal(&git.runtime, &git.cancellation)?;
    KeptWorktree::create(&release_cache_root(), &worktrees, commit, |worktree| {
        release_build::compile(worktree, None, &git.cancellation)
    })
}

/// Cancel this command when it is asked to stop.
///
/// Build steps lead their own process groups, so an interrupt from the terminal
/// reaches only this process, which must stop them.
pub fn stop_on_signal(runtime: &LarchRuntime, cancellation: &Cancellation) -> Result<(), String> {
    let cancellation = cancellation.clone();
    let mut watch =
        Box::pin(async move { cancel_on_shutdown_signal(&cancellation).await.map(|_| ()) });
    // The first poll registers the signal handlers, before any step starts.
    let first = runtime.block_on(poll_fn(|context| Poll::Ready(watch.as_mut().poll(context))));
    if let Poll::Ready(ended) = first {
        return ended.map_err(|error| format!("cannot watch for a stop request: {error}"));
    }
    runtime.spawn(watch);
    Ok(())
}

pub fn build_assets(version: &str, repo: &str, source_commit: &str) -> ExitCode {
    release_common::command(
        ProductionServices::new(),
        |services| {
            stop_on_signal(&services.runtime, &services.cancellation)?;
            release_build::timed("all of build-assets", || {
                build_assets_with(services, version, repo, source_commit)
            })
        },
        |run| {
            emit_kv("ASSET_RUN_ID", &run.database_id.to_string());
            emit_kv(
                "ASSET_RUN_URL",
                &format!("https://github.com/{repo}/actions/runs/{}", run.database_id),
            );
            emit_kv("ASSETS_READY", "true");
        },
    )
}

pub fn validate_candidate_assets(
    version: &str,
    repo: &str,
    pr: &str,
    source_commit: &str,
    require_draft: bool,
) -> Result<ReleaseState, String> {
    ProductionServices::new().and_then(|services| {
        validate_candidate_with(&services, version, repo, pr, source_commit, require_draft)
    })
}

/// The commit that a local tag names, when there is such a tag.
pub fn local_tag(repository: &GixRepository, tag: &str) -> Result<Option<String>, String> {
    let revision = Revision::new(format!("{tag}^{{commit}}").into_bytes());
    match repository.resolve_revision(&revision) {
        Ok(oid) => Ok(Some(oid.to_hex())),
        Err(error) if error.kind() == RepositoryErrorKind::RevisionNotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

trait Services: release_common::PostMergeReleaseServices {
    fn ensure_policy(&self, repo: &RepoSlug) -> Result<(), String>;
    fn verify_policy(&self, repo: &RepoSlug) -> Result<(), String>;
    fn candidate_license(&self, oid: &str) -> Result<Vec<u8>, String>;
    fn remote_tag(&self, repo: &RepoSlug, tag: &str) -> Result<Option<String>, String>;
    fn local_tag(&self, tag: &str) -> Result<Option<String>, String>;
    fn create_local_tag(&self, tag: &str, oid: &str) -> Result<(), String>;
    fn push_tag(&self, tag: &str) -> Result<(), String>;
    /// Fetch a tag ref from origin so a remote-only commit resolves locally.
    fn fetch_tag(&self, tag: &str) -> Result<(), String>;
    /// Resolve `origin/stable`, returning `Ok(None)` when the branch is absent.
    fn resolve_origin_stable(&self) -> Result<Option<String>, String>;
    /// Build the projection commit off `source_commit` with `stable_oid` as its
    /// second parent, returning the new commit OID.
    fn build_projection_commit(
        &self,
        source_commit: &str,
        stable_oid: &str,
        version: &str,
    ) -> Result<String, String>;
    /// Return `(parents, tree)` of `oid` as hex strings.
    fn commit_parents_and_tree(&self, oid: &str) -> Result<(Vec<String>, String), String>;
    /// Return the paths that differ between `base` and `head`.
    fn changed_paths(&self, base: &str, head: &str) -> Result<Vec<String>, String>;
    /// Read the projected `plugin/.claude-plugin/plugin.json` version at `oid`.
    fn projected_plugin_version(&self, oid: &str) -> Result<String, String>;
    fn staged_release(
        &self,
        repo: &RepoSlug,
        input: &DraftReleaseInput,
    ) -> Result<Option<ReleaseState>, String>;
    fn release(&self, repo: &RepoSlug, tag: &str) -> Result<Option<ReleaseState>, String>;
    fn create_draft(
        &self,
        repo: &RepoSlug,
        input: &DraftReleaseInput,
    ) -> Result<ReleaseState, String>;
    fn update_draft(
        &self,
        repo: &RepoSlug,
        release: &ReleaseState,
        input: &DraftReleaseInput,
    ) -> Result<ReleaseState, String>;
    /// Build and package the tagged commit on this machine, from what an
    /// earlier call left for the same commit, if anything.
    fn build_archive(
        &self,
        identity: &release_build::BuildIdentity<'_>,
    ) -> Result<release_build::BuiltArchive, String>;
    /// Delete the finished archive, which is signed and published to the draft,
    /// and any worktree left from its build.
    fn forget_archive(&self, identity: &release_build::BuildIdentity<'_>);
    fn replace_draft_asset(
        &self,
        repo: &RepoSlug,
        release: &ReleaseState,
        upload: &AssetUpload,
    ) -> Result<(), String>;
    /// Dispatch a workflow and return the id of its run.
    fn dispatch_workflow(&self, request: &WorkflowDispatchRequest) -> Result<u64, String>;
    /// Delete what a broken upload left in the draft.
    fn remove_unfinished_assets(&self, repo: &RepoSlug, tag: &str) -> Result<(), String>;
    /// Held until the attempt ends. A test holds nothing.
    fn lock_attempt(&self) -> Result<Option<HeldFile>, String>;
    fn workflow_runs(
        &self,
        repo: &GitHubRepositoryRef,
        filters: &WorkflowRunFilters,
    ) -> Result<Vec<WorkflowRun>, String>;
    fn cancel_workflow_run(&self, repo: &GitHubRepositoryRef, id: u64) -> Result<(), String>;
    fn workflow_run(&self, repo: &GitHubRepositoryRef, id: u64) -> Result<WorkflowRun, String>;
    fn wait_for_asset_run_poll(&self, duration: Duration) -> Result<(), String>;
    fn download_asset(&self, repo: &RepoSlug, asset: &RemoteAsset) -> Result<Vec<u8>, String>;
    /// Verify every request, loading the trust root once.
    fn verify_artifacts(&self, requests: &[ArtifactAttestationRequest]) -> Result<(), String>;
}

type ProductionServices = release_common::ProductionReleaseServices;

fn build_worktrees(services: &ProductionServices) -> Worktrees<'_> {
    Worktrees {
        repo_root: services.repository_root(),
        runtime: &services.runtime,
        cancellation: &services.cancellation,
        runner: services.runner(),
    }
}

impl Services for ProductionServices {
    fn ensure_policy(&self, repo: &RepoSlug) -> Result<(), String> {
        let transport = OctocrabReleaseTransport::new(&self.github, &self.cancellation);
        let enabled = self
            .runtime
            .block_on(ReleaseOperations::new(&transport).verify_repository_policy(repo))
            .map_err(|error| error.to_string())?;
        if enabled {
            Ok(())
        } else {
            Err("immutable releases are not enabled".to_owned())
        }
    }

    fn verify_policy(&self, repo: &RepoSlug) -> Result<(), String> {
        self.ensure_policy(repo)
    }

    fn candidate_license(&self, oid: &str) -> Result<Vec<u8>, String> {
        let id = self.object_id(oid)?;
        self.repository
            .blob_at_commit(&id, &GitPath::new(b"LICENSE".to_vec()))
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "candidate LICENSE read failed: file is missing".to_owned())
    }

    fn remote_tag(&self, _repo: &RepoSlug, tag: &str) -> Result<Option<String>, String> {
        self.origin_tag(tag)
    }

    fn local_tag(&self, tag: &str) -> Result<Option<String>, String> {
        local_tag(&self.repository, tag)
    }

    fn create_local_tag(&self, tag: &str, oid: &str) -> Result<(), String> {
        let request = TagMutationRequest::Create {
            force: false,
            name: GitRef::new(tag).map_err(|error| error.to_string())?,
            target: Some(GitRef::new(oid).map_err(|error| error.to_string())?),
            message: None,
        };
        self.runtime
            .block_on(self.git_cli().tag_mutation(request, &self.cancellation))
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    fn push_tag(&self, tag: &str) -> Result<(), String> {
        let reference = format!("refs/tags/{tag}");
        self.push_origin_ref(&format!("{reference}:{reference}"))
    }

    fn fetch_tag(&self, tag: &str) -> Result<(), String> {
        let reference = format!("refs/tags/{tag}");
        let request = FetchRequest {
            remote: GitRemote::new("origin").map_err(|error| error.to_string())?,
            refspec: Some(
                GitRefspec::new(format!("{reference}:{reference}"))
                    .map_err(|error| error.to_string())?,
            ),
            quiet: true,
            no_tags: true,
            mode: FetchMode::Standard,
        };
        self.runtime
            .block_on(self.git_cli().fetch(request, &self.cancellation))
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    fn resolve_origin_stable(&self) -> Result<Option<String>, String> {
        let request = FetchRequest {
            remote: GitRemote::new("origin").map_err(|error| error.to_string())?,
            refspec: Some(
                GitRefspec::new("refs/heads/stable:refs/remotes/origin/stable")
                    .map_err(|error| error.to_string())?,
            ),
            quiet: true,
            no_tags: true,
            mode: FetchMode::Standard,
        };
        // A missing `stable` branch fails the fetch of `refs/heads/stable`; treat
        // that as an absent branch so the caller refuses rather than aborts.
        if self
            .runtime
            .block_on(self.git_cli().fetch(request, &self.cancellation))
            .is_err()
        {
            return Ok(None);
        }
        let revision = Revision::new(b"refs/remotes/origin/stable".to_vec());
        match self.repository.resolve_revision(&revision) {
            Ok(oid) => Ok(Some(oid.to_hex())),
            Err(error) if error.kind() == RepositoryErrorKind::RevisionNotFound => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }

    fn build_projection_commit(
        &self,
        source_commit: &str,
        stable_oid: &str,
        version: &str,
    ) -> Result<String, String> {
        build_projection_commit_with_git(
            self.repository_root(),
            &self.runtime,
            &self.cancellation,
            self.runner(),
            source_commit,
            stable_oid,
            version,
        )
    }

    fn commit_parents_and_tree(&self, oid: &str) -> Result<(Vec<String>, String), String> {
        release_common::commit_parents_and_tree_at(&self.repository, oid)
    }

    fn changed_paths(&self, base: &str, head: &str) -> Result<Vec<String>, String> {
        let base = GitRef::new(base).map_err(|error| error.to_string())?;
        let head = GitRef::new(head).map_err(|error| error.to_string())?;
        let result = self
            .runtime
            .block_on(self.git_cli().exact_diff(
                exact_name_only_request(Some(base), Some(head)),
                &self.cancellation,
            ))
            .map_err(|error| error.to_string())?;
        if result.truncated() {
            return Err("projection commit diff was truncated".to_owned());
        }
        Ok(String::from_utf8_lossy(result.output().stdout())
            .lines()
            .filter(|line| !line.is_empty())
            .map(ToOwned::to_owned)
            .collect())
    }

    fn projected_plugin_version(&self, oid: &str) -> Result<String, String> {
        release_common::projected_plugin_version_at(&self.repository, oid)
    }

    fn staged_release(
        &self,
        repo: &RepoSlug,
        input: &DraftReleaseInput,
    ) -> Result<Option<ReleaseState>, String> {
        let transport = OctocrabReleaseTransport::new(&self.github, &self.cancellation);
        self.runtime
            .block_on(ReleaseOperations::new(&transport).release_for_staging(repo, input))
            .map_err(|error| error.to_string())
    }

    fn release(&self, repo: &RepoSlug, tag: &str) -> Result<Option<ReleaseState>, String> {
        let transport = OctocrabReleaseTransport::new(&self.github, &self.cancellation);
        self.runtime
            .block_on(ReleaseOperations::new(&transport).release_for_tag(repo, tag))
            .map_err(|error| error.to_string())
    }

    fn create_draft(
        &self,
        repo: &RepoSlug,
        input: &DraftReleaseInput,
    ) -> Result<ReleaseState, String> {
        let transport = OctocrabReleaseTransport::new(&self.github, &self.cancellation);
        self.runtime
            .block_on(ReleaseOperations::new(&transport).stage_draft_release(repo, input))
            .map_err(|error| error.to_string())
    }

    fn update_draft(
        &self,
        repo: &RepoSlug,
        release: &ReleaseState,
        input: &DraftReleaseInput,
    ) -> Result<ReleaseState, String> {
        let transport = OctocrabReleaseTransport::new(&self.github, &self.cancellation);
        self.runtime
            .block_on(ReleaseOperations::new(&transport).update_draft_release(repo, release, input))
            .map_err(|error| error.to_string())
    }

    fn build_archive(
        &self,
        identity: &release_build::BuildIdentity<'_>,
    ) -> Result<release_build::BuiltArchive, String> {
        let license = self.candidate_license(identity.projection_commit)?;
        release_build::archive(
            &release_cache_root(),
            &build_worktrees(self),
            identity,
            &license,
            |worktree| release_build::compile(worktree, Some(identity), &self.cancellation),
            |worktree| release_build::build(worktree, identity, &self.cancellation),
            |delay| self.wait_for_asset_run_poll(delay),
        )
    }

    fn forget_archive(&self, identity: &release_build::BuildIdentity<'_>) {
        release_build::forget(&release_cache_root(), &build_worktrees(self), identity);
    }

    fn replace_draft_asset(
        &self,
        repo: &RepoSlug,
        release: &ReleaseState,
        upload: &AssetUpload,
    ) -> Result<(), String> {
        let transport = OctocrabReleaseTransport::new(&self.github, &self.cancellation);
        self.runtime
            .block_on(ReleaseOperations::new(&transport).replace_draft_asset(repo, release, upload))
            .map_err(|error| error.to_string())
            .and_then(|asset| {
                // After an unclear answer the asset is looked up by its name alone.
                let digest = format!("sha256:{}", release_assets::sha256_bytes(&upload.content));
                if asset.digest().as_str() == digest {
                    Ok(())
                } else {
                    Err("the draft got another archive".to_owned())
                }
            })
    }

    fn dispatch_workflow(&self, request: &WorkflowDispatchRequest) -> Result<u64, String> {
        self.runtime
            .block_on(
                self.github
                    .dispatch_workflow_run(request, &self.cancellation),
            )
            .map_err(|error| error.to_string())
    }

    fn remove_unfinished_assets(&self, repo: &RepoSlug, tag: &str) -> Result<(), String> {
        Self::remove_unfinished_assets(self, repo, tag)
    }

    fn lock_attempt(&self) -> Result<Option<HeldFile>, String> {
        release_worktree::lock_attempt(&release_cache_root()).map(Some)
    }

    fn workflow_run(&self, repo: &GitHubRepositoryRef, id: u64) -> Result<WorkflowRun, String> {
        self.runtime
            .block_on(self.github.workflow_run(repo, id, &self.cancellation))
            .map_err(|error| error.to_string())
    }

    fn workflow_runs(
        &self,
        repo: &GitHubRepositoryRef,
        filters: &WorkflowRunFilters,
    ) -> Result<Vec<WorkflowRun>, String> {
        self.runtime
            .block_on(
                self.github
                    .list_workflow_runs(repo, filters, &self.cancellation),
            )
            .map_err(|error| error.to_string())
    }

    fn cancel_workflow_run(&self, repo: &GitHubRepositoryRef, id: u64) -> Result<(), String> {
        // Also a stopped command still sends this request.
        self.runtime
            .block_on(
                self.github
                    .cancel_workflow_run(repo, id, &Cancellation::new()),
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    fn wait_for_asset_run_poll(&self, duration: Duration) -> Result<(), String> {
        let clock = TokioClock::new();
        self.runtime.block_on(wait_for_asset_run_poll(
            &clock,
            &self.cancellation,
            duration,
        ))
    }

    fn download_asset(&self, repo: &RepoSlug, asset: &RemoteAsset) -> Result<Vec<u8>, String> {
        let transport = OctocrabReleaseTransport::new(&self.github, &self.cancellation);
        self.runtime
            .block_on(ReleaseOperations::new(&transport).download_asset(repo, asset))
            .map_err(|error| error.to_string())
    }

    fn verify_artifacts(&self, requests: &[ArtifactAttestationRequest]) -> Result<(), String> {
        let transport = OctocrabAttestationTransport::new(&self.github, &self.cancellation);
        let operations = AttestationOperations::new(&transport);
        self.runtime.block_on(async {
            for request in requests {
                operations
                    .verify_artifact(request)
                    .await
                    .map_err(|error| error.to_string())?;
            }
            Ok(())
        })
    }
}

fn ensure_policy_with(services: &dyn Services, repo: &str) -> Result<(), String> {
    let (repository, slug) = repositories(repo)?;
    require_origin(services, &repository)?;
    services.ensure_policy(&slug)
}

/// The two commits `release stage` produces: the merged release-PR commit and
/// the synthetic projection commit that carries `plugin/` and is tagged.
#[derive(Debug, Eq, PartialEq)]
struct StagedRelease {
    source_commit: String,
    release_commit: String,
    /// Parents of `release_commit`: the merged commit first, then the previous
    /// `stable` tip when that tip was not already reachable from the merged
    /// commit.
    parents: Vec<String>,
    /// `true` when the projection was built and verified in a rehearsal that
    /// created no tag and no draft.
    dry_run: bool,
}

fn stage_with(
    services: &dyn Services,
    version: &str,
    notes_file: Option<&Path>,
    repo: &str,
    pr: &str,
    dry_run: bool,
) -> Result<StagedRelease, String> {
    let tag = release_tag(version)?;
    let pr = parse_pr(pr)?;
    let (repository, slug) = repositories(repo)?;
    if let Some(notes_file) = notes_file {
        require_safe_file(notes_file, "notes file is missing or unsafe")?;
    } else if !dry_run {
        return Err("notes file is required unless --dry-run is set".to_owned());
    }
    require_origin(services, &repository)?;
    require_policy(services, &slug)?;
    let pull_request = services.pull_request(&slug, pr)?;
    let source_commit = release_common::merged_release_commit(&pull_request)?.to_owned();
    services.fetch_main()?;
    if !services.is_ancestor(&source_commit, release_common::ORIGIN_MAIN)? {
        return Err("merged release commit is not an ancestor of origin/main".to_owned());
    }
    if services.plugin_version_at(&source_commit)? != version {
        return Err(
            "release candidate plugin version does not match the requested version".to_owned(),
        );
    }
    if !dry_run {
        services.require_mac_tests(&source_commit)?;
    }
    let Ok(Some(stable)) = services.resolve_origin_stable() else {
        return Err("origin/stable is not resolvable".to_owned());
    };
    let projection = services.build_projection_commit(&source_commit, &stable, version)?;
    if services
        .changed_paths(&source_commit, &projection)?
        .iter()
        .any(|path| !path.starts_with("plugin/"))
    {
        return Err("projection commit changed paths outside plugin/".to_owned());
    }
    let (parents, _) = services.commit_parents_and_tree(&projection)?;
    if parents.first().map(String::as_str) != Some(source_commit.as_str()) {
        return Err("projection commit first parent is not the merged release commit".to_owned());
    }
    if services.projected_plugin_version(&projection)? != version {
        return Err(
            "projected plugin.json version does not match the requested version".to_owned(),
        );
    }
    if dry_run {
        // Rehearsal: the projection is built and proved but never tagged,
        // pushed, or drafted. The unreferenced commit stays inspectable in
        // the local object store until Git prunes it.
        return Ok(StagedRelease {
            source_commit,
            release_commit: projection,
            parents,
            dry_run: true,
        });
    }
    let notes_file = notes_file.ok_or_else(|| "notes file is required".to_owned())?;
    let release_commit = stage_projection_tag(services, &slug, &tag, &source_commit, &projection)?;
    // An idempotent re-run may accept an existing structurally matching tag
    // whose commit is not the freshly built projection.
    let parents = if release_commit == projection {
        parents
    } else {
        services.commit_parents_and_tree(&release_commit)?.0
    };
    let notes = fs::read_to_string(notes_file).map_err(|error| error.to_string())?;
    let input = DraftReleaseInput {
        tag: tag.clone(),
        target_commitish: release_commit.clone(),
        body: SafeText::from_untrusted(notes).as_str().to_owned(),
    };
    services.remove_unfinished_assets(&slug, &tag)?;
    let release = match services.staged_release(&slug, &input)? {
        None => services.create_draft(&slug, &input)?,
        Some(release) if release.is_mutable_draft() => {
            services.update_draft(&slug, &release, &input)?
        }
        Some(_) => return Err("staged release is not a mutable draft".to_owned()),
    };
    if release.tag() != tag || !release.is_mutable_draft() {
        return Err("staged release is not a mutable draft".to_owned());
    }
    Ok(StagedRelease {
        source_commit,
        release_commit,
        parents,
        dry_run: false,
    })
}

/// Tag the projection commit, idempotently accepting a structurally matching
/// existing tag. Returns the commit the tag names (the accepted remote commit
/// on an idempotent re-run, otherwise the freshly built projection).
fn stage_projection_tag(
    services: &dyn Services,
    repo: &RepoSlug,
    tag: &str,
    source_commit: &str,
    projection: &str,
) -> Result<String, String> {
    let (_, projection_tree) = services.commit_parents_and_tree(projection)?;
    if let Some(remote) = services.remote_tag(repo, tag)? {
        services.fetch_tag(tag)?;
        if !structurally_matches(services, &remote, source_commit, &projection_tree)? {
            return Err(format!(
                "remote tag {tag} points at {remote}, not a projection of {source_commit}"
            ));
        }
        return Ok(remote);
    }
    // The tag names an existing structurally matching local commit (whose OID
    // differs from a freshly rebuilt projection on any retry, since Git
    // restamps the committer time on every rebuild), or the newly created
    // projection.
    // The pushed ref, postcondition, and return value must all name that commit.
    let tagged = if let Some(local) = services.local_tag(tag)? {
        if !structurally_matches(services, &local, source_commit, &projection_tree)? {
            return Err(format!("local tag {tag} points at a different commit"));
        }
        local
    } else {
        services.create_local_tag(tag, projection)?;
        projection.to_owned()
    };
    services.push_tag(tag)?;
    if services.remote_tag(repo, tag)?.as_deref() != Some(tagged.as_str()) {
        return Err("remote tag postcondition failed".to_owned());
    }
    Ok(tagged)
}

/// A commit is a valid projection when its first parent is the merged release
/// commit and its tree equals the freshly built projection tree. The second
/// parent (the `stable` tip) is deliberately excluded so a re-run whose `stable`
/// tip advanced still accepts the prior tag.
fn structurally_matches(
    services: &dyn Services,
    commit: &str,
    source_commit: &str,
    projection_tree: &str,
) -> Result<bool, String> {
    let (parents, tree) = services.commit_parents_and_tree(commit)?;
    Ok(parents.first().map(String::as_str) == Some(source_commit) && tree == projection_tree)
}

/// Build the projection commit through the closed installed-Git adapter.
///
/// Checks out `source_commit` in a detached temporary worktree, records
/// `stable_oid` as a second parent with a `-s ours` merge (keeping the merged
/// tree), regenerates `plugin/` into the worktree, and amends the commit with
/// the projection message. When `stable_oid` is already reachable from
/// `source_commit` (the first release after the projection cutover, whose
/// previous `stable` tip is still a `main` commit), the merge would be a no-op,
/// so the projection is a plain child of `source_commit` instead; the merged
/// commit alone keeps `stable` fast-forwardable. The temporary worktree is
/// always removed. Returns the projection commit OID.
///
/// # Errors
/// Returns a message when any Git operation, projection generation, or cleanup
/// fails.
pub fn build_projection_commit_with_git(
    repo_root: &Path,
    runtime: &LarchRuntime,
    cancellation: &Cancellation,
    runner: &Programs,
    source_commit: &str,
    stable_oid: &str,
    version: &str,
) -> Result<String, String> {
    let worktrees = Worktrees {
        repo_root,
        runtime,
        cancellation,
        runner,
    };
    worktrees.with_temporary(source_commit, "larch-release-projection-", |worktree| {
        build_projection_commit_in_worktree(
            worktree,
            runtime,
            cancellation,
            runner,
            stable_oid,
            version,
        )
    })
}

fn build_projection_commit_in_worktree(
    worktree_path: &Path,
    runtime: &LarchRuntime,
    cancellation: &Cancellation,
    runner: &Programs,
    stable_oid: &str,
    version: &str,
) -> Result<String, String> {
    let policy =
        GitCliPolicy::new(worktree_path.to_path_buf()).map_err(|error| error.to_string())?;
    let git = GitCli::new(runner, policy);
    let repository = GixRepository::open(worktree_path).map_err(|error| error.to_string())?;

    // `git merge -s ours <ancestor>` reports "Already up to date" and creates
    // nothing, so amending afterwards would rewrite the merged commit itself
    // and the projection's first parent would no longer be the merged commit.
    let stable_reachable = release_common::is_ancestor(&repository, stable_oid, "HEAD")?;
    if !stable_reachable {
        runtime
            .block_on(git.merge(
                MergeRequest::Commit {
                    theirs: GitRef::new(stable_oid).map_err(|error| error.to_string())?,
                    no_edit: true,
                    strategy_ours: true,
                },
                cancellation,
            ))
            .map_err(|error| error.to_string())?;
    }

    let root = RepositoryRoot::resolve(Some(worktree_path)).map_err(|error| error.to_string())?;
    release_plugin_runtime::generate_projection(&root, &worktree_path.join("plugin"))?;

    runtime
        .block_on(git.add(
            AddRequest {
                all: false,
                force: true,
                pathspec_from_file: None,
                pathspec_file_nul: false,
                paths: vec![
                    larch_adapters::GitPath::new("plugin").map_err(|error| error.to_string())?,
                ],
            },
            cancellation,
        ))
        .map_err(|error| error.to_string())?;

    runtime
        .block_on(git.commit(
            CommitRequest {
                message: Some(CommitMessage::Literal(
                    format!("Release v{version} plugin projection").into(),
                )),
                amend: !stable_reachable,
                no_edit: false,
                allow_empty: false,
                only: false,
                pathspec_from_file: None,
                pathspec_file_nul: false,
                paths: Vec::new(),
            },
            cancellation,
        ))
        .map_err(|error| error.to_string())?;

    repository
        .resolve_revision(&Revision::new(b"HEAD".to_vec()))
        .map(|oid| oid.to_hex())
        .map_err(|error| error.to_string())
}

/// Build the release archive here, then have the asset workflow sign it.
///
/// Rerunning after any failure is safe while the release is still a draft: it
/// replaces the earlier upload, and the workflow accepts only the archive whose
/// metadata this call sends. A finished archive is kept until it is signed, so
/// a rerun after a failed upload or signing does not build again. A rerun after a
/// failed build continues from its verified compiled work, or else starts afresh.
fn build_assets_with(
    services: &dyn Services,
    version: &str,
    repo: &str,
    source_commit: &str,
) -> Result<WorkflowRun, String> {
    let tag = release_tag(version)?;
    if !release_assets::is_commit(source_commit) {
        return Err("invalid source commit".to_owned());
    }
    let (repository, slug) = repositories(repo)?;
    require_origin(services, &repository)?;
    if services.remote_tag(&slug, &tag)?.as_deref() != Some(source_commit) {
        return Err("release tag does not name the source commit".to_owned());
    }
    // One attempt at a time writes to the draft: no other on this Mac, and no run
    // that an earlier one left.
    let _attempt = services.lock_attempt()?;
    let filters = WorkflowRunFilters {
        branch: Some(tag.clone()),
        workflow: Some(ASSET_WORKFLOW.to_owned()),
        event: Some("workflow_dispatch".to_owned()),
        status: None,
        commit: None,
        limit: 100,
    };
    let earlier = services.workflow_runs(&repository, &filters)?;
    for run in &earlier {
        if run.status != "completed" {
            end_run(services, &repository, run.database_id)?;
        }
    }
    // The workflow comes from the tag. If its small program failed there, a repeated
    // start validates with all of larch.
    let validator = if earlier.is_empty() {
        "larch-release-check"
    } else {
        "larch"
    };
    services.remove_unfinished_assets(&slug, &tag)?;
    mutable_draft(services, &slug, &tag)?;
    let (parents, _) = services.commit_parents_and_tree(source_commit)?;
    let merged_commit = parents
        .first()
        .ok_or_else(|| "tagged projection commit has no parent".to_owned())?;
    let identity = release_build::BuildIdentity {
        version,
        tag: &tag,
        projection_commit: source_commit,
        merged_commit,
    };
    let built = services.build_archive(&identity)?;
    // The build takes minutes, so read the draft again before changing it.
    let release = mutable_draft(services, &slug, &tag)?;
    let digest = format!("sha256:{}", release_assets::sha256_bytes(&built.archive));
    let holds_archive = |release: &ReleaseState| {
        release
            .assets()
            .iter()
            .any(|asset| asset.name() == built.name && asset.digest().as_str() == digest)
    };
    // The job compiles its checking program while the archive is on its way, and
    // then waits for the archive with the digest that the fragment names.
    let run = services.dispatch_workflow(&WorkflowDispatchRequest {
        repository: repository.clone(),
        workflow: ASSET_WORKFLOW.to_owned(),
        git_reference: tag.clone(),
        inputs: BTreeMap::from([
            ("fragment".to_owned(), built.fragment),
            ("release-id".to_owned(), release.database_id().to_string()),
            ("validator".to_owned(), validator.to_owned()),
        ]),
    })?;
    // An earlier attempt may have uploaded the same archive already.
    if !holds_archive(&release)
        && let Err(error) = release_build::timed("upload", || {
            services.replace_draft_asset(
                &slug,
                &release,
                &AssetUpload {
                    name: built.name.clone(),
                    content: built.archive,
                },
            )
        })
    {
        // The run would wait for an archive that never comes.
        return Err(match end_run(services, &repository, run) {
            Ok(()) => error,
            Err(left) => format!("{error}; {left}"),
        });
    }
    let completed = release_build::timed("signing workflow", || {
        completed_run(services, &repository, run)
    })
    .map_err(|error| {
        format!(
            "{error}. The archive is in the draft; go on with `release start-assets`, which signs that one"
        )
    })?;
    let signed = mutable_draft(services, &slug, &tag)?;
    if signed.database_id() != release.database_id() || !holds_archive(&signed) {
        return Err("another attempt replaced the signed archive in the draft".to_owned());
    }
    services.forget_archive(&identity);
    Ok(completed)
}

fn mutable_draft(
    services: &dyn Services,
    repo: &RepoSlug,
    tag: &str,
) -> Result<ReleaseState, String> {
    services
        .release(repo, tag)?
        .filter(ReleaseState::is_mutable_draft)
        .ok_or_else(|| format!("release {tag} is not a mutable draft"))
}

/// Cancel a run and wait until it has ended, so that it writes nothing any more.
fn end_run(
    services: &dyn Services,
    repository: &GitHubRepositoryRef,
    id: u64,
) -> Result<(), String> {
    let start = Instant::now();
    // GitHub refuses to cancel a run that ended meanwhile, so only its state counts.
    let cancelled = services.cancel_workflow_run(repository, id);
    let mut waited = Duration::ZERO;
    loop {
        if services
            .workflow_run(repository, id)
            .is_ok_and(|run| run.status == "completed")
        {
            return Ok(());
        }
        if waited.max(start.elapsed()) >= ASSET_RUN_CANCEL_TIMEOUT {
            let refusal = cancelled
                .err()
                .map_or(String::new(), |error| format!(" ({error})"));
            return Err(format!(
                "asset workflow run {id} did not end after its cancellation{refusal}; cancel it on GitHub, then try again"
            ));
        }
        services.wait_for_asset_run_poll(ASSET_RUN_POLL_INTERVAL)?;
        waited = waited.saturating_add(ASSET_RUN_POLL_INTERVAL);
    }
}

/// Reads take time too, so `elapsed` can be longer than the time spent waiting.
fn completion_time_left(waited: Duration, elapsed: Duration) -> Duration {
    ASSET_RUN_COMPLETION_TIMEOUT.saturating_sub(waited.max(elapsed))
}

/// Wait for one run to succeed. A failed read is retried until the deadline,
/// which counts the time that reads take.
fn completed_run(
    services: &dyn Services,
    repository: &GitHubRepositoryRef,
    id: u64,
) -> Result<WorkflowRun, String> {
    let start = Instant::now();
    let mut waited = Duration::ZERO;
    loop {
        let observed = services.workflow_run(repository, id);
        if let Ok(run) = &observed
            && run.status == "completed"
        {
            return if run.conclusion.as_deref() == Some("success") {
                observed
            } else {
                Err(format!(
                    "asset workflow run {id} concluded {}",
                    run.conclusion.as_deref().unwrap_or("without a result")
                ))
            };
        }
        let left = completion_time_left(waited, start.elapsed());
        if left.is_zero() {
            return Err(observed
                .err()
                .unwrap_or_else(|| ASSET_RUN_NOT_COMPLETED.to_owned()));
        }
        let delay = ASSET_RUN_COMPLETION_INTERVAL.min(left);
        services.wait_for_asset_run_poll(delay)?;
        waited = waited.saturating_add(delay);
    }
}

async fn wait_for_asset_run_poll(
    clock: &impl AsyncClock,
    cancellation: &Cancellation,
    duration: Duration,
) -> Result<(), String> {
    tokio::select! {
        biased;
        () = cancellation.cancelled() => Err(ASSET_RUN_WAIT_CANCELLED.to_owned()),
        () = clock.sleep(duration) => Ok(()),
    }
}

fn validate_candidate_with(
    services: &dyn Services,
    version: &str,
    repo: &str,
    pr: &str,
    source_commit: &str,
    require_draft: bool,
) -> Result<ReleaseState, String> {
    let tag = release_tag(version)?;
    let pr = parse_pr(pr)?;
    if !release_assets::is_commit(source_commit) {
        return Err("invalid source commit".to_owned());
    }
    let (repository, slug) = repositories(repo)?;
    require_origin(services, &repository)?;
    require_policy(services, &slug)?;
    let pull_request = services.pull_request(&slug, pr)?;
    let merged_commit = release_common::merged_release_commit(&pull_request)?;
    let (parents, _) = services.commit_parents_and_tree(source_commit)?;
    if parents.first().map(String::as_str) != Some(merged_commit) {
        return Err(
            "release candidate PR merge commit changed after the tag was created".to_owned(),
        );
    }
    if services.remote_tag(&slug, &tag)?.as_deref() != Some(source_commit) {
        return Err("release tag no longer names the candidate commit".to_owned());
    }
    let release = services
        .release(&slug, &tag)?
        .ok_or_else(|| format!("release {tag} was not found"))?;
    if require_draft && !release.is_mutable_draft() {
        return Err("release must remain a mutable draft before publication".to_owned());
    }
    if !require_draft && (release.is_draft() || !release.is_immutable()) {
        return Err("published release must be immutable".to_owned());
    }
    validate_assets(services, &slug, version, &tag, source_commit, &release)?;
    Ok(release)
}

fn validate_assets(
    services: &dyn Services,
    repo: &RepoSlug,
    version: &str,
    tag: &str,
    source_commit: &str,
    release: &ReleaseState,
) -> Result<(), String> {
    let expected = release_assets::release_asset_names(version, tag, source_commit)?;
    let expected_set: BTreeSet<&str> = expected.iter().map(String::as_str).collect();
    let actual_set: BTreeSet<&str> = release.assets().iter().map(RemoteAsset::name).collect();
    if actual_set.len() != release.assets().len() || actual_set != expected_set {
        let missing: Vec<_> = expected_set.difference(&actual_set).copied().collect();
        let unexpected: Vec<_> = actual_set.difference(&expected_set).copied().collect();
        return Err(format!(
            "release asset allowlist mismatch: missing={missing:?}, unexpected={unexpected:?}"
        ));
    }
    let temporary_root =
        TemporaryRoot::resolve(Some(&env::temp_dir())).map_err(|error| error.to_string())?;
    let temporary = SecureTempDir::create(&temporary_root, "larch-release-validate-")
        .map_err(|error| error.to_string())?;
    let asset_dir = temporary.path().join("assets");
    fs::create_dir(&asset_dir).map_err(|error| error.to_string())?;
    let tag_input = ReleaseTag::parse(tag).map_err(|error| error.to_string())?;
    let commit_input =
        ReleaseSourceCommit::parse(source_commit).map_err(|error| error.to_string())?;
    let mut attestations = Vec::with_capacity(expected.len());
    for name in &expected {
        let asset = release
            .assets()
            .iter()
            .find(|asset| asset.name() == name)
            .expect("allowlist equality proves each expected asset exists");
        let bytes = services.download_asset(repo, asset)?;
        if bytes.len() as u64 != asset.size() {
            return Err(format!("release asset size mismatch: {name}"));
        }
        let digest = format!("sha256:{}", release_assets::sha256_bytes(&bytes));
        if digest != asset.digest().as_str() {
            return Err(format!("release asset digest mismatch: {name}"));
        }
        fs::write(asset_dir.join(name), &bytes).map_err(|error| error.to_string())?;
        let subject = ReleaseAssetSubject::new(name, &digest).map_err(|error| error.to_string())?;
        attestations.push(ArtifactAttestationRequest::new(
            subject,
            tag_input.clone(),
            commit_input.clone(),
        ));
    }
    let license_path = temporary.path().join("LICENSE");
    fs::write(&license_path, services.candidate_license(source_commit)?)
        .map_err(|error| error.to_string())?;
    release_assets::validate_downloaded_assets(
        version,
        tag,
        source_commit,
        &asset_dir,
        &license_path,
    )?;
    services.verify_artifacts(&attestations)
}

fn require_policy(services: &dyn Services, repo: &RepoSlug) -> Result<(), String> {
    services.verify_policy(repo)
}

fn require_origin(services: &dyn Services, repository: &GitHubRepositoryRef) -> Result<(), String> {
    let expected = format!("{}/{}", repository.owner(), repository.name());
    if services.origin_repo()? == expected {
        Ok(())
    } else {
        Err("origin repository does not match --repo".to_owned())
    }
}

fn repositories(repo: &str) -> Result<(GitHubRepositoryRef, RepoSlug), String> {
    let slug =
        release_common::repo_slug(repo).ok_or_else(|| format!("invalid repository: {repo}"))?;
    let repository = GitHubRepositoryRef::new(slug.owner(), slug.repo())
        .map_err(|_| format!("invalid repository: {repo}"))?;
    Ok((repository, slug))
}

fn release_tag(version: &str) -> Result<String, String> {
    release_common::release_tag(version).ok_or_else(|| format!("invalid semver: {version}"))
}

fn parse_pr(value: &str) -> Result<u64, String> {
    release_common::parse_pr(value).ok_or_else(|| format!("invalid PR number: {value}"))
}

fn require_safe_file(path: &Path, message: &str) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => Ok(()),
        _ => Err(message.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::release_worktree::tests::of_worktrees;
    use larch_adapters::{
        github::{ReleaseCandidatePullRequest, ReleaseCandidatePullRequestState},
        runtime::LarchRuntime,
    };
    use larch_core::MonotonicClock;
    use larch_test_support::TestClock;
    use larch_test_support::{AnsweringRunner, RunFolder, git, prepared};
    use std::sync::Arc;
    use std::{
        cell::{Cell, RefCell},
        collections::{BTreeMap, VecDeque},
        io::Write as _,
        time::SystemTime,
    };

    const SOURCE: &str = "1111111111111111111111111111111111111111";
    const OTHER: &str = "2222222222222222222222222222222222222222";
    const STABLE: &str = "3333333333333333333333333333333333333333";
    const PROJECTION: &str = "4444444444444444444444444444444444444444";
    const PROJECTION_TREE: &str = "5555555555555555555555555555555555555555";
    const REMOTE_MATCH: &str = "7777777777777777777777777777777777777777";
    const DIGEST: &str = "sha256:2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881";

    struct FakeServices {
        origin: String,
        policy: Result<(), String>,
        mac_tests: Result<(), String>,
        fetch_result: Result<(), String>,
        ancestor: bool,
        pr: ReleaseCandidatePullRequest,
        plugin_version: String,
        origin_stable: Option<String>,
        projection_commit: String,
        projected_version: String,
        changed: Vec<String>,
        commit_meta: BTreeMap<String, (Vec<String>, String)>,
        build_calls: Cell<usize>,
        create_local_tag_calls: Cell<usize>,
        created_tag: RefCell<Option<String>>,
        remote_tag: RefCell<Option<String>>,
        local_tag: Option<String>,
        releases: RefCell<Vec<Option<ReleaseState>>>,
        created: RefCell<usize>,
        updated: RefCell<usize>,
        fetches: Cell<usize>,
        tag_pushes: Cell<usize>,
        runs: Vec<WorkflowRun>,
        cleanings: Cell<usize>,
        polled: RefCell<VecDeque<Result<WorkflowRun, String>>>,
        archive: Result<(), String>,
        upload: Result<(), String>,
        events: RefCell<Vec<String>>,
        clock: TestClock,
        downloads: BTreeMap<u64, Vec<u8>>,
        attestation_error: Option<String>,
    }

    impl Default for FakeServices {
        fn default() -> Self {
            Self {
                origin: "character-ai/larch".to_owned(),
                policy: Ok(()),
                mac_tests: Ok(()),
                fetch_result: Ok(()),
                ancestor: true,
                pr: ReleaseCandidatePullRequest {
                    state: ReleaseCandidatePullRequestState::Merged,
                    head_oid: OTHER.to_owned(),
                    merge_commit_oid: Some(SOURCE.to_owned()),
                },
                plugin_version: "1.2.3".to_owned(),
                origin_stable: Some(STABLE.to_owned()),
                projection_commit: PROJECTION.to_owned(),
                projected_version: "1.2.3".to_owned(),
                changed: vec!["plugin/.claude-plugin/plugin.json".to_owned()],
                commit_meta: BTreeMap::new(),
                build_calls: Cell::new(0),
                create_local_tag_calls: Cell::new(0),
                created_tag: RefCell::new(None),
                remote_tag: RefCell::new(Some(PROJECTION.to_owned())),
                local_tag: None,
                releases: RefCell::new(Vec::new()),
                created: RefCell::new(0),
                updated: RefCell::new(0),
                fetches: Cell::new(0),
                tag_pushes: Cell::new(0),
                runs: Vec::new(),
                cleanings: Cell::new(0),
                polled: RefCell::new(VecDeque::from([Ok(finished(11, "success"))])),
                archive: Ok(()),
                upload: Ok(()),
                events: RefCell::new(Vec::new()),
                clock: TestClock::new(SystemTime::UNIX_EPOCH),
                downloads: BTreeMap::new(),
                attestation_error: None,
            }
        }
    }

    impl FakeServices {
        /// The `(parents, tree)` recorded for `oid`, defaulting to a projection
        /// shape whose first parent is `SOURCE` and whose tree is `PROJECTION_TREE`.
        fn meta(&self, oid: &str) -> (Vec<String>, String) {
            self.commit_meta
                .get(oid)
                .cloned()
                .unwrap_or_else(|| (vec![SOURCE.to_owned()], PROJECTION_TREE.to_owned()))
        }
    }

    impl release_common::PostMergeReleaseServices for FakeServices {
        fn origin_repo(&self) -> Result<String, String> {
            Ok(self.origin.clone())
        }
        fn fetch_main(&self) -> Result<(), String> {
            self.fetches.set(self.fetches.get() + 1);
            self.fetch_result.clone()
        }
        fn pull_request(
            &self,
            _repo: &RepoSlug,
            _number: u64,
        ) -> Result<ReleaseCandidatePullRequest, String> {
            Ok(self.pr.clone())
        }
        fn is_ancestor(&self, _ancestor: &str, descendant: &str) -> Result<bool, String> {
            // A local branch can have the short name.
            assert_eq!(descendant, "refs/remotes/origin/main");
            Ok(self.ancestor)
        }
        fn plugin_version_at(&self, _oid: &str) -> Result<String, String> {
            Ok(self.plugin_version.clone())
        }
        fn require_mac_tests(&self, oid: &str) -> Result<(), String> {
            assert_eq!(oid, SOURCE);
            self.mac_tests.clone()
        }
    }

    impl Services for FakeServices {
        fn ensure_policy(&self, _repo: &RepoSlug) -> Result<(), String> {
            self.policy.clone()
        }
        fn verify_policy(&self, _repo: &RepoSlug) -> Result<(), String> {
            self.policy.clone()
        }
        fn candidate_license(&self, _oid: &str) -> Result<Vec<u8>, String> {
            Ok(b"license".to_vec())
        }
        fn remote_tag(&self, _repo: &RepoSlug, _tag: &str) -> Result<Option<String>, String> {
            Ok(self.remote_tag.borrow().clone())
        }
        fn local_tag(&self, _tag: &str) -> Result<Option<String>, String> {
            Ok(self.local_tag.clone())
        }
        fn create_local_tag(&self, _tag: &str, oid: &str) -> Result<(), String> {
            self.create_local_tag_calls
                .set(self.create_local_tag_calls.get() + 1);
            *self.created_tag.borrow_mut() = Some(oid.to_owned());
            Ok(())
        }
        fn push_tag(&self, _tag: &str) -> Result<(), String> {
            self.tag_pushes.set(self.tag_pushes.get() + 1);
            // Model `git push` faithfully: the remote ref becomes whatever OID the
            // local tag currently names (the just-created commit, or a pre-existing
            // local tag), never an unrelated commit.
            let pushed = self
                .created_tag
                .borrow()
                .clone()
                .or_else(|| self.local_tag.clone())
                .unwrap_or_else(|| self.projection_commit.clone());
            *self.remote_tag.borrow_mut() = Some(pushed);
            Ok(())
        }
        fn fetch_tag(&self, _tag: &str) -> Result<(), String> {
            Ok(())
        }
        fn resolve_origin_stable(&self) -> Result<Option<String>, String> {
            Ok(self.origin_stable.clone())
        }
        fn build_projection_commit(
            &self,
            _source_commit: &str,
            _stable_oid: &str,
            _version: &str,
        ) -> Result<String, String> {
            self.build_calls.set(self.build_calls.get() + 1);
            Ok(self.projection_commit.clone())
        }
        fn commit_parents_and_tree(&self, oid: &str) -> Result<(Vec<String>, String), String> {
            Ok(self.meta(oid))
        }
        fn changed_paths(&self, _base: &str, _head: &str) -> Result<Vec<String>, String> {
            Ok(self.changed.clone())
        }
        fn projected_plugin_version(&self, _oid: &str) -> Result<String, String> {
            Ok(self.projected_version.clone())
        }
        fn staged_release(
            &self,
            _repo: &RepoSlug,
            _input: &DraftReleaseInput,
        ) -> Result<Option<ReleaseState>, String> {
            if self.releases.borrow().is_empty() {
                return Ok(None);
            }
            Ok(self.releases.borrow_mut().remove(0))
        }
        fn release(&self, _repo: &RepoSlug, _tag: &str) -> Result<Option<ReleaseState>, String> {
            if self.releases.borrow().is_empty() {
                return Ok(None);
            }
            Ok(self.releases.borrow_mut().remove(0))
        }
        fn create_draft(
            &self,
            _repo: &RepoSlug,
            _input: &DraftReleaseInput,
        ) -> Result<ReleaseState, String> {
            *self.created.borrow_mut() += 1;
            Ok(draft(Vec::new()))
        }
        fn update_draft(
            &self,
            _repo: &RepoSlug,
            _release: &ReleaseState,
            _input: &DraftReleaseInput,
        ) -> Result<ReleaseState, String> {
            *self.updated.borrow_mut() += 1;
            Ok(draft(Vec::new()))
        }
        fn build_archive(
            &self,
            identity: &release_build::BuildIdentity<'_>,
        ) -> Result<release_build::BuiltArchive, String> {
            self.events.borrow_mut().push(format!(
                "build {} {} {}",
                identity.tag, identity.projection_commit, identity.merged_commit
            ));
            self.archive.clone().map(|()| release_build::BuiltArchive {
                name: "larch.tar.gz".to_owned(),
                archive: b"archive".to_vec(),
                fragment: "fragment".to_owned(),
            })
        }
        fn forget_archive(&self, identity: &release_build::BuildIdentity<'_>) {
            self.events
                .borrow_mut()
                .push(format!("forget {}", identity.projection_commit));
        }
        fn replace_draft_asset(
            &self,
            _repo: &RepoSlug,
            release: &ReleaseState,
            upload: &AssetUpload,
        ) -> Result<(), String> {
            self.events.borrow_mut().push(format!(
                "upload {} to {}",
                upload.name,
                release.database_id()
            ));
            self.upload.clone()
        }
        fn remove_unfinished_assets(&self, _repo: &RepoSlug, _tag: &str) -> Result<(), String> {
            self.cleanings.set(self.cleanings.get() + 1);
            Ok(())
        }
        fn lock_attempt(&self) -> Result<Option<HeldFile>, String> {
            Ok(None)
        }
        fn dispatch_workflow(&self, request: &WorkflowDispatchRequest) -> Result<u64, String> {
            self.events.borrow_mut().push(format!(
                "dispatch {} at {} with {:?}",
                request.workflow, request.git_reference, request.inputs
            ));
            Ok(11)
        }
        fn workflow_run(
            &self,
            _repo: &GitHubRepositoryRef,
            id: u64,
        ) -> Result<WorkflowRun, String> {
            let mut polled = self.polled.borrow_mut();
            let answer = if polled.len() > 1 {
                polled.pop_front().expect("poll queue is not empty")
            } else {
                polled.front().cloned().expect("a scripted poll")
            };
            assert!(answer.as_ref().is_ok_and(|run| run.database_id == id) || answer.is_err());
            answer
        }
        fn workflow_runs(
            &self,
            _repo: &GitHubRepositoryRef,
            filters: &WorkflowRunFilters,
        ) -> Result<Vec<WorkflowRun>, String> {
            assert_eq!(filters.event.as_deref(), Some("workflow_dispatch"));
            Ok(self.runs.clone())
        }
        fn cancel_workflow_run(&self, _repo: &GitHubRepositoryRef, id: u64) -> Result<(), String> {
            self.events.borrow_mut().push(format!("cancel {id}"));
            Err("the run has ended".to_owned())
        }
        fn wait_for_asset_run_poll(&self, duration: Duration) -> Result<(), String> {
            self.clock.advance(duration);
            Ok(())
        }
        fn download_asset(&self, _repo: &RepoSlug, asset: &RemoteAsset) -> Result<Vec<u8>, String> {
            self.downloads
                .get(&asset.database_id())
                .cloned()
                .ok_or_else(|| "missing download".to_owned())
        }
        fn verify_artifacts(&self, requests: &[ArtifactAttestationRequest]) -> Result<(), String> {
            for request in requests {
                self.events.borrow_mut().push(format!(
                    "verify {} {} {} {}",
                    request.subject().name(),
                    request.subject().digest(),
                    request.tag().as_str(),
                    request.source_commit().as_str()
                ));
            }
            self.attestation_error.clone().map_or(Ok(()), Err)
        }
    }

    fn draft(assets: Vec<RemoteAsset>) -> ReleaseState {
        ReleaseState::new(42, "v1.2.3", true, false, assets).expect("draft")
    }

    fn run(id: u64, sha: &str) -> WorkflowRun {
        WorkflowRun {
            database_id: id,
            status: "queued".to_owned(),
            conclusion: None,
            head_sha: sha.to_owned(),
            event: "workflow_dispatch".to_owned(),
            workflow_name: "CI".to_owned(),
            attempt: 1,
        }
    }

    fn finished(id: u64, conclusion: &str) -> WorkflowRun {
        WorkflowRun {
            status: "completed".to_owned(),
            conclusion: Some(conclusion.to_owned()),
            ..run(id, PROJECTION)
        }
    }

    fn built(content: &[u8]) -> RemoteAsset {
        let digest = format!("sha256:{}", release_assets::sha256_bytes(content));
        RemoteAsset::new(1, "larch.tar.gz", 7, &digest, "uploaded").expect("asset")
    }

    const GO_ON: &str =
        " The archive is in the draft; go on with `release start-assets`, which signs that one";
    const DISPATCH: &str = "dispatch rust-release-assets.yaml at v1.2.3 with {\"fragment\": \"fragment\", \"release-id\": \"42\", \"validator\": \"larch-release-check\"}";
    /// After an earlier signing run of the tag, whose workflow can't be repaired.
    const DISPATCH_AGAIN: &str = "dispatch rust-release-assets.yaml at v1.2.3 with {\"fragment\": \"fragment\", \"release-id\": \"42\", \"validator\": \"larch\"}";

    /// Services whose tag, draft, and dispatched run 11 are all in place.
    fn buildable() -> FakeServices {
        FakeServices {
            releases: RefCell::new(vec![
                Some(draft(Vec::new())),
                Some(draft(Vec::new())),
                Some(draft(vec![built(b"archive")])),
            ]),
            ..FakeServices::default()
        }
    }

    fn build_assets(services: &FakeServices) -> Result<WorkflowRun, String> {
        build_assets_with(services, "1.2.3", "character-ai/larch", PROJECTION)
    }

    fn notes() -> tempfile::NamedTempFile {
        let mut file = tempfile::NamedTempFile::new().expect("notes");
        writeln!(file, "release notes").expect("write notes");
        file
    }

    fn complete_assets() -> (Vec<RemoteAsset>, BTreeMap<u64, Vec<u8>>) {
        const TARGETS: [&str; 1] = ["aarch64-apple-darwin"];
        let root = tempfile::tempdir().expect("asset root");
        let binary = root.path().join("larch");
        fs::write(
            &binary,
            "#!/bin/sh\n[ \"$1\" = --version ] || exit 2\nprintf 'larch 1.2.3\\n'\n",
        )
        .expect("binary");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mut permissions = fs::metadata(&binary).expect("metadata").permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(&binary, permissions).expect("permissions");
        }
        let license = root.path().join("LICENSE");
        fs::write(&license, b"license").expect("license");
        let incoming = root.path().join("incoming");
        for target in TARGETS {
            assert_eq!(
                release_assets::package_asset(&release_assets::PackageArguments {
                    version: "1.2.3".to_owned(),
                    tag: "v1.2.3".to_owned(),
                    source_commit: PROJECTION.to_owned(),
                    target: target.to_owned(),
                    binary: binary.clone(),
                    license: license.clone(),
                    output_dir: incoming.join(target),
                }),
                ExitCode::SUCCESS
            );
        }
        let output = root.path().join("release");
        assert_eq!(
            release_assets::collect_assets(&release_assets::CollectArguments {
                version: "1.2.3".to_owned(),
                tag: "v1.2.3".to_owned(),
                source_commit: PROJECTION.to_owned(),
                input_dir: incoming,
                output_dir: output.clone(),
                license,
            }),
            ExitCode::SUCCESS
        );
        let names =
            release_assets::release_asset_names("1.2.3", "v1.2.3", PROJECTION).expect("names");
        let mut downloads = BTreeMap::new();
        let assets = names
            .iter()
            .enumerate()
            .map(|(index, name)| {
                let bytes = fs::read(output.join(name)).expect("asset bytes");
                let digest = format!("sha256:{}", release_assets::sha256_bytes(&bytes));
                let id = index as u64 + 1;
                let asset = RemoteAsset::new(id, name, bytes.len() as u64, &digest, "uploaded")
                    .expect("asset metadata");
                downloads.insert(id, bytes);
                asset
            })
            .collect();
        (assets, downloads)
    }

    #[test]
    fn stage_creates_a_missing_draft_and_resumes_a_mutable_one() {
        let notes = notes();
        let create = FakeServices {
            remote_tag: RefCell::new(None),
            releases: RefCell::new(vec![None]),
            ..FakeServices::default()
        };
        let staged = stage_with(
            &create,
            "1.2.3",
            Some(notes.path()),
            "character-ai/larch",
            "7",
            false,
        )
        .expect("stage creates a draft");
        assert_eq!(staged.source_commit, SOURCE);
        assert_eq!(staged.release_commit, PROJECTION);
        assert_eq!(staged.parents, vec![SOURCE.to_owned()]);
        assert!(!staged.dry_run);
        assert_eq!(*create.created.borrow(), 1);
        assert_eq!(create.fetches.get(), 1);
        assert_eq!(create.create_local_tag_calls.get(), 1);
        assert_eq!(create.tag_pushes.get(), 1);

        let resume = FakeServices {
            releases: RefCell::new(vec![Some(draft(Vec::new()))]),
            ..FakeServices::default()
        };
        assert!(
            stage_with(
                &resume,
                "1.2.3",
                Some(notes.path()),
                "character-ai/larch",
                "7",
                false
            )
            .is_ok()
        );
        assert_eq!(*resume.updated.borrow(), 1);
    }

    #[test]
    fn stage_dry_run_proves_the_projection_without_tag_push_or_draft() {
        let rehearsal = FakeServices {
            remote_tag: RefCell::new(None),
            releases: RefCell::new(vec![None]),
            ..FakeServices::default()
        };
        let staged = stage_with(&rehearsal, "1.2.3", None, "character-ai/larch", "7", true)
            .expect("dry run builds the projection");
        assert_eq!(
            staged,
            StagedRelease {
                source_commit: SOURCE.to_owned(),
                release_commit: PROJECTION.to_owned(),
                parents: vec![SOURCE.to_owned()],
                dry_run: true,
            }
        );
        assert_eq!(rehearsal.build_calls.get(), 1);
        assert_eq!(rehearsal.create_local_tag_calls.get(), 0);
        assert_eq!(rehearsal.tag_pushes.get(), 0);
        assert_eq!(*rehearsal.created.borrow(), 0);
        assert_eq!(*rehearsal.updated.borrow(), 0);

        // The runbook gates on these rows; pin the mapping for both modes.
        let rows = |staged: &StagedRelease| {
            staged_kv("1.2.3", staged)
                .into_iter()
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            rows(&staged),
            vec![
                "TAG=v1.2.3".to_owned(),
                format!("SOURCE_COMMIT={SOURCE}"),
                format!("RELEASE_COMMIT={PROJECTION}"),
                format!("RELEASE_SOURCE_COMMIT={SOURCE}"),
                format!("PROJECTION_PARENTS={SOURCE}"),
                "DRY_RUN=true".to_owned(),
                "DRAFT_READY=false".to_owned(),
            ]
        );
        let real = StagedRelease {
            parents: vec![SOURCE.to_owned(), STABLE.to_owned()],
            dry_run: false,
            ..staged
        };
        assert_eq!(
            rows(&real)[4..],
            [
                format!("PROJECTION_PARENTS={SOURCE} {STABLE}"),
                "DRY_RUN=false".to_owned(),
                "DRAFT_READY=true".to_owned(),
            ]
        );

        // The dry run still fails closed on every structural proof.
        let drift = FakeServices {
            changed: vec!["README.md".to_owned()],
            ..FakeServices::default()
        };
        assert_eq!(
            stage_with(&drift, "1.2.3", None, "character-ai/larch", "7", true),
            Err("projection commit changed paths outside plugin/".to_owned())
        );

        // A real run without notes stops before any mutation.
        let missing_notes = FakeServices {
            remote_tag: RefCell::new(None),
            ..FakeServices::default()
        };
        assert_eq!(
            stage_with(
                &missing_notes,
                "1.2.3",
                None,
                "character-ai/larch",
                "7",
                false
            ),
            Err("notes file is required unless --dry-run is set".to_owned())
        );
        assert_eq!(missing_notes.build_calls.get(), 0);
        assert_eq!(missing_notes.tag_pushes.get(), 0);
    }

    #[test]
    fn stage_tags_nothing_before_the_mac_tests_passed() {
        let notes = notes();
        let untested = FakeServices {
            mac_tests: Err("the Mac tests have not passed".to_owned()),
            remote_tag: RefCell::new(None),
            ..FakeServices::default()
        };
        let stage = |dry_run| {
            let notes = Some(notes.path());
            stage_with(
                &untested,
                "1.2.3",
                notes,
                "character-ai/larch",
                "7",
                dry_run,
            )
        };
        assert!(stage(false).unwrap_err().contains("have not passed"));
        assert_eq!(untested.create_local_tag_calls.get(), 0);
        assert_eq!(untested.tag_pushes.get(), 0);
        assert_eq!(*untested.created.borrow(), 0);
        // A rehearsal tags nothing, so it needs no pass.
        assert!(stage(true).is_ok());
    }

    #[test]
    fn stage_rejects_tag_identity_and_unsafe_resume_state() {
        let notes = notes();
        let mismatch = FakeServices {
            remote_tag: RefCell::new(Some(OTHER.to_owned())),
            commit_meta: BTreeMap::from([(
                OTHER.to_owned(),
                (vec![OTHER.to_owned()], PROJECTION_TREE.to_owned()),
            )]),
            ..FakeServices::default()
        };
        assert!(
            stage_with(
                &mismatch,
                "1.2.3",
                Some(notes.path()),
                "character-ai/larch",
                "7",
                false
            )
            .unwrap_err()
            .contains("not a projection of")
        );
        assert_eq!(mismatch.tag_pushes.get(), 0);
        let published = ReleaseState::new(42, "v1.2.3", false, true, Vec::new()).expect("release");
        let unsafe_resume = FakeServices {
            releases: RefCell::new(vec![Some(published)]),
            ..FakeServices::default()
        };
        assert_eq!(
            stage_with(
                &unsafe_resume,
                "1.2.3",
                Some(notes.path()),
                "character-ai/larch",
                "7",
                false
            ),
            Err("staged release is not a mutable draft".to_owned())
        );
    }

    #[test]
    fn stage_requires_the_merged_pr_commit_before_creating_a_tag() {
        let notes = notes();
        let missing_merge_commit = FakeServices {
            pr: ReleaseCandidatePullRequest {
                state: ReleaseCandidatePullRequestState::Merged,
                head_oid: SOURCE.to_owned(),
                merge_commit_oid: None,
            },
            remote_tag: RefCell::new(None),
            ..FakeServices::default()
        };

        assert!(
            stage_with(
                &missing_merge_commit,
                "1.2.3",
                Some(notes.path()),
                "character-ai/larch",
                "7",
                false
            )
            .unwrap_err()
            .contains("has no merge commit")
        );
        assert_eq!(*missing_merge_commit.created.borrow(), 0);
    }

    #[test]
    fn stage_fetches_and_rejects_a_merged_commit_that_is_not_on_main() {
        let notes = notes();
        let stale = FakeServices {
            ancestor: false,
            remote_tag: RefCell::new(None),
            ..FakeServices::default()
        };

        assert!(
            stage_with(
                &stale,
                "1.2.3",
                Some(notes.path()),
                "character-ai/larch",
                "7",
                false
            )
            .unwrap_err()
            .contains("not an ancestor")
        );
        assert_eq!(stale.fetches.get(), 1);
        assert_eq!(stale.tag_pushes.get(), 0);
        assert_eq!(*stale.created.borrow(), 0);
    }

    #[test]
    fn stage_reuses_a_structurally_matching_remote_tag_without_pushing() {
        let notes = notes();
        // The remote tag is a different SHA that nonetheless shares the merged
        // first parent and the freshly built projection tree, so the re-run
        // accepts it and pushes nothing.
        let idempotent = FakeServices {
            remote_tag: RefCell::new(Some(REMOTE_MATCH.to_owned())),
            releases: RefCell::new(vec![Some(draft(Vec::new()))]),
            ..FakeServices::default()
        };
        let staged = stage_with(
            &idempotent,
            "1.2.3",
            Some(notes.path()),
            "character-ai/larch",
            "7",
            false,
        )
        .expect("idempotent stage");
        assert_eq!(staged.source_commit, SOURCE);
        assert_eq!(staged.release_commit, REMOTE_MATCH);
        assert_eq!(idempotent.tag_pushes.get(), 0);
        assert_eq!(idempotent.create_local_tag_calls.get(), 0);
        assert_eq!(*idempotent.updated.borrow(), 1);
    }

    #[test]
    fn stage_pushes_and_reports_a_structurally_matching_local_tag() {
        let notes = notes();
        // A prior run created the local tag at a structurally matching commit but
        // never pushed it; its OID differs from a freshly rebuilt projection. The
        // re-run must push and report that existing OID, not the rebuilt one.
        let resumed = FakeServices {
            remote_tag: RefCell::new(None),
            local_tag: Some(REMOTE_MATCH.to_owned()),
            releases: RefCell::new(vec![None]),
            ..FakeServices::default()
        };
        let staged = stage_with(
            &resumed,
            "1.2.3",
            Some(notes.path()),
            "character-ai/larch",
            "7",
            false,
        )
        .expect("resumed stage");
        assert_eq!(staged.release_commit, REMOTE_MATCH);
        assert_eq!(resumed.tag_pushes.get(), 1);
        assert_eq!(resumed.create_local_tag_calls.get(), 0);
    }

    #[test]
    fn stage_refuses_when_origin_stable_is_absent() {
        let notes = notes();
        let missing_stable = FakeServices {
            origin_stable: None,
            remote_tag: RefCell::new(None),
            ..FakeServices::default()
        };
        assert_eq!(
            stage_with(
                &missing_stable,
                "1.2.3",
                Some(notes.path()),
                "character-ai/larch",
                "7",
                false
            ),
            Err("origin/stable is not resolvable".to_owned())
        );
        assert_eq!(missing_stable.build_calls.get(), 0);
        assert_eq!(missing_stable.tag_pushes.get(), 0);
    }

    #[test]
    fn stage_rejects_projection_drift_outside_plugin() {
        let notes = notes();
        let drift = FakeServices {
            remote_tag: RefCell::new(None),
            changed: vec!["docs/readme.md".to_owned()],
            ..FakeServices::default()
        };
        assert_eq!(
            stage_with(
                &drift,
                "1.2.3",
                Some(notes.path()),
                "character-ai/larch",
                "7",
                false
            ),
            Err("projection commit changed paths outside plugin/".to_owned())
        );
        assert_eq!(drift.tag_pushes.get(), 0);
    }

    #[test]
    fn stage_rejects_a_projected_plugin_version_mismatch() {
        let notes = notes();
        let mismatch = FakeServices {
            remote_tag: RefCell::new(None),
            projected_version: "1.2.4".to_owned(),
            ..FakeServices::default()
        };
        assert_eq!(
            stage_with(
                &mismatch,
                "1.2.3",
                Some(notes.path()),
                "character-ai/larch",
                "7",
                false
            ),
            Err("projected plugin.json version does not match the requested version".to_owned())
        );
        assert_eq!(mismatch.tag_pushes.get(), 0);
    }

    #[test]
    fn stage_rejects_a_projection_whose_first_parent_is_not_the_merged_commit() {
        let notes = notes();
        let mismatch = FakeServices {
            remote_tag: RefCell::new(None),
            commit_meta: BTreeMap::from([(
                PROJECTION.to_owned(),
                (vec![OTHER.to_owned()], PROJECTION_TREE.to_owned()),
            )]),
            ..FakeServices::default()
        };
        assert_eq!(
            stage_with(
                &mismatch,
                "1.2.3",
                Some(notes.path()),
                "character-ai/larch",
                "7",
                false
            ),
            Err("projection commit first parent is not the merged release commit".to_owned())
        );
        assert_eq!(mismatch.tag_pushes.get(), 0);
    }

    /// How the previous `stable` tip relates to the merged release commit.
    #[derive(Clone, Copy, Debug)]
    enum StableShape {
        /// A prior projection commit: off `main`, sharing only the root.
        Diverged,
        /// The pre-cutover pin: an older `main` commit behind the merged one.
        AncestorOfSource,
        /// The rehearsal against the last shipped release: `stable` names the
        /// merged commit itself.
        EqualToSource,
    }

    struct Projected {
        /// The repository is its `repo`.
        directory: RunFolder,
        source: String,
        stable: String,
        projection: String,
    }

    /// `repo` in `root`, and the merged and the `stable` commit of `shape`.
    fn build_release(root: &Path, shape: StableShape) -> (String, String) {
        let root = &root.join("repo");
        fs::create_dir(root).expect("repository directory");
        let git = |arguments: &[&str]| git(root, arguments);
        git(&["init", "--quiet"]);
        fs::write(root.join("README"), "root\n").expect("root file");
        git(&["add", "--all"]);
        git(&["commit", "--quiet", "-m", "root"]);

        let mut stable_oid = git(&["rev-parse", "main"]);
        if matches!(shape, StableShape::Diverged) {
            // `stable` diverges from the shared root commit.
            git(&["checkout", "--quiet", "-b", "stable"]);
            fs::write(root.join("stable-only.txt"), "stable\n").expect("stable file");
            git(&["add", "--all"]);
            git(&["commit", "--quiet", "-m", "stable change"]);
            stable_oid = git(&["rev-parse", "stable"]);
            git(&["checkout", "--quiet", "main"]);
        }

        // `main` carries the runtime projection inputs (the merged release commit).
        release_plugin_runtime::write_runtime_inputs(root);
        git(&["add", "--all"]);
        git(&["commit", "--quiet", "-m", "runtime inputs"]);
        let source_oid = git(&["rev-parse", "main"]);
        if matches!(shape, StableShape::EqualToSource) {
            stable_oid = source_oid.clone();
        }
        (source_oid, stable_oid)
    }

    /// Run the projection builder on the repository of `shape`.
    fn project(shape: StableShape) -> Projected {
        let (directory, (source, stable)) =
            prepared(&format!("{shape:?}"), |root| build_release(root, shape));
        let merged = stable.clone();
        let expected = move |arguments: &[&str]| match arguments {
            ["merge", "-s", "ours", "--no-edit", commit] => *commit == merged,
            ["add", "--force", "--", "plugin"] => true,
            ["commit", "-m", message] | ["commit", "--amend", "-m", message] => {
                *message == "Release v1.2.3 plugin projection"
            }
            _ => of_worktrees(arguments),
        };
        let runner = Programs::asking(Arc::new(AnsweringRunner::git_in_process(expected)));
        let projection = build_projection_commit_with_git(
            &directory.path().join("repo"),
            &LarchRuntime::new().expect("runtime"),
            &Cancellation::new(),
            &runner,
            &source,
            &stable,
            "1.2.3",
        )
        .expect("projection commit");
        let repo = directory.path().join("repo");
        let whole = git(&repo, &["rev-parse", &projection]);
        assert_eq!(projection, whole, "a full id");
        Projected {
            directory,
            source,
            stable,
            projection,
        }
    }

    impl Projected {
        fn repository(&self) -> GixRepository {
            GixRepository::open(self.directory.path().join("repo")).expect("repository")
        }

        fn parents(&self) -> Vec<String> {
            release_common::commit_parents_and_tree_at(&self.repository(), &self.projection)
                .expect("projection")
                .0
        }

        fn assert_holds(&self, commit: &str) {
            let held = release_common::is_ancestor(&self.repository(), commit, &self.projection);
            assert_eq!(held, Ok(true), "{commit}");
        }

        /// The invariants every projection shape shares: the tree differs from
        /// the merged tree only under `plugin/`, the generated `plugin.json` is
        /// present, and the temporary worktree is gone.
        fn assert_shape(&self) {
            let repository = self.repository();
            let id = |object: &str| {
                repository
                    .resolve_revision(&Revision::new(object.as_bytes()))
                    .expect(object)
            };
            let tree = |commit: &str| id(&format!("{commit}^{{tree}}"));
            let changed: Vec<_> = repository
                .tree_changes(&tree(&self.source), &tree(&self.projection))
                .expect("changes")
                .paths()
                .map(|path| String::from_utf8_lossy(path.as_bytes()).into_owned())
                .collect();
            assert!(!changed.is_empty(), "expected a generated plugin/ tree");
            assert!(
                changed
                    .iter()
                    .all(|path| Path::new(path).starts_with("plugin")),
                "projection changed paths outside plugin/: {changed:?}"
            );

            let path = larch_core::GitPath::new("plugin/.claude-plugin/plugin.json");
            let plugin_json = repository
                .blob_at_commit(&id(&self.projection), &path)
                .expect("plugin.json")
                .expect("a plugin.json");
            let plugin_json = String::from_utf8_lossy(&plugin_json);
            assert!(
                plugin_json.contains("\"name\":\"larch\""),
                "unexpected plugin.json: {plugin_json}"
            );

            let repo = self.directory.path().join("repo");
            let worktrees = git(&repo, &["worktree", "list", "--porcelain"]);
            assert_eq!(
                worktrees.matches("worktree ").count(),
                1,
                "temporary worktree was not removed: {worktrees}"
            );
        }
    }

    #[test]
    fn build_projection_commit_with_git_shapes_the_commit_and_cleans_up() {
        let projected = project(StableShape::Diverged);

        // Parents are exactly [merged commit, stable tip].
        assert_eq!(
            projected.parents(),
            [projected.source.clone(), projected.stable.clone()]
        );
        projected.assert_shape();
        // The prior `stable` tip can still fast-forward to the projection.
        projected.assert_holds(&projected.stable);
    }

    /// The first release after the cutover: `origin/stable` is still a `main`
    /// commit, so `git merge -s ours` has nothing to merge. The projection must
    /// stay a child of the merged commit rather than an amended copy of it.
    #[test]
    fn build_projection_commit_with_git_handles_a_stable_tip_already_on_main() {
        for shape in [StableShape::AncestorOfSource, StableShape::EqualToSource] {
            let projected = project(shape);

            assert_ne!(
                projected.projection, projected.source,
                "projection must be a new commit"
            );
            assert_eq!(projected.parents(), std::slice::from_ref(&projected.source));
            projected.assert_shape();
            projected.assert_holds(&projected.stable);
            projected.assert_holds(&projected.source);
        }
    }

    #[test]
    fn build_assets_dispatches_before_it_uploads_and_follows_only_its_own_run() {
        let services = buildable();
        assert_eq!(build_assets(&services).expect("run").database_id, 11);
        assert_eq!(
            *services.events.borrow(),
            [
                format!("build v1.2.3 {PROJECTION} {SOURCE}"),
                DISPATCH.to_owned(),
                "upload larch.tar.gz to 42".to_owned(),
                format!("forget {PROJECTION}"),
            ]
        );
        assert_eq!(services.clock.now().elapsed(), Duration::ZERO);
    }

    #[test]
    fn build_assets_refuses_before_building_without_the_tag_and_a_mutable_draft() {
        let moved_tag = FakeServices {
            remote_tag: RefCell::new(Some(OTHER.to_owned())),
            ..buildable()
        };
        let published = FakeServices {
            releases: RefCell::new(vec![Some(
                ReleaseState::new(42, "v1.2.3", false, true, Vec::new()).expect("release"),
            )]),
            ..buildable()
        };
        let missing = FakeServices {
            releases: RefCell::new(Vec::new()),
            ..buildable()
        };
        for services in [moved_tag, published, missing] {
            build_assets(&services).expect_err("not buildable");
            assert!(services.events.borrow().is_empty());
        }
    }

    #[test]
    fn build_assets_changes_nothing_when_the_build_fails_or_the_draft_is_published() {
        let failed = FakeServices {
            archive: Err("cargo build failed".to_owned()),
            ..buildable()
        };
        assert_eq!(build_assets(&failed), Err("cargo build failed".to_owned()));
        assert_eq!(failed.events.borrow().len(), 1);

        // The release was published while the build ran.
        let published = FakeServices {
            releases: RefCell::new(vec![
                Some(draft(Vec::new())),
                Some(ReleaseState::new(42, "v1.2.3", false, true, Vec::new()).expect("release")),
            ]),
            ..buildable()
        };
        build_assets(&published).expect_err("published release");
        assert_eq!(published.events.borrow().len(), 1);
    }

    #[test]
    fn a_failed_upload_ends_its_run() {
        for (last, error) in [
            (finished(11, "cancelled"), "upload failed".to_owned()),
            (
                run(11, PROJECTION),
                "upload failed; asset workflow run 11 did not end \
                 after its cancellation (the run has ended); cancel it on GitHub, then try again"
                    .to_owned(),
            ),
        ] {
            let services = FakeServices {
                upload: Err("upload failed".to_owned()),
                polled: RefCell::new(VecDeque::from([Ok(last)])),
                ..buildable()
            };
            assert_eq!(build_assets(&services), Err(error));
            assert_eq!(
                services.events.borrow()[1..],
                [DISPATCH, "upload larch.tar.gz to 42", "cancel 11"]
            );
        }
    }

    #[test]
    fn an_earlier_attempt_ends_before_the_next_changes_anything() {
        let services = FakeServices {
            runs: vec![run(10, OTHER), finished(9, "failure")],
            polled: RefCell::new(VecDeque::from([
                Ok(run(10, OTHER)),
                Ok(finished(10, "cancelled")),
                Ok(finished(11, "success")),
            ])),
            ..buildable()
        };
        assert_eq!(build_assets(&services).expect("run").database_id, 11);
        let events = services.events.borrow();
        assert_eq!(events[0], "cancel 10");
        assert_eq!(events[2..4], [DISPATCH_AGAIN, "upload larch.tar.gz to 42"]);
        assert_eq!(services.cleanings.get(), 1);

        let stuck = FakeServices {
            runs: vec![run(10, PROJECTION)],
            polled: RefCell::new(VecDeque::from([Ok(run(10, PROJECTION))])),
            ..buildable()
        };
        build_assets(&stuck).expect_err("the earlier run goes on");
        assert_eq!(*stuck.events.borrow(), ["cancel 10"]);
        assert_eq!(stuck.clock.now().elapsed(), ASSET_RUN_CANCEL_TIMEOUT);
    }

    /// The second start needs no upload beside its run: the archive is there before it.
    #[test]
    fn a_start_after_a_failed_signing_dispatches_with_the_archive_in_the_draft() {
        let there = || Some(draft(vec![built(b"archive")]));
        let mut services = FakeServices {
            releases: RefCell::new(vec![
                Some(draft(Vec::new())),
                Some(draft(Vec::new())),
                there(),
                there(),
                there(),
            ]),
            polled: RefCell::new(VecDeque::from([
                Ok(finished(11, "failure")),
                Ok(finished(11, "success")),
            ])),
            ..buildable()
        };
        build_assets(&services).expect_err("the first signing");
        let first = services.events.borrow().len();
        services.runs = vec![finished(11, "failure")];
        build_assets(&services).expect("the second signing");
        let build = format!("build v1.2.3 {PROJECTION} {SOURCE}");
        let forget = format!("forget {PROJECTION}");
        assert_eq!(
            services.events.borrow()[first..],
            [build.as_str(), DISPATCH_AGAIN, &forget]
        );
    }

    #[test]
    fn a_signed_archive_that_another_attempt_replaced_is_no_success() {
        let services = FakeServices {
            releases: RefCell::new(vec![
                Some(draft(Vec::new())),
                Some(draft(Vec::new())),
                Some(draft(vec![built(b"other")])),
            ]),
            ..buildable()
        };
        build_assets(&services).expect_err("another archive is there");
        assert!(
            !services
                .events
                .borrow()
                .contains(&format!("forget {PROJECTION}"))
        );
    }

    #[test]
    fn only_the_same_archive_is_not_uploaded_again() {
        for (content, uploads) in [(&b"archive"[..], 0), (b"other", 1)] {
            let services = FakeServices {
                releases: RefCell::new(vec![
                    Some(draft(Vec::new())),
                    Some(draft(vec![built(content)])),
                    Some(draft(vec![built(b"archive")])),
                ]),
                ..buildable()
            };
            build_assets(&services).expect("run");
            let events = services.events.borrow();
            assert!(events.contains(&DISPATCH.to_owned()));
            let count = events
                .iter()
                .filter(|event| event.starts_with("upload"))
                .count();
            assert_eq!(count, uploads);
        }
    }

    #[test]
    fn build_assets_succeeds_only_when_the_run_does() {
        let recovers = FakeServices {
            polled: RefCell::new(VecDeque::from([
                Ok(run(11, PROJECTION)),
                Err("transient read failure".to_owned()),
                Ok(finished(11, "success")),
            ])),
            ..buildable()
        };
        build_assets(&recovers).expect("a failed read is retried");
        assert_eq!(
            recovers.clock.now().elapsed(),
            ASSET_RUN_COMPLETION_INTERVAL * 2
        );

        let failed = FakeServices {
            polled: RefCell::new(VecDeque::from([Ok(finished(11, "failure"))])),
            ..buildable()
        };
        assert_eq!(
            build_assets(&failed),
            Err(format!("asset workflow run 11 concluded failure.{GO_ON}"))
        );
        // The finished archive stays for the rerun.
        assert!(
            !failed
                .events
                .borrow()
                .contains(&format!("forget {PROJECTION}"))
        );

        let stuck = FakeServices {
            polled: RefCell::new(VecDeque::from([Ok(run(11, PROJECTION))])),
            ..buildable()
        };
        assert_eq!(
            build_assets(&stuck),
            Err(format!("{ASSET_RUN_NOT_COMPLETED}.{GO_ON}"))
        );
        assert_eq!(stuck.clock.now().elapsed(), ASSET_RUN_COMPLETION_TIMEOUT);

        // Slow reads count against the limit.
        let second = Duration::from_secs(1);
        let almost = ASSET_RUN_COMPLETION_TIMEOUT.saturating_sub(second);
        assert_eq!(completion_time_left(second, almost), second);
        assert_eq!(completion_time_left(almost, second), second);
    }

    #[test]
    fn asset_run_poll_wait_observes_duration_and_cancellation() {
        let runtime = LarchRuntime::current_thread().expect("test runtime");
        let clock = TestClock::new(SystemTime::UNIX_EPOCH);
        let cancellation = Cancellation::new();

        assert_eq!(
            runtime.block_on(wait_for_asset_run_poll(
                &clock,
                &cancellation,
                ASSET_RUN_POLL_INTERVAL,
            )),
            Ok(())
        );
        assert_eq!(clock.now().elapsed(), ASSET_RUN_POLL_INTERVAL);

        cancellation.cancel();
        assert_eq!(
            runtime.block_on(wait_for_asset_run_poll(
                &clock,
                &cancellation,
                ASSET_RUN_POLL_INTERVAL,
            )),
            Err(ASSET_RUN_WAIT_CANCELLED.to_owned())
        );
        assert_eq!(clock.now().elapsed(), ASSET_RUN_POLL_INTERVAL);
    }

    #[test]
    fn a_draft_with_a_moved_merge_missing_assets_or_a_wrong_digest_is_refused() {
        let drift = FakeServices {
            pr: ReleaseCandidatePullRequest {
                state: ReleaseCandidatePullRequestState::Merged,
                head_oid: OTHER.to_owned(),
                merge_commit_oid: Some(OTHER.to_owned()),
            },
            ..FakeServices::default()
        };
        assert!(
            validate_candidate_with(&drift, "1.2.3", "character-ai/larch", "7", PROJECTION, true,)
                .unwrap_err()
                .contains("merge commit changed")
        );

        let incomplete = FakeServices {
            releases: RefCell::new(vec![Some(draft(Vec::new()))]),
            ..FakeServices::default()
        };
        assert!(
            validate_candidate_with(
                &incomplete,
                "1.2.3",
                "character-ai/larch",
                "7",
                PROJECTION,
                true,
            )
            .unwrap_err()
            .contains("allowlist mismatch")
        );

        let names = release_assets::release_asset_names("1.2.3", "v1.2.3", PROJECTION)
            .expect("asset names");
        let assets: Vec<_> = names
            .iter()
            .enumerate()
            .map(|(index, name)| {
                RemoteAsset::new(index as u64 + 1, name, 1, DIGEST, "uploaded").expect("asset")
            })
            .collect();
        let downloads = assets
            .iter()
            .map(|asset| (asset.database_id(), b"y".to_vec()))
            .collect();
        let digest = FakeServices {
            releases: RefCell::new(vec![Some(draft(assets))]),
            downloads,
            ..FakeServices::default()
        };
        assert!(
            validate_candidate_with(
                &digest,
                "1.2.3",
                "character-ai/larch",
                "7",
                PROJECTION,
                true,
            )
            .unwrap_err()
            .contains("digest mismatch")
        );

        let version = |_: &std::process::Command| crate::commands::printed(0, "larch 1.2.3\n");
        let ((assets, downloads), asked) = crate::commands::answering(version, complete_assets);
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert!(asked[0][0].ends_with("/larch"), "{asked:?}");
        assert_eq!(asked[0][1..], ["--version"]);
        let verified: Vec<_> = assets
            .iter()
            .map(|asset| {
                let digest = asset.digest().as_str();
                format!("verify {} {digest} v1.2.3 {PROJECTION}", asset.name())
            })
            .collect();
        let complete = FakeServices {
            releases: RefCell::new(vec![Some(draft(assets))]),
            downloads,
            ..FakeServices::default()
        };
        let validated = validate_candidate_with(
            &complete,
            "1.2.3",
            "character-ai/larch",
            "7",
            PROJECTION,
            true,
        );
        assert!(validated.is_ok());
        assert_eq!(*complete.events.borrow(), verified);
    }

    #[test]
    fn policy_and_identity_inputs_fail_closed() {
        let services = FakeServices {
            policy: Err("cancelled".to_owned()),
            ..FakeServices::default()
        };
        assert_eq!(
            ensure_policy_with(&services, "character-ai/larch"),
            Err("cancelled".to_owned())
        );
        assert_eq!(
            release_tag("01.2.3"),
            Err("invalid semver: 01.2.3".to_owned())
        );
        assert_eq!(parse_pr("0"), Err("invalid PR number: 0".to_owned()));
        assert!(!release_assets::is_commit("ABC"));
    }

    #[test]
    fn stage_and_validation_reject_stale_or_incomplete_boundaries() {
        let notes = notes();
        let wrong_origin = FakeServices {
            origin: "elsewhere/repo".to_owned(),
            ..FakeServices::default()
        };
        assert!(
            ensure_policy_with(&wrong_origin, "character-ai/larch")
                .expect_err("origin mismatch")
                .contains("does not match")
        );

        let closed = FakeServices {
            pr: ReleaseCandidatePullRequest {
                state: ReleaseCandidatePullRequestState::Closed,
                head_oid: SOURCE.to_owned(),
                merge_commit_oid: None,
            },
            ..FakeServices::default()
        };
        assert!(
            stage_with(
                &closed,
                "1.2.3",
                Some(notes.path()),
                "character-ai/larch",
                "7",
                false
            )
            .expect_err("closed PR")
            .contains("not merged")
        );

        let wrong_version = FakeServices {
            plugin_version: "1.2.4".to_owned(),
            ..FakeServices::default()
        };
        assert!(
            stage_with(
                &wrong_version,
                "1.2.3",
                Some(notes.path()),
                "character-ai/larch",
                "7",
                false
            )
            .expect_err("version drift")
            .contains("does not match")
        );

        let local_mismatch = FakeServices {
            remote_tag: RefCell::new(None),
            local_tag: Some(OTHER.to_owned()),
            commit_meta: BTreeMap::from([(
                OTHER.to_owned(),
                (vec![OTHER.to_owned()], PROJECTION_TREE.to_owned()),
            )]),
            ..FakeServices::default()
        };
        assert!(
            stage_with(
                &local_mismatch,
                "1.2.3",
                Some(notes.path()),
                "character-ai/larch",
                "7",
                false
            )
            .expect_err("local tag mismatch")
            .contains("different commit")
        );

        assert_eq!(
            build_assets_with(
                &FakeServices::default(),
                "1.2.3",
                "character-ai/larch",
                "bad",
            ),
            Err("invalid source commit".to_owned())
        );
        assert_eq!(
            validate_candidate_with(
                &FakeServices::default(),
                "1.2.3",
                "character-ai/larch",
                "7",
                "bad",
                true,
            ),
            Err("invalid source commit".to_owned())
        );
        assert_eq!(
            validate_candidate_with(
                &FakeServices::default(),
                "1.2.3",
                "character-ai/larch",
                "7",
                PROJECTION,
                true,
            ),
            Err("release v1.2.3 was not found".to_owned())
        );
    }
}
