//! What a step's issue refers to, staged for every call of a round (#10081):
//! the epic's description and the other issues that the issue's text names.
//!
//! The round's first call reads them and keeps them in the step directory, as
//! `context-<n>.json`; every later call of the round stages that copy, since an
//! epic's description changes while its run goes on. Where the copy is lost
//! with its machine, the next call reads them anew.

use super::Files;
use crate::implement_epic_commands::{
    Run, locks, named_step, read_file,
    readers::Readers,
    repair_children::{is_one_kept_private, private_steps},
};
use larch_core::{
    implement_epic::{
        epic_snapshot::{Said, said},
        forge::{Comment, FailureKind, Issue, RunForge, for_review},
        staging::{REFERRED_MAX, issue_text, issues_named},
        table::{Step, project_of, reference_step},
    },
    without_epic_proposal,
};
use std::{collections::BTreeSet, fmt::Write as _};

/// The staged `epic.md`, `issues` and `issue-<i>.md` of `round`.
///
/// # Errors
/// An epic or issue whose reading failed for another reason than that it isn't
/// there, and a copy that can't be kept or read.
pub async fn of_round(
    forge: &dyn RunForge,
    run: &Run,
    (step, round): (&str, u32),
    issue: (&Issue, &[Comment]),
) -> Result<Files, String> {
    let path = run.step_dir(step)?.join(format!("context-{round}.json"));
    if !path.is_file() {
        let files = read(forge, run, issue).await?;
        let text = serde_json::to_string(&files).map_err(|error| error.to_string())?;
        // Another call of the round may have kept its own first.
        locks::create(&path, &text)?;
    }
    serde_json::from_str(&read_file(&path)?).map_err(|error| format!("{}: {error}", path.display()))
}

/// The list when there is none.
const NO_ISSUE: &str = "none\n";
/// The file that lists them.
pub const ISSUES: &str = "issues";
/// How the line of one that is staged begins there: one that the issue names, and a
/// [neighbour](neighbours).
const STAGED: &str = "issue-";
const NEIGHBOUR: &str = "neighbour-";
/// How the line of the step's own begins in a child's round.
const OWN: &str = "issue.md ";

/// Name `issue`, the step's own, in the list of `files`: the step can get another one.
pub fn name_own(files: &mut Files, issue: &str) {
    if let Some((_, list)) = files.iter_mut().find(|(name, _)| name == ISSUES) {
        if list == NO_ISSUE {
            list.clear();
        }
        let _ = writeln!(list, "{OWN}{issue}");
    }
}

/// The step's own issue, where `list`, a text of [`ISSUES`], names it.
pub fn own(list: &str) -> Option<String> {
    let issue = list.lines().find_map(|it| it.strip_prefix(OWN));
    issue.map(str::to_owned)
}

/// The issues that `list`, a text of [`ISSUES`], says were staged.
pub fn staged(list: &str) -> impl Iterator<Item = String> {
    let lines = list.lines();
    let given = lines.filter_map(|it| {
        let rest = it
            .strip_prefix(STAGED)
            .or_else(|| it.strip_prefix(NEIGHBOUR));
        rest?.split_once(' ')
    });
    given.map(|(_, reference)| reference.to_owned())
}

/// Whether the file `name` is the text of a neighbour.
pub fn is_neighbour(name: &str) -> bool {
    name.starts_with(NEIGHBOUR)
}

/// The most neighbouring issues that a child's reviewers get.
const NEIGHBOURS: usize = 3;

/// Add to `files`, the texts of [`of_round`], what [`found`] finds for `step`.
///
/// # Errors
/// As [`found`].
pub async fn neighbours(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
    of: (&BTreeSet<&str>, &BTreeSet<String>),
    files: &mut Files,
) -> Result<(), String> {
    let list = (files.iter_mut()).find(|(name, _)| name == ISSUES);
    let (_, list) = list.ok_or("the texts of the round have no list of issues")?;
    let named: Vec<String> = staged(list).collect();
    let found = found(forge, run, step, of, &named).await?;
    if !found.is_empty() && list == NO_ISSUE {
        list.clear();
    }
    let mut texts = Vec::new();
    for (at, (issue, text)) in (1..).zip(found) {
        let name = format!("{NEIGHBOUR}{at}.md");
        let _ = writeln!(list, "{name} {issue}");
        texts.push((name, text));
    }
    files.extend(texts);
    Ok(())
}

