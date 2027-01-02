//! What blocks an epic or a step from outside the epic (#10673), by the forge's
//! links alone. Nothing of it is kept: each look reads the links again.

use super::{Run, binding::with_forge};
use larch_core::implement_epic::{
    blockers::Blocker,
    blocks,
    forge::{Failure, RunForge},
    table::{StateTable, Step, StepState, one_line, project_of},
    utc_now, waiting,
};
use std::collections::BTreeSet;

/// Leads `next`'s line of a step that doesn't start: `outside <step> <blockers>
/// <why>`, the blockers as the epic's readers may see them.
pub(super) const OUTSIDE: &str = "outside ";
/// Stands for blockers that can't be read.
const UNREAD: &str = "unread";
/// Stands for a blocker whose project the epic doesn't work in.
const ELSEWHERE: &str = "another-project";

/// The open blockers of `item` that are neither a child of `epic` nor the issue
/// of a step of `table`.
async fn blockers(
    forge: &dyn RunForge,
    epic: &str,
    item: &str,
    table: Option<&StateTable>,
) -> Result<Vec<Blocker>, String> {
    let found = forge.outside_blockers(epic, item).await;
    let mut found = found.map_err(|error| one_line(&error.to_string()))?;
    found.retain(|blocker| {
        let mut issues = table.iter().flat_map(|table| &table.steps);
        !issues.any(|step| {
            let issue = step.issue.as_deref().unwrap_or_default();
            issue.eq_ignore_ascii_case(&blocker.reference)
        })
    });
    Ok(found)
}

fn names(blockers: &[Blocker]) -> String {
    let names: Vec<String> = blockers.iter().map(Blocker::named).collect();
    names.join(", ")
}

/// Refuse the start of `epic`, whose unfolded description is `body`, while
/// something outside it blocks it.
///
/// # Errors
/// Names each blocker, or why the links can't be read.
pub(super) fn admit_epic(epic: &str, body: &str) -> Result<(), String> {
    let state = blocks::read_state(body, &super::bindings::runs())?;
    let table = state.as_ref().map(|state| &state.table);
    let found = with_forge(epic, async |forge, _| {
        blockers(forge, epic, epic, table).await
    })
    .map_err(|why| {
        format!("can't read what blocks {epic}, so nothing was started: {why}. Start it again")
    })?;
    if found.is_empty() {
        return Ok(());
    }
    let (until, link) = if found.len() == 1 {
        ("it is closed", "its link is")
    } else {
        ("they are closed", "their links are")
    };
    let under_way = if state.is_some() {
        " Work that is under way stays as it is."
    } else {
        ""
    };
    Err(format!(
        "{epic} is blocked from outside the epic by {}: nothing was started.{under_way} Start it again once {until} or {link} taken away",
        names(&found)
    ))
}

/// A step that doesn't start.
pub(super) struct Kept {
    pub step: String,
    /// Its line of `next`.
    pub line: String,
}

/// The steps that `lines` would start, or ask a person for, for the first time, and that something
/// outside the epic blocks, or may. `looked` has the steps this call read before.
pub(super) fn kept_back(
    run: &Run,
    table: &StateTable,
    lines: &[String],
    looked: &mut BTreeSet<String>,
) -> Vec<Kept> {
    let mut starting: Vec<(&Step, &str)> = Vec::new();
    for line in lines {
        let mut words = line.split(' ');
        let (Some("start" | "chore" | "reformat" | "person"), Some(name)) =
            (words.next(), words.next())
        else {
            continue;
        };
        if let Some(step) = table.get(name)
            && step.state == StepState::Todo
            && let Some(issue) = step.issue.as_deref()
            && looked.insert(name.to_owned())
        {
            starting.push((step, issue));
        }
    }
    if starting.is_empty() {
        return Vec::new();
    }
    let epic = run.epic();
    let read = with_forge(&epic, async |forge, _| {
        let mut read = Vec::new();
        for (_, issue) in &starting {
            read.push(blockers(forge, &epic, issue, Some(table)).await);
        }
        Ok(read)
    })
    .unwrap_or_else(|why| starting.iter().map(|_| Err(one_line(&why))).collect());
    let mut kept = Vec::new();
    for ((step, _), read) in starting.into_iter().zip(read) {
        let (public, why) = match read {
            Ok(found) if found.is_empty() => continue,
            Ok(found) => {
                let mut public: Vec<&str> = Vec::new();
                for blocker in &found {
                    let name = self::public(&epic, table, &blocker.reference);
                    if !public.contains(&name) {
                        public.push(name);
                    }
                }
                (public.join(","), format!("blocked by {}", names(&found)))
            }
            Err(why) => (UNREAD.to_owned(), format!("its links can't be read: {why}")),
        };
        kept.push(Kept {
            step: step.name.clone(),
            line: format!("{OUTSIDE}{} {public} {why}", step.name),
        });
    }
    kept
}

