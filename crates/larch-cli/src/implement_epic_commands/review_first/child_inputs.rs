//! Fixes what a child's first round is about (#9552): the texts, the rules, and
//! a copy of the commits, all in the step's own directory. A later run of the
//! loop takes them over with the answers.
//!
//! The commits come from the owner's clone, since the first review may start
//! before they are pushed. From then on nothing of that clone is read: its
//! branch may move, and it may be gone.

use super::{
    super::{
        ReviewFirstArgs, Run, all_file_names,
        cleaning::clones_dir,
        clone::Git,
        merge_target::REMOTE,
        read_file,
        recovering::earlier_dirs,
        review_cli::{ReviewClone, context},
        round_files::write_durable,
        round_inputs,
    },
    child_requests::Commits,
    dispatch::{Effects, LOCK, START_LOCK, under_way},
};
use crate::review_engine_commands::{
    child_rounds::folder,
    driving::{load, save, text, written},
    keeping::{DESCRIBED, DESCRIBED_LAST, INPUTS, REVIEWS},
    searching::rule_files,
};
use larch_adapters::{EntryKind, GixRepository, remove_file_if_present};
use larch_core::{
    GitPath, Head, HeldFile, RepositoryRead as _, Revision as GitRevision,
    implement_epic::{
        forge::{ChangeRequest, ChangeState, RunForge, for_review, left_out_line},
        lasting_changes::{Listed, listed},
        staging::{issue_text, listed_lines},
        table::project_of,
    },
    review_engine::{
        division::{Division, File, warning},
        fixed::{Fixed, FixedChange, FixedText, Opened},
        left::Cause,
        material::{Origin, PrChange},
        repairs::Push,
        rounds::ROUNDS,
        subject::{Commit, Digest, Place, Revision},
    },
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, TryLockError},
    io::ErrorKind,
    path::{Path, PathBuf},
};

/// The texts, and below `rules/` the rule files.
const TEXTS: &str = "inputs";
const RULES: &str = "rules";

/// The clone that holds every commit of the round `place`, among the step's
/// clones: its cleaning removes it, and no later run copies it as a record.
fn commits(step_dir: &Path, place: &Place) -> Result<PathBuf, String> {
    Ok(clones_dir(step_dir)?.join(format!("review-commits-{}", place.round)))
}

/// The inputs of each round of the review in `step_dir`, and the round's folder.
///
/// # Errors
/// A record that can't be read.
pub fn rounds(step_dir: &Path) -> Result<Vec<(PathBuf, Fixed)>, String> {
    let mut all = Vec::new();
    for dir in (1..=ROUNDS).map(|round| folder(step_dir, round)) {
        if let Some(fixed) = written::<Fixed>(&dir.join(INPUTS))? {
            all.push((dir, fixed));
        }
    }
    Ok(all)
}

/// The issues that the reviewers of the step in `step_dir` were given in any round, its
/// own as it was then among them. `None` where the text that lists them isn't here as a
/// round was given it, or doesn't name its own.
///
/// # Errors
/// What can't be read.
pub fn given(step_dir: &Path) -> Result<Option<Vec<String>>, String> {
    let mut all = Vec::new();
    let rounds = rounds(step_dir)?;
    for (dir, fixed) in &rounds {
        let list = text(&dir.join(TEXTS).join(context::ISSUES))?;
        let is_it = |list: &String| {
            let own = FixedText::of(context::ISSUES, list);
            fixed.texts.contains(&own)
        };
        let Some(list) = list.filter(is_it) else {
            return Ok(None);
        };
        let Some(own) = context::own(&list) else {
            return Ok(None);
        };
        all.extend(std::iter::once(own).chain(context::staged(&list)));
    }
    Ok((!rounds.is_empty()).then_some(all))
}

/// A round's inputs and where they are.
pub struct Inputs {
    dir: PathBuf,
    /// The clone of [`commits`].
    pub commits: PathBuf,
    pub fixed: Fixed,
}

impl Inputs {
    /// Whether the texts and the commits are here too. They aren't in what came back
    /// from the comments, until they are made again.
    pub fn is_whole(&self) -> bool {
        self.commits.is_dir() && !self.dir.join(AGAIN).exists()
    }

