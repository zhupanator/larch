//! What a step's issue refers to, staged for every call of a round (#10081):
//! the epic's description and the other issues that the issue's text names.
//!
//! The round's first call reads them and keeps them in the step directory, as
//! `context-<n>.json`; every later call of the round stages that copy, since an
//! epic's description changes while its run goes on. Where the copy is lost
//! with its machine, the next call reads them anew.

use super::Files;
use crate::implement_epic_commands::{Run, locks, read_file, round_files::names_in};
use larch_core::{
    implement_epic::{
        forge::{Comment, FailureKind, Issue, RunForge},
        staging::{REFERRED_MAX, issue_text, issues_named},
        table::project_of,
    },
    without_epic_proposal,
};
use std::fmt::Write as _;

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

/// The issues beside its own that the reviewers of `step` were given in any round.
///
/// # Errors
/// A record of them that can't be read.
pub fn others(run: &Run, step: &str) -> Result<Vec<String>, String> {
    let dir = run.step_dir(step)?;
    let mut all = Vec::new();
    for name in names_in(&dir)? {
        let own = name.strip_prefix("context-");
        if own.and_then(|it| it.strip_suffix(".json")).is_none() {
            continue;
        }
        let failed = |error| format!("{}: {error}", dir.join(&name).display());
        let files: Files = serde_json::from_str(&read_file(&dir.join(&name))?).map_err(failed)?;
        let lists = files.iter().filter(|(name, _)| name == "issues");
        let lines = lists.flat_map(|(_, list)| list.lines());
        let given = lines.filter_map(|it| it.strip_prefix("issue-")?.split_once(' '));
        all.extend(given.map(|(_, reference)| reference.to_owned()));
    }
    Ok(all)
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
                let _ = writeln!(list, "issue-{staged}.md {other}");
                files.push((format!("issue-{staged}.md"), text));
            }
            Err(why) => {
                let _ = writeln!(list, "- {other}: {why}");
            }
        }
    }
    if list.is_empty() {
        list.push_str("none\n");
    }
    files.push(("issues".to_owned(), list));
    Ok(files)
}

/// The text of `other`, or why it is not staged. A pull request is not: its
/// comments may hold what other reviewers found.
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
    let comments = forge
        .comments(other)
        .await
        .map_err(|error| format!("cannot read {other}'s comments: {error}"))?;
    Ok(Ok(issue_text(
        &issue.url,
        &issue.title,
        &without_epic_proposal(&issue.body),
        &comments,
    )))
}
