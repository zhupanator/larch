//! GitHub for [`larch_core::red_main::enter`] (#10291).

pub mod landing;

use super::{
    AUTHORIZATION, Conclusion, GitHubRunForge, Method, encode_path_segment, failure, job_entry,
    parts, repository, route, text,
};
use crate::github::issue_mutation::IssueMutationOwner;
use larch_core::{
    GitHubActionsErrorKind, GitHubCloseReason, GitHubIssueState, GitHubRepositoryRef, WorkflowRun,
    implement_epic::{
        ci::{Check, CheckState},
        forge::{AccessTier, Failure, FailureKind, RunFuture},
    },
    red_main::{
        SCAN, WORKFLOWS, Workflow,
        checks::{self, BranchState},
        claim::{ClaimWrite, Seen, StoredClaim},
        enter::{ChangeNow, FailedJob, KnownIssue, PushRun, RepairForge, Retry},
        issue::{MARKER, MAX_BODY},
    },
    render_failed_job_log,
};
use serde_json::Value;
use std::{collections::BTreeMap, sync::Mutex};

/// How long the failure of a run is reported after main turned green.
const RECENT_SECONDS: i64 = 24 * 60 * 60;
/// How many pages of 100 closed issues are read, the last changed first.
const CLOSED_PAGES: usize = 3;

/// One repository on GitHub.
pub struct GitHubRepair<'a> {
    forge: &'a GitHubRunForge<'a>,
    project: &'a str,
    /// In seconds since 1970.
    now: i64,
    /// Whether an account, by its id, may write to the repository.
    writers: Mutex<BTreeMap<String, bool>>,
}

impl<'a> GitHubRepair<'a> {
    #[must_use]
    pub const fn new(forge: &'a GitHubRunForge<'a>, project: &'a str, now: i64) -> Self {
        Self {
            forge,
            project,
            now,
            writers: Mutex::new(BTreeMap::new()),
        }
    }

    fn issue_name(&self, number: u64) -> String {
        format!("{}#{number}", self.project)
    }

    async fn default_branch(&self) -> Result<(GitHubRepositoryRef, String), Failure> {
        let (repository, value) = self.forge.repo(self.project).await?;
        let branch = text(&value, "default_branch");
        if branch.is_empty() {
            let detail = format!("{} names no default branch", self.project);
            return Err(failure(FailureKind::Other, detail));
        }
        Ok((repository, branch))
    }

    /// The push runs of the default branch of each of `workflows`.
    async fn push_runs(&self, workflows: &[Workflow]) -> Result<Vec<PushRun>, Failure> {
        let (repository, branch) = self.default_branch().await?;
        let branch = encode_path_segment(&branch);
        let mut runs = Vec::new();
        for workflow in workflows {
            runs.extend(self.runs_of(&repository, *workflow, &branch).await?);
        }
        Ok(runs)
    }

    async fn runs_of(
        &self,
        repository: &GitHubRepositoryRef,
        Workflow { name, file }: Workflow,
        branch: &str,
    ) -> Result<Vec<PushRun>, Failure> {
        let list = format!("actions/workflows/{file}/runs?branch={branch}&event=push&per_page=100");
        let list = route(repository, &list);
        let answer = match self.forge.get(&list).await {
            // The repository was readable a moment ago, so the workflow is missing.
            Err(error) if error.kind == FailureKind::NotFound => return Ok(Vec::new()),
            answer => answer?,
        };
        let unreadable = || failure(FailureKind::Other, format!("{list} is no list of runs"));
        let rows = answer
            .get("workflow_runs")
            .and_then(Value::as_array)
            .ok_or_else(unreadable)?;
        rows.iter()
            .filter(|row| text(row, "name") == name)
            .map(|row| self.push_run(row).ok_or_else(unreadable))
            .collect()
    }