    /// Those of the round `place` of the step in `step_dir`, `None` before they
    /// are fixed.
    ///
    /// # Errors
    /// A record that can't be read.
    pub fn of(step_dir: &Path, place: &Place) -> Result<Option<Self>, String> {
        let dir = folder(step_dir, place.round);
        let Some(fixed) = load::<Fixed>(&dir, INPUTS, place)? else {
            return Ok(None);
        };
        let commits = commits(step_dir, place)?;
        Ok(Some(Self {
            dir,
            commits,
            fixed,
        }))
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

    /// The title and description of the PR `number` as it was reviewed first. `None` where
    /// they were read anew since, and are others by then.
    ///
    /// # Errors
    /// A text that can't be read.
    pub fn first_text(&self, number: u32) -> Result<Option<String>, String> {
        let told = text(&self.dir.join(TEXTS).join(format!("pr-{number}.md")))?;
        let digest = &self.fixed.changes[number as usize - 1].description;
        Ok(told.filter(|told| {
            let plain = told.strip_prefix("# ").and_then(|it| it.strip_suffix('\n'));
            plain.is_some_and(|it| Digest::of(it) == *digest)
        }))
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

/// The open PRs of the step, by those that the call or the state names, and
/// `known`.
///
/// # Errors
/// One that can't be read, or that nothing but the call says is the step's.
pub async fn opened(
    forge: &dyn RunForge,
    run: &Run,
    args: &ReviewFirstArgs,
    known: &[String],
) -> Result<Vec<(Opened, ChangeRequest)>, String> {
    let table = run.table()?;
    let mut prs = table
        .get(&args.step)
        .map_or_else(Vec::new, |step| step.mr.clone());
    for pr in args.prs.iter().chain(known) {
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
        // The review is posted there before anything else asks whose it is.
        if let Some(why) = round_inputs::unproven(forge, run, &args.step, &change).await? {
            return Err(why);
        }
        let project = project_of(&pr).ok_or_else(|| format!("`{pr}` is no PR reference"))?;
        let opened = Opened {
            project: project.to_owned(),
            source: (change.source_project.clone())
                .ok_or_else(|| format!("the forge names no source project of {pr}"))?,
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
    /// Where it goes, and where its branch is.
    project: String,
    source: String,
    branch: String,
    target: String,
    pr: Option<String>,
    title: String,
    description: String,
    /// Where the forge has it leave its target, and the head it says that for.
    left: Option<(String, String)>,
    /// The PR's head on the forge.
    pushed: Option<String>,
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
    let mut unread = None;
    for project in projects {
        let settings = match forge.settings(project).await {
            Ok(settings) => settings,
            // It counts only where no other project is the clone's.
            Err(error) => {
                unread.get_or_insert_with(|| format!("cannot read {project}'s settings: {error}"));
                continue;
            }
        };
        if url.as_deref() == Some(settings.clone_url.as_bytes()) {
            return Ok((project.clone(), branch, settings.default_branch));
        }
    }
    Err(unread.unwrap_or_else(|| failed("its `origin` is no project of this run")))
}

/// The title and the description in a prepared text, the title in its first line.
fn prepared(text: &str) -> (String, String) {
    let (title, description) = text.trim_start().split_once('\n').unwrap_or((text, ""));
    let title = title.trim().trim_start_matches("# ").trim();
    (title.to_owned(), description.trim().to_owned())
}

/// The changes in the owner's clones that `args` names, whose PRs it, the state or
/// `known` names.
async fn changes(
    forge: &dyn RunForge,
    run: &Run,
    args: &ReviewFirstArgs,
    known: &[String],
) -> Result<Vec<Own>, String> {
    if args.clone.is_empty() {
        return Err("the review has no inputs yet: name the owner's clone with --clone".to_owned());
    }
    let prs = opened(forge, run, args, known).await?;
    let table = run.table()?;
    let mut projects: BTreeSet<String> = (table.steps.iter())
        .filter_map(|step| step.issue.as_deref().and_then(project_of))
        .map(str::to_owned)
        .collect();
    projects.extend(prs.iter().map(|(opened, _)| opened.source.clone()));
    let (mut texts, mut targets) = (args.pr_text.iter(), args.target.iter());
    let mut all = Vec::new();
    for dir in &args.clone {
        let (source, branch, default) = origin(forge, &projects, dir).await?;
        let own = |(it, _): &&(Opened, ChangeRequest)| it.source == source && it.branch == branch;
        let dir = super::super::real_dir(dir)?;
        if let Some((opened, change)) = prs.iter().find(own) {
            all.push(Own {
                dir,
                project: opened.project.clone(),
                source,
                branch,
                target: opened.target.clone(),
                pr: Some(opened.pr.clone()),
                title: change.title.clone(),
                description: change.description.clone(),
                left: change
                    .merge_base
                    .clone()
                    .zip(change.merge_base_head.clone()),
                pushed: Some(change.head.clone()),
            });
        } else {
            let file = texts.next().ok_or_else(|| {
                format!(
                    "{branch} of {source} has no PR: give the text it is to have with --pr-text"
                )
            })?;
            let (title, description) = prepared(&read_file(file)?);
            if title.is_empty() {
                return Err(format!("{}: its first line is the title", file.display()));
            }
            all.push(Own {
                dir,
                project: source.clone(),
                source,
                branch,
                target: targets.next().cloned().unwrap_or(default),
                pr: None,
                title,
                description,
                left: None,
                pushed: None,
            });
        }
    }
    // Any other number leaves open which change each is for. With every PR open none is read.
    let unopened = all.iter().filter(|own| own.pr.is_none()).count();
    let given = (args.pr_text.len(), args.target.len());
    // Without any, each goes to the default branch: two of one repository are a stack, also
    // where the PR of one is open. Once PRs were reviewed, one without may be merged.
    let may_be_below = |it: &&Own| it.pr.is_none() || known.is_empty();
    let is_stacked = |own: &Own| {
        let all = all.iter().filter(may_be_below);
        all.filter(|it| it.source == own.source).count() > 1
    };
    let may_stack = all.iter().any(|own| own.pr.is_none() && is_stacked(own));
    let is_short = given.1 < unopened && (given.1 > 0 || may_stack);
    if unopened > 0 && (given.0 > unopened || given.1 > unopened || is_short) {
        return Err(format!(
            "{unopened} of the clones have no PR: give each of these, in the order of --clone, one --pr-text and one --target, and none for a clone whose PR is open. Given were {} and {}",
            given.0, given.1
        ));
    }
    if let Some((left, _)) =
        (prs.iter()).find(|(it, _)| all.iter().all(|own| own.pr.as_ref() != Some(&it.pr)))
    {
        return Err(format!("--clone names no clone of {}", left.pr));
    }
    Ok(all)
}

/// Remove what a call that was cut off left at `path`.
pub(super) fn removed(path: &Path) -> Result<(), String> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            Err(format!("{}: {error}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Clone `from`, of `project`, to `path`, which is there only once it is whole.
pub(super) async fn cloned(from: &Path, path: &Path, project: &str) -> Result<(), String> {
    let new = path.with_extension("new");
    removed(&new)?;
    let (parent, name) = (path.parent().unwrap_or(path), new.file_name());
    let name = name.unwrap_or_default().to_string_lossy();
    (Git::new(parent).clone_into(&from.to_string_lossy(), &name, project, None)).await?;
    fs::rename(&new, path).map_err(|error| format!("{}: {error}", path.display()))
}

/// Copy the commits of `all` into the clone `copy`, on the last one's, and give
/// each change's, in order.
async fn copied(copy: &Path, all: &[Own]) -> Result<Vec<Revision>, String> {
    let (last, others) = all.split_last().ok_or("nothing is to be reviewed")?;
    removed(copy)?;
    cloned(&last.dir, copy, &last.source).await?;
    let git = Git::new(copy);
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
        let head = commit(copy, &head)?;
        revisions.push(Revision {
            of: (own.pr.clone())
                .unwrap_or_else(|| FixedChange::unopened(&own.project, &own.branch)),
            base: left_at(own, &head)?,
            head,
        });
    }
    Ok(revisions)
}

/// Where the owner's clones have the changes of `before` now, in its order. One may
/// still wait for what goes before its push. Their commits are in the clone of `inputs` then.
///
/// # Errors
/// A change without a clone, a head that doesn't go on from its PR's, and what can't be read
/// or copied.
pub async fn heads_of(
    forge: &dyn RunForge,
    run: &Run,
    args: &ReviewFirstArgs,
    inputs: &Inputs,
    before: &[Revision],
) -> Result<Vec<Revision>, String> {
    if args.clone.is_empty() {
        return Err(
            "name the clone that has the repairs with --clone, one for each change".to_owned(),
        );
    }
    let mut all = changes(forge, run, args, &inputs.fixed.prs()).await?;
    let git = Git::new(&inputs.commits);
    let mut now = Vec::new();
    for old in before {
        let own = all.iter().position(|it| it.pr.as_ref() == Some(&old.of));
        if own.is_none() {
            let change = forge.read_change(&old.of).await;
            let change = change.map_err(|error| format!("cannot read {}: {error}", old.of))?;
            if change.state == ChangeState::Merged {
                now.push(old.clone());
                continue;
            }
        }
        let own =
            all.swap_remove(own.ok_or_else(|| format!("--clone names no clone of {}", old.of))?);
        let head = commit(&own.dir, "HEAD")?;
        let pushed = own.pushed.as_deref().unwrap_or_default();
        if pushed != head.as_str() && !Commits::of(&own.dir)?.goes_on(pushed, head.as_str()) {
            return Err(format!(
                "{}: the forge has {}, and the clone {head}, which doesn't go on from it: bring them together, or call again in a minute",
                old.of,
                own.pushed.as_deref().unwrap_or("no head")
            ));
        }
        if head == old.head {
            now.push(old.clone());
            continue;
        }
        let base = left_at(&own, &head)?;
        // By its commit, so that a call that was cut off brings it again.
        git.bring_as(&own.dir, &own.branch, &format!("pushed-{head}"))
            .await?;
        now.push(Revision {
            of: old.of.clone(),
            base,
            head,
        });
    }
    Ok(now)
}

fn commit(dir: &Path, name: &str) -> Result<Commit, String> {
    let failed = |error: &dyn std::fmt::Display| format!("{}: {name}: {error}", dir.display());
    let repository = GixRepository::open(dir).map_err(|error| failed(&error))?;
    let id =
        (repository.resolve_revision(&GitRevision::new(name))).map_err(|error| failed(&error))?;
    Commit::new(&id.to_hex())
}

/// Where `head` left the branch that `own` goes to, as the owner's clone knows
/// it. The clone of a fork doesn't have that branch, so the forge says it there.
fn left_at(own: &Own, head: &Commit) -> Result<Commit, String> {
    let (dir, target) = (own.dir.as_path(), &own.target);
    let there = if own.source == own.project {
        commit(dir, &format!("refs/remotes/origin/{target}"))
            .or_else(|_| commit(dir, &format!("refs/heads/{target}")))?
    } else {
        // Just after a push it may still say that of the head before.
        let left = (own.left.as_ref()).filter(|(_, of)| of == head.as_str());
        let (left, _) = left.ok_or_else(|| {
            format!(
                "the forge doesn't say yet where {head} left `{target}`: push it, or call again in a minute"
            )
        })?;
        commit(dir, left)?
    };
    let failed = |error: &dyn std::fmt::Display| format!("{}: {error}", dir.display());
    let repository = GixRepository::open(dir).map_err(|error| failed(&error))?;
    let id = |it: &Commit| repository.resolve_revision(&GitRevision::new(it.as_str()));
    let (there, head) = (
        id(&there).map_err(|error| failed(&error))?,
        id(head).map_err(|error| failed(&error))?,
    );
    let mut base = (repository.merge_base(&there, &head)).map_err(|error| failed(&error))?;
    // `merge-target` brings the target in by a ref of its own, and leaves this one behind.
    if own.source == own.project
        && let Ok(brought) = commit(dir, &format!("refs/remotes/{REMOTE}/{target}"))
    {
        let brought = id(&brought).map_err(|error| failed(&error))?;
        let other = (repository.merge_base(&brought, &head)).map_err(|error| failed(&error))?;
        if (repository.is_ancestor(&base, &other)).map_err(|error| failed(&error))? {
            base = other;
        }
    }
    Commit::new(&base.to_hex())
}

/// The changes of `all` in the order of those that were reviewed, with their commits as
/// they were then, which the clone `copy` has to have.
fn as_reviewed(all: &[Own], fixed: &Fixed, copy: &Path) -> Result<Vec<Revision>, String> {
    let mut revisions = Vec::new();
    for change in &fixed.changes {
        let revision = &change.revision;
        let own = |it: &&Own| it.pr.as_ref() == Some(&revision.of);
        if !all.iter().any(|it| own(&it)) {
            return Err(format!("--clone names no clone of {}", revision.of));
        }
        for at in [&revision.base, &revision.head] {
            commit(copy, at.as_str()).map_err(|why| {
                format!(
                    "{why}: the review of {} read it, so fetch it there first",
                    revision.of
                )
            })?;
        }
        revisions.push(revision.clone());
    }
    Ok(revisions)
}

/// The changes of `fixed` that aren't among `all` since they were merged. The review
/// has them on record, so none needs a clone of its own.
async fn merged(forge: &dyn RunForge, fixed: &Fixed, all: &[Own]) -> Result<Vec<Own>, String> {
    let mut found = Vec::new();
    for change in &fixed.changes {
        let Some(pr) = change.pr.as_ref() else {
            continue;
        };
        if all.iter().any(|it| it.pr.as_ref() == Some(pr)) {
            continue;
        }
        let now = forge.read_change(pr).await;
        let now = now.map_err(|error| format!("cannot read {pr}: {error}"))?;
        if now.state != ChangeState::Merged {
            continue;
        }
        found.push(Own {
            dir: PathBuf::new(),
            project: change.project.clone(),
            source: change.source.clone(),
            branch: change.branch.clone(),
            target: change.target.clone(),
            pr: Some(pr.clone()),
            title: now.title,
            description: now.description,
            left: None,
            pushed: None,
        });
    }
    Ok(found)
}

/// The mark of inputs whose texts and commits are being made again.
pub const AGAIN: &str = "inputs-again";

/// Fix the inputs of the round `place`, of what is checked out in the owner's
/// clones now. Nothing of the round is asked before. Those that are `known` came back
/// from another machine without their texts and commits, which are made again. Beside them
/// comes what the author is told.
///
/// # Errors
/// What `args` lacks, and what can't be read, copied or written.
pub async fn fix(
    forge: &dyn RunForge,
    run: &Run,
    args: &ReviewFirstArgs,
    place: &Place,
    known: Option<&Fixed>,
) -> Result<(Inputs, Vec<String>), String> {
    let step_dir = run.step_dir(&args.step)?;
    let mut all = changes(forge, run, args, &known.map_or_else(Vec::new, Fixed::prs)).await?;
    let at = |own: &Own| known.and_then(|it| it.changes.iter().position(|it| it.pr == own.pr));
    all.sort_by_key(at);
    let table = run.table()?;
    let row = (table.get(&args.step)).ok_or_else(|| format!("no step `{}`", args.step))?;
    let issue = (row.issue.as_ref()).ok_or_else(|| format!("step {} has no issue", args.step))?;
    let failed = |error| format!("cannot read {issue}: {error}");
    let read = forge.read_issue(issue).await.map_err(failed)?;
    let (comments, internal) = for_review(forge.comments(issue).await.map_err(failed)?);
    let mut texts = vec![(
        "issue.md".to_owned(),
        issue_text(&read.url, &read.title, &read.body, &comments),
    )];
    let round = (args.step.as_str(), u32::from(place.round));
    texts.extend(context::of_round(forge, run, round, (&read, &comments)).await?);

    let dir = folder(&step_dir, place.round);
    fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    if known.is_some() {
        write_durable(&dir, AGAIN, b"", None)?;
    }
    let commits = commits(&step_dir, place)?;
    let here = copied(&commits, &all).await?;
    if let Some(known) = known {
        all.extend(merged(forge, known, &all).await?);
        all.sort_by_key(at);
    }
    let revisions = known.map_or(Ok(here), |known| as_reviewed(&all, known, &commits))?;
    let runner = super::super::programs::programs();
    let copy = ReviewClone::new(&commits, &runner);
    let (mut changes, mut touched, mut sizes) = (Vec::new(), Vec::new(), Vec::new());
    let mut lists = Vec::new();
    for ((number, own), revision) in (1..).zip(&all).zip(revisions) {
        if known.is_none() {
            lists.push(listed(&own.description)?);
        }
        let (base, head) = (revision.base.as_str(), revision.head.as_str());
        let diff = copy.diff(base, head, &[], false).await?;
        let diff = String::from_utf8_lossy(&diff).into_owned();
        texts.push((format!("diff-{number}.patch"), diff));
        let text = description(&own.title, &own.description);
        texts.push((format!("pr-{number}.md"), text));
        let listed = copy.diff(base, head, &[], true).await?;
        // Two names that aren't UTF-8 can come to one.
        let mut paths = BTreeMap::new();
        for (path, lines) in listed_lines(&listed)? {
            *paths
                .entry(String::from_utf8_lossy(path).into_owned())
                .or_default() += lines;
        }
        touched.push(paths.keys().cloned().collect::<BTreeSet<String>>());
        sizes.extend(paths.into_iter().map(|(path, lines)| {
            let change = number;
            (File { change, path }, lines)
        }));
        changes.push(FixedChange {
            project: own.project.clone(),
            source: own.source.clone(),
            branch: own.branch.clone(),
            target: own.target.clone(),
            pr: own.pr.clone(),
            revision,
            description: FixedChange::described(&own.title, &own.description),
        });
    }
    has_named_tests(&copy, &lists, &changes)?;
    let projects = (changes.iter().map(|it| it.project.as_str()))
        .chain(project_of(issue))
        .collect();
    let every = touched.iter().flatten().cloned().collect();
    context::neighbours(forge, run, &args.step, (&projects, &every), &mut texts).await?;
    context::name_own(&mut texts, issue);
    let rules = (accepted(&changes).iter().zip(&touched))
        .map(|(stood, touched)| rule_files(&copy, stood, touched))
        .collect::<Result<Vec<_>, String>>()?;
    let texts_dir = dir.join(TEXTS);
    let mut kept_texts = kept(&texts_dir, &texts)?;
    if let Some(known) = known {
        // Its issue can name others by now, and the answers are of those it named then.
        let goes_by_now = |name: &str| name == context::ISSUES || context::is_neighbour(name);
        kept_texts.retain(|it| !goes_by_now(&it.name) || known.texts.contains(it));
    }
    let fixed = Fixed {
        place: place.clone(),
        changes: known.map_or(changes, |it| it.changes.clone()),
        texts: kept_texts,
        rules: kept(&texts_dir.join(RULES), &named(rules))?,
        division: known.map_or_else(|| Division::of(sizes), |it| it.division.clone()),
    };
    save(&dir, INPUTS, &fixed)?;
    remove_file_if_present(&dir.join(AGAIN))?;
    let mut told = author_lines(fixed.division.lines, &lists);
    told.extend(left_out_line(issue, internal));
    let inputs = Inputs {
        dir,
        commits,
        fixed,
    };
    Ok((inputs, told))
}

/// What the author is told once, when the inputs are fixed: that the change of so many
/// `lines` is large, and what of its `lists` of lasting changes larch looked at.
fn author_lines(lines: usize, lists: &[Listed]) -> Vec<String> {
    let tests: usize = lists.iter().map(|it| it.tests.len()).sum();
    let records: usize = lists.iter().map(|it| it.records).sum();
    let warned = warning(lines).map(|why| format!("large {why}"));
    let listed = format!(
        "lasting changes: {tests} tests named, which are there, and {records} records. Nobody checked whether the list is complete"
    );
    warned.into_iter().chain([listed]).collect()
}

/// Look for each test that one of `lists` names for a failure between two lasting changes,
/// in the files that one of `changes` leaves.
///
/// # Errors
/// One that isn't there, and a commit that can't be read.
fn has_named_tests(
    copy: &ReviewClone<'_>,
    lists: &[Listed],
    changes: &[FixedChange],
) -> Result<(), String> {
    let mut named = lists.iter().flat_map(|it| &it.tests).peekable();
    if named.peek().is_none() {
        return Ok(());
    }
    let repository = copy.repository()?;
    let failed = |error: &dyn std::fmt::Display| format!("cannot look for a named test: {error}");
    for test in named {
        let mut is_there = false;
        for change in changes {
            let head = GitRevision::new(change.revision.head.as_str());
            let head = repository.resolve_revision(&head);
            let files = repository.files_of(&head.map_err(|error| failed(&error))?);
            let files = files.map_err(|error| failed(&error))?;
            let path = GitPath::new(test.path.as_bytes());
            let kind = files.kind(&path).map_err(|error| failed(&error))?;
            if kind != Some(EntryKind::File) {
                continue;
            }
            let text = files.blob(&path).map_err(|error| failed(&error))?;
            let text = text.ok_or_else(|| failed(&format!("{} has no content", test.path)))?;
            is_there |= test.is_in(&String::from_utf8_lossy(&text));
        }
        if !is_there {
            return Err(format!(
                "the list of lasting changes names the test `{}` in `{}`, and it isn't there: name one that is, or write it",
                test.name, test.path
            ));
        }
    }
    Ok(())
}

/// A PR's title and description as its reviewers read them.
pub fn description(title: &str, description: &str) -> String {
    format!("# {}\n\n{}\n", title.trim(), description.trim())
}

/// Each of `changes` from the accepted commit that it goes on: one on another change
/// goes where that one goes, by the rules there.
fn accepted(changes: &[FixedChange]) -> Vec<Revision> {
    let mut known = BTreeMap::new();
    let mut all = Vec::new();
    for change in changes {
        let below = known.get(&(change.project.as_str(), change.target.as_str()));
        let base: &Commit = below.copied().unwrap_or(&change.revision.base);
        known.insert((change.source.as_str(), change.branch.as_str()), base);
        all.push(Revision {
            base: base.clone(),
            ..change.revision.clone()
        });
    }
    all
}

/// The rule files above what the repairs in `since` touched that the round of
/// `inputs` doesn't have, from the same commits as those it has.
///
/// # Errors
/// As [`rule_files`].
pub fn rules_since(inputs: &Inputs, since: &[PrChange]) -> Result<Vec<(String, String)>, String> {
    let runner = super::super::programs::programs();
    let copy = ReviewClone::new(&inputs.commits, &runner);
    let has = |path: &str, text: &str| {
        let mut known = inputs.fixed.rules.iter();
        known.any(|it| it.name == path && it.digest == Digest::of(text))
    };
    let mut all = Vec::new();
    for (number, stood) in (1..).zip(accepted(&inputs.fixed.changes)) {
        let own = since.iter().filter(|it| it.now.of == stood.of);
        let files = own.flat_map(|it| &it.files);
        let touched: BTreeSet<String> = files
            .filter(|(origin, _)| *origin != Origin::Target)
            .map(|(_, path)| path.clone())
            .collect();
        for (path, text) in rule_files(&copy, &stood, &touched)? {
            let own = format!("change-{number}/{path}");
            // Alone it has no `change-1/`, and a directory can have that name.
            let is_alone = inputs.fixed.changes.len() == 1;
            if has(&path, &text) || !is_alone && has(&own, &text) {
                continue;
            }
            all.push((if is_alone { path } else { own }, text));
        }
    }
    Ok(all)
}

/// The rules of each change under names of their own: by their paths, or, where
/// the changes don't have the same ones, all of them by their changes too.
fn named(rules: Vec<Vec<(String, String)>>) -> Vec<(String, String)> {
    if rules.iter().all(|own| *own == rules[0]) {
        return rules.into_iter().next().unwrap_or_default();
    }
    let by_change = |(number, own): (usize, Vec<(String, String)>)| {
        let under = move |(path, text)| (format!("change-{number}/{path}"), text);
        own.into_iter().map(under)
    };
    (1..).zip(rules).flat_map(by_change).collect()
}

/// Take over what an earlier run of the loop has of the round `place`: its
/// answers and its inputs. Gives the clone with its commits and where to clone
/// it. Cut off before that, the next call goes on.
///
/// # Errors
/// An earlier run whose reviewers may still be at work, and what can't be read
/// or copied.
pub fn adopt(
    run: &Run,
    step: &str,
    place: &Place,
    effects: &Effects<'_>,
) -> Result<Option<(PathBuf, PathBuf)>, String> {
    let step_dir = run.step_dir(step)?;
    let own = Inputs::of(&step_dir, place)?;
    let to = commits(&step_dir, place)?;
    if own.as_ref().is_some_and(Inputs::is_whole) {
        return Ok(None);
    }
    // `<run>/steps/<step>` has its answers in `<run>/reviews/<step>`.
    let answers = |step_dir: &Path| {
        let run = step_dir.ancestors().nth(2).unwrap_or(step_dir);
        run.join(REVIEWS).join(step)
    };
    let read = |fixed: &Fixed| -> Vec<(Commit, Commit)> {
        (fixed.revisions().into_iter())
            .map(|it| (it.base, it.head))
            .collect()
    };
    let (mut found, mut has_them) = (None::<(PathBuf, Inputs)>, None);
    // No further back than needed: an older record may be damaged.
    for dir in earlier_dirs(run, step)?.into_iter().rev() {
        let Some(inputs) = Inputs::of(&dir, place)? else {
            continue;
        };
        let commits = inputs.commits.clone();
        let of = read(&inputs.fixed);
        // A run between may have carried the inputs alone, and called nobody.
        if found.is_none() && (commits.is_dir() || answers(&dir).is_dir()) {
            found = Some((dir, inputs));
        }
        if commits.is_dir() && (found.as_ref()).is_some_and(|(_, it)| read(&it.fixed) == of) {
            has_them = Some(commits);
            break;
        }
    }
    let Some((dir, theirs)) = found else {
        return Ok(None);
    };
    if own.is_some_and(|own| own.fixed != theirs.fixed) {
        return Ok(None);
    }
    let _held = still(&dir)?;
    // A job that was started and hasn't got the lock yet.
    if !under_way(run, step, &dir, effects)?.is_empty() {
        return Err(at_work(&dir));
    }
    let (from, into) = (answers(&dir), answers(&step_dir));
    if from.is_dir() && !into.exists() {
        let new = run.dir.join(REVIEWS).join(format!(".{step}.new"));
        removed(&new)?;
        copy_files(&from, &new)?;
        fs::rename(&new, &into).map_err(|error| format!("{}: {error}", into.display()))?;
    }
    let ours = folder(&step_dir, place.round);
    for round in place.round..=ROUNDS {
        let from = folder(&dir, round);
        if from.is_dir() {
            records(&from, &folder(&step_dir, round))?;
        }
    }
    copy_files(&theirs.dir.join(TEXTS), &ours.join(TEXTS))?;
    save(&ours, INPUTS, &theirs.fixed)?;
    Ok(has_them.map(|from| (from, to)))
}

/// Copy the records of a round in `from` that `to` lacks: one that is there never
/// changes. The round is there with its inputs alone, which the caller writes last.
fn records(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|error| format!("{}: {error}", to.display()))?;
    for name in all_file_names(from).map_err(|error| format!("{}: {error}", from.display()))? {
        let path = from.join(&name);
        if name != INPUTS && path.is_file() && !to.join(&name).exists() {
            let bytes = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
            write_durable(to, &name, &bytes, None)?;
        }
    }
    Ok(())
}

/// Hold the first review of the step in `dir`, of an earlier run, so that none
/// of its calls ends, and no job of it starts, while it is copied.
fn still(dir: &Path) -> Result<[HeldFile; 2], String> {
    let held = |name: &str| {
        HeldFile::try_lock(lock_file(dir, name)?).map_err(|(_, error)| match error {
            TryLockError::WouldBlock => at_work(dir),
            TryLockError::Error(error) => format!("{}: {error}", dir.join(name).display()),
        })
    };
    Ok([held(START_LOCK)?, held(LOCK)?])
}

fn at_work(dir: &Path) -> String {
    format!(
        "{}: the first review that an earlier run started still runs. Call again once it has ended",
        dir.display()
    )
}

/// The file of a lock of a step's first review.
///
/// # Errors
/// It can't be opened.
pub fn lock_file(dir: &Path, name: &str) -> Result<fs::File, String> {
    let path = dir.join(name);
    let file = (fs::File::options().create(true).truncate(false).write(true)).open(&path);
    file.map_err(|error| format!("{}: {error}", path.display()))
}

/// Copy each file below `from` to its place below `to`.
fn copy_files(from: &Path, to: &Path) -> Result<(), String> {
    let failed = |path: &Path, error: std::io::Error| format!("{}: {error}", path.display());
    fs::create_dir_all(to).map_err(|error| failed(to, error))?;
    for entry in fs::read_dir(from).map_err(|error| failed(from, error))? {
        let entry = entry.map_err(|error| failed(from, error))?;
        let (path, name) = (entry.path(), entry.file_name());
        let kind = entry.file_type().map_err(|error| failed(&path, error))?;
        if kind.is_dir() {
            copy_files(&path, &to.join(name))?;
        } else if kind.is_file() {
            let bytes = fs::read(&path).map_err(|error| failed(&path, error))?;
            write_durable(to, &name.to_string_lossy(), &bytes, None)?;
        } else {
            return Err(format!("{}: it is no file", path.display()));
        }
    }
    Ok(())
}

/// Why one of the PRs `goes`, each with the branch it goes to, isn't what the
/// newest round up to `last` was given. Without such a round nothing shows it.
///
/// # Errors
/// A round's inputs that can't be read.
pub fn goes_elsewhere(
    step_dir: &Path,
    last: &Place,
    goes: &[(&str, &str)],
) -> Result<Option<String>, String> {
    for round in (1..=last.round).rev() {
        let place = Place {
            round,
            ..last.clone()
        };
        if let Some(fixed) = load::<Fixed>(&folder(step_dir, round), INPUTS, &place)? {
            let elsewhere = |(pr, target): &(&str, &str)| {
                (fixed.elsewhere(pr, target)).map(|why| format!("{pr}: {why}"))
            };
            return Ok(goes.iter().find_map(elsewhere));
        }
    }
    let unknown = |(pr, _): &(&str, &str)| {
        format!("{pr}: no round has on record which branch it was reviewed for")
    };
    Ok(goes.first().map(unknown))
}

/// What the check of a round read of a PR's title and description.
#[derive(Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Described {
    Whole(Digest),
    /// One that repairs of findings were made in alone.
    Staying {
        digest: Digest,
        stays: Vec<Stays>,
    },
}

/// What a description got in place of a change of the code, and which findings it repairs.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Stays {
    pub of: Vec<Cause>,
    pub lines: Vec<Digest>,
    /// The lines' words, where all PRs of the review are of one project: the record is
    /// posted on one of them, and can't tell another project's readers of a private text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<String>,
}

impl Stays {
    /// The lines `words`, which only the record of a review `in_one` project has as such.
    pub fn new(of: Vec<Cause>, words: Vec<String>, in_one: bool) -> Self {
        let lines = words.iter().map(|it| Digest::of(it)).collect();
        let words = if in_one { words } else { Vec::new() };
        Self { of, lines, words }
    }

    /// Whether any of its findings is repaired anew by `pushes`, and the others.
    pub fn anew(&self, pushes: &[Push]) -> (bool, Vec<Cause>) {
        let due = |of: &&Cause| {
            let mut due = pushes.iter().flat_map(|it| &it.repairs.due);
            !due.any(|it| it.cause == **of)
        };
        let others: Vec<Cause> = self.of.iter().filter(due).cloned().collect();
        (others.len() < self.of.len(), others)
    }

    /// Those of its lines that `text` has, or hasn't.
    pub fn part(&self, text: &str, has: bool) -> Self {
        let in_text: BTreeSet<String> = text
            .lines()
            .map(|it| Digest::of(it.trim()).to_string())
            .collect();
        let is_part = |it: &Digest| in_text.contains(&it.to_string()) == has;
        Self {
            of: self.of.clone(),
            lines: self
                .lines
                .iter()
                .filter(|it| is_part(it))
                .cloned()
                .collect(),
            words: { self.words.iter() }
                .filter(|it| is_part(&Digest::of(it)))
                .cloned()
                .collect(),
        }
    }

    /// Its first line, in words where the record or `dir`, which has what the check read,
    /// tells them.
    ///
    /// # Errors
    /// A folder that can't be read.
    pub fn first(&self, dir: &Path) -> Result<Option<String>, String> {
        if let Some(words) = self.words.first() {
            return Ok(Some(words.clone()));
        }
        for name in all_file_names(dir).map_err(|error| format!("{}: {error}", dir.display()))? {
            if name.starts_with("pr-") {
                let read = text(&dir.join(name))?.unwrap_or_default();
                let mut read = read.lines().map(str::trim);
                if let Some(words) = read.find(|it| self.lines.first() == Some(&Digest::of(it))) {
                    return Ok(Some(words.to_owned()));
                }
            }
        }
        Ok(None)
    }
}

impl Described {
    /// The text `told`, in which `stays` has to stay.
    pub fn new(told: &str, stays: Vec<Stays>) -> Self {
        let digest = Digest::of(told);
        if stays.is_empty() {
            Self::Whole(digest)
        } else {
            Self::Staying { digest, stays }
        }
    }

    pub const fn digest(&self) -> &Digest {
        match self {
            Self::Whole(digest) | Self::Staying { digest, .. } => digest,
        }
    }

    pub fn stays(&self) -> &[Stays] {
        match self {
            Self::Whole(_) => &[],
            Self::Staying { stays, .. } => stays,
        }
    }
}

/// What of `stays` isn't in `now`, in words: the line itself where `dir`, which has what
/// the check read, is of this machine.
///
/// # Errors
/// A folder that can't be read.
pub fn lost(pr: &str, stays: &Stays, (dir, now): (&Path, &str)) -> Result<Option<String>, String> {
    let gone = stays.part(now, false);
    if gone.lines.is_empty() {
        return Ok(None);
    }
    let words = gone.first(dir)?;
    let of: Vec<String> = stays.of.iter().map(ToString::to_string).collect();
    let back = words.map_or_else(
        || "its earlier text, which this machine doesn't have".to_owned(),
        |words| format!("`{words}`"),
    );
    Ok(Some(format!(
        "{pr}: its title or description lost the repair of {}, which was checked there: put back {back}",
        of.join(", ")
    )))
}

/// What `file` has under each name, nothing where it isn't there.
///
/// # Errors
/// It can't be read.
pub fn by_name<T: DeserializeOwned>(file: &Path) -> Result<BTreeMap<String, T>, String> {
    (text(file)?)
        .map_or_else(|| Ok(BTreeMap::new()), |it| serde_json::from_str(&it))
        .map_err(|error| format!("{}: {error}", file.display()))
}

/// The record of what has to stay in the PRs' texts after round `round`, and which of its
/// `pushes` came after that record: where no check follows the text is kept once more, with
/// the first repair, else the round's own check has read it.
///
/// # Errors
/// It can't be read.
pub fn described_after<'a>(
    step_dir: &Path,
    round: u8,
    pushes: &'a [Push],
) -> Result<(PathBuf, &'a [Push]), String> {
    let after = folder(step_dir, round).join(DESCRIBED_LAST);
    Ok(if text(&after)?.is_some() {
        (after, pushes.get(1..).unwrap_or_default())
    } else {
        (folder(step_dir, round - 1).join(DESCRIBED), pushes)
    })
}

/// Which of the PRs `now`, each with its title and description, lost a repair that is in
/// them alone, as the name of a guideline's exception, and that a check read until round
/// `last`. Each other change of a description is its owner's. `pushes` came after that
/// round.
///
/// # Errors
/// A record that can't be read.
pub fn unsaid(
    step_dir: &Path,
    last: &Place,
    pushes: &[Push],
    now: &[(&str, String)],
) -> Result<Option<String>, String> {
    if last.round < 2 {
        return Ok(None);
    }
    let (file, pushes) = described_after(step_dir, last.round, pushes)?;
    let dir = file.parent().unwrap_or(step_dir);
    let read: BTreeMap<String, Described> = by_name(&file)?;
    for (pr, now) in now {
        let Some(read) = read.get(*pr) else {
            return Ok(Some(format!(
                "{pr}: `{}` of the step's directory doesn't have what was read of its description",
                file.strip_prefix(step_dir).unwrap_or(&file).display()
            )));
        };
        for it in read.stays().iter().filter(|it| !it.anew(pushes).0) {
            if let Some(why) = lost(pr, it, (dir, now))? {
                return Ok(Some(why));
            }
        }
    }
    Ok(None)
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
