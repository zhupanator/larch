//! Fixes what a child's first round is about (#9552): the texts, the rules, and
//! a copy of the commits, all in the step's own directory.
//!
//! The commits come from the owner's clone, since the first review may start
//! before they are pushed. From then on nothing of that clone is read: its
//! branch may move, and it may be gone.

use super::super::{
    ReviewFirstArgs, Run,
    clone::Git,
    read_file,
    review_cli::{ReviewClone, context},
    round_files::write_durable,
};
use crate::review_engine_commands::{
    child_rounds::folder,
    driving::{load, save, text},
    searching::rule_files,
};
use larch_adapters::GixRepository;
use larch_core::{
    Head, RepositoryRead as _, Revision as GitRevision,
    implement_epic::{
        forge::{ChangeRequest, ChangeState, RunForge},
        staging::{issue_text, listed_paths},
        table::project_of,
    },
    review_engine::{
        fixed::{Fixed, FixedChange, FixedText, Opened},
        subject::{Commit, Digest, Place, Revision},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

/// The record of the inputs, in the round's directory. It is written last.
const INPUTS: &str = "inputs.json";
/// The texts, and below `rules/` the rule files.
const TEXTS: &str = "inputs";
const RULES: &str = "rules";
/// The clone that holds every commit of the round.
const COMMITS: &str = "commits";

/// A round's inputs and where they are.
pub struct Inputs {
    dir: PathBuf,
    pub fixed: Fixed,
}

impl Inputs {
    /// Those of the round `place` of the step in `step_dir`, `None` before they
    /// are fixed.
    ///
    /// # Errors
    /// A record that can't be read.
    pub fn of(step_dir: &Path, place: &Place) -> Result<Option<Self>, String> {
        let dir = folder(step_dir, place.round);
        let fixed = load::<Fixed>(&dir, INPUTS, place)?;
        Ok(fixed.map(|fixed| Self { dir, fixed }))
    }

    pub fn commits(&self) -> PathBuf {
        self.dir.join(COMMITS)
    }

    /// The texts and the rules, each as it was fixed.
    ///
    /// # Errors
    /// One that is gone or was changed.
    pub fn texts(&self) -> Result<[Vec<(String, String)>; 2], String> {
        let texts = self.dir.join(TEXTS);
        let read = |dir: PathBuf, all: &[FixedText]| {
            let one = |it: &FixedText| match text(&dir.join(&it.name))? {
                Some(text) if Digest::of(&text) == it.digest => Ok((it.name.clone(), text)),
                _ => Err(format!(
                    "{}: it isn't the text that the round was given",
                    dir.join(&it.name).display()
                )),
            };
            all.iter().map(one).collect::<Result<Vec<_>, String>>()
        };
        Ok([
            read(texts.clone(), &self.fixed.texts)?,
            read(texts.join(RULES), &self.fixed.rules)?,
        ])
    }

    /// Record `fixed` in place of what is there.
    ///
    /// # Errors
    /// It can't be written.
    pub fn replace(&mut self, fixed: Fixed) -> Result<(), String> {
        save(&self.dir, INPUTS, &fixed)?;
        self.fixed = fixed;
        Ok(())
    }
}

/// The open PRs of the step, by those that the call or the state names.
///
/// # Errors
/// One that can't be read.
pub async fn opened(
    forge: &dyn RunForge,
    run: &Run,
    args: &ReviewFirstArgs,
) -> Result<Vec<(Opened, ChangeRequest)>, String> {
    let table = run.table()?;
    let mut prs = table
        .get(&args.step)
        .map_or_else(Vec::new, |step| step.mr.clone());
    for pr in &args.prs {
        if !prs.contains(pr) {
            prs.push(pr.clone());
        }
    }
    let mut found = Vec::new();
    for pr in prs {
        let change = forge.read_change(&pr).await;
        let change = change.map_err(|error| format!("cannot read {pr}: {error}"))?;
        if change.state != ChangeState::Open {
            continue;
        }
        let project = project_of(&pr).ok_or_else(|| format!("`{pr}` is no PR reference"))?;
        let opened = Opened {
            project: project.to_owned(),
            branch: change.branch.clone(),
            target: change.base.clone(),
            description: FixedChange::described(&change.title, &change.description),
            pr,
        };
        found.push((opened, change));
    }
    Ok(found)
}

/// One of the owner's clones, with the change that is checked out there.
struct Own {
    dir: PathBuf,
    project: String,
    branch: String,
    target: String,
    pr: Option<String>,
    title: String,
    description: String,
}

/// The project whose clone is at `dir`, by its `origin`, and the branch there.
async fn origin(
    forge: &dyn RunForge,
    projects: &BTreeSet<String>,
    dir: &Path,
) -> Result<(String, String, String), String> {
    let failed = |why: &str| format!("{}: {why}", dir.display());
    let repository = GixRepository::open(dir).map_err(|error| failed(&error.to_string()))?;
    let Head::Symbolic { name, .. } =
        (repository.head()).map_err(|error| failed(&error.to_string()))?
    else {
        return Err(failed("it is on no branch with a commit"));
    };
    let name = String::from_utf8_lossy(name.as_bytes()).into_owned();
    let branch = name.strip_prefix("refs/heads/").unwrap_or(&name).to_owned();
    let remotes = repository
        .remotes()
        .map_err(|error| failed(&error.to_string()))?;
    let url = (remotes.into_iter().find(|it| it.name == b"origin")).and_then(|it| it.fetch_url);
    for project in projects {
        let settings = (forge.settings(project).await)
            .map_err(|error| format!("cannot read {project}'s settings: {error}"))?;
        if url.as_deref() == Some(settings.clone_url.as_bytes()) {
            return Ok((project.clone(), branch, settings.default_branch));
        }
    }
    Err(failed("its `origin` is no project of this run"))
}

/// The title and the description in a prepared text, the title in its first line.
fn prepared(text: &str) -> (String, String) {
    let (title, description) = text.trim_start().split_once('\n').unwrap_or((text, ""));
    let title = title.trim().trim_start_matches("# ").trim();
    (title.to_owned(), description.trim().to_owned())
}

/// The changes in the owner's clones that `args` names.
async fn changes(
    forge: &dyn RunForge,
    run: &Run,
    args: &ReviewFirstArgs,
) -> Result<Vec<Own>, String> {
    if args.clone.is_empty() {
        return Err("the review has no inputs yet: name the owner's clone with --clone".to_owned());
    }
    let prs = opened(forge, run, args).await?;
    let table = run.table()?;
    let mut projects: BTreeSet<String> = (table.steps.iter())
        .filter_map(|step| step.issue.as_deref().and_then(project_of))
        .map(str::to_owned)
        .collect();
    projects.extend(prs.iter().map(|(opened, _)| opened.project.clone()));
    let (mut texts, mut targets) = (args.pr_text.iter(), args.target.iter());
    let mut all = Vec::new();
    for dir in &args.clone {
        let (project, branch, default) = origin(forge, &projects, dir).await?;
        let own = |(it, _): &&(Opened, ChangeRequest)| it.project == project && it.branch == branch;
        let (target, pr, title, description) = if let Some((opened, change)) = prs.iter().find(own)
        {
            (
                opened.target.clone(),
                Some(opened.pr.clone()),
                change.title.clone(),
                change.description.clone(),
            )
        } else {
            let file = texts.next().ok_or_else(|| {
                format!(
                    "{branch} of {project} has no PR: give the text it is to have with --pr-text"
                )
            })?;
            let (title, description) = prepared(&read_file(file)?);
            if title.is_empty() {
                return Err(format!("{}: its first line is the title", file.display()));
            }
            (
                targets.next().cloned().unwrap_or(default),
                None,
                title,
                description,
            )
        };
        all.push(Own {
            dir: super::super::real_dir(dir)?,
            project,
            branch,
            target,
            pr,
            title,
            description,
        });
    }
    if let Some((left, _)) =
        (prs.iter()).find(|(it, _)| all.iter().all(|own| own.pr.as_ref() != Some(&it.pr)))
    {
        return Err(format!("--clone names no clone of {}", left.pr));
    }
    Ok(all)
}

/// Copy the commits of `all` into one clone, on the last one's, and give each
/// change's, in order.
async fn copied(dir: &Path, all: &[Own]) -> Result<Vec<Revision>, String> {
    let (last, others) = all.split_last().ok_or("nothing is to be reviewed")?;
    let gone = |path: &Path| match fs::remove_dir_all(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            Err(format!("{}: {error}", path.display()))
        }
        _ => Ok(()),
    };
    let copy = dir.join(COMMITS);
    gone(&copy)?;
    (Git::new(dir).clone_into(&last.dir.to_string_lossy(), COMMITS, &last.project, None)).await?;
    let git = Git::new(&copy);
    for (number, own) in (1..).zip(others) {
        git.bring(number, &own.dir, &own.branch).await?;
    }
    let mut revisions = Vec::new();
    for (number, own) in (1..).zip(all) {
        let head = if number <= others.len() {
            format!("refs/heads/change-{number}")
        } else {
            "HEAD".to_owned()
        };
        let head = commit(&copy, &head)?;
        revisions.push(Revision {
            of: (own.pr.clone())
                .unwrap_or_else(|| FixedChange::unopened(&own.project, &own.branch)),
            base: left_at(&own.dir, &own.target, &head)?,
            head,
        });
    }
    Ok(revisions)
}

fn commit(dir: &Path, name: &str) -> Result<Commit, String> {
    let failed = |error: &dyn std::fmt::Display| format!("{}: {name}: {error}", dir.display());
    let repository = GixRepository::open(dir).map_err(|error| failed(&error))?;
    let id =
        (repository.resolve_revision(&GitRevision::new(name))).map_err(|error| failed(&error))?;
    Commit::new(&id.to_hex())
}

/// Where `head` left the branch `target`, as the owner's clone knows it.
fn left_at(dir: &Path, target: &str, head: &Commit) -> Result<Commit, String> {
    let there = commit(dir, &format!("refs/remotes/origin/{target}"))
        .or_else(|_| commit(dir, &format!("refs/heads/{target}")))?;
    let failed = |error: &dyn std::fmt::Display| format!("{}: {error}", dir.display());
    let repository = GixRepository::open(dir).map_err(|error| failed(&error))?;
    let id = |it: &Commit| repository.resolve_revision(&GitRevision::new(it.as_str()));
    let (there, head) = (
        id(&there).map_err(|error| failed(&error))?,
        id(head).map_err(|error| failed(&error))?,
    );
    let base = (repository.merge_base(&there, &head)).map_err(|error| failed(&error))?;
    Commit::new(&base.to_hex())
}

/// Fix the inputs of the round `place`, of what is checked out in the owner's
/// clones now. Nothing of the round is asked before.
///
/// # Errors
/// What `args` lacks, and what can't be read, copied or written.
pub async fn fix(
    forge: &dyn RunForge,
    run: &Run,
    args: &ReviewFirstArgs,
    place: &Place,
) -> Result<Inputs, String> {
    let step_dir = run.step_dir(&args.step)?;
    let all = changes(forge, run, args).await?;
    let table = run.table()?;
    let row = (table.get(&args.step)).ok_or_else(|| format!("no step `{}`", args.step))?;
    let issue = (row.issue.as_ref()).ok_or_else(|| format!("step {} has no issue", args.step))?;
    let failed = |error| format!("cannot read {issue}: {error}");
    let read = forge.read_issue(issue).await.map_err(failed)?;
    let comments = forge.comments(issue).await.map_err(failed)?;
    let mut texts = vec![(
        "issue.md".to_owned(),
        issue_text(&read.url, &read.title, &read.body, &comments),
    )];
    let round = (args.step.as_str(), u32::from(place.round));
    texts.extend(context::of_round(forge, run, round, (&read, &comments)).await?);

    let dir = folder(&step_dir, place.round);
    fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let revisions = copied(&dir, &all).await?;
    let runner = super::super::programs::programs();
    let copy = ReviewClone::new(&dir.join(COMMITS), &runner);
    let (mut changes, mut rules, mut accepted) = (Vec::new(), Vec::new(), BTreeMap::new());
    for ((number, own), revision) in (1..).zip(&all).zip(revisions) {
        let (base, head) = (revision.base.as_str(), revision.head.as_str());
        let diff = copy.diff(base, head, &[], false).await?;
        let diff = String::from_utf8_lossy(&diff).into_owned();
        texts.push((format!("diff-{number}.patch"), diff));
        let text = format!("# {}\n\n{}\n", own.title.trim(), own.description.trim());
        texts.push((format!("pr-{number}.md"), text));
        let listed = copy.diff(base, head, &[], true).await?;
        let paths = listed_paths(&listed)?;
        let touched = (paths.iter())
            .map(|path| String::from_utf8_lossy(path).into_owned())
            .collect();
        // A change on another one goes where that one goes, by the rules there.
        let below = accepted.get(&(own.project.as_str(), own.target.as_str()));
        let stood = Revision {
            base: below.unwrap_or(&revision.base).clone(),
            ..revision.clone()
        };
        let own_rules = rule_files(&copy, &stood, &touched)?;
        let its = (own.project.as_str(), own.branch.as_str());
        accepted.insert(its, stood.base);
        for (path, text) in own_rules {
            // The rules of several projects are told apart by the project.
            let path = if all.iter().any(|other| other.project != own.project) {
                format!("{}/{path}", own.project)
            } else {
                path
            };
            if rules.iter().all(|(name, _)| *name != path) {
                rules.push((path, text));
            }
        }
        changes.push(FixedChange {
            project: own.project.clone(),
            branch: own.branch.clone(),
            target: own.target.clone(),
            pr: own.pr.clone(),
            revision,
            description: FixedChange::described(&own.title, &own.description),
        });
    }
    let texts_dir = dir.join(TEXTS);
    let fixed = Fixed {
        place: place.clone(),
        changes,
        texts: kept(&texts_dir, &texts)?,
        rules: kept(&texts_dir.join(RULES), &rules)?,
    };
    save(&dir, INPUTS, &fixed)?;
    Ok(Inputs { dir, fixed })
}

/// Write `texts` below `dir`.
fn kept(dir: &Path, texts: &[(String, String)]) -> Result<Vec<FixedText>, String> {
    let one = |(name, text): &(String, String)| {
        let path = dir.join(name);
        let parent = path.parent().unwrap_or(dir);
        fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
        let file = (path.file_name().and_then(|it| it.to_str()))
            .ok_or_else(|| format!("`{name}` is no file's name"))?;
        write_durable(parent, file, text.as_bytes(), None)?;
        Ok(FixedText::of(name, text))
    };
    texts.iter().map(one).collect()
}