    fn push_run(&self, row: &Value) -> Option<PushRun> {
        let created = text(row, "created_at").parse::<jiff::Timestamp>().ok()?;
        let attempt = row.get("run_attempt").and_then(Value::as_u64)?;
        Some(PushRun {
            run: WorkflowRun {
                database_id: row.get("id").and_then(Value::as_u64)?,
                status: text(row, "status"),
                conclusion: row
                    .get("conclusion")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                head_sha: text(row, "head_sha"),
                event: text(row, "event"),
                workflow_name: text(row, "name"),
                attempt: u32::try_from(attempt).ok()?,
            },
            is_recent: self.now.saturating_sub(created.as_second()) < RECENT_SECONDS,
        })
    }

    async fn failed(&self, seen: Seen) -> Result<Vec<FailedJob>, Failure> {
        let repository = repository(self.project)?;
        let Seen { run, attempt } = seen;
        let jobs = format!("actions/runs/{run}/attempts/{attempt}/jobs");
        let jobs = self
            .forge
            .ci_rows(&route(&repository, &jobs), "jobs", job_entry)
            .await?;
        let (checks, _) = self.forge.job_checks(&repository, "", jobs, true).await?;
        // A cancelled job says nothing, but one that got no runner does.
        let failed = checks.into_iter().filter(|check| {
            check.infra.is_some()
                || matches!(
                    check.state,
                    CheckState::Done(Conclusion::Failure | Conclusion::TimedOut)
                )
        });
        Ok(failed
            .map(|check| FailedJob {
                name: check.name,
                is_infra: check.infra.is_some(),
            })
            .collect())
    }

    async fn failed_log(&self, seen: Seen, jobs: &[String]) -> Result<Option<String>, Failure> {
        let repository = repository(self.project)?;
        let archive = self
            .forge
            .service
            .download_attempt_logs(
                &repository,
                seen.run,
                Some(seen.attempt),
                self.forge.cancellation,
            )
            .await;
        match archive {
            Ok(archive) => Ok(render_failed_job_log(&archive, jobs)),
            Err(error) => {
                let detail = error.to_string();
                // GitHub drops old logs, and a run without a job has none.
                let is_gone = error.kind() == GitHubActionsErrorKind::Response
                    && ["HTTP 404", "HTTP 410"]
                        .iter()
                        .any(|status| detail.contains(status));
                // One too large to read will not get smaller.
                if is_gone || error.kind() == GitHubActionsErrorKind::LogLimit {
                    Ok(None)
                } else {
                    Err(failure(FailureKind::Other, detail))
                }
            }
        }
    }

    async fn run_again(&self, seen: Seen) -> Result<Retry, Failure> {
        let repository = repository(self.project)?;
        let run = route(&repository, &format!("actions/runs/{}", seen.run));
        let is_newest = async || {
            let answer = self.forge.get(&run).await?;
            let attempt = answer.get("run_attempt").and_then(Value::as_u64);
            attempt
                .map(|attempt| attempt == u64::from(seen.attempt))
                .ok_or_else(|| failure(FailureKind::Other, format!("{run} names no attempt")))
        };
        if !is_newest().await? {
            return Ok(Retry::Already);
        }
        // One request, right after that look, and never sent again.
        let again = format!("{run}/rerun-failed-jobs");
        let sent = self.forge.exchange(Method::Post, &again, None).await;
        if let Ok((201, _)) = sent {
            return Ok(Retry::Started);
        }
        if !is_newest().await? {
            return Ok(Retry::Already);
        }
        let (status, value) = sent?;
        let is_limited = text(&value, "message")
            .to_lowercase()
            .contains("rate limit");
        if matches!(status, 403 | 404 | 409 | 410 | 422) && !is_limited {
            return Ok(Retry::Refused);
        }
        let detail = format!("{again} returned {status}");
        Err(failure(FailureKind::Other, detail))
    }

