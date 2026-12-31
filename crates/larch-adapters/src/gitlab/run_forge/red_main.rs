//! GitLab for [`larch_core::red_main`] (#10537): the pipelines of the default
//! branch, the issues, and the repair's merge request. The claim is a ref that
//! only Git can write, so the caller gives its store.

use super::{GitLabRunForge, failure, issue_parts, other, project, redact_issue_text_outbound};
use crate::github::run_forge::red_main::landing::{bare, checks_of, look_of, settled};
use larch_core::{
    gitlab::{GitLabIssue, GitLabState},
    implement_epic::{
        ci::Check,
        forge::{
            AccessTier, ChangeState, Failure, FailureKind, MergeMethod, Mergeability, RunForge,
            RunFuture,
        },
        landing::MergeCall,
    },
    red_main::{
        checks::{self, BranchState},
        claim::{ClaimStore, ClaimWrite, Seen, StoredClaim},
        enter::{ChangeNow, FailedJob, KnownIssue, PushRun, RepairForge, Retry},
        issue::{MARKER, MAX_BODY},
        land::{Checks, LandForge, Look, Merge},
    },
};

/// How many of the newest issues are looked at, beside all open ones.
const NEWEST_ISSUES: usize = 100;

/// One GitLab project whose default branch is repaired.
pub struct GitLabRepair<'a> {
    forge: &'a GitLabRunForge<'a>,
    project: &'a str,
    claims: ClaimStore,
}

impl<'a> GitLabRepair<'a> {
    #[must_use]
    pub const fn new(forge: &'a GitLabRunForge<'a>, project: &'a str, claims: ClaimStore) -> Self {
        Self {
            forge,
            project,
            claims,
        }
    }

    fn run_forge(&self) -> &dyn RunForge {
        self.forge
    }

    fn issue_name(&self, number: u64) -> String {
        format!("{}#{number}", self.project)
    }

    fn change_name(&self, number: u64) -> String {
        format!("{}!{number}", self.project)
    }

    /// The address of the project's repository, and its default branch.
    async fn place(&self) -> Result<(String, String), Failure> {
        let settings = self.run_forge().settings(self.project).await?;
        Ok((settings.clone_url, settings.default_branch))
    }

    /// Those of `issues` that are larch's, by somebody who may write to the
    /// project. Anybody can write the marker into a public one.
    async fn known(&self, issues: Vec<GitLabIssue>) -> Result<Vec<KnownIssue>, Failure> {
        let mut known: Vec<KnownIssue> = Vec::new();
        for issue in issues {
            let body = issue.description.unwrap_or_default();
            let is_new = known.iter().all(|own| own.number != issue.iid);
            let Some(author) = issue.author.filter(|_| is_new && body.starts_with(MARKER)) else {
                continue;
            };
            let author = super::account(&author);
            let access = self.run_forge().access_level(self.project, &author).await?;
            if access >= AccessTier::Write {
                known.push(KnownIssue {
                    number: issue.iid,
                    open: issue.state != GitLabState::Closed,
                    body,
                });
            }
        }
        Ok(known)
    }

    async fn newest(&self) -> Result<Vec<GitLabIssue>, Failure> {
        let project = project(self.project)?;
        let (client, stop) = (self.forge.client, self.forge.cancellation);
        let page = client.recent_issues(&project, NEWEST_ISSUES, stop).await;
        Ok(page.map_err(|error| failure(&error))?.issues)
    }

