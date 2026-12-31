//! What a merge into the default branch starts on GitLab (#10622): every job of
//! the pipelines of its pushes, of the pipelines that those start, and what
//! other providers report for them.

use super::{super::ci_state, GitLabRepair, failure, project};
use larch_core::{
    gitlab::{GitLabCiStatus, GitLabPipeline, GitLabProjectPath},
    implement_epic::{
        ci::{Check, Producer, missing_check},
        forge::{DefaultCi, Failure, FailureKind},
    },
    red_main::{
        checks::{self, BranchState, MOST_COMMITS},
        enter::Checked,
    },
};
use serde::Deserialize;
use std::collections::BTreeSet;

/// How many of the newest pipelines are always read.
const PIPELINES: usize = 3;

/// A status that a provider reports for a commit, or one of GitLab's own jobs.
#[derive(Deserialize)]
struct Status {
    id: u64,
    name: String,
    #[serde(rename = "status")]
    state: GitLabCiStatus,
    #[serde(default)]
    allow_failure: bool,
    #[serde(default)]
    started_at: Option<String>,
    #[serde(default)]
    finished_at: Option<String>,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    target_url: Option<String>,
}

impl Status {
    fn check(self) -> Check {
        let time = |text: Option<String>| text?.parse::<jiff::Timestamp>().ok();
        let time = |text| time(text).map(jiff::Timestamp::as_second);
        Check {
            job: format!("status-{}", self.name),
            workflow: "status".to_owned(),
            state: ci_state(&self.state, self.allow_failure),
            required: !self.allow_failure,
            started: time(self.started_at).or_else(|| time(self.created_at)),
            completed: time(self.finished_at),
            url: self.target_url.unwrap_or_default(),
            producer: Producer::Unknown,
            ..missing_check(self.name)
        }
    }
}

fn is_failed(pipeline: &GitLabPipeline) -> bool {
    pipeline.status.as_wire() == "failed"
}