    async fn change_now(&self, number: u64) -> Result<ChangeNow, Failure> {
        let pull = route(&repository(self.project)?, &format!("pulls/{number}"));
        let value = self.forge.get(&pull).await?;
        let head = value.pointer("/head/sha").and_then(Value::as_str);
        let is_merged = value.get("merged").and_then(Value::as_bool);
        let commit = value.get("merge_commit_sha").and_then(Value::as_str);
        // In another branch it repairs nothing here.
        let base = value.pointer("/base/ref").and_then(Value::as_str);
        let default = value
            .pointer("/base/repo/default_branch")
            .and_then(Value::as_str);
        if base.is_some() && default.is_some() && base != default {
            return Ok(ChangeNow::Closed);
        }
        match (text(&value, "state").as_str(), is_merged, head, commit) {
            ("open", _, Some(head), _) => Ok(ChangeNow::Open {
                head: head.to_owned(),
            }),
            ("closed", Some(true), Some(head), Some(commit)) => Ok(ChangeNow::Merged {
                head: head.to_owned(),
                commit: commit.to_owned(),
            }),
            ("closed", Some(false), ..) => Ok(ChangeNow::Closed),
            _ => Err(failure(
                FailureKind::Other,
                format!("{pull} doesn't say what became of it"),
            )),
        }
    }

    /// The issues of up to `limit` pages of the list that `filter` gives.
    async fn list(&self, filter: &str, limit: usize) -> Result<Vec<KnownIssue>, Failure> {
        let list = route(&repository(self.project)?, &format!("issues?{filter}"));
        let mut issues = Vec::new();
        for row in self.forge.paged(&list, None, true, limit).await?.0 {
            issues.extend(self.known(&row).await?);
        }
        Ok(issues)
    }

    /// The issue of `row` if it is one of larch's, by somebody who may write to
    /// the repository. Anybody can write the marker into a public one.
    async fn known(&self, row: &Value) -> Result<Option<KnownIssue>, Failure> {
        let body = text(row, "body");
        let is_outsider = !["OWNER", "MEMBER", "COLLABORATOR"]
            .contains(&text(row, "author_association").as_str());
        if row.get("pull_request").is_some() || !body.starts_with(MARKER) || is_outsider {
            return Ok(None);
        }
        let author = row.get("user").and_then(super::account);
        let (Some(author), Some(number)) = (author, row.get("number").and_then(Value::as_u64))
        else {
            return Ok(None);
        };
        let before = self
            .writers
            .lock()
            .ok()
            .and_then(|all| all.get(&author.id).copied());
        let may_write = match before {
            Some(may_write) => may_write,
            None => match self.forge.access_level(self.project, &author).await {
                Ok(access) => access >= AccessTier::Write,
                // No account of this repository, such as one renamed since.
                Err(error)
                    if matches!(error.kind, FailureKind::NotFound | FailureKind::Rejected) =>
                {
                    false
                }
                Err(error) => return Err(error),
            },
        };
        if let Ok(mut all) = self.writers.lock() {
            all.insert(author.id.clone(), may_write);
        }
        Ok(may_write.then(|| KnownIssue {
            number,
            open: text(row, "state") == "open",
            body,
        }))
    }

    async fn known_issues(&self) -> Result<Vec<KnownIssue>, Failure> {
        let mut issues = self.list("state=open", super::OPEN_ISSUE_PAGES).await?;
        let closed = "state=closed&sort=updated&direction=desc";
        issues.extend(self.list(closed, CLOSED_PAGES).await?);
        Ok(issues)
    }

    async fn one_issue(&self, number: u64) -> Result<Option<KnownIssue>, Failure> {
        let (repository, number) = parts(&self.issue_name(number))?;
        match self.forge.issue_answer(&repository, number).await {
            Ok(answer) => self.known(&answer).await,
            Err(error) if error.kind == FailureKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn close(&self, number: u64, is_done: bool, comment: &str) -> Result<(), Failure> {
        let (repository, number) = parts(&self.issue_name(number))?;
        let owner = IssueMutationOwner::new(self.forge.service);
        let cancellation = self.forge.cancellation;
        let reason = if is_done {
            GitHubCloseReason::Completed
        } else {
            GitHubCloseReason::NotPlanned
        };
        let other = |detail: String| failure(FailureKind::Other, detail);
        let before = owner
            .read_snapshot(&repository, number, cancellation)
            .await
            .map_err(|error| other(error.to_string()))?;
        if before.state != GitHubIssueState::Open {
            return Ok(());
        }
        owner
            .close_with_comment(
                cancellation,
                &AUTHORIZATION,
                &repository,
                number,
                reason,
                Some(comment),
            )
            .await
            .map(|_| ())
            .map_err(|error| other(error.to_string()))
    }

    async fn add(&self, number: u64, title: Option<&str>, more: &str) -> Result<(), Failure> {
        let reference = self.issue_name(number);
        let (repository, number) = parts(&reference)?;
        let answer = self.forge.issue_answer(&repository, number).await?;
        let is_full = text(&answer, "body").len() + more.len() > MAX_BODY;
        if is_full {
            self.forge.write_issue(&reference, title, "").await?;
            return self.forge.post_comment(&reference, more).await.map(|_| ());
        }
        self.forge.write_issue(&reference, title, more).await
    }
}

impl RepairForge for GitHubRepair<'_> {
    fn repository(&self) -> &str {
        self.project
    }

    fn runs(&self) -> RunFuture<'_, Vec<PushRun>> {
        Box::pin(self.push_runs(&WORKFLOWS))
    }

