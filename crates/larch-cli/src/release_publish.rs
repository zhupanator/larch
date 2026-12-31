//! Immutable release publication, recovery, and Latest promotion.

use std::process::ExitCode;

use larch_adapters::{
    github::{AttestationOperations, OctocrabAttestationTransport, RepoSlug},
    is_full_ref_name,
};
use larch_core::{
    ImmutableReleaseAttestationRequest, ReleaseAssetSubject, ReleaseSourceCommit, ReleaseState,
    ReleaseTag, emit_kv,
};

use crate::{release_common, release_stage};

/// The branch that `.claude-plugin/marketplace.json` pins the installed plugin
/// projection to with its `git-subdir` `ref` field.
///
/// A release version is an alias for exactly one commit: everything an install
/// places on disk for that version, plugin content and executable alike, comes
/// from the commit this branch names. `release finish` fast-forwards it to the
/// tagged commit only after immutable publication, attestation verification, and
/// Latest promotion all succeed, so a pinned install can never fetch content for
/// a version whose verified binary does not exist yet.
///
/// Three surfaces share this token and change together: the descriptor's `ref`
/// field, this constant, and `RELEASE_PIN_REF` in `scripts/larch.sh`.
/// `marketplace_descriptor_pins_the_release_ref` pins the first two.
///
/// Not `release`: Git refs are paths, so `refs/heads/release` and the
/// `release/v<version>` candidate branch `/release` Step 5 creates cannot
/// coexist. `pin_ref_cannot_collide_with_release_candidate_branches` pins that.
pub const RELEASE_PIN_REF: &str = "stable";

pub fn finish(version: &str, repo: &str, pr: &str, source_commit: &str, resume: bool) -> ExitCode {
    release_common::command(
        ProductionServices::new(),
        |services| finish_with(services, version, repo, pr, source_commit, resume),
        |action| {
            emit_kv("RELEASE_ACTION", action);
            emit_kv("SOURCE_COMMIT", source_commit);
            emit_kv("TAG", &format!("v{version}"));
            emit_kv("VERSION", version);
            emit_kv("IMMUTABLE_RELEASE_VALID", "true");
            emit_kv("LATEST", "true");
            emit_kv("RELEASE_PIN_REF", RELEASE_PIN_REF);
            emit_kv("RELEASE_PIN_OID", source_commit);
        },
    )
}

pub fn promote(version: &str, repo: Option<&str>) -> ExitCode {
    release_common::command(
        ProductionServices::new(),
        |services| promote_with(services, version, repo),
        |outcome| println!("{}", outcome.message()),
    )
}

pub fn promote_latest(repo: &str, dry_run: bool) -> ExitCode {
    if release_common::repo_slug(repo).is_none() {
        return exit(Err(format!("Invalid --repo value: {repo}")));
    }
    let result = ProductionServices::new()
        .and_then(|services| promote_latest_with(&services, repo, dry_run));
    exit(result)
}

fn promote_latest_with(services: &dyn Services, repo: &str, dry_run: bool) -> Result<(), String> {
    let plan = latest_plan(services, repo)?;
    emit_kv("RELEASE_REPO", repo);
    emit_kv("RELEASE_TAG", plan.release.tag());
    emit_kv(
        "RELEASE_PUBLISHED_AT",
        plan.release.published_at().unwrap_or_default(),
    );
    emit_kv(
        "RELEASE_WAS_PRERELEASE",
        boolean(plan.release.is_prerelease()),
    );
    emit_kv("RELEASE_WAS_LATEST", boolean(plan.was_latest));
    if dry_run {
        emit_kv("DRY_RUN", "true");
        return Ok(());
    }
    apply_latest_plan(services, &plan)
}

fn exit(result: Result<(), String>) -> ExitCode {
    release_common::exit(result)
}

trait Services: release_common::PostMergeReleaseServices {
    fn commit_parents(&self, commit: &str) -> Result<Vec<String>, String>;
    fn projected_plugin_version_at(&self, commit: &str) -> Result<String, String>;
    fn release(&self, repo: &RepoSlug, tag: &str) -> Result<Option<ReleaseState>, String>;
    fn validate_assets(
        &self,
        version: &str,
        repo: &str,
        pr: &str,
        source_commit: &str,
        require_draft: bool,
    ) -> Result<ReleaseState, String>;
    fn publish(&self, repo: &RepoSlug, release: &ReleaseState) -> Result<ReleaseState, String>;
    fn verify_release(&self, release: &ReleaseState, source_commit: &str) -> Result<(), String>;
    fn latest(&self, repo: &RepoSlug) -> Result<Option<ReleaseState>, String>;
    fn newest_published(&self, repo: &RepoSlug) -> Result<Option<ReleaseState>, String>;
    fn promote(&self, repo: &RepoSlug, release: &ReleaseState) -> Result<ReleaseState, String>;
    fn remote_branch_commit(&self, branch: &str) -> Result<Option<String>, String>;
    fn fetch_commit(&self, commit: &str) -> Result<(), String>;
    fn fast_forward_remote_branch(&self, branch: &str, commit: &str) -> Result<(), String>;
}

type ProductionServices = release_common::ProductionReleaseServices;

impl Services for ProductionServices {
    fn commit_parents(&self, commit: &str) -> Result<Vec<String>, String> {
        release_common::commit_parents_and_tree_at(&self.repository, commit)
            .map(|(parents, _)| parents)
    }

    fn projected_plugin_version_at(&self, commit: &str) -> Result<String, String> {
        release_common::projected_plugin_version_at(&self.repository, commit)
    }

    fn release(&self, repo: &RepoSlug, tag: &str) -> Result<Option<ReleaseState>, String> {
        self.release_operations(
            |operations, repo| {
                self.runtime
                    .block_on(operations.release_for_tag(&repo, tag))
            },
            repo,
        )
        .map_err(|error| error.to_string())
    }

    fn validate_assets(
        &self,
        version: &str,
        repo: &str,
        pr: &str,
        source_commit: &str,
        require_draft: bool,
    ) -> Result<ReleaseState, String> {
        release_stage::validate_candidate_assets(version, repo, pr, source_commit, require_draft)
    }

    fn publish(&self, repo: &RepoSlug, release: &ReleaseState) -> Result<ReleaseState, String> {
        self.release_operations(
            |operations, repo| {
                self.runtime
                    .block_on(operations.publish_release(&repo, release))
            },
            repo,
        )
        .map_err(|error| error.to_string())
    }

