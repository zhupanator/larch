//! GitLab for [`larch_core::red_main`] (#10537): the pipelines of the default
//! branch, the issues, and the repair's merge request. The claim is a ref that
//! only Git can write, so the caller gives its store.

use super::{GitLabRunForge, failure, issue_parts, other, project, redact_issue_text_outbound};
use crate::github::{bare, checks_of, look_of, settled};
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
}

impl RepairForge for GitLabRepair<'_> {
    fn repository(&self) -> &str {
        self.project
    }

    fn add_to_issue<'a>(
        &'a self,
        number: u64,
        title: Option<&'a str>,
        more: &'a str,
    ) -> RunFuture<'a, ()> {
        let added = async move {
            let name = self.issue_name(number);
            let issue = self.one(number).await?;
            let issue = issue.ok_or_else(|| other(format!("{name} is gone")))?;
            let body = issue.description.unwrap_or_default();
            let is_full = body.len() + more.len() > MAX_BODY;
            let text = |text: &str| redact_issue_text_outbound(text).map_err(other);
            let update = super::GitLabIssueUpdate {
                title: title.map(text).transpose()?,
                description: (!is_full)
                    .then(|| text(&format!("{body}{more}")))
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
        };
        Box::pin(added)
    }

    /// Larch's workflows are GitHub's.
    fn runs(&self) -> RunFuture<'_, Vec<PushRun>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    fn scans(&self) -> RunFuture<'_, Vec<PushRun>> {
        self.runs()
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
            let look = self.look(number, None).await?;
            // In another branch it repairs nothing here.
            Ok(if look.is_ours {
                look.now
            } else {
                ChangeNow::Closed
            })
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

    /// GitLab knows no reason for a closed issue; the comment gives it.
    fn close_issue<'a>(&'a self, number: u64, _: bool, comment: &'a str) -> RunFuture<'a, ()> {
        Box::pin(self.close(number, comment))
    }

    fn checks<'a>(&'a self, beside: Option<&'a str>) -> RunFuture<'a, BranchState> {
        Box::pin(async move {
            let place = self.place().await?;
            let ci_at = |commit: String, branch: String| -> RunFuture<'a, _> {
                Box::pin(async move {
                    let at = (self.project, &*commit, &*branch);
                    self.forge.default_run(at, None, true, true).await
                })
            };
            checks::read(self.forge, self.project, &place.1, beside, ci_at).await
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

    fn check_log<'a>(&'a self, check: &'a Check) -> RunFuture<'a, Option<String>> {
        let log = checks::log_of(self.forge, self.project, check);
        Box::pin(log)
    }
}

impl LandForge for GitLabRepair<'_> {
    fn look(&self, number: u64, waited: Option<u64>) -> RunFuture<'_, Look> {
        Box::pin(async move {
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
        })
    }

    fn merge<'a>(&'a self, number: u64, head: &'a str) -> RunFuture<'a, Merge> {
        Box::pin(async move {
            let name = self.change_name(number);
            let (_, default_branch) = self.place().await?;
            let change = self.run_forge().read_change(&name).await?;
            // The next look says what has changed.
            if change.state != ChangeState::Open || change.base != default_branch {
                return Ok(Merge::Asked);
            }
            // GitLab counts no approval as owed while a rule is lifted, so none may
            // be when that is read.
            let settings = self.forge.value(&["projects", self.project]).await?;
            let is_lifted = || self.forge.live_lift(Some(&settings)).is_some();
            let was_lifted = is_lifted();
            let is_owed = self.run_forge().approval_owed(&name).await?;
            if was_lifted || is_lifted() {
                let why = "an approval rule of the project is lifted";
                return Ok(Merge::Refused(why.to_owned()));
            }
            if is_owed {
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
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::gitlab_run_forge_tests::{json_answer, stub_client};
    use super::*;
    use larch_core::{
        gitlab::GitLabLifecycleConfig,
        implement_epic::lift::live::LiftWatch,
        red_main::{
            claim::{Me, Skill, short_hash},
            enter::{Entry, enter, red_run},
        },
    };
    use larch_test_support::{HttpResponse, HttpResponseBuilder, IssueServiceStub, StubRequest};
    use serde_json::{Value, json};
    use std::{
        collections::BTreeSet,
        sync::{Arc, Mutex},
    };

    /// The record, and how many there were.
    static RECORD: Mutex<(Option<StoredClaim>, u64)> = Mutex::new((None, 0));
    const STORE: ClaimStore = ClaimStore {
        read: |url| {
            assert!(url.ends_with("/g/p.git"), "{url}");
            Ok(RECORD.lock().expect("record").0.clone())
        },
        write: |_, before, after| Ok(replace(&mut RECORD.lock().expect("record"), before, after)),
    };

    fn replace(
        (record, count): &mut (Option<StoredClaim>, u64),
        before: Option<&str>,
        after: Option<&str>,
    ) -> ClaimWrite {
        if record.as_ref().map(|own| own.commit.as_str()) != before {
            return ClaimWrite::Lost;
        }
        *count += 1;
        *record = after.map(|text| StoredClaim {
            commit: format!("{count:040x}"),
            text: text.to_owned(),
        });
        ClaimWrite::Written
    }

    /// The project: its commits, the newest first, each with its pipeline's
    /// status and jobs, and its issues.
    #[derive(Default)]
    struct Project {
        commits: Vec<(&'static str, Value)>,
        issues: Vec<Value>,
    }

    /// The commits are `1` to `n` from the oldest to the newest.
    fn sha(number: usize) -> String {
        format!("{number:040x}")
    }

    fn job(name: &str, status: &str, may_fail: bool) -> Value {
        json!({"id": 11, "name": name, "stage": "ci", "status": status, "allow_failure": may_fail,
            "failure_reason": "script_failure", "finished_at": "2026-01-02T00:00:00Z"})
    }

    fn answer(project: &mut Project, request: &StubRequest) -> HttpResponse {
        let (path, query) = request.path.split_once('?').unwrap_or((&request.path, ""));
        let rest = path.strip_prefix("/api/v4/projects/g%2Fp").unwrap_or(path);
        let count = project.commits.len();
        let of = |number: usize| project.commits.get(count.checked_sub(number)?);
        let pipeline = |number: usize| {
            of(number).map(|(status, _)| {
                json!({"id": number, "sha": sha(number), "ref": "main", "status": status,
                    "source": "push", "tag": false, "finished_at": "2026-01-02T00:01:00Z"})
            })
        };
        let parts: Vec<_> = rest.split('/').skip(1).collect();
        let is_post = request.method.as_str() == "POST";
        let body = match *parts.as_slice() {
            [""] | [] => Some(json!({"id": 42, "path_with_namespace": "g/p",
                "default_branch": "main", "merge_method": "merge"})),
            ["repository", "commits", at] => {
                let number = usize::from_str_radix(at, 16).unwrap_or(count);
                let parents = if number > 1 {
                    vec![sha(number - 1)]
                } else {
                    vec![]
                };
                Some(json!({"id": sha(number), "parent_ids": parents}))
            }
            ["pipelines"] => {
                let own = (1..=count).filter(|number| query.contains(&sha(*number)));
                Some(own.filter_map(pipeline).collect())
            }
            ["pipelines", id] => id.parse().ok().and_then(pipeline),
            ["pipelines", id, "jobs"] => {
                let id = id.parse().ok();
                id.and_then(of).map(|(_, jobs)| jobs.clone())
            }
            ["pipelines", _, "bridges"] => Some(json!([])),
            // A log that can't be read hides no failure.
            ["jobs", "12", "trace"] => return json_answer(502, &json!({})),
            ["jobs", _, "trace"] => {
                let trace = "test x::one ... FAILED\n".to_owned();
                let answer = HttpResponseBuilder::new(200).body(trace);
                return answer.build().expect("a trace");
            }
            ["issues"] if is_post => {
                let mut issue: Value = serde_json::from_slice(&request.body).expect("an issue");
                issue["iid"] = json!(project.issues.len() + 1);
                issue["id"] = json!(100 + project.issues.len());
                issue["state"] = json!("opened");
                issue["author"] = json!({"id": 7, "username": "larch"});
                issue["web_url"] = json!("https://gl/g/p/-/issues/1");
                issue["labels"] = json!([]);
                project.issues.push(issue.clone());
                return json_answer(201, &issue);
            }
            ["issues"] => Some(json!(project.issues)),
            ["issues", iid] => {
                let at = iid.parse::<usize>().ok();
                at.and_then(|at| project.issues.get(at - 1)).cloned()
            }
            ["merge_requests", "5"] => Some(json!({"id": 1005, "iid": 5, "project_id": 42,
                "title": "T", "state": "opened", "source_branch": "b", "target_branch": "main",
                "sha": sha(9), "detailed_merge_status": "mergeable", "web_url": "u"})),
            ["repository", "merge_base"] => Some(json!({"id": sha(1)})),
            ["repository", "branches", "main"] => Some(json!({"name": "main",
                "commit": {"id": sha(1)}})),
            ["merge_requests", "5", "approvals"] => Some(json!({"approvals_left": 0})),
            ["members", "all", "7"] => {
                Some(json!({"id": 7, "access_level": 40, "state": "active"}))
            }
            _ => None,
        };
        body.map_or_else(
            || json_answer(404, &json!({"message": format!("404 {rest}")})),
            |body| json_answer(200, &body),
        )
    }

    #[tokio::test]
    async fn the_pipelines_of_the_default_branch_lead_to_one_repair() {
        let project = Arc::new(Mutex::new(Project::default()));
        let own = Arc::clone(&project);
        let stub = IssueServiceStub::start_with_handler(move |request| {
            answer(&mut own.lock().expect("project"), request)
        })
        .expect("GitLab stub");
        let client = stub_client(stub.base_url()).await;
        let stop = crate::runtime::Cancellation::new();
        let forge = GitLabRunForge::new(&client, GitLabLifecycleConfig::default(), &stop);
        let repair = GitLabRepair::new(&forge, "g/p", STORE);
        let repair = &repair;
        let is_red = || async { red_run(repair, 1060).await.expect("an answer") };
        let ask = |name: &'static str| async move {
            let (token, incident) = (short_hash(name), short_hash(&format!("of {name}")));
            let me = Me {
                token: &token,
                skill: Skill::ImplementEpic,
                may_merge: true,
                owner_gone: false,
                incident: &incident,
                now: 1000,
            };
            let entered = enter(repair, &me, &|_| false, &mut BTreeSet::new()).await;
            entered.expect("an answer").entry
        };
        let failed = || async move {
            let state = repair.checks(None).await.expect("a state");
            let BranchState::Known(verdict) = state else {
                panic!("{state:?}")
            };
            let failed = verdict.failed.into_iter();
            let names: Vec<_> = failed.map(|own| own.name).collect();
            (names, verdict.ended)
        };
        let push = |status, jobs| {
            let mut project = project.lock().expect("project");
            project.commits.insert(0, (status, jobs));
        };
        // Without CI, while the first pipeline runs, and red only by a job that
        // may fail.
        push("", json!([]));
        assert_ne!(ask("a").await, Entry::Mine);
        push("running", json!([job("test", "running", false)]));
        assert_eq!(ask("a").await, Entry::Unknown);
        assert_eq!(is_red().await, None);
        push(
            "success",
            json!([job("test", "success", false), job("lint", "failed", true)]),
        );
        assert_eq!(ask("a").await, Entry::Green);
        push("failed", json!([job("test", "failed", false)]));
        assert_eq!(ask("a").await, Entry::Mine);
        assert_eq!(ask("b").await, Entry::Claimed);
        let red = sha(4);
        assert_eq!(is_red().await, Some(format!("commit {red}")));
        let issues = project.lock().expect("project").issues.clone();
        assert_eq!(issues.len(), 1);
        assert!(issues[0].to_string().contains("x::one"));
        // The same job may fail from now on, and the pipeline fails by itself.
        push("failed", json!([job("test", "failed", true)]));
        assert_eq!(failed().await, (vec!["run".to_owned()], 1_767_312_060));
        // The log of a required job can't be read.
        let mut unread = job("build", "failed", false);
        unread["id"] = json!(12);
        push("failed", json!([unread]));
        assert_eq!(failed().await.0, ["build"]);
        let url = format!("{}/g/p.git", stub.base_url());
        assert!((STORE.read)(&url).expect("a read").is_some());
    }

    #[tokio::test]
    async fn a_repair_merges_under_no_lift_of_another_change() {
        let project = Mutex::new(Project::default());
        let stub = IssueServiceStub::start_with_handler(move |request| {
            assert_eq!(request.method.as_str(), "GET", "{}", request.path);
            answer(&mut project.lock().expect("project"), request)
        })
        .expect("GitLab stub");
        let client = stub_client(stub.base_url()).await;
        let stop = crate::runtime::Cancellation::new();
        // A state that can't be read proves no approval rule restored.
        let folder = tempfile::tempdir().expect("a folder");
        let dir = folder.path().join("file");
        std::fs::write(&dir, "").expect("a file");
        let watch = LiftWatch {
            dir,
            holds: |_| false,
        };
        let forge = GitLabRunForge::new(&client, GitLabLifecycleConfig::default(), &stop)
            .with_lift_watch(watch);
        let repair = GitLabRepair::new(&forge, "g/p", STORE);
        let merge = repair.merge(5, &sha(9)).await.expect("an answer");
        let why = "an approval rule of the project is lifted";
        assert_eq!(merge, Merge::Refused(why.to_owned()));
    }
}