    fn scans(&self) -> RunFuture<'_, Vec<PushRun>> {
        Box::pin(self.push_runs(&[SCAN]))
    }

    fn checks<'a>(&'a self, beside: Option<&'a str>) -> RunFuture<'a, BranchState> {
        Box::pin(async move {
            let (_, branch) = self.default_branch().await?;
            checks::read(self.forge, self.project, &branch, beside).await
        })
    }

    fn check_log<'a>(&'a self, check: &'a Check) -> RunFuture<'a, Option<String>> {
        Box::pin(async move {
            // Another provider's check has no job, and its name says enough.
            if check.job.parse::<u64>().is_err() {
                return Ok(None);
            }
            // Nor does one too large, or one that can't be read now.
            let log = self.forge.job_log(self.project, &check.job).await;
            Ok(log.unwrap_or_default())
        })
    }

    fn failed_jobs(&self, seen: Seen) -> RunFuture<'_, Vec<FailedJob>> {
        Box::pin(self.failed(seen))
    }

    fn log<'a>(&'a self, seen: Seen, jobs: &'a [String]) -> RunFuture<'a, Option<String>> {
        Box::pin(self.failed_log(seen, jobs))
    }

    fn retry(&self, seen: Seen) -> RunFuture<'_, Retry> {
        Box::pin(self.run_again(seen))
    }

    fn change(&self, number: u64) -> RunFuture<'_, ChangeNow> {
        Box::pin(self.change_now(number))
    }

    fn contains<'a>(&'a self, commit: &'a str, contained: &'a str) -> RunFuture<'a, bool> {
        Box::pin(self.forge.contains_commit(self.project, commit, contained))
    }

    fn read_claim(&self) -> RunFuture<'_, Option<StoredClaim>> {
        Box::pin(self.forge.read_claim(self.project))
    }

    fn write_claim<'a>(
        &'a self,
        before: Option<&'a str>,
        after: Option<&'a str>,
        known: &'a str,
    ) -> RunFuture<'a, ClaimWrite> {
        Box::pin(self.forge.write_claim(self.project, before, after, known))
    }

    fn issues(&self) -> RunFuture<'_, Vec<KnownIssue>> {
        Box::pin(self.known_issues())
    }

    fn newest_issues(&self) -> RunFuture<'_, Vec<KnownIssue>> {
        Box::pin(self.list("state=all", 1))
    }

    fn issue(&self, number: u64) -> RunFuture<'_, Option<KnownIssue>> {
        Box::pin(self.one_issue(number))
    }

    fn create_issue<'a>(&'a self, title: &'a str, body: &'a str) -> RunFuture<'a, u64> {
        Box::pin(async move {
            let created = self.forge.new_issue(self.project, title, body, &[]).await?;
            Ok(created.number)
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

    fn close_issue<'a>(
        &'a self,
        number: u64,
        is_done: bool,
        comment: &'a str,
    ) -> RunFuture<'a, ()> {
        Box::pin(self.close(number, is_done, comment))
    }
}