/// The issues, each with its text, of at most [`NEIGHBOURS`] other
/// steps whose work feeds `step`'s or uses it: first what its row waits for, then what
/// waits for it, then those whose PR says that it changes an interface in one of the files
/// `touched`, which are this step's. None that the issue `named`, that somebody who reads
/// one of `projects` can't read, or that repairs a private finding. They are context alone,
/// so one that can't be read now is left out.
///
/// # Errors
/// A record of the run that can't be read.
async fn found(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
    (projects, touched): (&BTreeSet<&str>, &BTreeSet<String>),
    named: &[String],
) -> Result<Vec<(String, String)>, String> {
    let (table, private) = (run.table()?, private_steps(run)?);
    let own = named_step(&table, step)?;
    let epic = run.epic();
    let mut known: Vec<String> = (named.iter().cloned().chain(own.issue.clone()))
        .chain([epic.clone()])
        .collect();
    let waits = |one: &Step, other: &Step| {
        (one.blocked_by.iter()).any(|item| reference_step(item).0 == other.name)
    };
    let feeds = table.steps.iter().filter(|it| waits(own, it));
    let uses = table.steps.iter().filter(|it| waits(it, own));
    let others = table.steps.iter().filter(|it| !it.mr.is_empty());
    let planned = feeds.chain(uses).map(|it| (it, true));
    let mut found: Vec<(String, String)> = Vec::new();
    for (other, by_plan) in planned.chain(others.map(|it| (it, false))) {
        if found.len() == NEIGHBOURS {
            break;
        }
        let Some(issue) = &other.issue else { continue };
        if known.iter().any(|it| it.eq_ignore_ascii_case(issue))
            || !by_plan && !says_interface(forge, other, (projects, touched)).await
        {
            continue;
        }
        let mut readers = Readers::new(forge, issue);
        let mut is_open = true;
        for project in projects {
            is_open = is_open && readers.reads_from(project, issue).await;
        }
        let of = (epic.as_str(), Some(run), &private);
        // Whoever can't tell whether it is private gives it to nobody.
        if !is_open
            || !matches!(
                is_one_kept_private(forge, of, (&table, other)).await,
                Ok(false)
            )
        {
            continue;
        }
        if let Ok(Ok(text)) = referred(forge, issue).await {
            known.push(issue.clone());
            found.push((issue.clone(), text));
        }
    }
    Ok(found)
}

/// Whether a PR of `step` in one of `projects` says that it changes an interface whose
/// item names one of the files `touched`.
async fn says_interface(
    forge: &dyn RunForge,
    step: &Step,
    (projects, touched): (&BTreeSet<&str>, &BTreeSet<String>),
) -> bool {
    let own = |pr: &&String| project_of(pr).is_some_and(|it| projects.contains(it));
    for pr in step.mr.iter().filter(own) {
        let Ok(change) = forge.read_change(pr).await else {
            continue;
        };
        let names = |it: &Said| {
            let mut words = it.text.split(|c: char| {
                c.is_whitespace() || matches!(c, '`' | ',' | ';' | ':' | '(' | ')')
            });
            words.any(|word| {
                let word = word.trim_end_matches('.');
                // `[` and `]` are of a link, or of the name.
                let link = word.strip_prefix('[').and_then(|it| it.strip_suffix(']'));
                touched.contains(word) || link.is_some_and(|it| touched.contains(it))
            })
        };
        if said(pr, &change.description).iter().any(names) {
            return true;
        }
    }
    false
}

async fn read(
    forge: &dyn RunForge,
    run: &Run,
    (issue, comments): (&Issue, &[Comment]),
) -> Result<Files, String> {
    let epic = run.epic();
    let view = forge
        .read_epic(&epic)
        .await
        .map_err(|error| format!("cannot read {epic}: {error}"))?;
    let mut files = vec![(
        "epic.md".to_owned(),
        issue_text(
            &view.url,
            &view.title,
            &without_epic_proposal(&view.body),
            &[],
        ),
    )];

    let table = run.table()?;
    let mut projects: Vec<&str> = project_of(&issue.reference).into_iter().collect();
    projects
        .extend((table.steps.iter()).filter_map(|step| step.issue.as_deref().and_then(project_of)));
    let mut text = issue.body.clone();
    for comment in comments {
        text.push('\n');
        text.push_str(&comment.body);
    }
    let mut named = issues_named(&text, &projects);
    let own = [&issue.reference, &epic];
    named.retain(|other| !own.iter().any(|own| own.eq_ignore_ascii_case(other)));

    let mut list = String::new();
    let mut staged = 0;
    for other in named {
        let entry = if !project_of(&other).is_some_and(|project| projects.contains(&project)) {
            // Its text may not be for this step's readers.
            Err("its project is outside the run".to_owned())
        } else if staged == REFERRED_MAX {
            Err(format!("only the first {REFERRED_MAX} are staged"))
        } else {
            referred(forge, &other).await?
        };
        match entry {
            Ok(text) => {
                staged += 1;
                let _ = writeln!(list, "{STAGED}{staged}.md {other}");
                files.push((format!("{STAGED}{staged}.md"), text));
            }
            Err(why) => {
                let _ = writeln!(list, "- {other}: {why}");
            }
        }
    }
    if list.is_empty() {
        list.push_str(NO_ISSUE);
    }
    files.push((ISSUES.to_owned(), list));
    Ok(files)
}

/// The text of `other`, or why it is not staged. A pull request is not: its
/// comments may hold what other reviewers found. Of an issue's own comments those that
/// only members can read are left out.
async fn referred(forge: &dyn RunForge, other: &str) -> Result<Result<String, String>, String> {
    let gone = |kind| {
        matches!(
            kind,
            FailureKind::NotFound | FailureKind::RelatedNotFound | FailureKind::Denied
        )
    };
    let issue = match forge.read_issue(other).await {
        Ok(issue) if issue.url.contains("/pull/") => {
            return Ok(Err("a pull request".to_owned()));
        }
        Ok(issue) => issue,
        Err(error) if gone(error.kind) => return Ok(Err("it can't be read".to_owned())),
        Err(error) => return Err(format!("cannot read {other}: {error}")),
    };
    let comments = forge.comments(other).await;
    let comments = comments.map_err(|error| format!("cannot read {other}'s comments: {error}"))?;
    let (comments, _) = for_review(comments);
    Ok(Ok(issue_text(
        &issue.url,
        &issue.title,
        &without_epic_proposal(&issue.body),
        &comments,
    )))
}
