//! The GitLab-only primitives of the approval lift (#9198): read and write
//! one approval field, list auto-merging MRs, cancel and set auto-merge, and
//! save an MR's title. A refused write's status decides its kind: 401 and
//! 403 are denied, 405 and 406 rejected, anything else unclear. Also the
//! lift's wall clock.

use super::{
    GitLabRunForge, branch_names, failure, issue_parts, other, project as path_of, public_comment,
};
use larch_core::gitlab::{
    GitLabIssue, GitLabNote, GitLabReference, GitLabState, escape_quick_actions,
};
use larch_core::implement_epic::{
    forge::{
        ApprovalLift, ApprovalSetting, ApprovalWrite, AutoMerge, ChangeState, Failure, FailureKind,
        LiftMr, RunFuture,
    },
    lift::{
        INTERRUPTED,
        binding::{LiftClock, Pause},
    },
    parse_utc,
};
use reqwest::Method;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

/// The wall clock, for a lift and a restore.
#[derive(Clone, Copy, Debug, Default)]
pub struct LiftWallClock;

impl LiftClock for LiftWallClock {
    fn now(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs())
    }

    fn pause(&self, seconds: u64) -> Pause<'_> {
        Box::pin(tokio::time::sleep(std::time::Duration::from_secs(seconds)))
    }
}

/// The auto-merge strategy recorded when GitLab names none.
const STRATEGY: &str = "merge_when_pipeline_succeeds";

/// Answer fields that change with approvals, never a person's setting.
const VOLATILE: [&str; 4] = [
    "approved",
    "approved_by",
    "eligible_approvers",
    "updated_at",
];

/// A refused write's failure, its kind from the status.
#[must_use]
pub fn status_failure(code: u16, what: &str) -> Failure {
    let kind = match code {
        401 | 403 => FailureKind::Denied,
        405 | 406 => FailureKind::Rejected,
        404 => FailureKind::NotFound,
        _ => FailureKind::Other,
    };
    Failure::new(kind, format!("{what} answered {code}"))
}

/// A setting's other fields, as one canonical text, so a restore sees what a
/// person changed meanwhile.
fn rest_of(row: &Value, field: &str) -> String {
    let mut row = row.clone();
    if let Some(map) = row.as_object_mut() {
        map.remove(field);
        for key in VOLATILE {
            map.remove(key);
        }
    }
    row.to_string()
}

fn name_of(row: &Value) -> Result<&str, Failure> {
    row.get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| other("an approval setting has no name"))
}

fn required(row: &Value) -> Result<u64, Failure> {
    row.get("approvals_required")
        .and_then(Value::as_u64)
        .ok_or_else(|| other("an approval rule has no approvals_required"))
}

fn flag(row: &Value, key: &str) -> bool {
    row.get(key).and_then(Value::as_bool) == Some(true)
}

/// The call that takes an MR's auto-merge back.
const STOP_AUTO_MERGE: &str = "cancel_merge_when_pipeline_succeeds";