#[cfg(test)]
mod tests {
    use super::{BranchState, ChangeNow, FailedJob, GitHubRepair, RepairForge as _, Retry, Seen};
    use crate::github::run_forge::{GitHubRunForge, tests::github_run_forge_tests::scripted};
    use larch_core::implement_epic::forge::FailureKind;
    use serde_json::{Value, json};

    type Answer = (&'static str, &'static str, u16, Value);
    const RUNS: &str = "/repos/o/r/actions/workflows/ci.yaml/runs";
    const JOBS: &str = "/repos/o/r/actions/runs/7/attempts/2/jobs";
    const LOGS: &str = "/repos/o/r/actions/runs/7/attempts/2/logs";
    const SEEN: Seen = Seen { run: 7, attempt: 2 };

    /// Let `$use_it` ask a GitHub that gives `$answers`, and return its result
    /// with the requests.
    macro_rules! ask {
        ($answers:expr, |$repair:ident| $use_it:expr) => {{
            let (service, log) = scripted($answers);
            let cancellation = crate::runtime::Cancellation::new();
            let forge = GitHubRunForge::new(&service, &cancellation);
            // 2026-12-02T00:00:00Z
            let $repair = GitHubRepair::new(&forge, "o/r", 1_796_169_600);
            let result = $use_it.await;
            let log = log.lock().expect("log").clone();
            (result, log)
        }};
    }

    fn repo() -> Answer {
        let repo = json!({"full_name": "o/r", "default_branch": "main"});
        ("GET", "/repos/o/r", 200, repo)
    }

    fn run(id: u64, name: &str, created: &str) -> Value {
        json!({"id": id, "name": name, "status": "completed", "conclusion": "failure",
            "head_sha": "abc", "event": "push", "run_attempt": 2, "created_at": created})
    }

    #[tokio::test]
    async fn only_the_runs_of_ci_count_and_old_ones_are_not_reported() {
        let list = json!({"workflow_runs": [
            run(9, "CI", "2026-12-01T10:00:00Z"),
            run(8, "Other", "2026-12-01T10:00:00Z"),
            run(7, "CI", "2026-11-30T10:00:00Z"),
        ]});
        let (runs, _) = ask!(vec![repo(), ("GET", RUNS, 200, list)], |own| own.runs());
        let runs: Vec<_> = runs
            .expect("runs")
            .into_iter()
            .map(|own| (own.run.database_id, own.run.attempt, own.is_recent))
            .collect();
        assert_eq!(runs, [(9, 2, true), (7, 2, false)]);
        let (runs, _) = ask!(vec![repo(), ("GET", RUNS, 404, json!({}))], |own| own
            .runs());
        assert_eq!(runs.expect("no workflow"), []);
        let answers = vec![
            repo(),
            ("GET", RUNS, 200, json!({"workflow_runs": [{"name": "CI"}]})),
        ];
        let (runs, _) = ask!(answers, |own| own.runs());
        assert_eq!(runs.expect_err("unreadable").kind, FailureKind::Other);
    }

    #[tokio::test]
    async fn the_other_workflows_are_read_where_there_are_any() {
        const NOTHING: &str = "/repos/o/r/actions/workflows/main-from-nothing.yaml/runs";
        const SCANS: &str = "/repos/o/r/actions/workflows/codeql.yaml/runs";
        let list = |id, name| json!({"workflow_runs": [run(id, name, "2026-12-01T10:00:00Z")]});
        let answers = vec![
            repo(),
            ("GET", RUNS, 200, list(9, "CI")),
            ("GET", NOTHING, 200, list(8, "Main from nothing")),
        ];
        let (runs, _) = ask!(answers, |own| own.runs());
        let runs = runs.expect("runs").into_iter();
        let runs: Vec<_> = runs.map(|own| own.run.workflow_name).collect();
        assert_eq!(runs, ["CI", "Main from nothing"]);
        let answers = vec![repo(), ("GET", SCANS, 200, list(7, "CodeQL"))];
        let (runs, _) = ask!(answers, |own| own.scans());
        assert_eq!(runs.expect("runs")[0].run.database_id, 7);
    }

