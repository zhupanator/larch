//! GitHub for [`larch_core::red_main::enter`] (#10291).

use super::{
    AUTHORIZATION, Conclusion, GitHubRunForge, encode_path_segment, failure, job_entry, parts,
    repository, route, text,
};
use crate::github::issue_mutation::IssueMutationOwner;
use larch_core::{
    GitHubActionsErrorKind, GitHubActionsService as _, GitHubCloseReason, GitHubIssueState,
    MAIN_HEALTH_DEFAULT_WORKFLOW, WorkflowRun,
    implement_epic::{
        ci::CheckState,
        forge::{Failure, FailureKind, RunFuture},
    },
    red_main::{
        claim::{ClaimWrite, Seen, StoredClaim},
        enter::{ChangeNow, FailedJob, KnownIssue, PushRun, RepairForge},
        issue::MARKER,
    },
    render_failed_job_log,
};
use serde_json::Value;

/// The file of the workflow, by which GitHub lists its runs.
const WORKFLOW_FILE: &str = "ci.yaml";
/// How long the failure of a run is reported after main turned green.
const RECENT_SECONDS: i64 = 24 * 60 * 60;
/// How many pages of 100 closed issues are read, the last changed first.
const CLOSED_PAGES: usize = 3;
/// GitHub refuses a body of more than 65536 characters.
const MAX_BODY: usize = 60_000;

/// One repository on GitHub.
pub struct GitHubRepair<'a> {
    forge: &'a GitHubRunForge<'a>,
    project: &'a str,
    /// In seconds since 1970.
    now: i64,
}

impl<'a> GitHubRepair<'a> {
    #[must_use]
    pub const fn new(forge: &'a GitHubRunForge<'a>, project: &'a str, now: i64) -> Self {
        Self {
            forge,
            project,
            now,
        }
    }

    fn issue(&self, number: u64) -> String {
        format!("{}#{number}", self.project)
    }

    async fn push_runs(&self) -> Result<Vec<PushRun>, Failure> {
        let (repository, value) = self.forge.repo(self.project).await?;
        let branch = text(&value, "default_branch");
        if branch.is_empty() {
            let detail = format!("{} names no default branch", self.project);
            return Err(failure(FailureKind::Other, detail));
        }
        let list = format!(
            "actions/workflows/{WORKFLOW_FILE}/runs?branch={}&event=push&per_page=100",
            encode_path_segment(&branch)
        );
        let list = route(&repository, &list);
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
            .filter(|row| text(row, "name") == MAIN_HEALTH_DEFAULT_WORKFLOW)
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

    async fn run_again(&self, run: u64) -> Result<(), Failure> {
        let repository = repository(self.project)?;
        self.forge
            .service
            .rerun_workflow(&repository, run, true, self.forge.cancellation)
            .await
            .map(|_| ())
            .map_err(|error| {
                let kind = if error.kind() == GitHubActionsErrorKind::Authorization {
                    FailureKind::Denied
                } else {
                    FailureKind::Other
                };
                failure(kind, error.to_string())
            })
    }

    async fn change_now(&self, number: u64) -> Result<ChangeNow, Failure> {
        let pull = route(&repository(self.project)?, &format!("pulls/{number}"));
        let value = self.forge.get(&pull).await?;
        let head = value.pointer("/head/sha").and_then(Value::as_str);
        let is_merged = value.get("merged").and_then(Value::as_bool);
        let commit = value.get("merge_commit_sha").and_then(Value::as_str);
        match (text(&value, "state").as_str(), is_merged, head, commit) {
            ("open", _, Some(head), _) => Ok(ChangeNow::Open {
                head: head.to_owned(),
            }),
            ("closed", Some(true), _, Some(commit)) => Ok(ChangeNow::Merged {
                commit: commit.to_owned(),
            }),
            ("closed", Some(false), ..) => Ok(ChangeNow::Closed),
            _ => Err(failure(
                FailureKind::Other,
                format!("{pull} doesn't say what became of it"),
            )),
        }
    }

    async fn known_issues(&self) -> Result<Vec<KnownIssue>, Failure> {
        let repository = repository(self.project)?;
        let open = route(&repository, "issues?state=open");
        let closed = route(
            &repository,
            "issues?state=closed&sort=updated&direction=desc",
        );
        let mut rows = self
            .forge
            .pages_whole(&open, None, super::OPEN_ISSUE_PAGES)
            .await?;
        rows.extend(self.forge.paged(&closed, None, true, CLOSED_PAGES).await?.0);
        // Anybody can write the marker into an issue of a public repository.
        let is_trusted = |row: &&Value| {
            row.get("pull_request").is_none()
                && text(row, "body").contains(MARKER)
                && ["OWNER", "MEMBER", "COLLABORATOR"]
                    .contains(&text(row, "author_association").as_str())
        };
        Ok(rows
            .iter()
            .filter(is_trusted)
            .filter_map(|row| {
                Some(KnownIssue {
                    number: row.get("number").and_then(Value::as_u64)?,
                    open: text(row, "state") == "open",
                    body: text(row, "body"),
                })
            })
            .collect())
    }

    async fn close(&self, number: u64, is_done: bool, comment: &str) -> Result<(), Failure> {
        let (repository, number) = parts(&self.issue(number))?;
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
        let reference = self.issue(number);
        let (repository, number) = parts(&reference)?;
        let answer = self.forge.issue_answer(&repository, number).await?;
        // A full issue still says what failed, and a person has to read it.
        let is_full = text(&answer, "body").len() + more.len() > MAX_BODY;
        let more = if is_full { "" } else { more };
        self.forge.write_issue(&reference, title, more).await
    }
}

impl RepairForge for GitHubRepair<'_> {
    fn repository(&self) -> &str {
        self.project
    }

    fn runs(&self) -> RunFuture<'_, Vec<PushRun>> {
        Box::pin(self.push_runs())
    }

    fn failed_jobs(&self, seen: Seen) -> RunFuture<'_, Vec<FailedJob>> {
        Box::pin(self.failed(seen))
    }

    fn log<'a>(&'a self, seen: Seen, jobs: &'a [String]) -> RunFuture<'a, Option<String>> {
        Box::pin(self.failed_log(seen, jobs))
    }

    fn retry(&self, run: u64) -> RunFuture<'_, ()> {
        Box::pin(self.run_again(run))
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
    use super::{ChangeNow, FailedJob, GitHubRepair, RepairForge as _, Seen};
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
        let merged = ChangeNow::Merged { commit: "m".into() };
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
            (json!({"state": "closed"}), None),
        ] {
            let (change, _) = ask!(vec![("GET", PULL, 200, answer)], |own| own.change(5));
            assert_eq!(change.ok(), now);
        }
    }

    #[tokio::test]
    async fn an_issue_counts_only_from_somebody_who_may_write() {
        let issue = |number: u64, association: &str, body: &str| {
            json!({"number": number, "state": "open", "body": body,
                "author_association": association})
        };
        let marked = "x <!-- larch-red-main:1 -->";
        let mut pull = issue(4, "OWNER", marked);
        pull["pull_request"] = json!({});
        let rows = json!([
            issue(1, "NONE", marked),
            issue(2, "MEMBER", marked),
            issue(3, "OWNER", "x"),
            pull,
        ]);
        let answers = vec![
            ("GET", "/repos/o/r/issues", 200, rows),
            ("GET", "/repos/o/r/issues", 200, json!([])),
        ];
        let (issues, _) = ask!(answers, |own| own.issues());
        let numbers: Vec<_> = issues
            .expect("issues")
            .iter()
            .map(|own| own.number)
            .collect();
        assert_eq!(numbers, [2]);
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