    fn verify_release(&self, release: &ReleaseState, source_commit: &str) -> Result<(), String> {
        let request = immutable_release_request(release, source_commit)?;
        let transport = OctocrabAttestationTransport::new(&self.github, &self.cancellation);
        self.runtime
            .block_on(AttestationOperations::new(&transport).verify_immutable_release(&request))
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    fn latest(&self, repo: &RepoSlug) -> Result<Option<ReleaseState>, String> {
        self.release_operations(
            |operations, repo| self.runtime.block_on(operations.latest_release(&repo)),
            repo,
        )
        .map_err(|error| error.to_string())
    }

    fn newest_published(&self, repo: &RepoSlug) -> Result<Option<ReleaseState>, String> {
        self.release_operations(
            |operations, repo| {
                self.runtime
                    .block_on(operations.newest_published_release(&repo))
            },
            repo,
        )
        .map_err(|error| error.to_string())
    }

    fn promote(&self, repo: &RepoSlug, release: &ReleaseState) -> Result<ReleaseState, String> {
        self.release_operations(
            |operations, repo| {
                self.runtime
                    .block_on(operations.promote_release(&repo, release))
            },
            repo,
        )
        .map_err(|error| error.to_string())
    }

    fn remote_branch_commit(&self, branch: &str) -> Result<Option<String>, String> {
        let reference = branch_reference(branch);
        let output = self.origin_refs(std::slice::from_ref(&reference))?;
        sole_remote_commit(&output, &reference)
    }

    fn fetch_commit(&self, commit: &str) -> Result<(), String> {
        self.fetch_origin_commit(commit)
    }

    fn fast_forward_remote_branch(&self, branch: &str, commit: &str) -> Result<(), String> {
        self.push_origin_ref(&format!("{commit}:{}", branch_reference(branch)))
    }
}

fn branch_reference(branch: &str) -> String {
    format!("refs/heads/{branch}")
}

/// Select the commit `git ls-remote` reported for exactly one reference.
///
/// A branch has no peeled form, so a second row for the same name means the
/// remote answered ambiguously and the caller must not act on either value. A
/// malformed row may be the one asked for, so it never reads as a missing branch:
/// both fields of every row are checked before any row is skipped by its name.
pub fn sole_remote_commit(output: &str, reference: &str) -> Result<Option<String>, String> {
    let mut commit = None;
    for line in output.lines() {
        let mut fields = line.split_ascii_whitespace();
        let (Some(oid), Some(name), None) = (fields.next(), fields.next(), fields.next()) else {
            return Err(format!(
                "remote reported a malformed row while reading {reference}"
            ));
        };
        let oid = ReleaseSourceCommit::parse(oid)
            .map_err(|_| format!("remote reported an invalid commit while reading {reference}"))?;
        if !is_full_ref_name(name.as_bytes()) {
            return Err(format!(
                "remote reported an invalid ref name while reading {reference}"
            ));
        }
        if name != reference {
            continue;
        }
        if commit.is_some() {
            return Err(format!("remote reported {reference} more than once"));
        }
        commit = Some(oid.as_str().to_owned());
    }
    Ok(commit)
}

fn immutable_release_request(
    release: &ReleaseState,
    source_commit: &str,
) -> Result<ImmutableReleaseAttestationRequest, String> {
    let tag = ReleaseTag::parse(release.tag()).map_err(|error| error.to_string())?;
    let source_commit =
        ReleaseSourceCommit::parse(source_commit).map_err(|error| error.to_string())?;
    let assets = release
        .assets()
        .iter()
        .map(|asset| ReleaseAssetSubject::new(asset.name(), asset.digest().as_str()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    ImmutableReleaseAttestationRequest::new(tag, source_commit, assets)
        .map_err(|error| error.to_string())
}

fn finish_with(
    services: &dyn Services,
    version: &str,
    repo: &str,
    pr: &str,
    source_commit: &str,
    resume: bool,
) -> Result<&'static str, String> {
    let tag = finish_release_tag(version)?;
    let pr_number = parse_pr(pr)?;
    ReleaseSourceCommit::parse(source_commit).map_err(|_| "invalid source commit".to_owned())?;
    let slug = finish_repository(repo)?;
    if services.origin_repo()? != repo {
        return Err("origin repository does not match --repo".to_owned());
    }
    services.fetch_main()?;
    let pull_request = services.pull_request(&slug, pr_number)?;
    let merged_commit = release_common::merged_release_commit(&pull_request)?;
    let parents = services.commit_parents(source_commit)?;
    if parents.first().map(String::as_str) != Some(merged_commit) {
        return Err("release candidate PR is not merged at the tagged commit".to_owned());
    }
    if !services.is_ancestor(merged_commit, release_common::ORIGIN_MAIN)? {
        return Err("tagged release candidate is not an ancestor of origin/main".to_owned());
    }
    if services.plugin_version_at(merged_commit)? != version {
        return Err("plugin version at the release tag does not match".to_owned());
    }
    if services.projected_plugin_version_at(source_commit)? != version {
        return Err("projected plugin version at the release tag does not match".to_owned());
    }
    let release = services
        .release(&slug, &tag)?
        .ok_or_else(|| "staged release is missing".to_owned())?;
    let action = if release.is_draft() {
        services.require_mac_tests(merged_commit)?;
        let validated = services.validate_assets(version, repo, pr, source_commit, true)?;
        require_same_release(&release, &validated)?;
        require_may_become_current(services, &slug, version, source_commit)?;
        let published = services.publish(&slug, &release)?;
        require_same_release(&release, &published)?;
        "publish"
    } else {
        // Nothing but an earlier call may have published it.
        if !resume {
            return Err(format!(
                "release {tag} is published already; \
                 only a repeated release finish goes on with it, with --resume"
            ));
        }
        if !release.is_immutable() {
            return Err("published release must be immutable".to_owned());
        }
        require_may_become_current(services, &slug, version, source_commit)?;
        "resume-published"
    };
    let published = services.validate_assets(version, repo, pr, source_commit, false)?;
    require_same_release(&release, &published)?;
    services.verify_release(&published, source_commit)?;
    // Another release may have finished during the verification.
    let latest = require_may_become_current(services, &slug, version, source_commit)?;
    let promotion_needed = latest.as_ref().is_none_or(|latest| {
        latest.database_id() != published.database_id() || latest.is_prerelease()
    });
    if promotion_needed {
        let promoted = services.promote(&slug, &published)?;
        require_same_release(&published, &promoted)?;
    }
    let latest = services
        .latest(&slug)?
        .ok_or_else(|| "Latest release promotion postcondition failed".to_owned())?;
    if latest.database_id() != published.database_id()
        || latest.is_draft()
        || latest.is_prerelease()
    {
        return Err("Latest release promotion postcondition failed".to_owned());
    }
    advance_release_pin(services, version, source_commit)?;
    Ok(action)
}

/// Require that `version` may still become the current release: Latest names no
/// newer version, and the release pin can move to `source_commit`.
///
/// Promoting an older release would make Latest and the pin name different
/// releases, and every upgrade refuses that mismatch. Returns Latest as read.
fn require_may_become_current(
    services: &dyn Services,
    repo: &RepoSlug,
    version: &str,
    source_commit: &str,
) -> Result<Option<ReleaseState>, String> {
    let check = || {
        let latest = services
            .latest(repo)
            .map_err(|error| format!("Latest could not be read: {error}"))?;
        if let Some(latest) = &latest {
            require_not_newer(latest.tag(), version)?;
        }
        release_pin_before(services, version, source_commit)?;
        Ok(latest)
    };
    check().map_err(|error: String| format!("{error}; v{version} stays as it is"))
}

fn require_not_newer(latest: &str, version: &str) -> Result<(), String> {
    let parse = |value: &str| {
        release_common::semver(value)
            .ok_or_else(|| format!("cannot compare Latest {latest} with v{version}"))
    };
    if parse(latest.strip_prefix('v').unwrap_or_default())? > parse(version)? {
        return Err(format!("a newer release is current: Latest is {latest}"));
    }
    Ok(())
}

/// Read the commit the release pin holds, and require that the pin is missing,
/// already names `source_commit`, or can fast-forward to it.
///
/// Projections staged from the same pin are siblings, so when neither commit
/// contains the other, the version projected at the pin tells a newer release
/// from a divergence. Both refuse.
fn release_pin_before(
    services: &dyn Services,
    version: &str,
    source_commit: &str,
) -> Result<Option<String>, String> {
    let pin = format!("release pin refs/heads/{RELEASE_PIN_REF}");
    let current = services
        .remote_branch_commit(RELEASE_PIN_REF)
        .map_err(|error| format!("{pin} could not be read: {error}"))?;
    if let Some(current) = current.as_deref()
        && current != source_commit
    {
        services
            .fetch_commit(current)
            .map_err(|error| format!("{pin} is at {current}, which cannot be fetched: {error}"))?;
        if services.is_ancestor(source_commit, current)? {
            return Err(format!(
                "a newer release is current: {pin} is at {current}, which already contains the tagged commit"
            ));
        }
        if !services.is_ancestor(current, source_commit)? {
            let found = match services.projected_plugin_version_at(current) {
                Ok(pinned) if release_common::semver(&pinned) > release_common::semver(version) => {
                    return Err(format!(
                        "a newer release is current: {pin} is at {current}, which holds v{pinned}"
                    ));
                }
                Ok(pinned) => format!("it holds version {pinned}"),
                Err(error) => format!("it holds no known version: {error}"),
            };
            return Err(format!(
                "{pin} has diverged: it cannot fast-forward from {current} to the tagged commit; {found}"
            ));
        }
    }
    Ok(current)
}

/// Fast-forward the marketplace-pinned branch to the verified tagged commit.
///
/// This runs last on purpose. Until it succeeds, a pinned install keeps fetching
/// the previous release's plugin content, which pairs with the previous binary;
/// once it succeeds, both sides of the new install come from `source_commit`. A
/// failure here fails `release finish`, because a published release whose pin
/// never advanced is invisible to every installer.
fn advance_release_pin(
    services: &dyn Services,
    version: &str,
    source_commit: &str,
) -> Result<(), String> {
    if release_pin_before(services, version, source_commit)?.as_deref() != Some(source_commit) {
        services.fast_forward_remote_branch(RELEASE_PIN_REF, source_commit)?;
    }
    let observed = services
        .remote_branch_commit(RELEASE_PIN_REF)?
        .ok_or_else(|| format!("release pin refs/heads/{RELEASE_PIN_REF} is missing after push"))?;
    if observed == source_commit {
        Ok(())
    } else {
        Err(format!(
            "release pin refs/heads/{RELEASE_PIN_REF} is at {observed}, not the tagged commit"
        ))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PromoteOutcome {
    tag: String,
    was_latest: bool,
    cleared_prerelease: bool,
}

impl PromoteOutcome {
    fn message(&self) -> String {
        match (self.was_latest, self.cleared_prerelease) {
            (true, true) => format!(
                "{} is already the latest release; cleared pre-release flag.",
                self.tag
            ),
            (true, false) => format!("{} is already the latest release.", self.tag),
            (false, _) => format!("Promoted {} to latest release.", self.tag),
        }
    }
}

fn promote_with(
    services: &dyn Services,
    version: &str,
    repo: Option<&str>,
) -> Result<PromoteOutcome, String> {
    let tag = release_tag(version)?;
    let repo = repo
        .map(str::to_owned)
        .map_or_else(|| services.origin_repo(), Ok)?;
    let slug = repository(&repo)?;
    let release = services
        .release(&slug, &tag)?
        .ok_or_else(|| format!("release {tag} not found."))?;
    require_publishable(&release)?;
    let was_latest = services
        .latest(&slug)?
        .is_some_and(|latest| latest.database_id() == release.database_id());
    let cleared_prerelease = release.is_prerelease();
    if !was_latest || cleared_prerelease {
        let promoted = services.promote(&slug, &release)?;
        require_same_release(&release, &promoted)?;
    }
    Ok(PromoteOutcome {
        tag,
        was_latest,
        cleared_prerelease,
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct LatestPlan {
    repo: RepoSlug,
    release: ReleaseState,
    was_latest: bool,
}

fn latest_plan(services: &dyn Services, repo: &str) -> Result<LatestPlan, String> {
    let slug = repository(repo)?;
    let release = services
        .newest_published(&slug)?
        .ok_or_else(|| format!("No non-draft releases found for {repo}"))?;
    let was_latest = services
        .latest(&slug)?
        .is_some_and(|latest| latest.database_id() == release.database_id());
    Ok(LatestPlan {
        repo: slug,
        release,
        was_latest,
    })
}

fn apply_latest_plan(services: &dyn Services, plan: &LatestPlan) -> Result<(), String> {
    if !plan.release.is_prerelease() && plan.was_latest {
        emit_kv("RELEASE_ALREADY_LATEST", "true");
        return Ok(());
    }
    emit_kv("RELEASE_ALREADY_LATEST", "false");
    require_publishable(&plan.release)?;
    let promoted = services.promote(&plan.repo, &plan.release)?;
    emit_kv("RELEASE_IS_PRERELEASE", boolean(promoted.is_prerelease()));
    emit_kv("RELEASE_IS_LATEST", "true");
    require_same_release(&plan.release, &promoted)
}

fn require_publishable(release: &ReleaseState) -> Result<(), String> {
    if release.is_draft() || !release.is_immutable() {
        Err("release must be published and immutable before Latest promotion".to_owned())
    } else {
        Ok(())
    }
}

fn require_same_release(expected: &ReleaseState, observed: &ReleaseState) -> Result<(), String> {
    if expected.database_id() == observed.database_id() && expected.tag() == observed.tag() {
        Ok(())
    } else {
        Err("release identity changed during publication".to_owned())
    }
}

fn release_tag(version: &str) -> Result<String, String> {
    release_common::release_tag(version)
        .ok_or_else(|| format!("invalid semver format: {version} (expected X.Y.Z)"))
}

fn finish_release_tag(version: &str) -> Result<String, String> {
    release_common::release_tag(version).ok_or_else(|| format!("invalid semver: {version}"))
}

fn repository(repo: &str) -> Result<RepoSlug, String> {
    release_common::repo_slug(repo).ok_or_else(|| format!("invalid --repo value: {repo}"))
}

fn finish_repository(repo: &str) -> Result<RepoSlug, String> {
    release_common::repo_slug(repo).ok_or_else(|| format!("invalid repository: {repo}"))
}

fn parse_pr(value: &str) -> Result<u64, String> {
    release_common::parse_pr(value).ok_or_else(|| format!("invalid PR number: {value}"))
}

const fn boolean(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use larch_adapters::{
        GixRepository,
        github::{ReleaseCandidatePullRequest, ReleaseCandidatePullRequestState},
    };
    use larch_core::{ProcessOutput, ProcessStatus, RemoteAsset};
    use std::{cell::RefCell, collections::BTreeMap};

    const SOURCE: &str = "1111111111111111111111111111111111111111";
    const OTHER: &str = "2222222222222222222222222222222222222222";
    const DIGEST: &str = "sha256:2222222222222222222222222222222222222222222222222222222222222222";
    const PRIOR_PIN: &str = "3333333333333333333333333333333333333333";
    const MERGED: &str = "4444444444444444444444444444444444444444";
    const NEWER_PIN: &str = "5555555555555555555555555555555555555555";
    /// A projection staged from the same pin as `SOURCE`.
    const SIBLING_PIN: &str = "6666666666666666666666666666666666666666";

    struct FakeServices {
        origin: String,
        pr: ReleaseCandidatePullRequest,
        tag_parents: Vec<String>,
        ancestor: bool,
        pin_fast_forward: bool,
        merged_version: String,
        projected_version: String,
        release: RefCell<ReleaseState>,
        latest: RefCell<Option<ReleaseState>>,
        newest: Option<ReleaseState>,
        release_missing: bool,
        failure: Option<&'static str>,
        events: RefCell<Vec<&'static str>>,
        pin: RefCell<Option<String>>,
        /// The remote commit that is not in the local repository.
        absent: RefCell<Option<&'static str>>,
        /// Latest and the pin after another release finishes during verification.
        overtaken_by: Option<(ReleaseState, &'static str)>,
        /// The version projected at `SIBLING_PIN`, or none when it can't be read.
        sibling_version: Option<&'static str>,
        /// The raw `git ls-remote` answer that a read of the pin parses.
        pin_answer: Option<ProcessOutput>,
    }

    impl Default for FakeServices {
        fn default() -> Self {
            let release = state(7, true, false, false, "v1.2.3");
            Self {
                origin: "character-ai/larch".to_owned(),
                pr: ReleaseCandidatePullRequest {
                    state: ReleaseCandidatePullRequestState::Merged,
                    head_oid: OTHER.to_owned(),
                    merge_commit_oid: Some(MERGED.to_owned()),
                },
                tag_parents: vec![MERGED.to_owned(), PRIOR_PIN.to_owned()],
                ancestor: true,
                pin_fast_forward: true,
                merged_version: "1.2.3".to_owned(),
                projected_version: "1.2.3".to_owned(),
                release: RefCell::new(release.clone()),
                latest: RefCell::new(Some(state(6, false, true, false, "v1.2.2"))),
                newest: Some(release),
                release_missing: false,
                failure: None,
                events: RefCell::new(Vec::new()),
                pin: RefCell::new(Some(PRIOR_PIN.to_owned())),
                absent: RefCell::new(None),
                overtaken_by: None,
                sibling_version: None,
                pin_answer: None,
            }
        }
    }

    impl FakeServices {
        fn wrote_anything(&self) -> bool {
            let events = self.events.borrow();
            ["publish", "promote", "advance-pin"]
                .iter()
                .any(|write| events.contains(write))
        }
    }

    impl release_common::PostMergeReleaseServices for FakeServices {
        fn origin_repo(&self) -> Result<String, String> {
            Ok(self.origin.clone())
        }
        fn fetch_main(&self) -> Result<(), String> {
            self.events.borrow_mut().push("fetch");
            Ok(())
        }
        fn pull_request(
            &self,
            _repo: &RepoSlug,
            _number: u64,
        ) -> Result<ReleaseCandidatePullRequest, String> {
            Ok(self.pr.clone())
        }
        fn is_ancestor(&self, ancestor: &str, descendant: &str) -> Result<bool, String> {
            if let Some(absent) = *self.absent.borrow()
                && [ancestor, descendant].contains(&absent)
            {
                return Err("revision was not found".to_owned());
            }
            match (ancestor, descendant) {
                (PRIOR_PIN, SOURCE) => Ok(self.pin_fast_forward),
                (SOURCE, NEWER_PIN) => Ok(true),
                (SOURCE, _) | (NEWER_PIN | SIBLING_PIN, SOURCE) => Ok(false),
                // A local branch can have the short name.
                (_, "refs/remotes/origin/main") => Ok(self.ancestor),
                asked => Err(format!("unexpected ancestry question {asked:?}")),
            }
        }
        fn plugin_version_at(&self, _revision: &str) -> Result<String, String> {
            Ok(self.merged_version.clone())
        }
        fn require_mac_tests(&self, commit: &str) -> Result<(), String> {
            assert_eq!(commit, MERGED);
            if self.failure == Some("mac-tests") {
                return Err("the Mac tests have not passed".to_owned());
            }
            Ok(())
        }
    }

    impl Services for FakeServices {
        fn commit_parents(&self, _commit: &str) -> Result<Vec<String>, String> {
            Ok(self.tag_parents.clone())
        }
        fn projected_plugin_version_at(&self, commit: &str) -> Result<String, String> {
            if commit == SIBLING_PIN {
                return self
                    .sibling_version
                    .map(str::to_owned)
                    .ok_or_else(|| "projected plugin.json is missing".to_owned());
            }
            Ok(self.projected_version.clone())
        }
        fn release(&self, _repo: &RepoSlug, _tag: &str) -> Result<Option<ReleaseState>, String> {
            Ok((!self.release_missing).then(|| self.release.borrow().clone()))
        }
        fn validate_assets(
            &self,
            _version: &str,
            _repo: &str,
            _pr: &str,
            _source_commit: &str,
            require_draft: bool,
        ) -> Result<ReleaseState, String> {
            self.events.borrow_mut().push(if require_draft {
                "validate-draft"
            } else {
                "validate-published"
            });
            if self.failure == Some("validate") {
                return Err("asset validation failed".to_owned());
            }
            let release = self.release.borrow().clone();
            if require_draft && !release.is_mutable_draft() {
                return Err("release must remain a mutable draft before publication".to_owned());
            }
            if !require_draft && (release.is_draft() || !release.is_immutable()) {
                return Err("published release must be immutable".to_owned());
            }
            Ok(release)
        }
        fn publish(
            &self,
            _repo: &RepoSlug,
            release: &ReleaseState,
        ) -> Result<ReleaseState, String> {
            self.events.borrow_mut().push("publish");
            if self.failure == Some("publish-identity") {
                return Ok(state(8, false, true, false, release.tag()));
            }
            let published = state(release.database_id(), false, true, false, release.tag());
            *self.release.borrow_mut() = published.clone();
            Ok(published)
        }
        fn verify_release(
            &self,
            _release: &ReleaseState,
            _source_commit: &str,
        ) -> Result<(), String> {
            self.events.borrow_mut().push("verify-attestation");
            if let Some((latest, pin)) = &self.overtaken_by {
                *self.latest.borrow_mut() = Some(latest.clone());
                *self.pin.borrow_mut() = Some((*pin).to_owned());
            }
            if self.failure == Some("attestation") {
                Err("attestation failed".to_owned())
            } else {
                Ok(())
            }
        }
        fn latest(&self, _repo: &RepoSlug) -> Result<Option<ReleaseState>, String> {
            Ok(self.latest.borrow().clone())
        }
        fn newest_published(&self, _repo: &RepoSlug) -> Result<Option<ReleaseState>, String> {
            Ok(self.newest.clone())
        }
        fn promote(
            &self,
            _repo: &RepoSlug,
            release: &ReleaseState,
        ) -> Result<ReleaseState, String> {
            self.events.borrow_mut().push("promote");
            if self.failure == Some("promote") {
                return Err("promotion failed".to_owned());
            }
            let promoted = state(release.database_id(), false, true, false, release.tag());
            if self.failure != Some("postcondition") {
                *self.latest.borrow_mut() = Some(promoted.clone());
            }
            Ok(promoted)
        }
        fn remote_branch_commit(&self, branch: &str) -> Result<Option<String>, String> {
            self.events.borrow_mut().push("read-pin");
            if self.failure == Some("pin-read") {
                return Err("remote branch read failed".to_owned());
            }
            if let Some(answer) = &self.pin_answer {
                let output = release_common::remote_refs_text(answer)?;
                return sole_remote_commit(&output, &branch_reference(branch));
            }
            Ok(self.pin.borrow().clone())
        }
        fn fetch_commit(&self, commit: &str) -> Result<(), String> {
            self.events.borrow_mut().push("fetch-pin");
            if self.failure == Some("pin-fetch") {
                return Err("commit fetch failed".to_owned());
            }
            if *self.absent.borrow() == Some(commit) {
                *self.absent.borrow_mut() = None;
            }
            Ok(())
        }
        fn fast_forward_remote_branch(&self, _branch: &str, commit: &str) -> Result<(), String> {
            self.events.borrow_mut().push("advance-pin");
            match self.failure {
                Some("pin-push") => Err("non-fast-forward pin update rejected".to_owned()),
                // A push that reports success but leaves the branch elsewhere is
                // exactly what the re-read after the mutation exists to catch.
                Some("pin-silent-noop") => Ok(()),
                _ => {
                    *self.pin.borrow_mut() = Some(commit.to_owned());
                    Ok(())
                }
            }
        }
    }

    fn state(id: u64, draft: bool, immutable: bool, prerelease: bool, tag: &str) -> ReleaseState {
        let asset = RemoteAsset::new(id, "larch.tar.gz", 1, DIGEST, "uploaded").expect("asset");
        ReleaseState::new(id, tag, draft, immutable, vec![asset])
            .expect("release")
            .with_publication(prerelease, Some("2026-07-19T01:00:00Z".to_owned()))
    }

    fn finish(services: &FakeServices) -> Result<&'static str, String> {
        finish_with(services, "1.2.3", "character-ai/larch", "7", SOURCE, false)
    }

    fn resume(services: &FakeServices) -> Result<&'static str, String> {
        finish_with(services, "1.2.3", "character-ai/larch", "7", SOURCE, true)
    }

    #[test]
    fn finish_publishes_only_after_validation_and_promotes_after_attestation() {
        let services = FakeServices::default();
        assert_eq!(finish(&services), Ok("publish"));
        assert_eq!(
            services.events.borrow().as_slice(),
            [
                "fetch",
                "validate-draft",
                "read-pin",
                "fetch-pin",
                "publish",
                "validate-published",
                "verify-attestation",
                "read-pin",
                "fetch-pin",
                "promote",
                "read-pin",
                "fetch-pin",
                "advance-pin",
                "read-pin",
            ]
        );
        assert_eq!(services.pin.borrow().as_deref(), Some(SOURCE));
    }

    #[test]
    fn pin_advances_only_after_publication_verification_and_promotion_succeed() {
        for failure in ["validate", "attestation", "promote", "postcondition"] {
            let services = FakeServices {
                failure: Some(failure),
                ..FakeServices::default()
            };
            assert!(finish(&services).is_err(), "{failure} must fail closed");
            assert!(
                !services.events.borrow().contains(&"advance-pin"),
                "{failure} must not advance the release pin"
            );
            assert_eq!(services.pin.borrow().as_deref(), Some(PRIOR_PIN));
        }
    }

    #[test]
    fn pin_advance_is_idempotent_and_creates_a_missing_pin() {
        let already_pinned = FakeServices {
            pin: RefCell::new(Some(SOURCE.to_owned())),
            ..FakeServices::default()
        };
        assert_eq!(finish(&already_pinned), Ok("publish"));
        assert!(!already_pinned.events.borrow().contains(&"advance-pin"));

        let unborn = FakeServices {
            pin: RefCell::new(None),
            ..FakeServices::default()
        };
        assert_eq!(finish(&unborn), Ok("publish"));
        assert_eq!(unborn.pin.borrow().as_deref(), Some(SOURCE));
    }

    #[test]
    fn pin_failures_fail_the_release_instead_of_reporting_a_pinned_install() {
        let non_fast_forward = FakeServices {
            pin_fast_forward: false,
            ..FakeServices::default()
        };
        assert!(
            finish(&non_fast_forward)
                .unwrap_err()
                .contains("cannot fast-forward")
        );
        assert!(!non_fast_forward.wrote_anything());

        let rejected = FakeServices {
            failure: Some("pin-push"),
            ..FakeServices::default()
        };
        assert!(
            finish(&rejected)
                .unwrap_err()
                .contains("non-fast-forward pin update rejected")
        );

        let unreadable = FakeServices {
            failure: Some("pin-read"),
            ..FakeServices::default()
        };
        assert!(
            finish(&unreadable)
                .unwrap_err()
                .contains("remote branch read failed")
        );
        assert!(!unreadable.wrote_anything());

        // The re-read, not the push's own exit status, decides the outcome.
        let silent = FakeServices {
            failure: Some("pin-silent-noop"),
            ..FakeServices::default()
        };
        let error = finish(&silent).unwrap_err();
        assert!(error.contains(RELEASE_PIN_REF) && error.contains(PRIOR_PIN));

        let vanished = FakeServices {
            failure: Some("pin-silent-noop"),
            pin: RefCell::new(None),
            ..FakeServices::default()
        };
        assert!(
            finish(&vanished)
                .unwrap_err()
                .contains("missing after push")
        );
    }

    fn published() -> ReleaseState {
        state(7, false, true, false, "v1.2.3")
    }

    fn newer() -> ReleaseState {
        // Compared as numbers: as text, 1.2.10 sorts before 1.2.3.
        state(8, false, true, false, "v1.2.10")
    }

    #[test]
    fn an_older_release_is_refused_before_any_write_when_a_newer_one_is_latest() {
        for candidate in [published(), state(7, true, false, false, "v1.2.3")] {
            for pin in [Some(NEWER_PIN), None, Some(SOURCE)] {
                let services = FakeServices {
                    release: RefCell::new(candidate.clone()),
                    latest: RefCell::new(Some(newer())),
                    pin: RefCell::new(pin.map(str::to_owned)),
                    ..FakeServices::default()
                };
                let error = resume(&services).unwrap_err();
                assert!(error.contains("a newer release is current"), "{error}");
                assert!(error.contains("v1.2.10"), "{error}");
                assert!(error.contains("v1.2.3 stays as it is"), "{error}");
                assert!(!services.wrote_anything());
                assert_eq!(*services.release.borrow(), candidate);
                assert_eq!(*services.latest.borrow(), Some(newer()));
                assert_eq!(services.pin.borrow().as_deref(), pin);
            }
        }
    }

    #[test]
    fn a_pin_past_the_candidate_is_refused_by_its_commit() {
        for absent in [None, Some(NEWER_PIN)] {
            let services = FakeServices {
                pin: RefCell::new(Some(NEWER_PIN.to_owned())),
                absent: RefCell::new(absent),
                ..FakeServices::default()
            };
            let error = finish(&services).unwrap_err();
            assert!(error.contains("a newer release is current"), "{error}");
            assert!(error.contains(NEWER_PIN), "{error}");
            assert!(!services.wrote_anything());
        }
    }

    #[test]
    fn a_sibling_projection_is_judged_by_its_version() {
        for (sibling_version, reason) in [
            (Some("1.2.10"), "a newer release is current"),
            (Some("1.2.2"), "has diverged"),
            (None, "projected plugin.json is missing"),
        ] {
            for candidate in [published(), state(7, true, false, false, "v1.2.3")] {
                let services = FakeServices {
                    release: RefCell::new(candidate),
                    pin: RefCell::new(Some(SIBLING_PIN.to_owned())),
                    sibling_version,
                    ..FakeServices::default()
                };
                let error = resume(&services).unwrap_err();
                assert!(error.contains(reason), "{error}");
                assert!(error.contains(SIBLING_PIN), "{error}");
                assert_eq!(
                    error.contains("has diverged"),
                    sibling_version != Some("1.2.10"),
                    "{error}"
                );
                assert!(!services.wrote_anything());
            }
        }
    }

    #[test]
    fn an_incomplete_answer_about_the_pin_is_refused_before_any_write() {
        let reference = branch_reference(RELEASE_PIN_REF);
        for (stdout, truncated, reason) in [
            (String::new(), true, "truncated"),
            (format!("{PRIOR_PIN}\t{reference}\n"), true, "truncated"),
            (PRIOR_PIN.to_owned(), false, "malformed row"),
            (
                format!("{PRIOR_PIN}\t{reference} extra\n"),
                false,
                "malformed row",
            ),
            (format!("{reference}\tbad\n"), false, "invalid commit"),
            (format!("bad\t{reference}-notes\n"), false, "invalid commit"),
            (format!("{PRIOR_PIN}\tbad\n"), false, "invalid ref name"),
            (
                format!("{PRIOR_PIN}\t{reference}~\n"),
                false,
                "invalid ref name",
            ),
        ] {
            for candidate in [published(), state(7, true, false, false, "v1.2.3")] {
                let status = ProcessStatus::new(true, Some(0));
                let answer = stdout.clone().into_bytes();
                let services = FakeServices {
                    release: RefCell::new(candidate),
                    pin_answer: Some(ProcessOutput::new(
                        status,
                        answer,
                        Vec::new(),
                        truncated,
                        false,
                    )),
                    ..FakeServices::default()
                };
                let error = resume(&services).unwrap_err();
                assert!(error.contains("could not be read"), "{error}");
                assert!(error.contains(reason), "{error}");
                assert!(!services.wrote_anything());
            }
        }
    }

    #[test]
    fn a_pin_commit_absent_locally_is_fetched_and_a_failed_fetch_stops_every_write() {
        for candidate in [published(), state(7, true, false, false, "v1.2.3")] {
            let fetched = FakeServices {
                release: RefCell::new(candidate.clone()),
                absent: RefCell::new(Some(PRIOR_PIN)),
                ..FakeServices::default()
            };
            assert!(resume(&fetched).is_ok());
            assert_eq!(fetched.pin.borrow().as_deref(), Some(SOURCE));

            let unfetched = FakeServices {
                release: RefCell::new(candidate),
                absent: RefCell::new(Some(PRIOR_PIN)),
                failure: Some("pin-fetch"),
                ..FakeServices::default()
            };
            let error = resume(&unfetched).unwrap_err();
            assert!(error.contains("commit fetch failed"), "{error}");
            assert!(!unfetched.wrote_anything());
        }
    }

    #[test]
    fn a_release_overtaken_during_verification_is_not_promoted() {
        let prior = state(6, false, true, false, "v1.2.2");
        for overtaken_by in [
            (newer(), NEWER_PIN),
            (newer(), PRIOR_PIN),
            (prior, NEWER_PIN),
        ] {
            for candidate in [published(), state(7, true, false, false, "v1.2.3")] {
                let services = FakeServices {
                    release: RefCell::new(candidate.clone()),
                    overtaken_by: Some(overtaken_by.clone()),
                    ..FakeServices::default()
                };
                let error = resume(&services).unwrap_err();
                assert!(error.contains("a newer release is current"), "{error}");
                let events = services.events.borrow();
                assert!(events.contains(&"verify-attestation"));
                assert_eq!(events.contains(&"publish"), candidate.is_draft());
                assert!(!events.contains(&"promote"));
                assert!(!events.contains(&"advance-pin"));
            }
        }
    }

    #[test]
    fn a_latest_without_a_comparable_version_is_refused_before_any_write() {
        let services = FakeServices {
            latest: RefCell::new(Some(state(8, false, true, false, "nightly"))),
            ..FakeServices::default()
        };
        assert!(
            finish(&services)
                .unwrap_err()
                .contains("cannot compare Latest nightly with v1.2.3")
        );
        assert!(!services.wrote_anything());
    }

    #[test]
    fn an_interrupted_finish_of_the_current_release_completes_from_each_point() {
        let prior = state(6, false, true, false, "v1.2.2");
        for (latest, pin) in [
            (Some(prior), Some(PRIOR_PIN)),
            (None, None),
            (Some(published()), Some(PRIOR_PIN)),
            (Some(published()), None),
            (Some(published()), Some(SOURCE)),
        ] {
            let services = FakeServices {
                release: RefCell::new(published()),
                latest: RefCell::new(latest),
                pin: RefCell::new(pin.map(str::to_owned)),
                ..FakeServices::default()
            };
            assert_eq!(resume(&services), Ok("resume-published"));
            assert_eq!(*services.latest.borrow(), Some(published()));
            assert_eq!(services.pin.borrow().as_deref(), Some(SOURCE));
        }
    }

    #[test]
    fn sole_remote_commit_rejects_ambiguous_and_malformed_remote_answers() {
        let reference = format!("refs/heads/{RELEASE_PIN_REF}");
        assert_eq!(sole_remote_commit("", &reference), Ok(None));
        assert_eq!(
            sole_remote_commit(&format!("{SOURCE}\t{reference}\n"), &reference),
            Ok(Some(SOURCE.to_owned()))
        );
        // A prefix match such as refs/heads/release-notes must not be selected.
        assert_eq!(
            sole_remote_commit(&format!("{SOURCE}\t{reference}-notes\n"), &reference),
            Ok(None)
        );
        assert!(
            sole_remote_commit(
                &format!("{SOURCE}\t{reference}\n{PRIOR_PIN}\t{reference}\n"),
                &reference
            )
            .unwrap_err()
            .contains("more than once")
        );
        assert!(
            sole_remote_commit(&format!("not-a-commit\t{reference}\n"), &reference)
                .unwrap_err()
                .contains("invalid commit")
        );
    }

    #[test]
    fn marketplace_descriptor_pins_the_release_ref() {
        let descriptor = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../.claude-plugin/marketplace.json"),
        )
        .expect("marketplace descriptor");
        let value: serde_json::Value =
            serde_json::from_str(&descriptor).expect("descriptor is valid JSON");
        let source = value["plugins"]
            .as_array()
            .expect("plugins array")
            .iter()
            .find(|plugin| plugin["name"] == "larch")
            .map(|plugin| plugin["source"].clone())
            .expect("larch plugin entry");
        assert_eq!(source["source"], "git-subdir");
        assert_eq!(source["path"], "plugin");
        assert_eq!(
            source["ref"], RELEASE_PIN_REF,
            "the descriptor must pin installed plugin content to the release branch"
        );
        assert_eq!(
            source["url"],
            format!("https://github.com/{}.git", larch_core::RELEASE_REPOSITORY)
        );
    }

    /// The files that can't read `RELEASE_REPOSITORY` name the same repository,
    /// so a release, an installation and an upgrade trust one identity.
    #[test]
    fn every_file_of_an_installation_names_the_trusted_repository() {
        let trusted = larch_core::RELEASE_REPOSITORY;
        let read = |path: &str| {
            let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            std::fs::read_to_string(root.join(path)).expect(path)
        };
        let bootstrap = read("scripts/larch.sh");
        for line in [
            format!("readonly RELEASE_REPO=\"{trusted}\""),
            format!(
                "readonly RELEASE_WORKFLOW=\"{trusted}/.github/workflows/rust-release-assets.yaml\""
            ),
        ] {
            assert!(bootstrap.lines().any(|found| found == line), "{line}");
        }
        let source = larch_adapters::upgrade_larch::MARKETPLACE_SOURCE;
        let install = format!("claude plugin marketplace add {source}\n");
        assert!(read("docs/installation-and-setup.md").contains(&install));
        let plugin: serde_json::Value =
            serde_json::from_str(&read(".claude-plugin/plugin.json")).expect("plugin manifest");
        for key in ["repository", "homepage"] {
            assert_eq!(
                plugin[key],
                format!("https://github.com/{trusted}"),
                "{key}"
            );
        }
    }

    /// A Rust source without its test modules, as `rustfmt` lays it out. What
    /// comes after one is shipped again.
    fn without_tests(source: &str) -> String {
        let mut shipped = String::new();
        let mut rest = source;
        while let Some((before, after)) = rest.split_once("\n#[cfg(test)]\n") {
            shipped.push_str(before);
            shipped.push('\n');
            let item = after.lines().next().unwrap_or_default();
            let is_module = item.contains("mod ") && item.ends_with('{');
            rest = if is_module {
                after.split_once("\n}\n").map_or("", |(_, rest)| rest)
            } else {
                after
            };
        }
        shipped + rest
    }

    #[test]
    fn only_test_modules_are_left_out_of_what_ships() {
        let source = "a\n#[cfg(test)]\nmod tests;\nb\n#[cfg(test)]\nmod own {\n    c\n}\nd\n";
        assert_eq!(without_tests(source), "a\nmod tests;\nb\nd\n");
    }

    /// larch moved from `zhupanov/larch` (#10185). GitHub's redirect from the old
    /// name lasts only until somebody else takes it, so nothing that ships may
    /// still go by it. Tests and their fixtures keep the history they recorded.
    #[test]
    fn nothing_that_ships_names_larchs_old_repository() {
        const OLD: &str = "zhupanov/larch";
        /// Each reviewed file that tells of the move, and how often it does.
        const REVIEWED: [(&str, usize); 3] = [
            ("crates/larch-core/src/attestation.rs", 1),
            ("docs/installation-and-setup.md", 4),
            ("docs/security/supply-chain-credentials-and-services.md", 2),
        ];
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut found = BTreeMap::new();
        let mut waiting: Vec<std::path::PathBuf> = [
            ".claude/agents",
            ".claude/settings.json",
            ".claude/skills",
            ".claude-plugin",
            ".github",
            "agents",
            "crates",
            "docs",
            "hooks",
            "scripts",
            "skills",
            "Cargo.toml",
            "Makefile",
            "README.md",
            "SECURITY.md",
            "ARCHITECTURE.md",
            "AGENTS.md",
        ]
        .iter()
        .map(|name| root.join(name))
        .collect();
        let mut files = 0;
        while let Some(path) = waiting.pop() {
            let name = path.strip_prefix(&root).expect("inside").to_str();
            let name = name.expect("a plain name").to_owned();
            let stem = path.file_stem().and_then(|stem| stem.to_str());
            let of_tests = stem.is_some_and(|stem| {
                matches!(stem, "tests" | "fixtures") || stem.ends_with("_tests")
            });
            // A coverage run leaves its large records beside the sources.
            let of_coverage = path.extension().is_some_and(|kind| kind == "profraw");
            if of_tests || of_coverage || name == "docs/repository-migration" {
                continue;
            }
            if path.is_symlink() {
                continue;
            }
            if path.is_dir() {
                let entries = std::fs::read_dir(&path).expect("a directory");
                waiting.extend(entries.map(|entry| entry.expect("an entry").path()));
                continue;
            }
            files += 1;
            let text = std::fs::read(&path).expect("a file");
            let text = String::from_utf8_lossy(&text).to_ascii_lowercase();
            let shipped = if path.extension().is_some_and(|kind| kind == "rs") {
                without_tests(&text)
            } else {
                text
            };
            // The run logs' bucket has the same name and has not moved.
            let named = shipped
                .replace("s3://zhupanov/larch", "")
                .matches(OLD)
                .count();
            if named > 0 {
                found.insert(name, named);
            }
        }
        assert!(files > 1000, "{files}");
        let reviewed = REVIEWED.map(|(name, times)| (name.to_owned(), times));
        assert_eq!(found, BTreeMap::from(reviewed));
    }

    #[test]
    fn a_first_finish_needs_a_sound_draft() {
        for release in [published(), state(7, false, false, false, "v1.2.3")] {
            let services = FakeServices {
                release: RefCell::new(release),
                ..FakeServices::default()
            };
            let error = finish(&services).unwrap_err();
            assert!(error.contains("published already"), "{error}");
            assert_eq!(services.events.borrow().as_slice(), ["fetch"]);
        }
        let damaged = || FakeServices {
            failure: Some("validate"),
            ..FakeServices::default()
        };
        for run in [finish, resume] {
            let services = damaged();
            assert!(run(&services).unwrap_err().contains("validation failed"));
            assert_eq!(
                services.events.borrow().as_slice(),
                ["fetch", "validate-draft"]
            );
        }
    }

    /// What is out already can only be completed.
    #[test]
    fn a_draft_without_a_pass_on_the_mac_is_not_published() {
        let untested = |release| FakeServices {
            release: RefCell::new(release),
            failure: Some("mac-tests"),
            ..FakeServices::default()
        };
        for run in [finish, resume] {
            let services = untested(state(7, true, false, false, "v1.2.3"));
            assert!(run(&services).unwrap_err().contains("have not passed"));
            assert_eq!(services.events.borrow().as_slice(), ["fetch"]);
        }
        assert_eq!(resume(&untested(published())), Ok("resume-published"));
    }

    #[test]
    fn a_repeated_finish_publishes_what_is_still_a_draft() {
        let services = FakeServices::default();
        assert_eq!(resume(&services), Ok("publish"));
        assert!(services.events.borrow().contains(&"validate-draft"));
    }

    #[test]
    fn published_recovery_never_republishes() {
        let published = state(7, false, true, false, "v1.2.3");
        let services = FakeServices {
            release: RefCell::new(published.clone()),
            latest: RefCell::new(Some(published)),
            ..FakeServices::default()
        };
        assert_eq!(resume(&services), Ok("resume-published"));
        assert!(!services.events.borrow().contains(&"publish"));
        assert!(!services.events.borrow().contains(&"promote"));
    }

    #[test]
    fn published_recovery_clears_prerelease_even_when_candidate_is_latest() {
        let published = state(7, false, true, true, "v1.2.3");
        let services = FakeServices {
            release: RefCell::new(published.clone()),
            latest: RefCell::new(Some(published)),
            ..FakeServices::default()
        };
        assert_eq!(resume(&services), Ok("resume-published"));
        assert!(!services.events.borrow().contains(&"publish"));
        assert!(services.events.borrow().contains(&"promote"));
        assert!(!services.latest.borrow().as_ref().unwrap().is_prerelease());
    }

    #[test]
    fn finish_rejects_ancestry_version_and_mutability_drift() {
        let ancestry = FakeServices {
            ancestor: false,
            ..FakeServices::default()
        };
        assert!(finish(&ancestry).unwrap_err().contains("not an ancestor"));

        let merged_version = FakeServices {
            merged_version: "1.2.4".to_owned(),
            ..FakeServices::default()
        };
        assert!(
            finish(&merged_version)
                .unwrap_err()
                .contains("plugin version at the release tag")
        );

        let projected_version = FakeServices {
            projected_version: "1.2.4".to_owned(),
            ..FakeServices::default()
        };
        assert!(
            finish(&projected_version)
                .unwrap_err()
                .contains("projected plugin version")
        );

        let mutable = FakeServices {
            release: RefCell::new(state(7, false, false, false, "v1.2.3")),
            ..FakeServices::default()
        };
        assert!(resume(&mutable).unwrap_err().contains("must be immutable"));
    }

    #[test]
    fn failed_attestation_or_promotion_keeps_the_prior_latest() {
        for failure in ["attestation", "promote"] {
            let services = FakeServices {
                failure: Some(failure),
                ..FakeServices::default()
            };
            assert!(finish(&services).is_err());
            assert_eq!(
                services.latest.borrow().as_ref().map(ReleaseState::tag),
                Some("v1.2.2")
            );
        }
    }

    #[test]
    fn promotion_commands_are_idempotent_and_select_newest_publication() {
        let published = state(7, false, true, true, "v1.2.3");
        let services = FakeServices {
            release: RefCell::new(published.clone()),
            newest: Some(published),
            ..FakeServices::default()
        };
        let outcome = promote_with(&services, "1.2.3", Some("character-ai/larch"))
            .expect("specific promotion");
        assert!(!outcome.was_latest);
        assert!(outcome.cleared_prerelease);
        let plan = latest_plan(&services, "character-ai/larch").expect("plan");
        assert!(apply_latest_plan(&services, &plan).is_ok());
    }

    #[test]
    fn identity_inputs_fail_closed() {
        let services = FakeServices::default();
        assert!(promote_with(&services, "1.2", Some("character-ai/larch")).is_err());
        assert!(promote_with(&services, "1.2.3", Some("bad/repo/extra")).is_err());
        assert!(finish_with(&services, "1.2.3", "character-ai/larch", "0", SOURCE, false).is_err());
        assert!(finish_with(&services, "1.2.3", "character-ai/larch", "7", "bad", false).is_err());
    }

    #[test]
    fn finish_rejects_each_prepublication_boundary() {
        let wrong_origin = FakeServices {
            origin: "someone/else".to_owned(),
            ..FakeServices::default()
        };
        assert_eq!(
            finish(&wrong_origin),
            Err("origin repository does not match --repo".to_owned())
        );
        let open_pr = FakeServices {
            pr: ReleaseCandidatePullRequest {
                state: ReleaseCandidatePullRequestState::Open,
                head_oid: SOURCE.to_owned(),
                merge_commit_oid: None,
            },
            ..FakeServices::default()
        };
        assert!(finish(&open_pr).unwrap_err().contains("not merged"));
        let wrong_first_parent = FakeServices {
            tag_parents: vec![OTHER.to_owned(), PRIOR_PIN.to_owned()],
            ..FakeServices::default()
        };
        assert!(
            finish(&wrong_first_parent)
                .unwrap_err()
                .contains("not merged at the tagged commit")
        );
        let missing = FakeServices {
            release_missing: true,
            ..FakeServices::default()
        };
        assert_eq!(
            finish(&missing),
            Err("staged release is missing".to_owned())
        );
    }

    #[test]
    fn publication_identity_and_latest_postconditions_fail_closed() {
        let publish_identity = FakeServices {
            failure: Some("publish-identity"),
            ..FakeServices::default()
        };
        assert!(
            finish(&publish_identity)
                .unwrap_err()
                .contains("identity changed")
        );
        let postcondition = FakeServices {
            failure: Some("postcondition"),
            ..FakeServices::default()
        };
        assert!(
            finish(&postcondition)
                .unwrap_err()
                .contains("postcondition failed")
        );
    }

    #[test]
    fn promotion_validation_and_messages_cover_all_outcomes() {
        let missing = FakeServices {
            release_missing: true,
            ..FakeServices::default()
        };
        assert!(
            promote_with(&missing, "1.2.3", None)
                .unwrap_err()
                .contains("not found")
        );
        let draft = FakeServices::default();
        assert!(
            promote_with(&draft, "1.2.3", None)
                .unwrap_err()
                .contains("published and immutable")
        );
        let already_latest = PromoteOutcome {
            tag: "v1.2.3".to_owned(),
            was_latest: true,
            cleared_prerelease: false,
        };
        assert!(already_latest.message().contains("already the latest"));
        assert!(
            PromoteOutcome {
                cleared_prerelease: true,
                ..already_latest.clone()
            }
            .message()
            .contains("cleared pre-release")
        );
        assert!(
            PromoteOutcome {
                was_latest: false,
                ..already_latest
            }
            .message()
            .contains("Promoted")
        );
    }

    #[test]
    fn latest_promotion_supports_dry_run_idempotency_and_empty_repositories() {
        let published = state(7, false, true, false, "v1.2.3");
        let services = FakeServices {
            release: RefCell::new(published.clone()),
            newest: Some(published),
            ..FakeServices::default()
        };
        assert!(promote_latest_with(&services, "character-ai/larch", true).is_ok());
        assert!(!services.events.borrow().contains(&"promote"));
        assert!(promote_latest_with(&services, "character-ai/larch", false).is_ok());
        assert!(services.events.borrow().contains(&"promote"));
        let published = state(7, false, true, false, "v1.2.3");
        let already_latest = FakeServices {
            release: RefCell::new(published.clone()),
            latest: RefCell::new(Some(published.clone())),
            newest: Some(published),
            ..FakeServices::default()
        };
        assert!(promote_latest_with(&already_latest, "character-ai/larch", false).is_ok());
        assert!(!already_latest.events.borrow().contains(&"promote"));
        let empty = FakeServices {
            newest: None,
            ..FakeServices::default()
        };
        assert!(
            latest_plan(&empty, "character-ai/larch")
                .unwrap_err()
                .contains("No non-draft releases")
        );
    }

    #[test]
    fn production_request_inputs_are_fixed_and_locally_verifiable() {
        let request = release_common::main_fetch_request().expect("fixed fetch request");
        assert!(request.quiet);
        assert_eq!(
            request
                .refspec
                .as_ref()
                .and_then(|refspec| refspec.as_os_str().to_str()),
            Some("refs/heads/main:refs/remotes/origin/main")
        );
        let repository = GixRepository::discover(std::env::current_dir().expect("cwd"))
            .expect("test runs in repository");
        assert_eq!(
            release_common::is_ancestor(&repository, "HEAD", "HEAD"),
            Ok(true)
        );
        assert!(release_common::is_ancestor(&repository, "missing", "HEAD").is_err());
        let release = state(7, false, true, false, "v1.2.3");
        assert!(immutable_release_request(&release, SOURCE).is_ok());
        assert!(immutable_release_request(&release, "bad").is_err());
    }
}
