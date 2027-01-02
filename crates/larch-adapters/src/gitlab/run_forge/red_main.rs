//! GitLab for [`larch_core::red_main`] (#10537): the pipelines of the default
//! branch, the issues, and the repair's merge request. The claim is a ref that
//! only Git can write, so the caller gives its store.

mod merged;

pub(super) use merged::SOURCES;

use super::{
    GitLabRunForge, failure, is_open_issue, issue_parts, other, project, redact_issue_text_outbound,
};
use crate::github::{bare, checks_of, look_of, settled};
use larch_core::{
    gitlab::GitLabIssue,
    implement_epic::{
        ci::Check,
        forge::{
            AccessTier, ChangeState, Failure, FailureKind, MergeMethod, Mergeability, RunForge,
            RunFuture,
        },
        landing::{MergeCall, leave_queue},
    },
    red_main::{
        checks,
        claim::{ClaimStore, ClaimWrite, Seen, StoredClaim},
        enter::{ChangeNow, Checked, FailedJobs, KnownIssue, PushRun, Reach, RepairForge, Retry},
        issue::{MARKER, MAX_BODY},
        land::{Checks, LandForge, Look, Merge, Stopped, refused},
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
                    open: is_open_issue(&issue.state, &self.issue_name(issue.iid))?,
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
        let name = self.issue_name(number);
        let Some(issue) = self.one(number).await? else {
            return Ok(());
        };
        if !is_open_issue(&issue.state, &name)? {
            return Ok(());
        }
        // A closed issue is done, so the comment comes first. An earlier try may
        // have left it there.
        let forge = self.run_forge();
        let comments = forge.comments(&name).await?;
        if !comments.iter().any(|own| own.body.contains(comment)) {
            forge.post_comment(&name, comment).await?;
        }
        let project = project(self.project)?;
        self.forge.reopen_or_close(&project, number, false).await?;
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

    /// GitLab has jobs of pipelines, which [`Self::checks`] reads.
    fn runs(&self) -> RunFuture<'_, Vec<PushRun>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    fn failed_jobs(&self, _: Seen) -> RunFuture<'_, FailedJobs> {
        Box::pin(std::future::ready(Ok(FailedJobs::default())))
    }

    fn log<'a>(&'a self, _: Seen, _: &'a [String]) -> RunFuture<'a, Option<String>> {
        Box::pin(std::future::ready(Ok(None)))
    }

    fn retry(&self, _: Seen) -> RunFuture<'_, Retry> {
        Box::pin(std::future::ready(Ok(Retry::Refused)))
    }

    fn retry_job<'a>(&'a self, job: &'a str) -> RunFuture<'a, Retry> {
        Box::pin(async move {
            self.run_forge().retry_job(self.project, job).await?;
            Ok(Retry::Started)
        })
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

    fn checks(&self, reach: Reach) -> RunFuture<'_, Checked> {
        Box::pin(self.merged_pipelines(reach))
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

    fn merge<'a>(
        &'a self,
        number: u64,
        head: &'a str,
        stopped: Stopped<'a>,
    ) -> RunFuture<'a, Merge> {
        Box::pin(async move {
            let name = self.change_name(number);
            let (_, default_branch) = self.place().await?;
            let change = self.run_forge().read_change(&name).await?;
            // The next look says what has changed.
            if change.state != ChangeState::Open || change.base != default_branch {
                return Ok(Merge::Asked);
            }
            // GitLab counts no approval as owed while a rule is lifted, so none may
            // be when that is read. A lift from another machine shows nowhere.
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
            if let Some(merge) = refused(stopped)? {
                return Ok(merge);
            }
            // The project's own method merges, whatever is asked for.
            let forge = self.run_forge();
            let answer = forge.merge(&name, head, MergeMethod::Merge, None).await;
            settled(forge, &name, head, MergeCall::Merge, answer).await
        })
    }

    fn leave_queue(&self, number: u64) -> RunFuture<'_, ()> {
        Box::pin(async move { leave_queue(self.run_forge(), &self.change_name(number)).await })
    }

    fn owes_approval(&self, number: u64) -> RunFuture<'_, bool> {
        Box::pin(async move {
            let name = self.change_name(number);
            self.run_forge().approval_owed(&name).await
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
            checks::BranchState,
            claim::{Me, Skill, short_hash},
            enter::{Entry, Reported, enter},
        },
    };
    use larch_test_support::{HttpResponse, HttpResponseBuilder, IssueServiceStub, StubRequest};
    use serde_json::{Value, json};
    use std::{
        collections::BTreeMap,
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
        /// By pipeline, what other providers report and which it starts.
        statuses: BTreeMap<u64, Value>,
        bridges: BTreeMap<u64, Value>,
        /// The status and the jobs of those that others start.
        children: BTreeMap<u64, (&'static str, Value)>,
        /// What started the newest pipeline, if no push did.
        source: Option<&'static str>,
        /// The branch's newest commit, if not that of the newest pipeline.
        head: Option<usize>,
        /// The commit of a pipeline that has another one's.
        shas: BTreeMap<usize, usize>,
        /// The branch's configuration, and what was asked for.
        lint: Option<Value>,
        asked: Vec<String>,
        comments: Vec<Value>,
        /// Issues can't be closed.
        is_stuck: bool,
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

    /// What no pipeline or issue says.
    fn fixed(project: &Project, parts: &[&str]) -> Option<Value> {
        match *parts {
            ["ci", "lint"] => project.lint.clone(),
            ["issues"] => Some(json!(project.issues)),
            ["repository", "branches", "main"] => {
                let head = project.head.unwrap_or(project.commits.len());
                (project.head != Some(0))
                    .then(|| json!({"name": "main", "commit": {"id": sha(head)}}))
            }
            ["merge_requests", "5"] => Some(json!({"id": 1005, "iid": 5, "project_id": 42,
                "title": "T", "state": "opened", "source_branch": "b", "target_branch": "main",
                "sha": sha(9), "detailed_merge_status": "mergeable", "web_url": "u"})),
            ["repository", "merge_base"] => Some(json!({"id": sha(1)})),
            ["merge_requests", "5", "approvals"] => Some(json!({"approvals_left": 0})),
            ["members", "all", "7"] => {
                Some(json!({"id": 7, "username": "larch", "access_level": 40, "state": "active"}))
            }
            _ => None,
        }
    }

    /// What is asked of the issues.
    fn issues(project: &mut Project, request: &StubRequest, parts: &[&str]) -> Option<Value> {
        let is_post = request.method.as_str() == "POST";
        match *parts {
            ["issues", _, "notes"] if is_post => {
                let mut note: Value = serde_json::from_slice(&request.body).expect("a note");
                note["id"] = json!(project.comments.len() + 1);
                note["author"] = json!({"id": 7, "username": "larch"});
                note["created_at"] = json!("2026-01-02T00:00:00Z");
                project.comments.push(note.clone());
                Some(note)
            }
            ["issues", _, "notes"] => Some(json!(project.comments)),
            ["issues", _] if request.method.as_str() == "PUT" && project.is_stuck => None,
            ["issues"] if is_post => {
                let mut issue: Value = serde_json::from_slice(&request.body).expect("an issue");
                issue["iid"] = json!(project.issues.len() + 1);
                issue["id"] = json!(100 + project.issues.len());
                issue["state"] = json!("opened");
                issue["author"] = json!({"id": 7, "username": "larch"});
                issue["web_url"] = json!("https://gl/g/p/-/issues/1");
                issue["labels"] = json!([]);
                project.issues.push(issue.clone());
                Some(issue)
            }
            ["issues", iid] => {
                let at = iid.parse::<usize>().ok();
                at.and_then(|at| project.issues.get(at - 1)).cloned()
            }
            _ => fixed(project, parts),
        }
    }

    fn answer(project: &mut Project, request: &StubRequest) -> HttpResponse {
        project.asked.push(request.path.clone());
        let (path, query) = request.path.split_once('?').unwrap_or((&request.path, ""));
        let rest = path.strip_prefix("/api/v4/projects/g%2Fp");
        let rest = rest.or_else(|| path.strip_prefix("/api/v4/projects/other%2Fplace"));
        let rest = rest
            .or_else(|| path.strip_prefix("/api/v4"))
            .unwrap_or(path);
        let count = project.commits.len();
        let of = |number: usize| project.commits.get(count.checked_sub(number)?);
        let source = |number| match project.source {
            Some(source) if number == count => source,
            _ => "push",
        };
        let child = |id: &str| project.children.get(&id.parse().ok()?);
        let pipeline = |number: usize| {
            let own = of(number).filter(|(status, _)| !status.is_empty());
            own.map(|(status, _)| {
                json!({"id": number, "sha": sha(*project.shas.get(&number).unwrap_or(&number)), "ref": "main", "status": status,
                    "source": source(number), "tag": false, "finished_at": "2026-01-02T00:01:00Z"})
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
                assert!(query.contains("ref=main"), "{query}");
                let all = (1..=count).rev().filter_map(pipeline);
                let is_asked = |own: &Value| {
                    let source = own["source"].as_str().unwrap_or_default();
                    query.contains(&format!("source={source}"))
                };
                Some(all.filter(is_asked).collect())
            }
            // The project 99, another one, which only some may see.
            ["projects", "99"]
                if !project
                    .bridges
                    .values()
                    .any(|own| own.to_string().contains("starts-503")) =>
            {
                Some(json!({"id": 99, "path_with_namespace": "other/place",
                    "default_branch": "main", "merge_method": "merge"}))
            }
            ["pipelines", id] if let Some((status, _)) = child(id) => {
                Some(json!({"id": id.parse::<u64>().ok(), "sha": sha(1), "status": status}))
            }
            ["pipelines", id, "jobs"] if let Some((_, jobs)) = child(id) => Some(jobs.clone()),
            ["pipelines", id] => id.parse().ok().and_then(pipeline),
            ["pipelines", id, "jobs"] => {
                let all = id.parse().ok().and_then(of).map(|(_, jobs)| jobs.clone());
                let is_shown = |own: &Value| {
                    query.contains("include_retried=true") || own["retried"] != json!(true)
                };
                let all = all.as_ref().and_then(Value::as_array);
                all.map(|all| all.iter().filter(|own| is_shown(own)).cloned().collect())
            }
            ["jobs", id, "retry"] if is_post => {
                let mut again = job("test", "pending", false);
                again["id"] = json!(id.parse::<u64>().map(|id| id + 100).ok());
                Some(again)
            }
            ["pipelines", id, "bridges"] => {
                let own = id.parse().ok().and_then(|id: u64| project.bridges.get(&id));
                Some(own.cloned().unwrap_or_else(|| json!([])))
            }
            ["repository", "commits", _, "statuses"] => {
                let id = query
                    .split('&')
                    .find_map(|own| own.strip_prefix("pipeline_id="));
                let own = id.and_then(|id| project.statuses.get(&id.parse().ok()?));
                Some(own.cloned().unwrap_or_else(|| json!([])))
            }
            // A log that can't be read hides no failure.
            ["jobs", "12", "trace"] => return json_answer(502, &json!({})),
            ["jobs", id, "trace"] => {
                // The runner failed job 21 before its script.
                let trace = if id == "21" {
                    "section_start:1:prepare_executor\r\nERROR: Job failed (system failure): no pod\n"
                } else {
                    "test x::one ... FAILED\n"
                };
                let trace = trace.to_owned();
                let answer = HttpResponseBuilder::new(200).body(trace);
                return answer.build().expect("a trace");
            }
            ["issues", ..] => issues(project, request, &parts),
            _ => fixed(project, &parts),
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
        let ask = |name: &'static str| async move {
            let (token, incident) = (short_hash(name), short_hash(&format!("of {name}")));
            let me = Me {
                token: &token,
                skill: Skill::ImplementEpic,
                may_merge: true,
                owner_gone: false,
                waits: false,
                incident: &incident,
                now: 1000,
            };
            let entered = enter(repair, &me, &|_| false, &mut Reported::new()).await;
            entered.expect("an answer").entry
        };
        let failed = || async move {
            let state = repair.checks(Reach::Newest).await.expect("a state").state;
            let BranchState::Known(verdict) = state else {
                panic!("{state:?}")
            };
            let failed = verdict.failed.into_iter();
            let names: Vec<_> = failed.map(|own| own.check.name).collect();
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
        push(
            "success",
            json!([job("test", "success", false), job("lint", "failed", true)]),
        );
        assert_eq!(ask("a").await, Entry::Green);
        push("failed", json!([job("test", "failed", false)]));
        assert_eq!(ask("a").await, Entry::Mine);
        assert_eq!(ask("b").await, Entry::Claimed);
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

    /// What a merge starts is red by whichever name, pipeline or provider.
    #[tokio::test]
    async fn all_that_a_push_starts_counts_and_nothing_else_does() {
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
        let look = || async {
            let checked = repair.checks(Reach::Newest).await.expect("a state");
            let failed = match checked.state {
                BranchState::Known(verdict) => verdict.failed,
                state => panic!("{state:?}"),
            };
            let names = failed
                .iter()
                .map(|own| own.check.label())
                .collect::<Vec<_>>();
            (names, checked.unread)
        };
        let change = |change: &dyn Fn(&mut Project)| change(&mut project.lock().expect("project"));
        let bridge = |id: u64, child: u64, home: u64, may_fail: bool| {
            json!({"id": id, "name": format!("starts-{child}"), "stage": "ci",
                "status": "success", "allow_failure": may_fail,
                "downstream_pipeline": {"id": child, "project_id": home, "status": "failed"}})
        };
        change(&|own| {
            own.commits = vec![("success", json!([job("test", "success", false)]))];
        });
        change(&|own| own.asked.clear());
        assert_eq!(look().await, (vec![], None));
        // What a look at a green branch costs, with one pipeline.
        change(&|own| assert_eq!(own.asked.len(), 7, "{:#?}", own.asked));
        // Another provider's status, beside the pipeline's own job.
        change(&|own| {
            let status = |id, name, status, may_fail| {
                json!({"id": id, "name": name, "status": status, "allow_failure": may_fail,
                    "finished_at": "2026-01-02T00:00:00Z"})
            };
            let all = json!([
                status(11, "test", "success", false),
                status(90, "deploy", "failed", false),
                status(91, "advice", "failed", true)
            ]);
            own.statuses.insert(1, all);
        });
        assert_eq!(look().await, (vec!["status/deploy".to_owned()], None));
        // A pipeline that this one starts and doesn't wait for, and one in a
        // project that this account can't see.
        change(&|own| {
            own.statuses.clear();
            own.bridges.insert(
                1,
                json!([
                    bridge(20, 501, 42, false),
                    bridge(21, 502, 42, true),
                    bridge(22, 503, 99, false)
                ]),
            );
            own.children.insert(
                501,
                (
                    "failed",
                    json!([job("unit", "failed", false), job("lint", "failed", true)]),
                ),
            );
            own.children
                .insert(502, ("failed", json!([job("may", "failed", false)])));
        });
        let (failed, unread) = look().await;
        assert_eq!(failed, ["starts-501/ci/unit"]);
        assert!(unread.expect("unread").contains("starts-503"));
        // What a schedule or a person started says nothing.
        change(&|own| {
            own.bridges.clear();
            own.commits
                .insert(0, ("failed", json!([job("nightly", "failed", false)])));
            own.source = Some("schedule");
        });
        assert_eq!(look().await, (vec![], None));
        change(&|own| own.source = Some("push"));
        assert_eq!(look().await.0, ["ci/nightly"]);
    }

    /// Run `$body` with a project and its repair.
    macro_rules! with_project {
        (|$change:ident, $repair:ident, $project:ident| $body:expr) => {{
            let project = Arc::new(Mutex::new(Project::default()));
            let own = Arc::clone(&project);
            let stub = IssueServiceStub::start_with_handler(move |request| {
                answer(&mut own.lock().expect("project"), request)
            })
            .expect("GitLab stub");
            let client = stub_client(stub.base_url()).await;
            let stop = crate::runtime::Cancellation::new();
            let forge = GitLabRunForge::new(&client, GitLabLifecycleConfig::default(), &stop);
            let $repair = GitLabRepair::new(&forge, "g/p", STORE);
            let $project = &project;
            let $change =
                |change: &dyn Fn(&mut Project)| change(&mut $project.lock().expect("project"));
            $body
        }};
    }

    /// #10690: larch's own issue in a state that larch doesn't know is unread.
    #[tokio::test]
    async fn an_issue_in_an_unknown_state_is_neither_open_nor_closed() {
        with_project!(|change, repair, _project| {
            change(&|own| {
                own.issues
                    .push(json!({"id": 100, "iid": 1, "project_id": 42, "title": "T",
                    "description": format!("{MARKER}1 -->"), "state": "odd", "labels": [],
                    "author": {"id": 7, "username": "larch"}, "web_url": "u"}));
            });
            let read = repair.issue(1).await.expect_err("its state");
            let closed = repair.close_issue(1, true, "why").await;
            for why in [read, closed.expect_err("its state")] {
                assert!(why.detail.contains("g/p#1"), "{why}");
                assert!(why.detail.contains("odd"), "{why}");
            }
        });
    }

    /// A try that ends between the two leaves the comment, and the next one closes
    /// the issue without another.
    #[tokio::test]
    async fn an_issue_is_closed_after_its_comment() {
        with_project!(|change, repair, project| {
            change(&|own| {
                own.is_stuck = true;
                own.issues
                    .push(json!({"id": 100, "iid": 1, "project_id": 42, "title": "T",
                    "description": "D", "state": "opened", "labels": [],
                    "author": {"id": 7, "username": "larch"}, "web_url": "u"}));
            });
            assert!(repair.close_issue(1, true, "Repaired by x").await.is_err());
            let count = || project.lock().expect("project").comments.len();
            assert_eq!(count(), 1);
            change(&|own| own.is_stuck = false);
            repair
                .close_issue(1, true, "Repaired by x")
                .await
                .expect("closed");
            assert_eq!(count(), 1);
        });
    }

    #[tokio::test]
    async fn a_job_that_gitlab_itself_failed_is_run_again_once() {
        with_project!(|change, repair, project| {
            let broken = |id: u64, is_old: bool| {
                let mut own = job("test", "failed", false);
                own["failure_reason"] = json!("runner_system_failure");
                own["id"] = json!(id);
                own["retried"] = json!(is_old);
                own
            };
            let read = || async { repair.checks(Reach::Newest).await.expect("a state") };
            change(&|own| own.commits = vec![("failed", json!([broken(21, false)]))]);
            let first = read().await;
            assert_eq!((first.broken, first.unread), (vec!["21".to_owned()], None));
            assert_eq!(repair.retry_job("21").await, Ok(Retry::Started));
            let asked = project.lock().expect("project").asked.clone();
            assert!(asked.last().expect("a retry").ends_with("/jobs/21/retry"));
            // A newer commit has a result.
            change(&|own| own.commits.insert(0, ("success", one("test", "success"))));
            assert_eq!(read().await.broken, [""; 0]);
            let both = json!([broken(21, false), broken(20, true)]);
            change(&|own| own.commits = vec![("failed", both.clone())]);
            let second = read().await;
            assert_eq!(second.broken, [""; 0]);
            assert!(second.unread.expect("told").contains("twice"));
        });
    }

    /// What failed, and what is unread. `None` for a branch that is open.
    async fn seen(repair: &GitLabRepair<'_>) -> (Option<Vec<String>>, Option<String>) {
        let checked = repair.checks(Reach::Newest).await.expect("a state");
        let failed = match checked.state {
            BranchState::Known(verdict) => {
                let failed = verdict.failed.iter();
                Some(failed.map(|own| own.check.label()).collect())
            }
            _ => None,
        };
        (failed, checked.unread)
    }

    fn starts(name: &str, (child, home): (u64, u64), status: &str) -> Value {
        json!({"id": 20 + child, "name": name, "stage": "ci", "status": "success",
            "downstream_pipeline": {"id": child, "project_id": home, "status": status}})
    }

    fn one(name: &str, status: &str) -> Value {
        json!([job(name, status, false)])
    }

    #[tokio::test]
    async fn each_pipeline_of_a_commit_counts_by_its_place() {
        with_project!(|change, repair, _project| {
            let red = Some(vec!["ci/test".to_owned()]);
            for (new, old, failed) in [
                ("success", "failed", Some(vec![])),
                ("failed", "success", red.clone()),
                ("running", "failed", red.clone()),
            ] {
                change(&|own| {
                    own.commits = vec![(new, one("test", new)), (old, one("test", old))];
                    own.shas.insert(2, 1);
                    own.head = Some(1);
                });
                assert_eq!(seen(&repair).await, (failed, None), "{new} {old}");
            }
        });
    }

    #[tokio::test]
    async fn a_failed_pipeline_that_an_older_good_one_started_is_seen() {
        with_project!(|change, repair, _project| {
            change(&|own| {
                own.commits = vec![("success", one("test", "success")); 5];
                let deploy = json!([starts("deploy", (501, 42), "failed")]);
                own.bridges.insert(1, deploy);
                own.children.insert(501, ("failed", one("ship", "failed")));
                own.lint = Some(json!({"valid": true, "jobs": [{"name": "deploy"}]}));
            });
            let red = vec!["deploy/ci/ship".to_owned()];
            assert_eq!(seen(&repair).await, (Some(red.clone()), None));
            // Another job of it still runs.
            change(&|own| {
                let jobs = json!([job("ship", "failed", false), job("slow", "running", false)]);
                own.bridges
                    .insert(1, json!([starts("deploy", (501, 42), "running")]));
                own.children.insert(501, ("running", jobs));
            });
            assert_eq!(seen(&repair).await, (Some(red), None));
            // A newer one that did it again and passed.
            change(&|own| {
                let deploy = json!([starts("deploy", (502, 42), "success")]);
                own.bridges.insert(4, deploy);
                let jobs = json!([job("ship", "success", false), job("slow", "success", false)]);
                own.children.insert(502, ("success", jobs));
            });
            assert_eq!(seen(&repair).await, (Some(vec![]), None));
        });
    }

    #[tokio::test]
    async fn a_list_of_pipelines_that_is_cut_is_told() {
        with_project!(|change, repair, _project| {
            for (count, is_cut) in [(49, false), (50, true)] {
                change(&|own| {
                    own.commits = vec![("success", one("test", "success")); count];
                    own.shas = (1..=count).map(|at| (at, 1)).collect();
                });
                let (_, unread) = seen(&repair).await;
                assert_eq!(unread.is_some(), is_cut, "{count} {unread:?}");
            }
            // All of the newest commits are there.
            change(&|own| own.shas = (1..=40).map(|at| (at, 1)).collect());
            assert_eq!(seen(&repair).await.1, None);
        });
    }

    #[tokio::test]
    async fn pipelines_that_start_each_other_without_end_are_told() {
        with_project!(|change, repair, _project| {
            change(&|own| {
                own.commits = vec![("success", one("test", "success"))];
                // Two that start each other are read once each.
                own.bridges
                    .insert(1, json!([starts("one", (501, 42), "success")]));
                own.bridges
                    .insert(501, json!([starts("two", (502, 42), "failed")]));
                own.bridges
                    .insert(502, json!([starts("one", (501, 42), "success")]));
                own.children.insert(501, ("success", json!([])));
                own.children.insert(502, ("failed", one("deep", "failed")));
            });
            let deep = Some(vec!["one/two/ci/deep".to_owned()]);
            assert_eq!(seen(&repair).await, (deep, None));
            change(&|own| {
                let all = (501..=560).map(|id| starts(&format!("n{id}"), (id, 42), "success"));
                own.bridges = [(1, all.collect())].into();
                let good = (501..=560).map(|id| (id, ("success", one("unit", "success"))));
                own.children = good.collect();
            });
            let (failed, unread) = seen(&repair).await;
            assert_eq!(failed, Some(vec![]));
            assert!(unread.expect("unread").starts_with("only 50"));
        });
    }

    #[tokio::test]
    async fn a_job_that_the_branch_has_no_more_is_not_red() {
        with_project!(|change, repair, _project| {
            change(&|own| {
                own.commits = vec![
                    ("success", one("test", "success")),
                    ("failed", one("old: [a, b]", "failed")),
                ];
            });
            let red = Some(vec!["ci/old:_[a,_b]".to_owned()]);
            // Its configuration can't be read, or has the job still.
            let (failed, unread) = seen(&repair).await;
            assert_eq!(failed, red);
            assert!(unread.expect("unread").contains("CI configuration"));
            let jobs = |names: &[&str], valid: bool| {
                let jobs = names
                    .iter()
                    .map(|name| json!({"name": name, "stage": "ci"}));
                Some(json!({"valid": valid, "jobs": jobs.collect::<Vec<_>>()}))
            };
            for (lint, failed, is_told) in [
                (jobs(&["test", "old"], true), red.clone(), false),
                (jobs(&["test"], false), red.clone(), true),
                (jobs(&[], true), red.clone(), true),
                (jobs(&["test"], true), Some(vec![]), false),
            ] {
                change(&|own| own.lint.clone_from(&lint));
                let (own, unread) = seen(&repair).await;
                assert_eq!((own, unread.is_some()), (failed, is_told), "{lint:?}");
            }
            // The branch itself can't be read.
            change(&|own| own.head = Some(0));
            let (own, unread) = seen(&repair).await;
            assert_eq!((own, unread.is_some()), (red.clone(), true));
            // What removed it started no pipeline.
            change(&|own| {
                own.commits.remove(0);
                own.head = Some(2);
            });
            assert_eq!(seen(&repair).await, (Some(vec![]), None));
            // That of the head shows what the branch has, whatever the lint says.
            change(&|own| own.head = None);
            assert_eq!(seen(&repair).await, (red, None));
            // A stage may be called like what another provider reports.
            change(&|own| {
                let mut old = job("old", "failed", false);
                old["stage"] = json!("status");
                own.commits = vec![("failed", json!([old]))];
                own.head = Some(2);
            });
            assert_eq!(seen(&repair).await, (Some(vec![]), None));
        });
    }

    /// Another project's jobs may be private, and the claim and the issue are not.
    #[tokio::test]
    async fn what_another_project_calls_its_jobs_is_told_to_nobody() {
        static KEPT: Mutex<(Option<StoredClaim>, u64)> = Mutex::new((None, 0));
        with_project!(|change, repair, project| {
            let mut repair = repair;
            repair.claims = ClaimStore {
                read: |_| Ok(KEPT.lock().expect("record").0.clone()),
                write: |_, before, after| {
                    Ok(replace(&mut KEPT.lock().expect("record"), before, after))
                },
            };
            let push = |status: &'static str, child: u64| {
                change(&|own| {
                    own.commits.insert(0, ("success", one("test", "success")));
                    let number = own.commits.len() as u64;
                    let bridge = json!([starts("deploy", (child, 99), status)]);
                    own.bridges.insert(number, bridge);
                    let nested = json!([starts("hush-bridge", (child + 1, 99), status)]);
                    own.bridges.insert(child, nested);
                    own.children
                        .insert(child, (status, one("hush-job", status)));
                    own.children
                        .insert(child + 1, (status, one("hush-inner", status)));
                });
            };
            push("failed", 501);
            let token = short_hash("one");
            let me = Me {
                token: &token,
                skill: Skill::ImplementEpic,
                may_merge: true,
                owner_gone: false,
                waits: false,
                incident: &token,
                now: 1000,
            };
            let entered = enter(&repair, &me, &|_| false, &mut Reported::new()).await;
            assert_eq!(entered.expect("an answer").entry, Entry::Mine);
            let claim = KEPT.lock().expect("record").0.clone().expect("a claim");
            let issues = project.lock().expect("project").issues.clone();
            assert_eq!(issues.len(), 1);
            for text in [&claim.text, &issues[0].to_string()] {
                assert!(text.contains("deploy/"), "{text}");
                for hidden in ["hush", "other/place"] {
                    assert!(!text.contains(hidden), "{text}");
                }
            }
            // The same job of the next one still shows that it is over.
            push("success", 601);
            assert_eq!(seen(&repair).await, (Some(vec![]), None));
        });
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
        let merge = repair
            .merge(5, &sha(9), &|| Ok(None))
            .await
            .expect("an answer");
        let why = "an approval rule of the project is lifted";
        assert_eq!(merge, Merge::Refused(why.to_owned()));
    }
}
