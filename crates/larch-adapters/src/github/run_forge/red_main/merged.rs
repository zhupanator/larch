//! What a merge into the default branch starts on GitHub (#10622): the runs of
//! every workflow, by how each was started and never by its name, and the
//! checks that other providers report for the branch's commits.

use super::{
    super::ci_pages::unknown_conclusion,
    super::{JudgedRuns, encode_path_segment, other_checks, run_file, status_check},
    GitHubRepair, failure, repository, route, settled, text,
};
use larch_core::{
    GitHubRepositoryRef,
    implement_epic::{
        ci::Check,
        ci_absence::{after_merge, after_push, after_run, runs_after},
        forge::{Failure, FailureKind},
    },
    red_main::{
        MainState,
        checks::{self, BranchState, MOST_COMMITS, name_of},
        claim::MAX_WORKFLOW_NAME,
        enter::{Checked, PushRun, Reach},
        main_state, result, shown,
    },
    unknown_result,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// The app by which the workflows report.
const ACTIONS: &str = "github-actions";
const FILES: &str = ".github/workflows/";
/// The workflows of GitHub's own that a push starts, whatever they call the run.
const PUSHED: [&str; 2] = ["dynamic/pages/", "dynamic/dependency-graph/"];
/// The files of the default branch's workflows, and its newest commits with
/// what other providers report for them. In one answer the check runs of each
/// suite would be too much for GitHub.
const BRANCH: &str = "query($owner:String!,$name:String!){repository(owner:$owner,name:$name){object(expression:\"HEAD:.github/workflows\"){... on Tree{entries{name object{... on Blob{text}}}}} defaultBranchRef{target{...own}}}}";
/// One commit of the branch, and what comes before it.
const COMMIT: &str = "query($owner:String!,$name:String!,$id:GitObjectID!){repository(owner:$owner,name:$name){object(oid:$id){...own}}}";
const OWN: &str = "fragment own on Commit{history(first:20){nodes{oid parents(first:1){nodes{oid}} status{contexts{context state createdAt targetUrl}} checkSuites(first:50){totalCount nodes{id status conclusion app{slug}}}}}}";
const RUNS_OF: &str = "query($ids:[ID!]!){nodes(ids:$ids){... on CheckSuite{id app{databaseId slug} checkRuns(first:100,filterBy:{checkType:LATEST}){pageInfo{hasNextPage} nodes{databaseId name status conclusion startedAt completedAt permalink}}}}}";
/// How many suites one request asks about.
const SUITES: usize = 50;
/// How often the branch is asked for a parent that the newest commits leave out,
/// as when long branches were merged into it.
const PARENTS: usize = 3;
/// The newest commits whose checks are always read.
const COMMITS: usize = 3;
/// How long after its cause GitHub may start a run that follows another one,
/// in seconds.
const FOLLOWS: std::ops::RangeInclusive<i64> = -5..=120;

/// One read of the default branch.
#[derive(Clone, Debug, Default)]
pub(super) struct Branch {
    /// The workflows by file, each with its text where that can be read.
    /// `None` when nobody knows which there are.
    files: Option<Files>,
    /// Along the first parents, the newest first.
    commits: Vec<Commit>,
    unread: Option<String>,
}

/// The check runs of each suite that was read. Whether a suite is of a workflow
/// that reported a check of its own.
#[derive(Default)]
struct Suites {
    runs: BTreeMap<String, Vec<Value>>,
    has_own: bool,
    /// Of all checks at the commits, when they were last judged.
    names: BTreeSet<String>,
}

/// Runs that were asked for, and whether there are more.
#[derive(Clone)]
struct Listed {
    rows: Vec<Value>,
    is_cut: bool,
}

#[derive(Clone, Debug)]
struct Commit {
    id: String,
    statuses: Vec<Check>,
    suites: Vec<Suite>,
    /// Why not all its checks are known.
    unread: Option<String>,
}

#[derive(Clone, Debug)]
struct Suite {
    id: String,
    is_actions: bool,
    failed: bool,
    /// An installed app that reports nothing leaves its suite queued.
    is_begun: bool,
}

/// The list at `pointer`. `None` where the answer shows none: it is unread, not
/// empty (#10690).
fn rows<'a>(value: &'a Value, pointer: &str) -> Option<&'a [Value]> {
    let rows = value.pointer(pointer).and_then(Value::as_array);
    rows.map(Vec::as_slice)
}