    async fn one(&self, number: u64) -> Result<Option<GitLabIssue>, Failure> {
        let project = project(self.project)?;
        let (client, stop) = (self.forge.client, self.forge.cancellation);
        match client
            .issue(&project, number, stop)
            .await
            .map_err(|error| failure(&error))
        {
            Ok(issue) => Ok(Some(issue)),
            Err(error) if error.kind == FailureKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn add(&self, number: u64, title: Option<&str>, more: &str) -> Result<(), Failure> {
        let name = self.issue_name(number);
        let issue = self.one(number).await?;
        let issue = issue.ok_or_else(|| other(format!("{name} is gone")))?;
        let body = issue.description.unwrap_or_default();
        let is_full = body.len() + more.len() > MAX_BODY;
        let text = |text: &str| redact_issue_text_outbound(text).map_err(other);
        let update = super::GitLabIssueUpdate {
            title: title.map(text).transpose()?,
            description: Some(format!("{body}{more}"))
                .filter(|_| !is_full)
                .map(|body| text(&body))
                .transpose()?,
            add_labels: Vec::new(),
            remove_labels: Vec::new(),
            state_event: None,
        };
        if update.title.is_some() || update.description.is_some() {
            let project = project(self.project)?;
            let (client, stop) = (self.forge.client, self.forge.cancellation);
            let updated = client.update_issue(&project, number, &update, stop).await;
            updated.map_err(|error| failure(&error))?;
        }
        if is_full {
            self.run_forge().post_comment(&name, more).await?;
        }
        Ok(())
    }

    async fn close(&self, number: u64, comment: &str) -> Result<(), Failure> {
        let issue = self.one(number).await?;
        if issue.is_none_or(|issue| issue.state == GitLabState::Closed) {
            return Ok(());
        }
        let project = project(self.project)?;
        self.forge.reopen_or_close(&project, number, false).await?;
        let name = self.issue_name(number);
        self.run_forge().post_comment(&name, comment).await?;
        Ok(())
    }

    async fn read_look(&self, number: u64, waited: Option<u64>) -> Result<Look, Failure> {
        let (_, default_branch) = self.place().await?;
        let name = self.change_name(number);
        let change = self.run_forge().read_change(&name).await?;
        let is_open = waited.is_some() && change.state == ChangeState::Open;
        let is_queued = is_open && self.run_forge().queued(&name).await?;
        let checks = if is_open {
            let gate = self.run_forge().gating_ci(&name, &change.head).await?;
            // The default branch has CI, so a head without a pipeline waits for one.
            if bare(&gate).is_some() {
                Checks::Waiting
            } else {
                checks_of(gate)
            }
        } else {
            Checks::Waiting
        };
        look_of(change, self.project, &default_branch, is_queued, checks)
    }

    async fn merge_at(&self, number: u64, head: &str) -> Result<Merge, Failure> {
        let name = self.change_name(number);
        let (_, default_branch) = self.place().await?;
        let change = self.run_forge().read_change(&name).await?;
        // The next look says what has changed.
        if change.state != ChangeState::Open || change.base != default_branch {
            return Ok(Merge::Asked);
        }
        if self.run_forge().approval_owed(&name).await? {
            return Ok(Merge::Refused("a review is required".to_owned()));
        }
        if change.mergeable != Mergeability::Clean {
            let why = "GitLab doesn't allow the merge yet";
            return Ok(Merge::Refused(why.to_owned()));
        }
        // The project's own method merges, whatever is asked for.
        let forge = self.run_forge();
        let answer = forge.merge(&name, head, MergeMethod::Merge, None).await;
        settled(forge, &name, head, MergeCall::Merge, answer).await
    }
}

impl RepairForge for GitLabRepair<'_> {
    fn repository(&self) -> &str {
        self.project
    }

    /// Larch's workflows are GitHub's.
    fn runs(&self) -> RunFuture<'_, Vec<PushRun>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    fn scans(&self) -> RunFuture<'_, Vec<PushRun>> {
        self.runs()
    }

    fn checks<'a>(&'a self, beside: Option<&'a str>) -> RunFuture<'a, BranchState> {
        Box::pin(async move {
            let (_, branch) = self.place().await?;
            checks::read(self.forge, self.project, &branch, beside).await
        })
    }

    fn check_log<'a>(&'a self, check: &'a Check) -> RunFuture<'a, Option<String>> {
        Box::pin(async move {
            // A pipeline as a whole has no log.
            if check.job.parse::<u64>().is_err() {
                return Ok(None);
            }
            let log = self.run_forge().job_log(self.project, &check.job).await;
            Ok(log.unwrap_or_default())
        })
    }

    fn failed_jobs(&self, _: Seen) -> RunFuture<'_, Vec<FailedJob>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    fn log<'a>(&'a self, _: Seen, _: &'a [String]) -> RunFuture<'a, Option<String>> {
        Box::pin(std::future::ready(Ok(None)))
    }