    /// The answers about a default branch of one commit: the runs with their
    /// `jobs`, the `statuses` of other providers, and the `required` contexts.
    fn commit(jobs: &Value, statuses: &Value, required: &Value) -> Vec<Answer> {
        let run = json!({"id": 7, "name": "pipeline", "head_branch": "main", "event": "push",
            "run_attempt": 1, "status": "completed", "conclusion": "success"});
        let has_jobs = jobs.as_array().is_some_and(|jobs| !jobs.is_empty());
        let runs = if has_jobs { json!([run]) } else { json!([]) };
        let list = |key: &str, rows: &Value| {
            let count = rows.as_array().map_or(0, Vec::len);
            json!({"total_count": count, key: rows})
        };
        let protection = "/repos/o/r/branches/main/protection/required_status_checks";
        let read = json!({"sha": "abc", "parents": []});
        let mut answers = vec![
            repo(),
            repo(),
            repo(),
            ("GET", "/repos/o/r/commits/main", 200, read),
            (
                "GET",
                "/repos/o/r/actions/runs",
                200,
                list("workflow_runs", &runs),
            ),
            (
                "GET",
                "/repos/o/r/actions/runs/7/jobs",
                200,
                list("jobs", jobs),
            ),
            (
                "GET",
                "/repos/o/r/commits/abc/check-runs",
                200,
                list("check_runs", &json!([])),
            ),
            (
                "GET",
                "/repos/o/r/commits/abc/status",
                200,
                list("statuses", statuses),
            ),
            ("GET", "/repos/o/r/check-runs/2/annotations", 200, json!([])),
        ];
        for _ in 0..2 {
            answers.push((
                "GET",
                protection,
                200,
                json!({"contexts": required, "checks": []}),
            ));
            answers.push(("GET", "/repos/o/r/rules/branches/main", 200, json!([])));
        }
        answers
    }

    #[tokio::test]
    async fn a_check_of_any_name_and_provider_decides_as_the_branch_requires_it() {
        let status = |name: &str, state: &str| {
            json!({"id": name.len(), "context": name, "state": state,
                "created_at": "2026-12-01T10:00:00Z", "updated_at": "2026-12-01T10:05:00Z"})
        };
        let job = json!([{"id": 2, "name": "nightly", "status": "completed",
            "conclusion": "failure", "runner_id": 1, "completed_at": "2026-12-01T10:01:00Z",
            "steps": [{"name": "Run", "number": 2, "status": "completed", "conclusion": "failure"}]}]);
        let (none, all) = (
            json!([]),
            json!([status("ci/build", "failure"), status("lint", "success")]),
        );
        for (jobs, statuses, required, failed) in [
            // A provider without any workflow.
            (&none, &all, &none, Some(vec!["ci/build"])),
            (&none, &all, &json!(["ci/build"]), Some(vec!["ci/build"])),
            (&none, &all, &json!(["lint"]), Some(vec![])),
            // The run passed without this job, which may fail.
            (
                &job,
                &json!([status("lint", "success")]),
                &none,
                Some(vec![]),
            ),
            (&job, &json!([status("lint", "pending")]), &none, None),
            (&none, &all, &json!(["on pull requests alone"]), None),
        ] {
            let (state, log) = ask!(commit(jobs, statuses, required), |own| own.checks(None));
            let state = state.unwrap_or_else(|error| panic!("{error:?}: {log:#?}"));
            let found = match &state {
                BranchState::Known(verdict) => {
                    let names = verdict.failed.iter().map(|check| check.name.as_str());
                    Some(names.collect::<Vec<_>>())
                }
                _ => None,
            };
            assert_eq!(found, failed, "{state:?}: {log:#?}");
        }
        let (state, _) = ask!(commit(&none, &none, &none), |own| own.checks(None));
        assert_eq!(state, Ok(BranchState::Nothing));
        let (state, _) = ask!(vec![repo()], |own| own.checks(None));
        assert!(state.is_err());
    }