/// [`rows`], empty where GitHub says with a null at `owner` that there is nothing
/// that could have them.
fn rows_of<'a>(value: &'a Value, owner: &str, pointer: &str) -> Option<&'a [Value]> {
    if value.pointer(owner).is_some_and(Value::is_null) {
        return Some(&[]);
    }
    rows(value, pointer)
}

fn time(row: &Value, key: &str) -> Option<i64> {
    let time = text(row, key).parse::<jiff::Timestamp>().ok()?;
    Some(time.as_second())
}

/// When the first of the runs `rows` began.
fn oldest(rows: &[Value]) -> Option<i64> {
    rows.iter().filter_map(|row| time(row, "created_at")).min()
}

fn commit(row: &Value) -> Commit {
    let status = |row: &Value| {
        status_check(&json!({"context": text(row, "context"),
            "state": text(row, "state").to_lowercase(), "target_url": text(row, "targetUrl"),
            "created_at": text(row, "createdAt"), "updated_at": text(row, "createdAt")}))
    };
    let suite = |row: &Value| Suite {
        id: text(row, "id"),
        is_actions: row.pointer("/app/slug").and_then(Value::as_str) == Some(ACTIONS),
        failed: matches!(
            text(row, "conclusion").as_str(),
            "FAILURE" | "TIMED_OUT" | "STARTUP_FAILURE"
        ),
        is_begun: text(row, "status") != "QUEUED",
    };
    let statuses = rows_of(row, "/status", "/status/contexts");
    let suites = rows(row, "/checkSuites/nodes");
    let count = row
        .pointer("/checkSuites/totalCount")
        .and_then(Value::as_u64);
    // The first commit of all has none. Without the list nobody knows whether it is.
    let parents = rows(row, "/parents/nodes")
        .filter(|all| all.iter().all(|parent| !text(parent, "oid").is_empty()));
    let unread = match (statuses, suites, count) {
        _ if parents.is_none() => Some("shows no readable parents"),
        (Some(_), Some(suites), Some(count)) => (count > suites.len() as u64)
            .then_some("has more check suites than GitHub lists at once"),
        _ => Some("shows no readable checks"),
    };
    let unknown = || {
        let all = statuses.unwrap_or_default().iter();
        let mut all = all.map(|row| (text(row, "context"), text(row, "state")));
        let known = ["SUCCESS", "FAILURE", "ERROR", "PENDING", "EXPECTED"];
        let (name, word) = all.find(|(_, word)| !known.contains(&word.as_str()))?;
        let why = unknown_result("commit status", &name, "state", &word);
        Some(format!("has an unreadable result ({why})"))
    };
    let unread = unread.map(str::to_owned).or_else(unknown);
    Commit {
        id: text(row, "oid"),
        statuses: statuses.unwrap_or_default().iter().map(status).collect(),
        suites: suites.unwrap_or_default().iter().map(suite).collect(),
        unread,
    }
}

/// The workflow files that `answer` lists, `None` when it shows no list of them.
fn files_of(answer: &Value) -> Option<BTreeMap<String, Option<String>>> {
    let entries = rows_of(answer, "/repository/object", "/repository/object/entries")?;
    let files = entries.iter().map(|entry| {
        let body = entry.pointer("/object/text").and_then(Value::as_str);
        let path = format!("{FILES}{}", text(entry, "name"));
        (path, body.map(str::to_owned))
    });
    Some(files.collect())
}