    fn retry(&self, _: Seen) -> RunFuture<'_, Retry> {
        Box::pin(std::future::ready(Ok(Retry::Refused)))
    }

    fn change(&self, number: u64) -> RunFuture<'_, ChangeNow> {
        Box::pin(async move {
            let look = self.read_look(number, None).await?;
            // In another branch it repairs nothing here.
            let is_ours = look.is_ours;
            Ok(Some(look.now)
                .filter(|_| is_ours)
                .unwrap_or(ChangeNow::Closed))
        })
    }

    fn contains<'a>(&'a self, commit: &'a str, contained: &'a str) -> RunFuture<'a, bool> {
        Box::pin(async move {
            let project = project(self.project)?;
            let (client, stop) = (self.forge.client, self.forge.cancellation);
            let base = client.merge_base(&project, commit, contained, stop).await;
            let base = base.map_err(|error| failure(&error))?;
            Ok(base.is_some_and(|base| base == contained))
        })
    }

    fn read_claim(&self) -> RunFuture<'_, Option<StoredClaim>> {
        Box::pin(async move { (self.claims.read)(&self.place().await?.0) })
    }

    fn write_claim<'a>(
        &'a self,
        before: Option<&'a str>,
        after: Option<&'a str>,
        _: &'a str,
    ) -> RunFuture<'a, ClaimWrite> {
        Box::pin(async move { (self.claims.write)(&self.place().await?.0, before, after) })
    }

    fn issues(&self) -> RunFuture<'_, Vec<KnownIssue>> {
        Box::pin(async move {
            let mut issues = self.forge.walked_open_issues(self.project).await?;
            issues.extend(self.newest().await?);
            self.known(issues).await
        })
    }

    fn newest_issues(&self) -> RunFuture<'_, Vec<KnownIssue>> {
        Box::pin(async move { self.known(self.newest().await?).await })
    }

    fn issue(&self, number: u64) -> RunFuture<'_, Option<KnownIssue>> {
        Box::pin(async move {
            let issue = self.one(number).await?;
            Ok(self.known(issue.into_iter().collect()).await?.pop())
        })
    }

    fn create_issue<'a>(&'a self, title: &'a str, body: &'a str) -> RunFuture<'a, u64> {
        Box::pin(async move {
            let forge = self.run_forge();
            let created = forge.create_issue(self.project, title, body, &[]).await?;
            Ok(issue_parts(&created)?.1)
        })
    }

    fn add_to_issue<'a>(
        &'a self,
        number: u64,
        title: Option<&'a str>,
        more: &'a str,
    ) -> RunFuture<'a, ()> {
        Box::pin(self.add(number, title, more))
    }

    /// GitLab knows no reason for a closed issue; the comment gives it.
    fn close_issue<'a>(&'a self, number: u64, _: bool, comment: &'a str) -> RunFuture<'a, ()> {
        Box::pin(self.close(number, comment))
    }
}

impl LandForge for GitLabRepair<'_> {
    fn look(&self, number: u64, waited: Option<u64>) -> RunFuture<'_, Look> {
        Box::pin(self.read_look(number, waited))
    }

    fn merge<'a>(&'a self, number: u64, head: &'a str) -> RunFuture<'a, Merge> {
        Box::pin(self.merge_at(number, head))
    }
}
