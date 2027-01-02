//! What a merge into the default branch starts on GitLab (#10622): every job of
//! the pipelines of its pushes, of the pipelines that those start, and what
//! other providers report for them.

use super::{
    super::{GitLabRunForge, Traces, end_state},
    GitLabRepair, failure, project,
};
use larch_core::{
    gitlab::{GitLabCiStatus, GitLabPipeline, GitLabProjectPath},
    implement_epic::{
        ci::{Check, CheckState, Producer, missing_check},
        forge::{DefaultCi, Failure, FailureKind},
    },
    red_main::{
        checks::{self, BranchState, MOST_COMMITS, name_of},
        claim::short_hash,
        enter::{Checked, Reach},
    },
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

/// How many of the newest pipelines are always read.
const PIPELINES: usize = 3;
/// How many pipelines that others started one look follows.
const STARTED: usize = 50;
/// How many of the newest pipelines of each source are listed.
const LISTED: usize = 50;
/// What starts a pipeline of its own for a push.
pub(in super::super) const SOURCES: [&str; 2] = ["push", EXTERNAL];
/// The pipeline that holds what another provider reports.
const EXTERNAL: &str = "external";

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
        let has_ended = self.finished_at.is_some();
        let (state, cause) = end_state(&self.name, &self.state, has_ended, self.allow_failure);
        Check {
            job: format!("status-{}", self.name),
            workflow: "status".to_owned(),
            state,
            cause,
            required: !self.allow_failure,
            started: time(self.started_at).or_else(|| time(self.created_at)),
            completed: time(self.finished_at),
            url: self.target_url.unwrap_or_default(),
            producer: Producer::Unknown,
            ..missing_check(self.name)
        }
    }
}

/// A job by its stage and name.
type Job = (String, String);

/// The jobs that the branch's CI configuration has now.
#[derive(Deserialize)]
struct Configured {
    valid: bool,
    #[serde(default)]
    jobs: Vec<ConfiguredJob>,
}

#[derive(Deserialize)]
struct ConfiguredJob {
    name: String,
    #[serde(default)]
    stage: Option<String>,
}

impl Configured {
    const fn is_known(&self) -> bool {
        self.valid && !self.jobs.is_empty()
    }

    /// Whether it has no `job`, also not as one of several like it, which GitLab
    /// calls `test 1/3` or `test: [a, b]`.
    fn lacks(&self, (stage, name): &Job) -> bool {
        let plain = |name: &str| {
            let name = name.split_once(": [").map_or(name, |own| own.0);
            let part = name.rsplit_once(' ').filter(|(_, part)| {
                let is_count = |text: &str| text.parse::<u32>().is_ok();
                (part.split_once('/')).is_some_and(|(one, all)| is_count(one) && is_count(all))
            });
            part.map_or(name, |own| own.0).to_owned()
        };
        let is_it = |own: &ConfiguredJob| {
            plain(&own.name) == plain(name) && own.stage.as_ref().is_none_or(|own| own == stage)
        };
        !self.jobs.iter().any(is_it)
    }
}

/// A pipeline that a push started, or that one of those did.
struct Pipe {
    home: String,
    id: u64,
    /// What the names of its jobs begin with: the bridges that led to it.
    name: String,
    /// The bridge of the first pipeline that led to it.
    from: Option<Job>,
    /// Its bridges, which are jobs of it.
    bridges: Vec<Check>,
    /// Whether a job of it may have failed, also while others run.
    may_be_red: bool,
}

/// What one look at the branch has read.
#[derive(Default)]
struct Found {
    /// The paths of the projects, by id.
    homes: BTreeMap<u64, String>,
    /// How many pipelines that others started were followed.
    started: usize,
    /// By the name of a check, the job of the first pipeline that it is of.
    owners: BTreeMap<String, Job>,
    /// The pipelines of this project's jobs that GitLab itself failed, by job.
    broken: BTreeMap<String, u64>,
    unread: Option<String>,
}

impl Found {
    fn hidden(&mut self, name: &str) {
        let why = format!("the pipeline that `{name}` starts can't be read");
        self.unread.get_or_insert(why);
    }

    fn unconfigured(&mut self) {
        let why = "the CI configuration of the default branch can't be read, so a job that failed may be gone";
        self.unread.get_or_insert_with(|| why.to_owned());
    }
}