/// Go on along the first parents with the commits of `history`. The id of the
/// next one, if they leave it out.
fn follow(commits: &mut Vec<Commit>, history: &[Value]) -> Option<String> {
    let mut next = history.first();
    while let Some(row) = next.filter(|_| commits.len() < MOST_COMMITS) {
        commits.push(commit(row));
        let parent = row
            .pointer("/parents/nodes/0/oid")
            .and_then(Value::as_str)?;
        next = history.iter().find(|row| text(row, "oid") == parent);
        if next.is_none() && commits.len() < MOST_COMMITS {
            return Some(parent.to_owned());
        }
    }
    None
}

/// The workflows by file, each with its text where that can be read.
type Files = BTreeMap<String, Option<String>>;

/// When a run that a merge started began or ended, and the name of its workflow
/// where that is known: a run that has a title of its own shows that instead.
struct Cause {
    at: i64,
    name: Option<String>,
}

/// Whether a merge into `branch` started the run `row`. One that follows another
/// run names it nowhere, so the time of one of the `causes` has to show it, which
/// its file in `files` names.
fn is_of_merge(row: &Value, branch: &str, causes: &[Cause], files: Option<&Files>) -> bool {
    if text(row, "head_branch") != branch {
        return false;
    }
    match text(row, "event").as_str() {
        "push" => true,
        "workflow_run" => {
            let file = files.and_then(|files| files.get(&run_file(row)));
            let file = file.and_then(Option::as_deref);
            let named = file.and_then(runs_after);
            let is_named = |cause: &Cause| match (&named, &cause.name) {
                (Some(named), Some(name)) => named.contains(name),
                _ => true,
            };
            time(row, "created_at").is_some_and(|at| {
                let mut causes = causes.iter().filter(|cause| is_named(cause));
                causes.any(|cause| FOLLOWS.contains(&(at - cause.at)))
            })
        }
        "dynamic" => {
            let path = run_file(row);
            PUSHED.iter().any(|own| path.starts_with(own))
                || text(row, "display_title").ends_with(&format!("Push on {branch}"))
        }
        _ => false,
    }
}

/// Those of `listed` that a merge started, also through another run.
fn of_merges(listed: Vec<Value>, branch: &str, files: Option<&Files>) -> Vec<Value> {
    let mut causes = Vec::new();
    let mut left = listed;
    let mut found = Vec::new();
    loop {
        let (own, others): (Vec<_>, Vec<_>) =
            (left.into_iter()).partition(|row| is_of_merge(row, branch, &causes, files));
        if own.is_empty() {
            break;
        }
        for row in &own {
            let name = text(row, "name");
            let name = (!name.is_empty() && name != text(row, "display_title")).then_some(name);
            let times = ["created_at", "updated_at"].map(|key| time(row, key));
            causes.extend(times.into_iter().flatten().map(|at| Cause {
                at,
                name: name.clone(),
            }));
        }
        found.extend(own);
        left = others;
    }
    found.sort_by_key(|row| std::cmp::Reverse(row.get("id").and_then(Value::as_u64)));
    found.dedup_by_key(|row| row.get("id").and_then(Value::as_u64));
    found
}

/// How a claim calls each workflow, by its path. Its name, unless two have it. A
/// run that has a title of its own shows that in place of the name.
fn keys(found: &[Value]) -> BTreeMap<String, String> {
    let mut names: BTreeMap<String, Option<String>> = BTreeMap::new();
    for row in found {
        let own = names.entry(run_file(row)).or_default();
        let name = text(row, "name");
        if own.is_none() && !name.is_empty() && name != text(row, "display_title") {
            *own = Some(name);
        }
    }
    let count = |name: &String| names.values().flatten().filter(|own| *own == name).count();
    let key = |(path, name): (&String, &Option<String>)| {
        let own = name.as_ref().filter(|name| count(name) == 1);
        let own = own.unwrap_or(path);
        // The claim is public, and a name may hold a secret.
        let mut key = shown(own);
        if key != *own || key.len() > MAX_WORKFLOW_NAME {
            let row = found.iter().find(|row| run_file(row) == *path);
            let id = row
                .and_then(|row| row.get("workflow_id"))
                .and_then(Value::as_u64);
            let id = format!("#{}", id.unwrap_or(0));
            let mut end = key.len().min(MAX_WORKFLOW_NAME - id.len());
            while !key.is_char_boundary(end) {
                end -= 1;
            }
            key.truncate(end);
            key.push_str(&id);
        }
        (path.clone(), key)
    };
    names.iter().map(key).collect()
}