    #[tokio::test]
    async fn the_jobs_of_the_attempt_say_what_failed() {
        let job = |id: u64, name: &str, conclusion: &str| {
            json!({"id": id, "name": name, "status": "completed", "conclusion": conclusion,
                "run_attempt": 2, "runner_id": 1,
                "started_at": "2026-12-01T10:00:00Z", "completed_at": "2026-12-01T10:01:00Z",
                "steps": [{"name": "Run", "number": 2, "status": "completed", "conclusion": conclusion}]})
        };
        let jobs = json!({"total_count": 4, "jobs": [
            job(1, "good", "success"), job(2, "bad", "failure"),
            job(3, "late", "timed_out"), job(4, "stopped", "cancelled"),
        ]});
        let answers = vec![
            ("GET", JOBS, 200, jobs),
            ("GET", "/repos/o/r/check-runs/2/annotations", 200, json!([])),
        ];
        let (failed, _) = ask!(answers, |own| own.failed_jobs(SEEN));
        let failed_job = |name: &str| FailedJob {
            name: name.to_owned(),
            is_infra: false,
        };
        assert_eq!(
            failed.expect("jobs"),
            [failed_job("bad"), failed_job("late")]
        );
    }

    #[tokio::test]
    async fn a_log_that_is_gone_is_not_one_that_cannot_be_read_now() {
        let jobs = ["bad".to_owned()];
        for status in [404, 410] {
            let answers = vec![("GET", LOGS, status, json!({}))];
            let (log, _) = ask!(answers, |own| own.log(SEEN, &jobs));
            assert_eq!(log, Ok(None), "{status}");
        }
        let (log, _) = ask!(vec![("GET", LOGS, 500, json!({}))], |own| own
            .log(SEEN, &jobs));
        assert!(log.is_err());
    }

    #[tokio::test]
    async fn a_pull_request_is_open_merged_or_closed() {
        const PULL: &str = "/repos/o/r/pulls/5";
        let head = json!({"sha": "h"});
        let open = ChangeNow::Open { head: "h".into() };
        let merged = ChangeNow::Merged {
            head: "h".into(),
            commit: "m".into(),
        };
        for (answer, now) in [
            (
                json!({"state": "open", "merged": false, "head": head}),
                Some(open),
            ),
            (
                json!({"state": "closed", "merged": true, "head": head, "merge_commit_sha": "m"}),
                Some(merged),
            ),
            (
                json!({"state": "closed", "merged": false, "head": head, "merge_commit_sha": "m"}),
                Some(ChangeNow::Closed),
            ),
            (
                json!({"state": "closed", "merged": true, "head": head, "merge_commit_sha": "m",
                    "base": {"ref": "release", "repo": {"default_branch": "main"}}}),
                Some(ChangeNow::Closed),
            ),
            (json!({"state": "closed"}), None),
        ] {
            let (change, _) = ask!(vec![("GET", PULL, 200, answer)], |own| own.change(5));
            assert_eq!(change.ok(), now);
        }
    }

    #[tokio::test]
    async fn an_issue_counts_only_from_somebody_who_may_write() {
        let issue = |number: u64, association: &str, login: &str, body: &str| {
            json!({"number": number, "state": "open", "body": body,
                "user": {"id": login.len(), "login": login}, "author_association": association})
        };
        let access = |id: usize, login: &str, permission: &str| {
            json!({"permission": permission, "role_name": permission,
                "user": {"id": id, "login": login}})
        };
        let marked = "<!-- larch-red-main:1 -->\nx";
        let quoted = "x\n<!-- larch-red-main:1 -->";
        let mut pull = issue(4, "OWNER", "ann", marked);
        pull["pull_request"] = json!({});
        let rows = json!([
            issue(1, "NONE", "stranger", marked),
            issue(2, "MEMBER", "ann", marked),
            issue(3, "OWNER", "ann", quoted),
            pull,
            issue(5, "MEMBER", "reader", marked),
            issue(6, "MEMBER", "ann", marked),
        ]);
        let answers = vec![
            ("GET", "/repos/o/r/issues", 200, rows),
            ("GET", "/repos/o/r/issues", 200, json!([])),
            (
                "GET",
                "/repos/o/r/collaborators/ann/permission",
                200,
                access(3, "ann", "write"),
            ),
            (
                "GET",
                "/repos/o/r/collaborators/reader/permission",
                200,
                access(6, "reader", "read"),
            ),
        ];
        let (issues, _) = ask!(answers, |own| own.issues());
        let numbers: Vec<_> = issues
            .expect("issues")
            .iter()
            .map(|own| own.number)
            .collect();
        assert_eq!(numbers, [2, 6]);
    }