/// An MR row as the lift reads it; `None` when its state or a field it
/// needs is missing, or an open MR's auto-merge flag is no boolean: read as
/// not set, it would end a restore that no one has seen. GitLab's `locked`, a merge under way that may still
/// fail back to `opened`, is no state either: it reads as unresolved.
#[must_use]
pub fn auto_merge_row(row: &Value) -> Option<AutoMerge> {
    let state = match row.get("state")?.as_str()? {
        "opened" => ChangeState::Open,
        "merged" => ChangeState::Merged,
        "closed" => ChangeState::Closed,
        _ => return None,
    };
    let set = match row
        .get("merge_when_pipeline_succeeds")
        .and_then(Value::as_bool)
    {
        None if state == ChangeState::Open => return None,
        set => set == Some(true),
    };
    Some(AutoMerge {
        iid: row.get("iid")?.as_u64()?,
        state,
        target: row.get("target_branch")?.as_str()?.to_owned(),
        head: row.get("sha")?.as_str()?.to_owned(),
        set,
        merge_user: row
            .get("merge_user")
            .and_then(|user| user.get("username"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        strategy: STRATEGY.to_owned(),
        squash: flag(row, "squash"),
        should_remove_source_branch: flag(row, "should_remove_source_branch"),
        force_remove_source_branch: flag(row, "force_remove_source_branch"),
    })
}

/// The iids of `rows` merged from `from` to `to`, Unix seconds, `own` left
/// out.
#[must_use]
pub fn merged_in(rows: &[Value], own: u64, from: u64, to: u64) -> Vec<u64> {
    rows.iter()
        .filter_map(|row| {
            let iid = row.get("iid")?.as_u64()?;
            let at = parse_utc(row.get("merged_at")?.as_str()?)?;
            let at = u64::try_from(at).ok()?;
            (iid != own && (from..=to).contains(&at)).then_some(iid)
        })
        .collect()
}

impl GitLabRunForge<'_> {
    /// Send one lift write; a refusal's kind comes from its status.
    async fn lift_write(
        &self,
        method: Method,
        segments: &[&str],
        body: Value,
    ) -> Result<(), Failure> {
        let response = self
            .client
            .write(method, segments, Some(body), self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        if response.status.is_success() {
            Ok(())
        } else {
            Err(status_failure(
                response.status.as_u16(),
                segments.last().copied().unwrap_or_default(),
            ))
        }
    }

    /// The host, the present path and the id of the project read from `segment`,
    /// its path or its id.
    async fn lift_project(&self, segment: &str) -> Result<(String, String, u64), Failure> {
        let project = self.value(&["projects", segment]).await?;
        let id = project
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| other("the project has no id"))?;
        let host = self.client.origin.host_str().unwrap_or_default().to_owned();
        let path = project.get("path_with_namespace").and_then(Value::as_str);
        Ok((host, path.unwrap_or_default().to_owned(), id))
    }

    async fn lift_project_key(&self, change: &str) -> Result<(String, u64), Failure> {
        let (path, _) = issue_parts(change)?;
        let (host, _, id) = self.lift_project(path.as_str()).await?;
        Ok((host, id))
    }

    async fn lift_project_by_id(&self, wanted: u64) -> Result<(String, String), Failure> {
        let (host, path, id) = self.lift_project(&wanted.to_string()).await?;
        if id != wanted {
            return Err(other(format!("project {wanted} is answered as {id}")));
        }
        Ok((host, path_of(&path)?.as_str().to_owned()))
    }

    async fn lift_note(&self, mr: LiftMr, body: &str) -> Result<(), Failure> {
        let body = public_comment(body)?;
        self.client
            .create_merge_request_note_by_id(mr.project, mr.iid, &body, self.cancellation)
            .await
            .map(|_| ())
            .map_err(|error| failure(&error))
    }

    /// File what a lift left behind ([`RunForge::file_left_behind`]).
    ///
    /// [`RunForge::file_left_behind`]: larch_core::implement_epic::forge::RunForge::file_left_behind
    pub(super) async fn file_left_behind(
        &self,
        project: u64,
        title: &str,
        body: &str,
    ) -> Result<String, Failure> {
        let body = escape_quick_actions(&public_comment(body)?);
        let number = project.to_string();
        let issues = ["projects", number.as_str(), "issues"];
        let newest = [
            ("state", "opened"),
            ("issue_type", "issue"),
            ("order_by", "created_at"),
            ("sort", "desc"),
            ("per_page", "100"),
        ];
        let _mutation = self.client.mutation_lock.lock().await;
        let open: Result<Vec<GitLabIssue>, _> = self
            .client
            .get_json(&issues, &newest, self.cancellation)
            .await;
        // A lookup that fails files a new issue: the project's maintainers
        // are told either way.
        let open = open.unwrap_or_default();
        let found = open.into_iter().find(|issue| issue.title == title);
        let commented = found.is_some();
        let filed = if let Some(issue) = found {
            let iid = issue.iid.to_string();
            let notes = [&issues[..], &[iid.as_str(), "notes"]].concat();
            let _: GitLabNote = self.lift_post(&notes, json!({ "body": body })).await?;
            issue
        } else {
            let new = json!({ "title": title, "description": body });
            self.lift_post(&issues, new).await?
        };
        // Read after the write: the project may have moved since the lookup.
        let iid = filed.iid.to_string();
        let read: Result<GitLabIssue, _> = self
            .client
            .get_json(&[&issues[..], &[&iid]].concat(), &[], self.cancellation)
            .await;
        let host = self.client.policy().host();
        let as_sent = |read: &GitLabIssue| {
            let url = GitLabReference::parse_web_url(&read.web_url, host);
            matches!(url, Ok(GitLabReference::Issue { iid, .. }) if iid == filed.iid)
                && (read.id, read.project_id, &read.state)
                    == (filed.id, project, &GitLabState::Opened)
                && read.title == title
                && read.description.as_deref() == Some(body.as_str())
        };
        match read {
            Ok(read) if commented || as_sent(&read) => Ok(read.web_url),
            _ if commented => Ok(filed.web_url),
            _ => Err(other(format!("issue {iid} was filed but not confirmed"))),
        }
    }

    /// Post `body`, and read GitLab's answer.
    async fn lift_post<T: DeserializeOwned>(
        &self,
        segments: &[&str],
        body: Value,
    ) -> Result<T, Failure> {
        self.client
            .write_json(Method::POST, segments, Some(body), self.cancellation)
            .await
            .map_err(|error| failure(&error))
    }

    async fn lift_mr_state(&self, mr: LiftMr) -> Result<ChangeState, Failure> {
        let row = self.lift_read_mr(&mr.project.to_string(), mr.iid).await?;
        match row.get("state").and_then(Value::as_str) {
            // `locked` is a merge under way, open as in every read of a change.
            Some("opened" | "locked") => Ok(ChangeState::Open),
            Some("merged") => Ok(ChangeState::Merged),
            Some("closed") => Ok(ChangeState::Closed),
            _ => Err(other(format!("!{} shows no readable state", mr.iid))),
        }
    }

    async fn lift_settings(&self, mr: LiftMr) -> Result<Vec<ApprovalSetting>, Failure> {
        let (path, iid) = (mr.project.to_string(), mr.iid.to_string());
        let mut settings = Vec::new();
        let setting = |name: String, value: String, lifted: &str| ApprovalSetting {
            name,
            value,
            lifted: lifted.to_owned(),
            rest: String::new(),
            branches: Vec::new(),
            mr_rule: false,
            satisfied: false,
        };
        for row in self.rows(&["projects", &path, "approval_rules"]).await? {
            let mut rule = setting(
                format!("rule {}", name_of(&row)?),
                required(&row)?.to_string(),
                "0",
            );
            rule.rest = rest_of(&row, "approvals_required");
            rule.branches = branch_names(&row);
            settings.push(rule);
        }
        for row in self
            .rows(&["projects", &path, "protected_branches"])
            .await?
        {
            if let Some(owners) = row
                .get("code_owner_approval_required")
                .and_then(Value::as_bool)
            {
                let branch = name_of(&row)?.to_owned();
                let mut protection = setting(
                    format!("code owners on {branch}"),
                    owners.to_string(),
                    "false",
                );
                protection.rest = rest_of(&row, "code_owner_approval_required");
                protection.branches = vec![branch];
                settings.push(protection);
            }
        }
        match self.value(&["projects", &path, "approvals"]).await {
            Ok(approvals) => {
                if let Some(count) = approvals
                    .get("approvals_before_merge")
                    .and_then(Value::as_u64)
                {
                    settings.push(setting(
                        "approvals before merge".to_owned(),
                        count.to_string(),
                        "0",
                    ));
                }
            }
            Err(failure) if failure.kind == FailureKind::NotFound => {}
            Err(failure) => return Err(failure),
        }
        let mr = ["projects", path.as_str(), "merge_requests", iid.as_str()];
        let state = self.value(&[&mr[..], &["approval_state"]].concat()).await?;
        let approved = |name: &str| {
            state
                .get("rules")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .any(|rule| {
                    rule.get("name").and_then(Value::as_str) == Some(name) && flag(rule, "approved")
                })
        };
        for row in self.rows(&[&mr[..], &["approval_rules"]].concat()).await? {
            let name = name_of(&row)?;
            let mut rule = setting(format!("MR rule {name}"), required(&row)?.to_string(), "0");
            rule.rest = rest_of(&row, "approvals_required");
            rule.mr_rule = true;
            rule.satisfied = approved(name);
            settings.push(rule);
        }
        Ok(settings)
    }

    /// The id of the approval rule `name` at `segments`.
    async fn rule_id(&self, segments: &[&str], name: &str) -> Result<String, Failure> {
        self.rows(segments)
            .await?
            .iter()
            .find(|row| row.get("name").and_then(Value::as_str) == Some(name))
            .and_then(|row| row.get("id").and_then(Value::as_u64))
            .map(|id| id.to_string())
            .ok_or_else(|| Failure::new(FailureKind::NotFound, format!("rule {name}")))
    }

    /// Write one setting's field, unless its `stopped` says so once the write is
    /// ready to be sent.
    async fn lift_write_setting(
        &self,
        mr: LiftMr,
        ApprovalWrite {
            name,
            value,
            stopped,
        }: ApprovalWrite<'_>,
    ) -> Result<(), Failure> {
        let (path, iid) = (mr.project.to_string(), mr.iid.to_string());
        let count = || {
            value
                .parse::<u64>()
                .map_err(|_| other(format!("{value} is no approval count")))
        };
        let id;
        let (method, at, body) = if let Some(rule) = name.strip_prefix("MR rule ") {
            let rules = ["projects", &path, "merge_requests", &iid, "approval_rules"];
            id = self.rule_id(&rules, rule).await?;
            let at = [&rules[..], &[id.as_str()]].concat();
            (Method::PUT, at, json!({ "approvals_required": count()? }))
        } else if let Some(rule) = name.strip_prefix("rule ") {
            let rules = ["projects", &path, "approval_rules"];
            id = self.rule_id(&rules, rule).await?;
            let at = [&rules[..], &[id.as_str()]].concat();
            (Method::PUT, at, json!({ "approvals_required": count()? }))
        } else if let Some(branch) = name.strip_prefix("code owners on ") {
            let at = vec!["projects", &path, "protected_branches", branch];
            let on = value == "true";
            (
                Method::PATCH,
                at,
                json!({ "code_owner_approval_required": on }),
            )
        } else if name == "approvals before merge" {
            let at = vec!["projects", &path, "approvals"];
            (
                Method::POST,
                at,
                json!({ "approvals_before_merge": count()? }),
            )
        } else {
            return Err(other(format!("{name} is no GitLab approval setting")));
        };
        if stopped() {
            return Err(other(INTERRUPTED));
        }
        self.lift_write(method, &at, body).await
    }

    async fn lift_auto_merging(&self, mr: LiftMr) -> Result<Vec<AutoMerge>, Failure> {
        let (path, own) = (mr.project.to_string(), mr.iid);
        let rows: Vec<Value> = self
            .client
            .get_paged(
                &["projects", path.as_str(), "merge_requests"],
                &[("state", "opened")],
                self.cancellation,
            )
            .await
            .map_err(|error| failure(&error))?;
        Ok(rows
            .iter()
            .filter_map(auto_merge_row)
            .filter(|mr| mr.set && mr.iid != own)
            .collect())
    }

    async fn lift_merged_between(
        &self,
        mr: LiftMr,
        from: u64,
        to: u64,
    ) -> Result<Vec<u64>, Failure> {
        let (path, own) = (mr.project.to_string(), mr.iid);
        let after = i64::try_from(from)
            .ok()
            .and_then(|seconds| jiff::Timestamp::from_second(seconds).ok())
            .ok_or_else(|| other("the window's start is no time"))?
            .to_string();
        let rows: Vec<Value> = self
            .client
            .get_paged(
                &["projects", path.as_str(), "merge_requests"],
                &[("state", "merged"), ("updated_after", after.as_str())],
                self.cancellation,
            )
            .await
            .map_err(|error| failure(&error))?;
        Ok(merged_in(&rows, own, from, to))
    }

    /// `project` is the project's id, or its path outside a lift.
    async fn lift_read_mr(&self, project: &str, iid: u64) -> Result<Value, Failure> {
        let iid = iid.to_string();
        self.value(&["projects", project, "merge_requests", &iid])
            .await
    }

    pub(super) async fn lift_read_auto_merge(
        &self,
        project: &str,
        iid: u64,
    ) -> Result<AutoMerge, Failure> {
        let row = self.lift_read_mr(project, iid).await?;
        auto_merge_row(&row)
            .ok_or_else(|| other(format!("!{iid} shows no readable state or auto-merge")))
    }

    pub(super) async fn stop_auto_merge(&self, project: &str, iid: u64) -> Result<(), Failure> {
        let iid = iid.to_string();
        let at = ["projects", project, "merge_requests", &iid, STOP_AUTO_MERGE];
        self.lift_write(Method::POST, &at, json!({})).await
    }

    async fn lift_mr_write(
        &self,
        mr: LiftMr,
        tail: &[&str],
        method: Method,
        body: Value,
    ) -> Result<(), Failure> {
        let (path, iid) = (mr.project.to_string(), mr.iid.to_string());
        let at = [
            &["projects", path.as_str(), "merge_requests", iid.as_str()][..],
            tail,
        ]
        .concat();
        self.lift_write(method, &at, body).await
    }

    async fn lift_save_title(&self, mr: LiftMr) -> Result<(), Failure> {
        let row = self.lift_read_mr(&mr.project.to_string(), mr.iid).await?;
        let title = row
            .get("title")
            .and_then(Value::as_str)
            .ok_or_else(|| other(format!("!{} has no title", mr.iid)))?
            .to_owned();
        self.lift_mr_write(mr, &[], Method::PUT, json!({ "title": title }))
            .await
    }
}

impl ApprovalLift for GitLabRunForge<'_> {
    fn project_key<'a>(&'a self, change: &'a str) -> RunFuture<'a, (String, u64)> {
        Box::pin(self.lift_project_key(change))
    }

    fn project_by_id(&self, id: u64) -> RunFuture<'_, (String, String)> {
        Box::pin(self.lift_project_by_id(id))
    }

    fn post_note<'a>(&'a self, mr: LiftMr, body: &'a str) -> RunFuture<'a, ()> {
        Box::pin(self.lift_note(mr, body))
    }

    fn mr_state(&self, mr: LiftMr) -> RunFuture<'_, ChangeState> {
        Box::pin(self.lift_mr_state(mr))
    }

    fn approval_settings(&self, mr: LiftMr) -> RunFuture<'_, Vec<ApprovalSetting>> {
        Box::pin(self.lift_settings(mr))
    }

    fn write_approval<'a>(&'a self, mr: LiftMr, write: ApprovalWrite<'a>) -> RunFuture<'a, ()> {
        Box::pin(self.lift_write_setting(mr, write))
    }

    fn auto_merging(&self, mr: LiftMr) -> RunFuture<'_, Vec<AutoMerge>> {
        Box::pin(self.lift_auto_merging(mr))
    }

    fn read_auto_merge(&self, mr: LiftMr) -> RunFuture<'_, AutoMerge> {
        Box::pin(async move {
            self.lift_read_auto_merge(&mr.project.to_string(), mr.iid)
                .await
        })
    }

    fn cancel_auto_merge(&self, mr: LiftMr) -> RunFuture<'_, ()> {
        Box::pin(async move { (self.stop_auto_merge(&mr.project.to_string(), mr.iid)).await })
    }

    fn set_auto_merge<'a>(&'a self, project: u64, paused: &'a AutoMerge) -> RunFuture<'a, ()> {
        let iid = paused.iid;
        Box::pin(self.lift_mr_write(
            LiftMr { project, iid },
            &["merge"],
            Method::PUT,
            json!({
                "sha": paused.head,
                "merge_when_pipeline_succeeds": true,
                "squash": paused.squash,
                "should_remove_source_branch": paused.should_remove_source_branch,
            }),
        ))
    }

    fn save_title(&self, mr: LiftMr) -> RunFuture<'_, ()> {
        Box::pin(self.lift_save_title(mr))
    }

    fn merged_between(&self, mr: LiftMr, from: u64, to: u64) -> RunFuture<'_, Vec<u64>> {
        Box::pin(self.lift_merged_between(mr, from, to))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_s_status_decides_its_kind() {
        assert_eq!(status_failure(403, "merge").kind, FailureKind::Denied);
        assert_eq!(status_failure(401, "merge").kind, FailureKind::Denied);
        assert_eq!(status_failure(406, "merge").kind, FailureKind::Rejected);
        assert_eq!(status_failure(405, "merge").kind, FailureKind::Rejected);
        assert_eq!(status_failure(502, "merge").kind, FailureKind::Other);
    }

    #[test]
    fn an_mr_row_reads_its_auto_merge_and_options() {
        let row = json!({"iid": 13, "state": "opened", "target_branch": "main",
            "sha": "abc", "merge_when_pipeline_succeeds": true,
            "merge_user": {"username": "bob"}, "squash": true,
            "should_remove_source_branch": null, "force_remove_source_branch": true});
        let mr = auto_merge_row(&row).expect("row");
        assert_eq!(
            (mr.iid, mr.state, mr.set, mr.merge_user.as_str()),
            (13, ChangeState::Open, true, "bob")
        );
        assert!(mr.squash && !mr.should_remove_source_branch && mr.force_remove_source_branch);
        assert_eq!(auto_merge_row(&json!({"iid": 13, "state": "?"})), None);
    }

    #[test]
    fn a_locked_mr_shows_no_state() {
        let row = json!({"iid": 13, "state": "locked", "target_branch": "main",
            "sha": "abc", "merge_when_pipeline_succeeds": false});
        assert_eq!(auto_merge_row(&row), None);
    }

    #[test]
    fn merged_in_lists_other_mrs_merged_in_the_window() {
        let rows = json!([
            {"iid": 12, "merged_at": "2027-01-15T08:00:05Z"},
            {"iid": 16, "merged_at": "2027-01-15T08:00:05Z"},
            {"iid": 17, "merged_at": "2027-01-15T09:00:00Z"},
            {"iid": 18}
        ]);
        let from = 1_800_000_000;
        let rows = rows.as_array().expect("rows");
        assert_eq!(merged_in(rows, 12, from, from + 30), vec![16]);
    }

    const HEAD: &str = "3333333333333333333333333333333333333333";

    /// The answers for the issues of project 42, and of 43, whose open issues
    /// can't be read.
    fn issue_answer(
        request: &larch_test_support::StubRequest,
        projects: &str,
    ) -> Option<larch_test_support::HttpResponse> {
        use super::super::tests::gitlab_run_forge_tests::json_answer as answer;
        let (number, rest) = projects.split_once("/issues")?;
        let project: u64 = number.parse().ok()?;
        let issue = |iid: u64, title: &str| {
            json!({"id": iid, "iid": iid, "project_id": project, "title": title, "state": "opened",
                "labels": [], "description": "text\n\\/close <REDACTED-TOKEN>",
                "web_url": format!("https://gitlab.example.com/g/p/-/issues/{iid}")})
        };
        let answered = match (request.method.as_str(), rest) {
            ("GET", "") if project == 43 => answer(404, &json!({"message": "404 Not found"})),
            ("GET", "") if request.path.contains("state=opened") => {
                answer(200, &json!([issue(6, "Other"), issue(7, "Told")]))
            }
            ("GET", "/7") => {
                let mut told = issue(7, "Told");
                told["web_url"] = json!("https://gitlab.example.com/g/new/-/issues/7");
                answer(200, &told)
            }
            ("GET", "/8") => answer(200, &issue(8, "New")),
            // One whose text is another than the one sent.
            ("GET", "/9") => {
                let mut unlike = issue(9, "Unlike");
                unlike["description"] = json!("");
                answer(200, &unlike)
            }
            // One whose URL is another host's.
            ("GET", "/10") => {
                let mut abroad = issue(10, "Abroad");
                abroad["web_url"] = json!("https://example.org/g/p/-/issues/10");
                answer(200, &abroad)
            }
            ("POST", "") => {
                let sent: Value = serde_json::from_slice(&request.body).expect("an issue");
                let title = sent["title"].as_str().expect("title");
                let iid = match title {
                    "New" => 8,
                    "Unlike" => 9,
                    _ => 10,
                };
                answer(201, &issue(iid, title))
            }
            ("POST", "/7/notes") => answer(
                201,
                &json!({"id": 5, "body": "A note.", "author": {"id": 1, "username": "bot"}, "system": false, "created_at": "2027-01-15T08:00:05Z"}),
            ),
            _ => return None,
        };
        Some(answered)
    }

    /// GitLab as the lift's calls see it: project `g/p` (id 42) with rule
    /// `r`, code owners on `main` and legacy approvals; MR `!12` with its
    /// own rules `m` (owed) and `done` (satisfied); `!13` set to
    /// auto-merge, `!14` not. A cancel of `!14` answers 403, of `!15` 406,
    /// of `!16` 422.
    fn lift_answer(request: &larch_test_support::StubRequest) -> larch_test_support::HttpResponse {
        use super::super::tests::gitlab_run_forge_tests::json_answer as answer;
        let (path, query) = request
            .path
            .split_once('?')
            .unwrap_or((request.path.as_str(), ""));
        let projects = path.strip_prefix("/api/v4/projects/").unwrap_or(path);
        let rest = projects.strip_prefix("g%2Fp");
        if let Some(answered) = issue_answer(request, projects) {
            return answered;
        }
        let rest = rest.or_else(|| projects.strip_prefix("42")).unwrap_or(path);
        let mr = |iid: u64, set: bool| {
            json!({"iid": iid, "state": "opened", "target_branch": "main", "sha": HEAD,
                "title": format!("T{iid}"), "merge_when_pipeline_succeeds": set,
                "merge_user": {"username": "bob"}, "squash": true,
                "should_remove_source_branch": false, "force_remove_source_branch": false})
        };
        match (request.method.as_str(), rest) {
            ("GET", "") => answer(200, &json!({"id": 42, "path_with_namespace": "g/p"})),
            ("GET", "/approval_rules") => answer(
                200,
                &json!([{"id": 31, "name": "r", "rule_type": "regular",
                    "approvals_required": 2, "approved": false,
                    "protected_branches": [{"name": "main"}]}]),
            ),
            ("GET", "/protected_branches") => answer(
                200,
                &json!([{"name": "main", "code_owner_approval_required": true},
                    {"name": "old"}]),
            ),
            ("GET", "/approvals") => answer(200, &json!({"approvals_before_merge": 1})),
            ("GET", "/merge_requests/12/approval_state") => answer(
                200,
                &json!({"rules": [{"name": "m", "approved": false},
                    {"name": "done", "approved": true}]}),
            ),
            ("GET", "/merge_requests/12/approval_rules") => answer(
                200,
                &json!([{"id": 41, "name": "m", "approvals_required": 1},
                    {"id": 43, "name": "done", "approvals_required": 1}]),
            ),
            ("GET", "/merge_requests") if query.contains("state=opened") => {
                answer(200, &json!([mr(12, true), mr(13, true), mr(14, false)]))
            }
            ("GET", "/merge_requests") if query.contains("state=merged") => answer(
                200,
                &json!([{"iid": 12, "merged_at": "2027-01-15T08:00:05Z"},
                    {"iid": 17, "merged_at": "2027-01-15T08:00:10Z"},
                    {"iid": 18, "merged_at": "2027-01-15T09:00:00Z"}]),
            ),
            ("GET", "/merge_requests/13") => answer(200, &mr(13, true)),
            // Open, its auto-merge flag missing on `!17`, no boolean on `!18`.
            ("GET", "/merge_requests/17") => {
                let mut row = mr(17, true);
                let fields = row.as_object_mut().expect("row");
                fields.remove("merge_when_pipeline_succeeds");
                answer(200, &row)
            }
            ("GET", "/merge_requests/18") => {
                let mut row = mr(18, true);
                row["merge_when_pipeline_succeeds"] = json!("true");
                answer(200, &row)
            }
            ("POST", "/merge_requests/14/cancel_merge_when_pipeline_succeeds") => {
                answer(403, &json!({"message": "403 Forbidden"}))
            }
            ("POST", "/merge_requests/15/cancel_merge_when_pipeline_succeeds") => {
                answer(406, &json!({"message": "406 Not Acceptable"}))
            }
            ("POST", "/merge_requests/16/cancel_merge_when_pipeline_succeeds") => {
                answer(422, &json!({"message": "422 Unprocessable"}))
            }
            ("POST", "/merge_requests/12/notes") => answer(
                201,
                &json!({"id": 5, "body": "A note.", "author": {"id": 1, "username": "bot"}, "system": false, "created_at": "2027-01-15T08:00:05Z"}),
            ),
            ("PUT" | "PATCH" | "POST", _) => answer(200, &json!({})),
            _ => answer(404, &json!({"message": "404 Not found"})),
        }
    }

    /// Run `calls` against a forge on the [`lift_answer`] stub: the requests
    /// it received.
    async fn on_lift_stub(
        calls: impl AsyncFnOnce(&GitLabRunForge<'_>),
    ) -> Vec<larch_test_support::IssueServiceRequest> {
        use super::super::tests::gitlab_run_forge_tests::stub_client;
        use larch_core::gitlab::GitLabLifecycleConfig;
        let stub = larch_test_support::IssueServiceStub::start_with_handler(lift_answer)
            .expect("GitLab stub");
        let client = stub_client(stub.base_url()).await;
        let cancellation = crate::runtime::Cancellation::new();
        let forge = GitLabRunForge::new(&client, GitLabLifecycleConfig::default(), &cancellation);
        calls(&forge).await;
        stub.finish().expect("stub")
    }

    /// Assert the writes the stub received, by method, path under project
    /// 42, and JSON body.
    fn assert_writes(
        requests: &[larch_test_support::IssueServiceRequest],
        expected: Vec<(&str, &str, Value)>,
    ) {
        let got: Vec<(String, String, Value)> = requests
            .iter()
            .filter(|request| request.method != "GET")
            .map(|request| {
                let body = serde_json::from_slice(&request.body.bytes).unwrap_or(Value::Null);
                (request.method.clone(), request.path.clone(), body)
            })
            .collect();
        let expected: Vec<(String, String, Value)> = expected
            .into_iter()
            .map(|(method, path, body)| {
                let path = format!("/api/v4/projects/42{path}");
                (method.to_owned(), path, body)
            })
            .collect();
        assert_eq!(got, expected);
    }

    const CHANGE: &str = "g/p!12";

    /// An MR of the project `g/p`.
    const fn mr(iid: u64) -> LiftMr {
        LiftMr { project: 42, iid }
    }

    #[tokio::test]
    async fn the_lift_reads_each_setting_whole_and_writes_its_one_field() {
        let requests = on_lift_stub(async |forge| {
            let (_, id) = forge.project_key(CHANGE).await.expect("key");
            assert_eq!(id, 42);
            let state = forge.mr_state(mr(13)).await;
            assert_eq!(state, Ok(ChangeState::Open));
            let settings = forge.approval_settings(mr(12)).await.expect("settings");
            let read: Vec<(&str, &str, &str, bool, bool)> = settings
                .iter()
                .map(|s| {
                    let (name, value) = (s.name.as_str(), s.value.as_str());
                    (name, value, s.lifted.as_str(), s.mr_rule, s.satisfied)
                })
                .collect();
            assert_eq!(
                read,
                vec![
                    ("rule r", "2", "0", false, false),
                    ("code owners on main", "true", "false", false, false),
                    ("approvals before merge", "1", "0", false, false),
                    ("MR rule m", "1", "0", true, false),
                    ("MR rule done", "1", "0", true, true),
                ]
            );
            assert_eq!(settings[0].branches, vec!["main".to_owned()]);
            assert!(!settings[0].rest.contains("approvals_required"));
            for (name, value) in [
                ("rule r", "0"),
                ("MR rule m", "0"),
                ("code owners on main", "false"),
                ("approvals before merge", "0"),
            ] {
                let write = ApprovalWrite {
                    name,
                    value,
                    stopped: &|| false,
                };
                let written = forge.write_approval(mr(12), write).await;
                written.expect(name);
            }
            forge.post_note(mr(12), "A note.").await.expect("note");
        })
        .await;
        // The project is asked by its path once, and then goes by its id.
        assert_eq!(requests[0].path, "/api/v4/projects/g%2Fp");
        assert!(
            requests[1..]
                .iter()
                .all(|request| !request.path.contains("g%2Fp"))
        );
        assert_writes(
            &requests,
            vec![
                (
                    "PUT",
                    "/approval_rules/31",
                    json!({"approvals_required": 0}),
                ),
                (
                    "PUT",
                    "/merge_requests/12/approval_rules/41",
                    json!({"approvals_required": 0}),
                ),
                (
                    "PATCH",
                    "/protected_branches/main",
                    json!({"code_owner_approval_required": false}),
                ),
                ("POST", "/approvals", json!({"approvals_before_merge": 0})),
                (
                    "POST",
                    "/merge_requests/12/notes",
                    json!({"body": "A note."}),
                ),
            ],
        );
    }

    #[tokio::test]
    async fn a_stop_during_the_rule_s_lookup_sends_no_write() {
        let requests = on_lift_stub(async |forge| {
            for name in ["rule r", "MR rule m", "code owners on main"] {
                // Asked only once the lookup has answered.
                let asked = std::sync::atomic::AtomicU32::new(0);
                let stopped = || {
                    asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    true
                };
                let write = ApprovalWrite {
                    name,
                    value: "0",
                    stopped: &stopped,
                };
                let refused = forge.write_approval(mr(12), write).await;
                assert_eq!(refused, Err(other(INTERRUPTED)), "{name}");
                assert_eq!(asked.into_inner(), 1, "{name}");
            }
        })
        .await;
        let lookups: Vec<&str> = requests
            .iter()
            .map(|request| request.path.split('?').next().unwrap_or_default())
            .collect();
        assert_eq!(
            lookups,
            [
                "/api/v4/projects/42/approval_rules",
                "/api/v4/projects/42/merge_requests/12/approval_rules",
            ]
        );
        assert_writes(&requests, Vec::new());
    }

    #[tokio::test]
    async fn an_mr_leaves_its_auto_merge() {
        let requests = on_lift_stub(async |forge| {
            forge.dequeue("g/p!13").await.expect("out");
            let refused = forge.dequeue("g/p!14").await;
            assert_eq!(
                refused.map_err(|failure| failure.kind),
                Err(FailureKind::Denied)
            );
        })
        .await;
        let sent: Vec<&str> = requests.iter().map(|it| it.path.as_str()).collect();
        let at = |iid: u64| {
            format!(
                "/api/v4/projects/g%2Fp/merge_requests/{iid}/cancel_merge_when_pipeline_succeeds"
            )
        };
        assert_eq!(sent, [at(13), at(14)]);
    }

    #[tokio::test]
    async fn the_lift_pauses_and_sets_auto_merge_and_maps_a_refusal_s_status() {
        let cancel = "cancel_merge_when_pipeline_succeeds";
        let requests = on_lift_stub(async |forge| {
            let auto = forge.auto_merging(mr(12)).await.expect("auto-merging");
            let iids: Vec<u64> = auto.iter().map(|mr| mr.iid).collect();
            assert_eq!(iids, vec![13], "the MR itself and one not set are left out");
            forge.cancel_auto_merge(mr(13)).await.expect("cancel");
            for (iid, kind) in [
                (14, FailureKind::Denied),
                (15, FailureKind::Rejected),
                (16, FailureKind::Other),
            ] {
                let refused = forge.cancel_auto_merge(mr(iid)).await;
                assert_eq!(refused.map_err(|failure| failure.kind), Err(kind));
            }
            forge.save_title(mr(13)).await.expect("title");
            let paused = forge.read_auto_merge(mr(13)).await.expect("read");
            assert_eq!((paused.head.as_str(), paused.squash), (HEAD, true));
            forge.set_auto_merge(42, &paused).await.expect("set");
            let from = 1_800_000_000;
            let merged = forge.merged_between(mr(12), from, from + 30).await;
            assert_eq!(merged.expect("merged"), vec![17]);
        })
        .await;
        let cancels: Vec<String> = (13..=16)
            .map(|iid| format!("/merge_requests/{iid}/{cancel}"))
            .collect();
        let mut expected: Vec<(&str, &str, Value)> = cancels
            .iter()
            .map(|path| ("POST", path.as_str(), json!({})))
            .collect();
        expected.push(("PUT", "/merge_requests/13", json!({"title": "T13"})));
        expected.push((
            "PUT",
            "/merge_requests/13/merge",
            json!({"sha": HEAD, "merge_when_pipeline_succeeds": true, "squash": true,
                "should_remove_source_branch": false}),
        ));
        assert_writes(&requests, expected);
        let merged = requests
            .iter()
            .find(|request| request.path.contains("state=merged"))
            .expect("merged read");
        assert!(
            merged
                .path
                .contains("updated_after=2027-01-15T08%3A00%3A00Z"),
            "{}",
            merged.path
        );
    }

    #[tokio::test]
    async fn what_a_lift_left_is_filed_by_the_project_s_number_alone() {
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let body = format!("text\n/close {token}");
        let requests = on_lift_stub(async |forge| {
            // The comment's URL is the project's once the comment is there.
            for (title, at) in [("Told", "g/new/-/issues/7"), ("New", "g/p/-/issues/8")] {
                let url = forge.file_left_behind(42, title, &body).await;
                assert_eq!(url, Ok(format!("https://gitlab.example.com/{at}")));
            }
            for title in ["Unlike", "Abroad"] {
                let url = forge.file_left_behind(42, title, &body).await;
                assert!(url.is_err(), "{url:?}");
            }
        })
        .await;
        let by_number = |path: &str| path.starts_with("/api/v4/projects/42/issues");
        assert!(requests.iter().all(|request| by_number(&request.path)));
        // Its text runs no quick action and tells no secret.
        let text = "text\n\\/close <REDACTED-TOKEN>";
        let new = |title: &str| json!({ "title": title, "description": text });
        assert_writes(
            &requests,
            vec![
                ("POST", "/issues/7/notes", json!({ "body": text })),
                ("POST", "/issues", new("New")),
                ("POST", "/issues", new("Unlike")),
                ("POST", "/issues", new("Abroad")),
            ],
        );
    }

    /// Its maintainers are told, though the open issues can't be read.
    #[tokio::test]
    async fn a_failed_lookup_still_files_what_a_lift_left() {
        let requests = on_lift_stub(async |forge| {
            let body = "text\n\\/close <REDACTED-TOKEN>";
            let url = forge.file_left_behind(43, "New", body).await;
            let filed = "https://gitlab.example.com/g/p/-/issues/8";
            assert_eq!(url, Ok(filed.to_owned()));
        })
        .await;
        let sent: Vec<_> = requests
            .iter()
            .map(|request| {
                let path = request.path.split('?').next().unwrap_or_default();
                (request.method.as_str(), path)
            })
            .collect();
        let issues = "/api/v4/projects/43/issues"; // lint-service-ownership: ok loopback fake GitLab route, not a client request
        let created = format!("{issues}/8");
        assert_eq!(
            sent,
            [("GET", issues), ("POST", issues), ("GET", created.as_str())]
        );
    }

    #[tokio::test]
    async fn an_open_mr_s_unreadable_auto_merge_flag_fails_the_read() {
        on_lift_stub(async |forge| {
            for iid in [17, 18] {
                let read = forge.read_auto_merge(mr(iid)).await;
                let why = format!("!{iid} shows no readable state or auto-merge");
                assert_eq!(read, Err(other(why)));
            }
        })
        .await;
        // A merged MR has no auto-merge left to read.
        let merged = json!({"iid": 13, "state": "merged", "target_branch": "main",
            "sha": HEAD});
        assert!(!auto_merge_row(&merged).expect("merged").set);
    }

    #[test]
    fn a_setting_s_rest_leaves_out_its_field_and_approvals() {
        let row = json!({"id": 1, "name": "r", "approvals_required": 2,
            "approved": true, "users": [{"id": 4}]});
        assert_eq!(
            rest_of(&row, "approvals_required"),
            r#"{"id":1,"name":"r","users":[{"id":4}]}"#
        );
    }
}