impl GitHubRepair<'_> {
    async fn read_branch(&self) -> Branch {
        let parts = self.project.split_once('/').unwrap_or_default();
        let ask = |query: &str, id: Option<&str>| {
            let mut variables = json!({"owner": parts.0, "name": parts.1});
            if let Some(id) = id {
                variables["id"] = json!(id);
            }
            let query = format!("{query} {OWN}");
            async move { self.forge.graphql(&query, variables).await }
        };
        let mut branch = Branch::default();
        let answer = match ask(BRANCH, None).await {
            Ok(answer) => answer,
            Err(error) => {
                let why = "the checks of other providers can't be read";
                branch.unread = Some(format!("{why}: {}", error.detail));
                return branch;
            }
        };
        branch.files = files_of(&answer);
        let Some(history) = rows_of(
            &answer,
            "/repository/defaultBranchRef",
            "/repository/defaultBranchRef/target/history/nodes",
        ) else {
            branch.unread = Some("the answer shows no commits of the default branch".to_owned());
            return branch;
        };
        let mut next = follow(&mut branch.commits, history);
        for _ in 0..PARENTS {
            let Some(id) = &next else { break };
            let Ok(answer) = ask(COMMIT, Some(id)).await else {
                break;
            };
            let history = rows(&answer, "/repository/object/history/nodes").unwrap_or_default();
            if history.is_empty() {
                break;
            }
            next = follow(&mut branch.commits, history);
        }
        branch.unread = next.map(|id| {
            format!("the checks of {id}, an earlier commit of the default branch, can't be read")
        });
        let why = |commit: &Commit| Some((commit.id.clone(), commit.unread.clone()?));
        if let Some((id, why)) = branch.commits.iter().find_map(why) {
            branch.unread = Some(format!("{id} {why}, so not all were read"));
        }
        if branch.files.is_none() {
            let why = "the answer shows no list of the workflow files";
            branch.unread.get_or_insert_with(|| why.to_owned());
        }
        branch
    }

    /// What `list`, a list of runs, has first.
    async fn listed(
        &self,
        repository: &GitHubRepositoryRef,
        list: &str,
    ) -> Result<Listed, Failure> {
        let list = route(repository, &format!("{list}&per_page=100"));
        let answer = match self.forge.get(&list).await {
            // The repository was readable a moment ago, so it has no such list.
            Err(error) if error.kind == FailureKind::NotFound => {
                return Ok(Listed {
                    rows: Vec::new(),
                    is_cut: false,
                });
            }
            answer => answer?,
        };
        let runs = answer.get("workflow_runs").and_then(Value::as_array);
        let runs =
            runs.ok_or_else(|| failure(FailureKind::Other, format!("{list} is no list of runs")))?;
        let count = answer.get("total_count").and_then(Value::as_u64);
        Ok(Listed {
            rows: runs.clone(),
            is_cut: count.is_none_or(|count| count > runs.len() as u64),
        })
    }

    /// The runs that a merge into the default branch started, of each workflow
    /// that is there and that a merge still starts.
    pub(super) async fn merged_runs(&self) -> Result<Vec<PushRun>, Failure> {
        let (repository, name) = self.default_branch().await?;
        let mut read = self.read_branch().await;
        let found = self.found_runs(&repository, &name, &mut read).await?;
        if let Ok(mut branch) = self.branch.lock() {
            *branch = Some(read);
        }
        let keys = keys(&found);
        let unreadable = || failure(FailureKind::Other, "a run can't be read".to_owned());
        let mut runs = Vec::new();
        for (path, key) in keys {
            let own: Vec<&Value> = found.iter().filter(|row| run_file(row) == path).collect();
            let read = own
                .iter()
                .map(|row| self.push_run(row, &key).ok_or_else(unreadable));
            let read: Vec<PushRun> = read.collect::<Result<_, _>>()?;
            let newest: Vec<_> = read.iter().map(|own| own.run.clone()).collect();
            if matches!(main_state(&newest), MainState::Red(_)) && !self.is_active(own[0]).await? {
                continue;
            }
            runs.extend(read);
        }
        Ok(runs)
    }

    /// The workflows of those of `listed` that failed after another run from before
    /// the time where one of the `causes` is cut: one that isn't listed may have
    /// caused them.
    fn uncaused(&self, listed: &[Value], causes: [&Listed; 2]) -> Vec<String> {
        let cut = causes.into_iter().filter(|own| own.is_cut);
        let horizon = cut.filter_map(|own| oldest(&own.rows)).max();
        let is_unclear = |row: &&Value| {
            let run = self.push_run(row, "");
            text(row, "event") == "workflow_run"
                && time(row, "created_at") < horizon
                && run.is_some_and(|own| result(&own.run) == Some(false))
        };
        listed.iter().filter(is_unclear).map(run_file).collect()
    }

    /// The rows of [`Self::merged_runs`]. What was left out goes to the
    /// `unread` of `read`.
    async fn found_runs(
        &self,
        repository: &GitHubRepositoryRef,
        name: &str,
        read: &mut Branch,
    ) -> Result<Vec<Value>, Failure> {
        let files = read.files.as_ref();
        // One that can't be read may be started by a merge, in either way.
        let starts = |path: &str, by: &dyn Fn(&str) -> bool| {
            let text = files.and_then(|files| files.get(path));
            text.is_some_and(|text| text.as_ref().is_none_or(|text| by(text)))
        };
        let is_there = |path: &str| {
            !path.starts_with(FILES)
                || files.is_none()
                || starts(path, &|text| after_merge(text, name))
        };
        let paths = || files.into_iter().flat_map(BTreeMap::keys);
        let follows = files.is_none() || paths().any(|path| starts(path, &after_run));
        let at = encode_path_segment(name);
        let of_branch = |event: &str| format!("actions/runs?branch={at}&event={event}");
        let of_push = self.listed(repository, &of_branch("push")).await?;
        let dynamic = self.listed(repository, &of_branch("dynamic")).await?;
        let mut listed = [of_push.rows.clone(), dynamic.rows.clone()].concat();
        let mut is_follow_cut = false;
        if follows {
            let own = self.listed(repository, &of_branch("workflow_run")).await?;
            is_follow_cut = own.is_cut;
            listed.extend(own.rows);
        }
        let mut found = of_merges(listed.clone(), name, files);
        let has_result = |found: &[Value], path: &str| {
            let mut own = found.iter().filter(|row| run_file(row) == path);
            own.any(|row| {
                let run = self.push_run(row, "");
                run.is_some_and(|own| result(&own.run).is_some())
            })
        };
        // What the newest runs of all leave out is asked for by itself.
        let mut missing: Vec<(String, String)> = Vec::new();
        for path in paths().filter(|path| !has_result(&found, path)) {
            let file = encode_path_segment(path.trim_start_matches(FILES));
            let mut ask = |event: &str| {
                let list = format!("actions/workflows/{file}/runs?branch={at}&event={event}");
                missing.push((path.clone(), list));
            };
            if of_push.is_cut && starts(path, &|text| after_push(text, name)) {
                ask("push");
            }
            if is_follow_cut && starts(path, &after_run) {
                ask("workflow_run");
            }
        }
        let mut left_out = None;
        if dynamic.is_cut {
            let all = route(repository, "actions/workflows?per_page=100");
            let all = self.forge.get(&all).await?;
            let own = rows(&all, "/workflows").ok_or_else(|| {
                let why = "the answer shows no list of workflows";
                failure(FailureKind::Other, why.to_owned())
            })?;
            let count = all.get("total_count").and_then(Value::as_u64);
            if count.is_none_or(|count| count > own.len() as u64) {
                left_out = Some("workflows".to_owned());
            }
            for row in own {
                let path = text(row, "path");
                let is_scan = path.starts_with("dynamic/github-code-");
                let is_own = is_scan || PUSHED.iter().any(|own| path.starts_with(own));
                if let Some(id) = row.get("id").and_then(Value::as_u64)
                    && is_own
                    && !has_result(&found, &path)
                {
                    let list = format!("actions/workflows/{id}/runs?branch={at}&event=dynamic");
                    missing.push((path, list));
                }
            }
        }
        let mut followers = Vec::new();
        let mut cut = Vec::new();
        for (path, list) in missing {
            let own = self.listed(repository, &list).await?;
            if list.ends_with("=workflow_run") {
                followers.push((path, own.clone()));
            } else if own.is_cut {
                cut.push(path);
            }
            listed.extend(own.rows);
        }
        found = of_merges(listed.clone(), name, files);
        // A run that isn't listed may follow the oldest known merge.
        let first = oldest(&found);
        let missed = followers.into_iter();
        let missed = missed.filter(|(_, own)| own.is_cut && oldest(&own.rows) > first);
        cut.extend(missed.map(|(path, _)| path));
        let uncaused = self.uncaused(&listed, [&of_push, &dynamic]);
        cut.extend(uncaused.into_iter().filter(|path| is_there(path)));
        left_out = left_out.or_else(|| cut.into_iter().find(|path| !has_result(&found, path)));
        found.retain(|row| is_there(&run_file(row)));
        if let Some(path) = left_out {
            let path = shown(&path);
            let why = format!("the runs of {path} are more than GitHub lists at once");
            read.unread
                .get_or_insert_with(|| format!("{why}, so not all were read"));
        }
        Ok(found)
    }

    /// Whether the workflow of the run `row` can still run: a person may have
    /// switched it off, or have removed one of GitHub's own.
    async fn is_active(&self, row: &Value) -> Result<bool, Failure> {
        let repository = repository(self.project)?;
        let Some(id) = row.get("workflow_id").and_then(Value::as_u64) else {
            return Ok(true);
        };
        let own = route(&repository, &format!("actions/workflows/{id}"));
        match self.forge.get(&own).await {
            Ok(answer) => match text(&answer, "state").as_str() {
                "active" => Ok(true),
                "deleted" | "disabled_fork" | "disabled_inactivity" | "disabled_manually" => {
                    Ok(false)
                }
                state => {
                    let why = format!("the workflow {id} is in the unknown state {state:?}");
                    Err(failure(FailureKind::Other, why))
                }
            },
            Err(error) if error.kind == FailureKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// What other providers say of the default branch.
    pub(super) async fn other_providers(&self, reach: Reach) -> Result<Checked, Failure> {
        let known = self.branch.lock().ok().and_then(|branch| branch.clone());
        let branch = match known {
            Some(branch) => branch,
            None => self.read_branch().await,
        };
        let mut unread = branch.unread.clone();
        let first = |at: usize, suite: &Suite| suite.failed || (at < COMMITS && !suite.is_actions);
        let (mut state, mut suites) = (BranchState::default(), Suites::default());
        if reach == Reach::Newest {
            state = self
                .judged(&branch.commits, first, &mut suites, &mut unread)
                .await?;
        }
        // What is red or open may have passed at a commit that was left out.
        let is_settled = match &state {
            BranchState::Known(own) => own.failed.is_empty(),
            BranchState::Nothing => true,
            BranchState::Open(_) => false,
        };
        if reach == Reach::Whole || suites.has_own || !is_settled {
            state = self
                .judged(&branch.commits, |_, _| true, &mut suites, &mut unread)
                .await?;
        }
        if branch.commits.is_empty() && branch.unread.is_some() {
            // Nothing was read.
            state = BranchState::Open(Vec::new());
        }
        Ok(Checked {
            state,
            unread,
            names: suites.names,
            broken: Vec::new(),
        })
    }

    /// The branch by its statuses and by the suites that `takes` picks. Those
    /// that `known` lacks are read into it.
    async fn judged(
        &self,
        commits: &[Commit],
        takes: impl Fn(usize, &Suite) -> bool,
        known: &mut Suites,
        unread: &mut Option<String>,
    ) -> Result<BranchState, Failure> {
        let suites = commits.iter().enumerate().flat_map(|(at, commit)| {
            let takes = &takes;
            let own = commit.suites.iter();
            own.filter(move |suite| suite.is_begun && takes(at, suite))
        });
        let ids = suites.map(|suite| suite.id.clone());
        let ids: Vec<String> = ids.filter(|id| !known.runs.contains_key(id)).collect();
        for ids in ids.chunks(SUITES) {
            let answer = self.forge.graphql(RUNS_OF, json!({"ids": ids})).await?;
            let suites = rows(&answer, "/nodes");
            if suites.is_none_or(|suites| suites.len() != ids.len()) {
                let why = "the answer shows not every check suite that was asked for";
                unread.get_or_insert_with(|| why.to_owned());
            }
            for suite in suites.unwrap_or_default() {
                let list = rows(suite, "/checkRuns/nodes");
                let more = suite.pointer("/checkRuns/pageInfo/hasNextPage");
                let why = match (list, more.and_then(Value::as_bool)) {
                    (Some(_), Some(false)) => None,
                    (_, Some(true)) => Some("has more than 100 checks"),
                    _ => Some("shows no readable checks"),
                };
                if let Some(why) = why {
                    unread.get_or_insert_with(|| {
                        format!("a check suite {why}, so not all were read")
                    });
                }
                let app = json!({"id": suite.pointer("/app/databaseId"),
                    "slug": suite.pointer("/app/slug")});
                let is_actions = text(&app, "slug") == ACTIONS;
                let runs = known.runs.entry(text(suite, "id")).or_default();
                for row in list.unwrap_or_default() {
                    // A job, which its run answers for.
                    let page = text(row, "permalink");
                    if is_actions && page.contains("/actions/runs/") {
                        continue;
                    }
                    known.has_own |= is_actions;
                    let run = settled(
                        &json!({"id": row.get("databaseId"), "name": row.get("name"),
                        "status": text(row, "status").to_lowercase(),
                        "conclusion": text(row, "conclusion").to_lowercase(),
                        "started_at": row.get("startedAt"),
                        "completed_at": row.get("completedAt"),
                        "html_url": page, "app": app}),
                    );
                    if let Some(why) = unknown_conclusion(&run) {
                        unread.get_or_insert(why);
                    }
                    runs.push(run);
                }
            }
        }
        let checks_of = |commit: &Commit| {
            let own = commit.suites.iter();
            let mut own: Vec<Value> = own
                .filter_map(|suite| known.runs.get(&suite.id))
                .flatten()
                .cloned()
                .collect();
            // The newest one of a name counts, as GitHub has it.
            own.sort_by_key(|row| std::cmp::Reverse(row.get("id").and_then(Value::as_u64)));
            let mut checks = other_checks(&own, &JudgedRuns::default());
            let mut seen = BTreeSet::new();
            checks.retain(|check| seen.insert(name_of(check)));
            checks.extend(commit.statuses.iter().cloned());
            (commit.id.clone(), checks)
        };
        let commits: Vec<_> = commits.iter().map(checks_of).collect();
        known.names = checks::names(&commits);
        Ok(checks::judge(&commits))
    }
}