impl GitLabRepair<'_> {
    /// The newest pipelines that a push to `branch` or another provider started.
    async fn pushed(&self, branch: &str) -> Result<Vec<GitLabPipeline>, Failure> {
        let own = project(self.project)?;
        let query = [("ref", branch), ("per_page", "100")];
        let path = ["projects", own.as_str(), "pipelines"];
        let (client, stop) = (self.forge.client, self.forge.cancellation);
        let all: Vec<GitLabPipeline> =
            (client.get_json(&path, &query, stop).await).map_err(|error| failure(&error))?;
        let is_push = |own: &GitLabPipeline| {
            let source = own.source.as_deref();
            source.is_none_or(|source| ["push", "external"].contains(&source))
        };
        Ok(all.into_iter().filter(is_push).collect())
    }

    /// What `pipeline` says of its commit, with all that it started. What of
    /// that can't be read goes to `unread`.
    async fn whole(
        &self,
        pipeline: &GitLabPipeline,
        unread: &mut Option<String>,
    ) -> Result<Vec<Check>, Failure> {
        let mut found = Vec::new();
        let mut seen = BTreeSet::from([pipeline.id]);
        let mut next = vec![(self.project.to_owned(), pipeline.id, String::new())];
        while let Some((home, id, name)) = next.pop() {
            let place = (home.as_str(), pipeline.sha.as_str(), "");
            let number = id.to_string();
            let read = self.forge.default_run(place, Some(&number), true, true);
            let read = match read.await {
                Ok(read) => read.unwrap_or_default(),
                Err(error) if !name.is_empty() && is_hidden(&error) => {
                    unread
                        .get_or_insert(format!("the pipeline that `{name}` starts can't be read"));
                    continue;
                }
                Err(error) => return Err(error),
            };
            let own = project(&home)?;
            let bridges = self.forge.bridges_of(&own, id).await?;
            for (bridge, check) in &bridges {
                let Some(child) = &bridge.downstream_pipeline else {
                    continue;
                };
                // The pipeline passes whatever that one does.
                if bridge.allow_failure || !seen.insert(child.id) {
                    continue;
                }
                let name = format!("{name}{}/", check.name);
                match self.home_of(child.project_id, &home, &own).await {
                    Ok(home) => next.push((home, child.id, name)),
                    Err(error) if is_hidden(&error) => {
                        let why = format!("the pipeline that `{name}` starts can't be read");
                        unread.get_or_insert(why);
                    }
                    Err(error) => return Err(error),
                }
            }
            let read = if name.is_empty() {
                let known = bridges.iter().map(|(_, check)| check.job.clone());
                self.with_statuses(&own, pipeline, read, known.collect())
                    .await?
            } else {
                read
            };
            let mut checks = checks::of_pipeline(read);
            for check in &mut checks {
                check.workflow = format!("{name}{}", check.workflow);
                if home != self.project {
                    // Its log is not in this project.
                    check.job = format!("{home}:{}", check.job);
                }
            }
            found.extend(checks);
        }
        Ok(found)
    }

    /// The project of a pipeline that one of `home`, or `own`, started.
    async fn home_of(
        &self,
        id: Option<u64>,
        home: &str,
        own: &GitLabProjectPath,
    ) -> Result<String, Failure> {
        let Some(id) = id else {
            return Ok(home.to_owned());
        };
        let (client, stop) = (self.forge.client, self.forge.cancellation);
        let here = client
            .project(own, stop)
            .await
            .map_err(|error| failure(&error))?;
        if here.id == id {
            return Ok(home.to_owned());
        }
        let there = client.project_by_id(id, stop).await;
        Ok(there.map_err(|error| failure(&error))?.path_with_namespace)
    }

    /// `read` with what other providers report for the pipeline: all statuses
    /// but those of its own jobs and of the bridges `known`.
    async fn with_statuses(
        &self,
        own: &GitLabProjectPath,
        pipeline: &GitLabPipeline,
        mut read: DefaultCi,
        mut known: BTreeSet<String>,
    ) -> Result<DefaultCi, Failure> {
        let id = pipeline.id.to_string();
        let path = [
            "projects",
            own.as_str(),
            "repository",
            "commits",
            &pipeline.sha,
            "statuses",
        ];
        let (client, stop) = (self.forge.client, self.forge.cancellation);
        let all = client
            .get_paged(&path, &[("pipeline_id", &*id)], stop)
            .await;
        let all: Vec<Status> = all.map_err(|error| failure(&error))?;
        known.extend(read.checks.iter().map(|check| check.job.clone()));
        let others = all
            .into_iter()
            .filter(|own| !known.contains(&own.id.to_string()));
        read.checks.extend(others.map(Status::check));
        Ok(read)
    }

    /// The default branch by its pipelines. While a claim waits for one of their
    /// jobs, `is_named`, as many are read as are ever looked at.
    pub(super) async fn merged_pipelines(&self, is_named: bool) -> Result<Checked, Failure> {
        let (_, branch) = self.place().await?;
        let mut all = self.pushed(&branch).await?;
        let mut shas: Vec<&str> = Vec::new();
        let mut last = 0;
        for (at, own) in all.iter().enumerate() {
            if !shas.contains(&own.sha.as_str()) {
                if shas.len() == MOST_COMMITS {
                    break;
                }
                shas.push(&own.sha);
            }
            last = at + 1;
        }
        all.truncate(last);
        let mut commits: Vec<(String, Vec<Check>)> = Vec::new();
        let (mut state, mut unread) = (BranchState::Nothing, None);
        for (at, pipeline) in all.iter().enumerate() {
            let is_open = matches!(state, BranchState::Open(_) | BranchState::Nothing);
            let has_failed = all[at..].iter().any(is_failed);
            if at >= PIPELINES && !is_open && !has_failed && !is_named {
                break;
            }
            let checks = self.whole(pipeline, &mut unread).await?;
            match commits.iter_mut().find(|own| own.0 == pipeline.sha) {
                Some((_, own)) => own.extend(checks),
                None => commits.push((pipeline.sha.clone(), checks)),
            }
            state = checks::judge(&commits);
        }
        Ok(Checked { state, unread })
    }
}

/// Whether the forge says that this account may not see it.
const fn is_hidden(error: &Failure) -> bool {
    matches!(error.kind, FailureKind::Denied | FailureKind::NotFound)
}