/// `reference` where the epic's readers may know of its project: the epic's own, or
/// that of a step.
fn public<'a>(epic: &str, table: &StateTable, reference: &'a str) -> &'a str {
    fn place(reference: &str) -> Option<&str> {
        let group = || reference.split_once('&').map(|(group, _)| group);
        project_of(reference).or_else(group)
    }
    let own = place(reference);
    let issues = table.steps.iter().filter_map(|step| step.issue.as_deref());
    let is_known = own.is_some_and(|own| {
        std::iter::once(epic)
            .chain(issues)
            .filter_map(place)
            .any(|known| known.eq_ignore_ascii_case(own))
    });
    if is_known { reference } else { ELSEWHERE }
}

/// The step of an `outside` line whose links couldn't be read: they are read again.
pub(super) fn unread(line: &str) -> Option<&str> {
    let (step, rest) = line.strip_prefix(OUTSIDE)?.split_once(' ')?;
    rest.starts_with(&format!("{UNREAD} ")).then_some(step)
}

/// What the epic's readers are told of an `outside` line.
pub(super) fn told(line: &str) -> Option<String> {
    let mut words = line.strip_prefix(OUTSIDE)?.split(' ');
    let (step, blockers) = (words.next()?, words.next()?);
    Some(if blockers == UNREAD {
        format!("step {step} doesn't start, since what blocks its issue can't be read")
    } else {
        format!("step {step} doesn't start before {blockers} outside the epic is closed")
    })
}

/// Note each of the `kept` steps in the run's log, which takes it to the epic: once
/// for the same blockers.
///
/// # Errors
/// Names a log that can't be written.
pub(super) fn note(run: &Run, kept: &[Kept]) -> Result<(), String> {
    let log = run.read("log.md");
    for note in kept.iter().filter_map(|kept| told(&kept.line)) {
        if !log.contains(&note) {
            run.log("-", &waiting::log_line(&utc_now(), "note", &note))?;
        }
    }
    Ok(())
}

/// The run's links that `move` couldn't take away, a line each.
const LINKS_LEFT: &str = "links-left";

/// Keep for the hand-back that `issue`, which left `epic`, may still block it, as the
/// answer `unblocked` says, or forget that it did. Answers the line kept.
///
/// # Errors
/// Names a record that can't be read or written.
pub(super) fn keep_link(
    run: &Run,
    (epic, issue): (&str, &str),
    unblocked: Result<(), Failure>,
) -> Result<Option<String>, String> {
    let named = format!("link-left {issue} ");
    let mut lines = links_left(run)?;
    let before = lines.len();
    lines.retain(|line| !line.starts_with(&named));
    let line = unblocked.err().map(|why| {
        let why = one_line(&why.to_string());
        format!(
            "{named}may still block {epic}, and then no person can start that again: take the link away on {epic}'s page ({why})"
        )
    });
    if line.is_some() || lines.len() != before {
        lines.extend(line.clone());
        lines.push(String::new());
        run.write(LINKS_LEFT, &lines.join("\n"))?;
    }
    Ok(line)
}

/// What [`keep_link`] kept.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn links_left(run: &Run) -> Result<Vec<String>, String> {
    let text = run.read_kept(LINKS_LEFT)?;
    Ok(text.lines().map(str::to_owned).collect())
}
