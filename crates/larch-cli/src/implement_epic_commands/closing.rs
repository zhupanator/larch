//! `finish` of an epic of protocol 3 (#9574): it closes the epic only with the
//! evidence of each phase, and keeps the decision with its summary before it asks
//! for the close.
//!
//! The epic's own state says whether it is closed. So a lost reply, or a session
//! that broke off at any place, costs no second close and no work: whoever comes
//! next reads the kept decision ([`decided`]).

use super::{
    Outcome, Run, Verb,
    binding::with_forge,
    bindings::runs,
    checkpoint::{affected, open_work, timelines, write_comments},
    cost_table, landed, progress, recovering, session_requests,
    steps::epic_and_children,
};
use crate::implement_commands::write_atomic;
use larch_core::{
    implement_epic::{
        authority::session_comments,
        blocks::{self, is_done_summary, parts},
        capped,
        closing::{self, DECISION, Figures, Resolved, Review},
        forge::{EpicView, FailureKind, Issue, RunForge},
        landed::owed,
        looping::Terminal,
        owed_check, parse_utc,
        phases::Phase,
        protocol,
        records::gather,
        repair_children::repaired_by,
        table::{StateTable, project_of},
        timeline::Entry,
        unreviewed, utc_now,
    },
    read_optional_text,
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

/// The loop's copy of the decision, the summary with all that the operator is told.
const FILE: &str = "closing.md";

/// How the records of the final review are read.
pub(super) type Evidence<'a> = &'a dyn Fn() -> Result<Review, String>;

/// Where the decision of `run` lies: beside every session of its loop.
fn place(run: &Run) -> PathBuf {
    recovering::loop_of(run).unwrap_or_else(|| run.dir.clone())
}

/// Whether the epic's description, `body`, holds the end: the phase, and every
/// step and question done. A decision counts only with it, so that one kept
/// before the epic was opened again closes nothing.
async fn holds_the_end(forge: &dyn RunForge, epic: &str, body: &str) -> Result<bool, String> {
    let body = parts::unfold(forge, epic, body).await?;
    let Some(state) = blocks::read_state(&body, &runs())? else {
        return Ok(false);
    };
    let closing =
        |it: &larch_core::implement_epic::phases::Progress| it.position.phase == Phase::Closing;
    Ok(state.progress.as_ref().is_some_and(closing)
        && state.waiting.is_empty()
        && state
            .table
            .steps
            .iter()
            .all(|step| step.state.is_finished()))
}

/// The summary of the epic at `view`, which is closed, as it was decided: from the
/// loop's directory `dir`, else from the epic, whose copy lacks what is not for all.
///
/// # Errors
/// Fails on a forge or file error.
async fn decided(
    forge: &dyn RunForge,
    epic: &str,
    view: &EpicView,
    dir: &Path,
) -> Result<Option<String>, String> {
    if !holds_the_end(forge, epic, &view.body).await? {
        return Ok(None);
    }
    let own = |text: &String| is_done_summary(text, &view.url);
    if let Some(text) = read_optional_text(&dir.join(FILE))?.filter(own) {
        return Ok(Some(text));
    }
    let mut gathered = gather(&session_comments(forge, epic).await?);
    let newest_first = std::iter::from_fn(|| gathered.sessions.pop_last());
    Ok(newest_first
        .filter_map(|(_, mut blocks)| blocks.remove(DECISION))
        .map(|kept| kept.text)
        .find(own))
}

/// What `loop-start` prints for an epic of protocol 3 that is closed and whose
/// decision is kept: how it ended, as `loop-end` would have. `None` without one.
///
/// # Errors
/// As [`decided`].
pub(super) fn ended(
    epic: &str,
    view: &EpicView,
    dir: &Path,
) -> Result<Option<Vec<String>>, String> {
    let recorded = blocks::check_protocol(&view.body, &runs()).ok().flatten();
    if !recorded.is_some_and(protocol::keeps_phases) {
        return Ok(None);
    }
    let summary = with_forge(epic, async |forge, _| decided(forge, epic, view, dir).await)?;
    Ok(summary.map(|summary| {
        let mut lines = vec!["done".to_owned()];
        lines.extend(summary.lines().map(str::to_owned));
        lines.push(Terminal::Done.line());
        lines
    }))
}

/// `finish`: what `said` tells is the session's part of the summary.
///
/// # Errors
/// Fails on a forge or file error. An epic that a refused or lost close left open
/// is decided anew by the next `finish`.
pub(super) async fn finish(
    forge: &dyn RunForge,
    run: &Run,
    said: &str,
    evidence: Evidence<'_>,
) -> Verb {
    let epic = run.epic();
    let dir = place(run);
    let (view, children) = epic_and_children(forge, &epic).await?;
    if !view.open
        && let Some(text) = decided(forge, &epic, &view, &dir).await?
    {
        return wrote(run, &text, format!("already-closed {epic}"));
    }
    let table = run.table()?;
    let review = evidence();
    let open = open(forge, run, (&view, &children), &table, &review).await?;
    let review = match review {
        Ok(review) if open.is_empty() => review,
        _ => return Ok(Outcome::with_code(open, 1)),
    };

    let affected = affected(forge, run, &view, &children).await?;
    let (sessions, whole) = timelines(forge, run).await?;
    let spent = cost_table::spent(forge, run, &table, &phase_of).await;
    let now = parse_utc(&utc_now()).unwrap_or_default();
    let entries: Vec<Entry> = sessions.iter().flatten().cloned().collect();
    let figures = Figures {
        times: closing::times(&entries, now).filter(|_| whole),
        spent: spent.as_ref().map_err(String::as_str),
    };
    let of = |said: Option<&str>| {
        let text = closing::summary(said, &review, figures);
        let text = owed_check::reported(&table, &unreviewed::reported(&table, &text));
        let text = capped::reported(&sessions, whole, &session_requests::reported(run, text)?);
        Ok::<_, String>(affected.summary(&view, children.len(), &text))
    };
    let text = of(Some(said))?;
    let line = if view.open {
        // Both copies are there before the close is asked for.
        write_atomic(&dir.join(FILE), &text)?;
        write_comments(forge, &epic, DECISION, &run.session().1, &of(None)?).await?;
        close(forge, &epic).await?;
        format!("closed {epic}")
    } else {
        format!("already-closed {epic}")
    };
    wrote(run, &text, line)
}

fn wrote(run: &Run, summary: &str, line: String) -> Verb {
    run.write("summary.md", summary)?;
    let path = run.dir.join("summary.md");
    Ok(Outcome::ok(vec![
        line,
        format!("summary {}", path.display()),
    ]))
}

/// Close `epic`. The epic, not the reply, says whether it was.
async fn close(forge: &dyn RunForge, epic: &str) -> Result<(), String> {
    let Err(why) = forge.close_epic(epic).await else {
        return Ok(());
    };
    match forge.read_epic(epic).await {
        Ok(view) if !view.open => Ok(()),
        Ok(_) => Err(format!("{epic} was not closed: {why}. Run `finish` again")),
        Err(error) => Err(format!(
            "whether {epic} was closed is not known: {why}; {error}. Run `finish` again"
        )),
    }
}

/// The phase that the step `name` of `table` belongs to.
fn phase_of(table: &StateTable, name: &str) -> Phase {
    let repairs = table
        .get(name)
        .is_some_and(|step| !repaired_by(step).is_empty());
    if repairs {
        Phase::Repairs
    } else {
        Phase::Children
    }
}

/// All that keeps the epic from closing, a line each.
async fn open(
    forge: &dyn RunForge,
    run: &Run,
    (view, children): (&EpicView, &[Issue]),
    table: &StateTable,
    review: &Result<Review, String>,
) -> Result<Vec<String>, String> {
    let epic = run.epic();
    let mut lines = open_work(run, table, children)?;
    if view.open {
        let (_, nested) = forge
            .every_child(&epic)
            .await
            .map_err(|error| error.to_string())?;
        lines.extend(nested.iter().map(|it| {
            format!("open epic {it}: larch closes no epic that holds another: move {it} out of {epic}, or close {epic} by hand and run `finish` again")
        }));
    }
    let told = landed::record_owed(forge, run).await?;
    if let Some(landed) = landed::of_run(run)? {
        for (step, pr) in owed(table, &landed) {
            lines.push(format!("missing landing record of {pr} ({step})"));
            lines.extend(told.iter().filter(|line| line.contains(&pr)).cloned());
        }
    }
    let position = progress::of_run(run)?
        .ok_or("the run keeps no phase")?
        .position;
    let as_text = review.as_ref().map_err(String::as_str);
    lines.extend(closing::missing(position, as_text));
    if let Ok(Review {
        resolution: Some(resolved),
        ..
    }) = review
    {
        lines.extend(unread(forge, resolved).await?);
    }
    if lines.is_empty() && !holds_the_end(forge, &epic, &view.body).await? {
        lines.push(
            "missing checkpoint: the epic's description doesn't say yet that all is done"
                .to_owned(),
        );
    }
    Ok(lines)
}

/// The follow-up issues that are said to tell of a defect, and aren't there.
async fn unread(forge: &dyn RunForge, resolved: &Resolved) -> Result<Vec<String>, String> {
    let told = resolved.left.iter().flat_map(|it| &it.told);
    let issues: BTreeSet<&String> = told
        .filter(|it| it.contains('#') && project_of(it).is_some())
        .collect();
    let mut lines = Vec::new();
    for issue in issues {
        match forge.read_issue(issue).await {
            Ok(_) => {}
            Err(error) if error.kind == FailureKind::NotFound => {
                lines.push(format!("missing follow-up issue {issue}: {error}"));
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(lines)
}