impl GitLabRunForge<'_> {
    /// What other providers report for the pipeline: all statuses but those of
    /// `own_jobs`.
    pub(in super::super) async fn statuses(
        &self,
        own: &GitLabProjectPath,
        pipeline: &GitLabPipeline,
        own_jobs: &[Check],
    ) -> Result<Vec<Check>, Failure> {
        let id = pipeline.id.to_string();
        let path = [
            "projects",
            own.as_str(),
            "repository",
            "commits",
            &pipeline.sha,
            "statuses",
        ];
        let (client, stop) = (self.client, self.cancellation);
        let all = client
            .get_paged(&path, &[("pipeline_id", &*id)], stop)
            .await;
        let all: Vec<Status> = all.map_err(|error| failure(&error))?;
        let is_own = |id: u64| own_jobs.iter().any(|own| own.job == id.to_string());
        let others = all.into_iter().filter(|own| !is_own(own.id));
        Ok(others.map(Status::check).collect())
    }
}

impl GitLabRepair<'_> {
    /// The newest pipelines that a push to `branch` or another provider started,
    /// the newest first, and the oldest one behind which some aren't listed.
    async fn pushed(&self, branch: &str) -> Result<(Vec<GitLabPipeline>, Option<u64>), Failure> {
        let own = project(self.project)?;
        let path = ["projects", own.as_str(), "pipelines"];
        let (client, stop) = (self.forge.client, self.forge.cancellation);
        let mut all: Vec<GitLabPipeline> = Vec::new();
        let mut cut = None;
        let listed = LISTED.to_string();
        for source in SOURCES {
            let query = [("ref", branch), ("source", source), ("per_page", &*listed)];
            let own: Vec<GitLabPipeline> =
                (client.get_json(&path, &query, stop).await).map_err(|error| failure(&error))?;
            if own.len() >= LISTED {
                cut = cut.max(own.iter().map(|own| own.id).min());
            }
            all.extend(own);
        }
        all.sort_by_key(|own| std::cmp::Reverse(own.id));
        Ok((all, cut))
    }

    /// `pipeline` and all that it started. What of that can't be read is told.
    async fn started(
        &self,
        pipeline: &GitLabPipeline,
        found: &mut Found,
    ) -> Result<Vec<Pipe>, Failure> {
        let may_be_red = |status: &GitLabCiStatus| status.as_wire() != "success";
        let mut all = Vec::new();
        let mut seen = BTreeSet::from([pipeline.id]);
        let mut next = vec![Pipe {
            home: self.project.to_owned(),
            id: pipeline.id,
            name: String::new(),
            from: None,
            bridges: Vec::new(),
            may_be_red: may_be_red(&pipeline.status),
        }];
        while let Some(mut pipe) = next.pop() {
            let own = project(&pipe.home)?;
            let bridges = match self.forge.bridges_of(&own, pipe.id).await {
                Ok(bridges) => bridges,
                Err(error) if pipe.from.is_some() && is_hidden(&error) => {
                    found.hidden(&pipe.name);
                    continue;
                }
                Err(error) => return Err(error),
            };
            for (bridge, check) in bridges {
                let job = (check.workflow.clone(), check.name.clone());
                let name = format!("{}{}/", pipe.name, self.shown(&pipe.home, &check.name));
                pipe.bridges.push(check);
                let Some(child) = bridge.downstream_pipeline else {
                    continue;
                };
                // The pipeline passes whatever that one does.
                if bridge.allow_failure || !seen.insert(child.id) {
                    continue;
                }
                if found.started == STARTED {
                    let why = format!("only {STARTED} of the pipelines that others start are read");
                    found.unread.get_or_insert(why);
                    continue;
                }
                found.started += 1;
                match self.home_of(child.project_id, &pipe.home, found).await {
                    Ok(home) => next.push(Pipe {
                        home,
                        id: child.id,
                        name,
                        from: pipe.from.clone().or(Some(job)),
                        bridges: Vec::new(),
                        may_be_red: child.status.as_ref().is_none_or(may_be_red),
                    }),
                    Err(error) if is_hidden(&error) => found.hidden(&name),
                    Err(error) => return Err(error),
                }
            }
            all.push(pipe);
        }
        Ok(all)
    }

    /// What a claim and an issue may say of the job or stage `text` of the
    /// project `home`. Another project's may be private, so it is a hash there.
    fn shown(&self, home: &str, text: &str) -> String {
        if home == self.project {
            return text.to_owned();
        }
        short_hash(&format!("{home}\n{text}"))
    }

    /// What `pipeline`, with all that it `started`, says of its commit.
    async fn whole(
        &self,
        pipeline: &GitLabPipeline,
        started: &[Pipe],
        found: &mut Found,
    ) -> Result<Vec<Check>, Failure> {
        let mut all = Vec::new();
        for pipe in started {
            let read = match self.checks_of(pipeline, pipe).await {
                Err(error) if pipe.from.is_some() && is_hidden(&error) => {
                    found.hidden(&pipe.name);
                    continue;
                }
                read => read?,
            };
            for mut check in checks::of_pipeline(read) {
                let job = (check.workflow.clone(), check.name.clone());
                // A status and a pipeline have another kind of id.
                let is_job = check.job.parse::<u64>().is_ok();
                let own = |text: &str| self.shown(&pipe.home, text);
                check.workflow = format!("{}{}", pipe.name, own(&check.workflow));
                check.name = own(&check.name);
                if check.state == CheckState::Missing
                    && let Some(why) = &check.cause
                {
                    found.unread.get_or_insert_with(|| {
                        if pipe.home == self.project {
                            return why.clone();
                        }
                        let name = &check.name;
                        format!("the job `{name}` ended in a status that larch doesn't know")
                    });
                }
                if pipe.home != self.project {
                    // Its log is not in this project.
                    check.job = format!("of-{}", check.job);
                }
                if is_job && check.infra.is_some() && pipe.home == self.project {
                    found.broken.insert(check.job.clone(), pipe.id);
                }
                if let Some(job) = pipe.from.clone().or_else(|| is_job.then_some(job)) {
                    found.owners.insert(name_of(&check), job);
                }
                all.push(check);
            }
        }
        Ok(all)
    }

    /// The checks of `pipe`, which `first` or one that it started is.
    async fn checks_of(&self, first: &GitLabPipeline, pipe: &Pipe) -> Result<DefaultCi, Failure> {
        let own = project(&pipe.home)?;
        let (client, stop) = (self.forge.client, self.forge.cancellation);
        let read = client.pipeline(&own, pipe.id, stop).await;
        let read = read.map_err(|error| failure(&error))?;
        let mut checks = self
            .forge
            .default_branch_jobs(&own, pipe.id, Traces::IfReadable)
            .await?;
        checks.extend(pipe.bridges.iter().cloned());
        if pipe.from.is_none() {
            let others = self.forge.statuses(&own, first, &checks).await?;
            checks.extend(others);
        }
        let ended = read
            .finished_at
            .as_deref()
            .map(str::parse::<jiff::Timestamp>);
        // One of another provider's has no configuration that could fail.
        let is_external = first.source.as_deref() == Some(EXTERNAL) && pipe.from.is_none();
        Ok(DefaultCi {
            status: if is_external {
                String::new()
            } else {
                read.status.as_wire().to_owned()
            },
            url: self.forge.pipeline_url(&own, &read),
            ended: ended.and_then(Result::ok).map(jiff::Timestamp::as_second),
            checks,
            ..DefaultCi::default()
        })
    }

    /// The project `id` of a pipeline that one of `home` started.
    async fn home_of(
        &self,
        id: Option<u64>,
        home: &str,
        found: &mut Found,
    ) -> Result<String, Failure> {
        let Some(id) = id else {
            return Ok(home.to_owned());
        };
        let (client, stop) = (self.forge.client, self.forge.cancellation);
        if found.homes.is_empty() {
            let here = client.project(&project(self.project)?, stop).await;
            let here = here.map_err(|error| failure(&error))?;
            // As the caller calls it, whose name every other place compares.
            found.homes.insert(here.id, self.project.to_owned());
        }
        if let Some(known) = found.homes.get(&id) {
            return Ok(known.clone());
        }
        let there = client.project_by_id(id, stop).await;
        let there = there.map_err(|error| failure(&error))?.path_with_namespace;
        found.homes.insert(id, there.clone());
        Ok(there)
    }

    /// The default branch by its pipelines.
    pub(super) async fn merged_pipelines(&self, reach: Reach) -> Result<Checked, Failure> {
        let (_, branch) = self.place().await?;
        let mut found = Found::default();
        let mut all = Vec::new();
        let mut shas: Vec<String> = Vec::new();
        let (pushed, cut) = self.pushed(&branch).await?;
        let mut is_whole = cut.is_none();
        for pipeline in pushed {
            if !shas.contains(&pipeline.sha) {
                if shas.len() == MOST_COMMITS {
                    // All of these commits that wasn't listed is older.
                    is_whole |= cut < Some(pipeline.id);
                    break;
                }
                shas.push(pipeline.sha.clone());
            }
            let started = self.started(&pipeline, &mut found).await?;
            all.push((pipeline, started));
        }
        if !is_whole {
            let why = format!("only the {LISTED} newest pipelines of the default branch are read");
            found.unread.get_or_insert(why);
        }
        let mut commits: Vec<(String, Vec<Check>)> = Vec::new();
        let mut state = BranchState::Nothing;
        for (at, (pipeline, started)) in all.iter().enumerate() {
            let is_open = matches!(state, BranchState::Open(_) | BranchState::Nothing);
            let mut left = all[at..].iter().flat_map(|own| &own.1);
            let may_be_red = left.any(|pipe| pipe.may_be_red);
            if at >= PIPELINES && !is_open && !may_be_red && reach == Reach::Newest {
                break;
            }
            let checks = self.whole(pipeline, started, &mut found).await?;
            commits.push((pipeline.sha.clone(), checks));
            state = checks::judge(&commits);
        }
        if let BranchState::Known(verdict) = &state {
            let failed = verdict.failed.iter().map(|own| name_of(&own.check));
            let failed = failed.collect();
            let gone = (self.gone(&branch, failed, &all, &commits, &mut found)).await?;
            if !gone.is_empty() {
                for (_, checks) in &mut commits {
                    checks.retain(|check| !gone.contains(&name_of(check)));
                }
                state = checks::judge(&commits);
            }
        }
        Ok(Checked {
            state,
            broken: self.broken(&commits, &mut found).await?,
            unread: found.unread,
            names: checks::names(&commits),
        })
    }

    /// The jobs that GitLab itself failed and that nobody ran again yet. One that
    /// it failed twice is told.
    async fn broken(
        &self,
        commits: &[(String, Vec<Check>)],
        found: &mut Found,
    ) -> Result<Vec<String>, Failure> {
        let own = project(self.project)?;
        let (client, stop) = (self.forge.client, self.forge.cancellation);
        let mut again = Vec::new();
        for check in checks::broken(commits) {
            let Some(pipeline) = found.broken.get(&check.job) else {
                continue;
            };
            let jobs = client.pipeline_jobs(&own, *pipeline, true, stop).await;
            let jobs = jobs.map_err(|error| failure(&error))?;
            let this = jobs.iter().find(|job| job.id.to_string() == check.job);
            let tries = jobs.iter().filter(|job| {
                this.is_some_and(|this| (&this.name, &this.stage) == (&job.name, &job.stage))
            });
            if tries.count() > 1 {
                let name = name_of(check);
                let why = format!("GitLab itself failed `{name}` twice");
                found.unread.get_or_insert(why);
            } else {
                again.push(check.job.clone());
            }
        }
        Ok(again)
    }

    /// Those of the checks `failed` whose job the default branch has no more.
    /// None, when its configuration can't be read, which is told.
    async fn gone(
        &self,
        branch: &str,
        mut failed: BTreeSet<String>,
        all: &[(GitLabPipeline, Vec<Pipe>)],
        commits: &[(String, Vec<Check>)],
        found: &mut Found,
    ) -> Result<BTreeSet<String>, Failure> {
        failed.retain(|name| found.owners.contains_key(name));
        if failed.is_empty() {
            return Ok(failed);
        }
        let own = project(self.project)?;
        let (client, stop) = (self.forge.client, self.forge.cancellation);
        let Ok(head) = client.branch(&own, branch, stop).await else {
            found.unconfigured();
            return Ok(BTreeSet::new());
        };
        for ((pipeline, _), (sha, checks)) in all.iter().zip(commits) {
            // The branch has it as it is now.
            if *sha == head.commit.id && pipeline.source.as_deref() != Some(EXTERNAL) {
                for check in checks {
                    failed.remove(&name_of(check));
                }
            }
        }
        if failed.is_empty() {
            return Ok(failed);
        }
        let path = ["projects", own.as_str(), "ci", "lint"];
        let query = [("include_jobs", "true")];
        let read = client.get_json::<Configured>(&path, &query, stop).await;
        let Some(configured) = read.ok().filter(Configured::is_known) else {
            found.unconfigured();
            return Ok(BTreeSet::new());
        };
        failed.retain(|name| {
            let job = found.owners.get(name);
            job.is_some_and(|job| configured.lacks(job))
        });
        Ok(failed)
    }
}

/// Whether the forge says that this account may not see it.
const fn is_hidden(error: &Failure) -> bool {
    matches!(error.kind, FailureKind::Denied | FailureKind::NotFound)
}