    #[tokio::test]
    async fn a_run_is_tried_again_only_from_the_attempt_that_was_read() {
        const RUN: &str = "/repos/o/r/actions/runs/7";
        const RERUN: &str = "/repos/o/r/actions/runs/7/rerun-failed-jobs";
        let run = |attempt: u64| {
            let mut run = run(7, "CI", "2026-12-01T10:00:00Z");
            run["run_attempt"] = json!(attempt);
            ("GET", RUN, 200, run)
        };
        let (retry, log) = ask!(vec![run(3)], |own| own.retry(SEEN));
        assert_eq!(retry, Ok(Retry::Already));
        assert!(log.iter().all(|sent| sent.starts_with("GET")), "{log:#?}");
        for (status, after, result) in [
            (201, 2, Some(Retry::Started)),
            (403, 2, Some(Retry::Refused)),
            (422, 2, Some(Retry::Refused)),
            (403, 3, Some(Retry::Already)),
            // GitHub took it or not, and shows no new attempt.
            (500, 2, None),
            (0, 2, None),
            (0, 3, Some(Retry::Already)),
        ] {
            let sent = ("POST", RERUN, status, json!({}));
            let answers = vec![run(2), sent, run(after)];
            let (retry, log) = ask!(answers, |own| own.retry(SEEN));
            assert_eq!(retry.ok(), result, "{status}: {log:#?}");
            let posts = log.iter().filter(|sent| sent.starts_with("POST"));
            assert_eq!(posts.count(), 1, "{log:#?}");
        }
    }

    fn issue(title: &str, body: &str, state: &str) -> Value {
        let fixture = include_str!("../../../fixtures/github_issue.json");
        let mut issue: Value = serde_json::from_str(fixture).expect("issue fixture");
        issue["number"] = json!(5);
        issue["title"] = json!(title);
        issue["body"] = json!(body);
        issue["state"] = json!(state);
        issue["labels"] = json!([]);
        issue["html_url"] = json!("https://github.com/o/r/issues/5");
        issue["repository_url"] = json!("https://api.github.com/repos/o/r");
        issue
    }

    #[tokio::test]
    async fn an_issue_keeps_its_text_when_something_is_added() {
        const ISSUE: &str = "/repos/o/r/issues/5";
        let (old, mut new) = (
            issue("t", "old\n", "open"),
            issue("t", "old\n- more\n", "open"),
        );
        new["updated_at"] = json!("2026-12-01T10:00:01Z");
        let answers = vec![
            ("GET", ISSUE, 200, old.clone()),
            ("GET", ISSUE, 200, old.clone()),
            ("GET", ISSUE, 200, old),
            ("PATCH", ISSUE, 200, new.clone()),
            ("GET", ISSUE, 200, new),
        ];
        let (added, log) = ask!(answers, |own| own.add_to_issue(5, None, "- more\n"));
        added.unwrap_or_else(|error| panic!("{error:?}: {log:#?}"));
        let sent = log
            .iter()
            .find(|sent| sent.starts_with("PATCH"))
            .expect("a change");
        assert!(sent.contains(r#"{"body":"old\n- more\n"}"#), "{sent}");
    }

    #[tokio::test]
    async fn a_closed_issue_is_not_closed_again() {
        let closed = issue("t", "b", "closed");
        let answers = vec![("GET", "/repos/o/r/issues/5", 200, closed)];
        let (answer, log) = ask!(answers, |own| own.close_issue(5, true, "done"));
        answer.unwrap_or_else(|error| panic!("{error:?}: {log:#?}"));
        assert!(log.iter().all(|sent| sent.starts_with("GET")), "{log:#?}");
    }
}
