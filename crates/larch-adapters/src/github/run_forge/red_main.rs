//! GitHub for [`larch_core::red_main::enter`] (#10291).

pub mod landing;
mod merged;

use super::{
    AUTHORIZATION, Conclusion, GitHubRunForge, Method, failure, job_entry, parts, repository,
    route, text,
};
use crate::github::issue_mutation::IssueMutationOwner;
use larch_core::{
    GitHubActionsErrorKind, GitHubCloseReason, GitHubIssueState, GitHubRepositoryRef, WorkflowRun,
    implement_epic::{
        ci::{Check, CheckState},
        forge::{AccessTier, Failure, FailureKind, RunFuture},
    },
    red_main::{
        checks,
        claim::{ClaimWrite, Seen, StoredClaim},
        enter::{ChangeNow, Checked, FailedJob, KnownIssue, PushRun, RepairForge, Retry},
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
    /// As the last look at its runs read it.
    branch: Mutex<Option<merged::Branch>>,
}

impl<'a> GitHubRepair<'a> {
    #[must_use]
    pub const fn new(forge: &'a GitHubRunForge<'a>, project: &'a str, now: i64) -> Self {
        Self {
            forge,
            project,
            now,
            writers: Mutex::new(BTreeMap::new()),
            branch: Mutex::new(None),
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

    /// The run of `row`, whose workflow a claim calls `key`.
    fn push_run(&self, row: &Value, key: &str) -> Option<PushRun> {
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
                workflow_name: key.to_owned(),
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
        Box::pin(self.merged_runs())
    }

    fn checks(&self, is_named: bool) -> RunFuture<'_, Checked> {
        Box::pin(self.other_providers(is_named))
    }

    fn check_log<'a>(&'a self, check: &'a Check) -> RunFuture<'a, Option<String>> {
        Box::pin(checks::log_of(self.forge, self.project, check))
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
    use super::{ChangeNow, FailedJob, GitHubRepair, PushRun, RepairForge as _, Retry, Seen};
    use crate::github::run_forge::{GitHubRunForge, tests::github_run_forge_tests::scripted};
    use larch_core::{implement_epic::forge::FailureKind, red_main::checks::BranchState};
    use serde_json::{Value, json};

    type Answer = (&'static str, &'static str, u16, Value);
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

    const RUNS: &str = "/repos/o/r/actions/runs";
    /// When a merge started its runs.
    const PUSHED: &str = "2026-12-01T10:00:00Z";

    /// The run `id` of the workflow `path`, called `name`.
    fn run(id: u64, (path, name): (&str, &str), event: &str, conclusion: &str) -> Value {
        json!({"id": id, "name": name, "display_title": "Merge the thing", "path": path,
            "workflow_id": 40, "status": "completed", "conclusion": conclusion,
            "head_branch": "main", "head_sha": "abc", "event": event, "run_attempt": 2,
            "created_at": PUSHED, "updated_at": "2026-12-01T10:10:00Z"})
    }

    fn with(mut run: Value, more: &[(&str, &str)]) -> Value {
        for (key, value) in more {
            run[key] = json!(value);
        }
        run
    }

    fn runs(rows: &[Value], count: usize) -> Value {
        json!({"total_count": count, "workflow_runs": rows})
    }

    /// The answer about the branch, with the `files` of its workflows and what
    /// others report for its `commits`, the newest first.
    fn branch(files: &[(&str, &str)], commits: &[Value]) -> Answer {
        let files = files.iter();
        let files: Vec<_> = files
            .map(|(name, text)| json!({"name": name, "object": {"text": text}}))
            .collect();
        let nodes: Vec<_> = (commits.iter().enumerate())
            .map(|(at, commit)| {
                let mut commit = commit.clone();
                commit["oid"] = json!(format!("c{at}"));
                commit["parents"] = json!({"nodes": [{"oid": format!("c{}", at + 1)}]});
                commit
            })
            .collect();
        let answer = json!({"data": {"repository": {"object": {"entries": files},
            "defaultBranchRef": {"target": {"history": {"nodes": nodes}}}}}});
        ("POST", "/graphql", 200, answer)
    }

    const ON_PUSH: &str = "on: push\n";
    const PATHS: &str = "on:\n  push:\n    paths: [docs/**]\n";
    const AFTER: &str = "on:\n  workflow_run:\n    workflows: [Ship it]\n";
    const NIGHTLY: &str = "on:\n  schedule:\n    - cron: '0 1 * * *'\n";

    fn found(runs: Vec<PushRun>) -> Vec<(String, u64)> {
        let runs = runs.into_iter();
        runs.map(|own| (own.run.workflow_name, own.run.database_id))
            .collect()
    }

    /// A repository with none of larch's names: what counts is how a run was
    /// started.
    #[tokio::test]
    async fn every_workflow_that_a_merge_starts_counts_by_whatever_name() {
        let ship = (".github/workflows/ship.yml", "Ship it");
        let after = (".github/workflows/after.yml", "After");
        let twin = (".github/workflows/twin.yml", "Ship it");
        let files = [
            ("ship.yml", ON_PUSH),
            ("after.yml", AFTER),
            ("night.yml", NIGHTLY),
        ];
        let pushed = [
            run(9, ship, "push", "success"),
            run(8, ship, "push", "failure"),
            // Its file is gone, or no merge starts it any more.
            run(7, (".github/workflows/old.yml", "Old"), "push", "failure"),
            run(
                6,
                (".github/workflows/night.yml", "Night"),
                "push",
                "failure",
            ),
        ];
        // GitHub's own: the scan of a push, that of a schedule, and an update.
        let scan = ("dynamic/github-code-scanning/codeql", "Look for weaknesses");
        let dynamic = [
            with(
                run(12, scan, "dynamic", "failure"),
                &[("display_title", "Push on main")],
            ),
            with(
                run(13, scan, "dynamic", "failure"),
                &[("display_title", "Scheduled")],
            ),
            run(
                14,
                ("dynamic/dependabot/updates", "npm"),
                "dynamic",
                "failure",
            ),
        ];
        // The name of one after another run is its title, so its path is its key.
        let title = ("display_title", "After");
        let followed = [
            with(
                run(11, after, "workflow_run", "success"),
                &[title, ("created_at", "2026-12-01T10:10:04Z")],
            ),
            // After the run of a pull request.
            with(
                run(10, after, "workflow_run", "failure"),
                &[title, ("created_at", "2026-12-01T12:00:00Z")],
            ),
        ];
        let active = |state: &str| {
            let answer = json!({"state": state});
            ("GET", "/repos/o/r/actions/workflows/40", 200, answer)
        };
        let answers = |state: &str| {
            vec![
                repo(),
                branch(&files, &[]),
                ("GET", RUNS, 200, runs(&pushed, 4)),
                ("GET", RUNS, 200, runs(&dynamic, 3)),
                ("GET", RUNS, 200, runs(&followed, 2)),
                active(state),
            ]
        };
        let expected = |runs: &[(&str, u64)]| -> Vec<(String, u64)> {
            runs.iter()
                .map(|(name, id)| ((*name).to_owned(), *id))
                .collect()
        };
        let mut all = expected(&[
            (after.0, 11),
            ("Ship it", 9),
            ("Ship it", 8),
            ("Look for weaknesses", 12),
        ]);
        let (runs_now, log) = ask!(answers("active"), |own| own.runs());
        assert_eq!(found(runs_now.expect("runs")), all, "{log:#?}");
        // A person switched the scan off.
        all.pop();
        let (runs_now, _) = ask!(answers("disabled_manually"), |own| own.runs());
        assert_eq!(found(runs_now.expect("runs")), all);
        // Two of one name are told apart by their files.
        let answers = vec![
            repo(),
            branch(&[("ship.yml", ON_PUSH), ("twin.yml", ON_PUSH)], &[]),
            (
                "GET",
                RUNS,
                200,
                runs(
                    &[
                        run(9, ship, "push", "success"),
                        run(8, twin, "push", "success"),
                    ],
                    2,
                ),
            ),
            ("GET", RUNS, 200, runs(&[], 0)),
        ];
        let (runs_now, log) = ask!(answers, |own| own.runs());
        let twins = expected(&[(ship.0, 9), (twin.0, 8)]);
        assert_eq!(found(runs_now.expect("runs")), twins);
        // What a look at a green branch costs.
        assert_eq!(log.len(), 4, "{log:#?}");
    }

    #[tokio::test]
    async fn a_workflow_that_the_newest_runs_leave_out_is_asked_for() {
        let answers = vec![
            repo(),
            branch(&[("ship.yml", ON_PUSH), ("docs.yml", PATHS)], &[]),
            (
                "GET",
                RUNS,
                200,
                runs(
                    &[run(
                        9,
                        (".github/workflows/ship.yml", "Ship it"),
                        "push",
                        "success",
                    )],
                    500,
                ),
            ),
            ("GET", RUNS, 200, runs(&[], 101)),
            (
                "GET",
                "/repos/o/r/actions/workflows",
                200,
                json!({"workflows": [
                {"id": 41, "path": "dynamic/github-code-scanning/codeql"},
                {"id": 42, "path": "dynamic/dependabot/updates"}]}),
            ),
            (
                "GET",
                "/repos/o/r/actions/workflows/docs.yml/runs",
                200,
                runs(
                    &[run(
                        3,
                        (".github/workflows/docs.yml", "Docs"),
                        "push",
                        "failure",
                    )],
                    1,
                ),
            ),
            (
                "GET",
                "/repos/o/r/actions/workflows/41/runs",
                200,
                runs(
                    &[with(
                        run(
                            4,
                            ("dynamic/github-code-scanning/codeql", "Scan"),
                            "dynamic",
                            "success",
                        ),
                        &[("display_title", "Push on main")],
                    )],
                    1,
                ),
            ),
            (
                "GET",
                "/repos/o/r/actions/workflows/40",
                200,
                json!({"state": "active"}),
            ),
        ];
        let (runs, log) = ask!(answers, |own| own.runs());
        let names: Vec<_> = found(runs.expect("runs"))
            .into_iter()
            .map(|own| own.1)
            .collect();
        assert_eq!(names, [3, 9, 4], "{log:#?}");
    }

    #[tokio::test]
    async fn runs_have_their_age_and_unreadable_ones_are_an_error() {
        let ship = (".github/workflows/ship.yml", "Ship it");
        // Which files there are can't be read, so every one counts.
        let old = [("created_at", "2026-11-30T10:00:00Z")];
        let rows = [
            run(9, ship, "push", "success"),
            with(run(7, ship, "push", "success"), &old),
        ];
        let answers = |rows: Value| vec![repo(), ("GET", RUNS, 200, rows)];
        let (own, _) = ask!(answers(runs(&rows, 2)), |own| own.runs());
        let own: Vec<_> = (own.expect("runs").into_iter())
            .map(|own| (own.run.database_id, own.run.attempt, own.is_recent))
            .collect();
        assert_eq!(own, [(9, 2, true), (7, 2, false)]);
        for unreadable in [
            json!({}),
            json!({"workflow_runs": [
            {"path": ship.0, "event": "push", "head_branch": "main"}]}),
        ] {
            let (own, _) = ask!(answers(unreadable), |own| own.runs());
            assert_eq!(own.expect_err("unreadable").kind, FailureKind::Other);
        }
    }

    #[tokio::test]
    async fn a_check_of_another_provider_counts_required_or_not() {
        let status = |name: &str, state: &str| json!({"context": name, "state": state, "createdAt": PUSHED, "targetUrl": "u"});
        let suite = |id: &str, app: &str, status: &str, conclusion: Value| json!({"id": id, "status": status, "conclusion": conclusion, "app": {"slug": app}});
        let commit = |statuses: &[Value], suites: &[Value]| {
            json!({"status": {"contexts": statuses},
                "checkSuites": {"totalCount": suites.len(), "nodes": suites}})
        };
        let checks = |id: &str, app: (u64, &str), rows: &[(&str, &str)]| {
            let rows: Vec<_> = (rows.iter().zip(1..))
                .map(|((name, conclusion), number)| {
                    let page = if name.starts_with("job") {
                        "https://github.com/o/r/actions/runs/7/job/3"
                    } else {
                        "https://github.com/o/r/runs/3"
                    };
                    json!({"databaseId": number, "name": name, "status": "COMPLETED",
                        "conclusion": conclusion, "completedAt": PUSHED, "permalink": page})
                })
                .collect();
            let suite = json!({"id": id, "app": {"databaseId": app.0, "slug": app.1},
                "checkRuns": {"nodes": rows, "pageInfo": {"hasNextPage": false}}});
            ("POST", "/graphql", 200, json!({"data": {"nodes": [suite]}}))
        };
        let (kite, actions) = ((77, "kite"), (15_368, "github-actions"));
        let bad = json!("FAILURE");
        for (commits, more, failed) in [
            (
                vec![commit(
                    &[status("ci/build", "FAILURE"), status("lint", "SUCCESS")],
                    &[],
                )],
                vec![],
                Some(vec!["ci/build"]),
            ),
            // An installed app that reports nothing is no check that is waited for.
            (
                vec![commit(
                    &[status("lint", "SUCCESS")],
                    &[suite("a", "kite", "QUEUED", json!(null))],
                )],
                vec![],
                Some(vec![]),
            ),
            (
                vec![commit(&[status("lint", "PENDING")], &[])],
                vec![],
                None,
            ),
            (
                vec![commit(&[], &[suite("a", "kite", "COMPLETED", bad.clone())])],
                vec![checks("a", kite, &[("unit", "FAILURE")])],
                Some(vec!["unit"]),
            ),
            // Its newest result is good.
            (
                vec![
                    commit(&[status("ci/build", "SUCCESS")], &[]),
                    commit(&[status("ci/build", "ERROR")], &[]),
                ],
                vec![],
                Some(vec![]),
            ),
            // The jobs of a workflow are its run's. A check that one reports isn't.
            (
                vec![commit(
                    &[],
                    &[suite("b", "github-actions", "COMPLETED", bad.clone())],
                )],
                vec![checks("b", actions, &[("job", "FAILURE")])],
                Some(vec![]),
            ),
            (
                vec![commit(
                    &[],
                    &[suite("b", "github-actions", "COMPLETED", bad)],
                )],
                vec![
                    checks("b", actions, &[("job", "SUCCESS"), ("report", "FAILURE")]),
                    checks("b", actions, &[("job", "SUCCESS"), ("report", "FAILURE")]),
                ],
                Some(vec!["report"]),
            ),
        ] {
            let mut answers = vec![branch(&[], &commits)];
            answers.extend(more);
            let (checked, log) = ask!(answers, |own| own.checks(false));
            let checked = checked.unwrap_or_else(|error| panic!("{error:?}: {log:#?}"));
            let found = match &checked.state {
                BranchState::Known(verdict) => {
                    let names = verdict.failed.iter().map(|check| check.name.as_str());
                    Some(names.collect::<Vec<_>>())
                }
                BranchState::Nothing => Some(vec![]),
                BranchState::Open(_) => None,
            };
            assert_eq!((found, checked.unread), (failed, None), "{log:#?}");
        }
        // What can't be read is said, and is never green.
        let (checked, _) = ask!(vec![], |own| own.checks(false));
        let checked = checked.expect("an answer");
        assert_eq!(checked.state, BranchState::Open(Vec::new()));
        assert!(checked.unread.expect("unread").contains("other providers"));
        let mut cut = commit(&[status("lint", "SUCCESS")], &[]);
        cut["checkSuites"]["totalCount"] = json!(300);
        let (checked, _) = ask!(vec![branch(&[], &[cut])], |own| own.checks(false));
        assert!(checked.expect("an answer").unread.is_some());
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
            let mut run = run(
                7,
                (".github/workflows/ship.yml", "Ship it"),
                "push",
                "failure",
            );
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
