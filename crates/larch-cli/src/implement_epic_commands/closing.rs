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
    cost_table, epic_check, epic_resolution,
    finding::{
        OUTSIDE,
        judged::{in_dir, of_epic},
    },
    issuing, landed, lasting,
    lifting::loop_dir,
    progress,
    readers::{self, Readers},
    recovering, repair_children, revision,
    rule_change::RULE,
    session_requests,
};
use crate::implement_commands::write_atomic;
use larch_core::{
    implement_epic::{
        authority::session_comments,
        blocks::{self, is_done_summary, parts},
        capped,
        closing::{self, DECISION, Figures, Review},
        forge::{EpicView, FailureKind, Issue, RunForge},
        grand_review::Reference,
        handback::recording::digest,
        landed::owed,
        looping::Terminal,
        owed_check, parse_utc,
        phases::{Phase, Progress},
        protocol,
        records::gather,
        repair_children::PRIVATE_FILE,
        resolution::Account,
        table::{StateTable, WaitingRow, project_of},
        timeline::Entry,
        unreviewed, utc_now, withheld_words,
    },
    read_optional_text, redact_issue_text_outbound,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    path::{Path, PathBuf},
};

/// The loop's copy of the decision, the summary with all that the operator is told.
const FILE: &str = "closing.md";

/// The folder of a run's notes for the operator alone, which the session's text names. No
/// step has such a name.
const NOTES: &str = "@session";

/// The run's copy of the summary that the epic has, for all who can read the epic. The
/// operator's own is its `summary.md`.
const FOR_ALL: &str = "summary-for-all.md";

/// Where the decision of `run` lies: beside every session of its loop.
fn place(run: &Run) -> PathBuf {
    recovering::loop_of(run).unwrap_or_else(|| run.dir.clone())
}

/// The digest of the end that these records say: the phase, and each step with its
/// PRs. `None` while anything is open. A decision counts for the end that it was
/// taken at, and for no later one.
fn end_of(table: &StateTable, waiting: &[WaitingRow], progress: &Progress) -> Option<String> {
    let over = progress.position.phase == Phase::Closing
        && progress.outstanding.is_empty()
        && !waiting.iter().any(WaitingRow::is_open_work)
        && table.steps.iter().all(|step| step.state.is_finished());
    over.then(|| {
        let mut text = progress.position.to_string();
        for step in &table.steps {
            let _ = write!(text, "\n{} {} {}", step.name, step.state, step.mr.join(" "));
        }
        digest(text.as_bytes())
    })
}

/// [`end_of`] what the epic's description, `body`, holds.
async fn end_on(forge: &dyn RunForge, epic: &str, body: &str) -> Result<Option<String>, String> {
    blocks::check_pairs(body)?;
    let recorded = blocks::check_protocol(body, &runs())?;
    let (Some(protocol), Some(content)) = (recorded, blocks::read_block(body, "state")) else {
        return Ok(None);
    };
    let unfolded = parts::unfold_block(forge, epic, "state", &content)
        .await
        .map_err(parts::UnfoldError::into_why)?;
    let state = blocks::parse_state_for(&unfolded.unwrap_or(content), protocol)?;
    let progress = state.progress.as_ref();
    Ok(progress.and_then(|progress| end_of(&state.table, &state.waiting, progress)))
}

/// The summary of a closed epic, as it was decided.
struct Decided {
    /// With all that the operator is told, where this machine still has it.
    own: Option<String>,
    /// As the epic has it, for all who can read it.
    for_all: Option<String>,
}

/// The summary of the epic at `view`, which is closed: the operator's from the loop's
/// directory `dir`, and the other from the epic. `None` without either.
///
/// # Errors
/// Fails on a forge error.
async fn decided(
    forge: &dyn RunForge,
    epic: &str,
    view: &EpicView,
    dir: &Path,
) -> Result<Option<Decided>, String> {
    let Some(end) = end_on(forge, epic, &view.body).await? else {
        return Ok(None);
    };
    let own = |text: String| {
        let (of, summary) = text.split_once('\n')?;
        (of == end && is_done_summary(summary, &view.url)).then(|| summary.to_owned())
    };
    // One that can't be read is as good as gone: the epic has the other.
    let local = read_optional_text(&dir.join(FILE)).ok().flatten();
    let mut gathered = gather(&session_comments(forge, epic).await?);
    let newest_first = std::iter::from_fn(|| gathered.sessions.pop_last());
    let decided = Decided {
        for_all: newest_first
            .filter_map(|(_, mut blocks)| blocks.remove(DECISION))
            .find_map(|kept| own(kept.text)),
        own: local.and_then(own),
    };
    Ok((decided.own.is_some() || decided.for_all.is_some()).then_some(decided))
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
        let own = summary.own.map(|_| dir.join(FILE));
        let mut lines = vec!["done".to_owned()];
        lines.extend(told(summary.for_all.as_deref(), own.as_deref()));
        lines.push(Terminal::Done.line());
        lines
    }))
}

/// The summary `for_all`, which the operator may post, and a line that names the file with
/// their `own`, which says more and is for them alone.
fn told(for_all: Option<&str>, own: Option<&Path>) -> Vec<String> {
    let summary = for_all.unwrap_or_default().lines().map(str::to_owned);
    let own = own.map(|file| format!("own\t{}", file.display()));
    summary.chain(own).collect()
}

/// [`told`] for the epic that the session of `run` closed, whose hand-back names `summary`.
pub(super) fn told_of(run: Option<&Run>, summary: &Path) -> Vec<String> {
    let for_all = run.map(|run| run.read(FOR_ALL));
    told(for_all.as_deref(), Some(summary))
}

/// What the records of the final review of `run`'s epic say. `gone` are the findings
/// whose children were moved out of it.
///
/// # Errors
/// Records that can't be read, or don't follow from each other.
pub(super) fn reviewed(run: &Run, gone: BTreeSet<Reference>) -> Result<Review, String> {
    let (course, findings) = epic_check::course_with(run, gone)?;
    let state = epic_resolution::ledger(run)?.state()?;
    let account = state.account();
    let mut open = epic_resolution::private_lost(run, &account)?;
    let due = of_epic::open(run)?.into_iter();
    open.extend(due.map(|it| format!("filing of {it}: run `file-older`")));
    Ok(Review {
        findings,
        open,
        unfiled: of_epic::withheld(run)?,
        unseen: epic_check::named_unseen(run)?,
        smaller: epic_check::named_smaller(run)?,
        private: kept_private(run)?,
        taken: state.known(),
        resolution: account.frozen.then_some(account),
        course,
    })
}

/// The files that keep what is private: the findings of the repairs, and the work and the
/// rules' changes that were not told, in every run of the loop, and of what stays. A step's file that a later run has too is told once.
pub(super) fn kept_private(run: &Run) -> Result<Vec<String>, String> {
    let mut runs = loop_dir(run).map_or_else(|| Ok(Vec::new()), |dir| issuing::runs(&dir))?;
    runs.push(run.dir.clone());
    let mut own = BTreeMap::new();
    // The last one counts: that which outlasts the runs.
    let all = runs.iter().map(|run| run.join("steps"));
    for steps in all.chain(lasting::steps(run)) {
        let steps = in_dir(&steps)?;
        for step in steps.into_iter().filter(|it| it.is_dir()) {
            for file in in_dir(&step)? {
                let name = file.file_name().unwrap_or_default().to_owned();
                let begins = [PRIVATE_FILE, OUTSIDE, RULE];
                if begins
                    .iter()
                    .any(|it| name.to_string_lossy().starts_with(it))
                {
                    let step = step.file_name().unwrap_or_default().to_owned();
                    // Each session has notes of its own.
                    let of = (step == NOTES).then(|| file.clone());
                    own.insert((step, name, of), file);
                }
            }
        }
    }
    let mut left = in_dir(&epic_resolution::folder(run))?;
    left.retain(|it| {
        let name = it.file_name().unwrap_or_default().to_string_lossy();
        name.starts_with("left-x")
    });
    left.sort();
    let all = own.into_values().chain(left);
    Ok(all.map(|it| it.display().to_string()).collect())
}

/// `finish`: what `said` tells is the session's part of the summary, and `review`
/// reads what the records of the final review say, once every landing is on record.
///
/// # Errors
/// Fails on a forge or file error, and refuses a run that another session's
/// checkpoint left behind. An epic that a refused or lost close left open is
/// decided anew by the next `finish`.
pub(super) async fn finish(
    forge: &dyn RunForge,
    run: &Run,
    said: &str,
    review: impl FnOnce(BTreeSet<Reference>) -> Result<Review, String> + Send,
) -> Verb {
    let epic = run.epic();
    let dir = place(run);
    let read = || async { forge.read_epic(&epic).await.map_err(|it| it.to_string()) };
    let mut view = read().await?;
    if !view.open
        && let Some(text) = decided(forge, &epic, &view, &dir).await?
    {
        let own = text.own.or_else(|| text.for_all.clone());
        let all = text.for_all.unwrap_or_default();
        return wrote(
            run,
            (&own.unwrap_or_default(), &all),
            format!("already-closed {epic}"),
        );
    }
    view.body = parts::unfold(forge, &epic, &view.body).await?;
    revision::check(run, &view.body)?;
    let children = forge.epic_children(&epic).await;
    let children = children.map_err(|error| error.to_string())?;
    let table = run.table()?;
    let progress = progress::of_run(run)?.ok_or("the run keeps no phase")?;
    // Work that nobody checked may be found here.
    let unrecorded = landed::record_owed(forge, run).await?;
    let review = repair_children::moved_out(run).and_then(review);
    let mut open = open(forge, run, (&view, &children), (&table, &progress), &review).await?;
    open.extend(unrecorded);
    let end = end_of(&table, &run.waiting()?, &progress);
    if open.is_empty() && end != end_on(forge, &epic, &view.body).await? {
        open.push(
            "missing checkpoint: the epic's description doesn't say yet that all is done"
                .to_owned(),
        );
    }
    let (Ok(review), Some(end), true) = (&review, end, open.is_empty()) else {
        return Ok(Outcome::with_code(open, 1));
    };

    let affected = affected(forge, run, &view, &children).await?;
    let (sessions, whole) = timelines(forge, run).await?;
    let spent = cost_table::spent(forge, run, &table).await;
    let now = parse_utc(&utc_now()).unwrap_or_default();
    let entries: Vec<Entry> = sessions.iter().flatten().cloned().collect();
    let figures = Figures {
        times: closing::times(&entries, now).filter(|_| whole),
        spent: spent.as_ref().map_err(String::as_str),
    };
    // The words that not everyone can read stay in the copy of this machine.
    let state = readers::named(run)?;
    let hidden = Readers::new(forge, &epic).hidden(&state, Some(run)).await;
    let shown = withheld_words::published(&state, &hidden, &readers::marks(run, &hidden)?);
    let of = |said: Option<&str>| {
        let table = said.map_or(&shown.table, |_| &table);
        let text = closing::summary(said, review, figures);
        let text = owed_check::reported(table, &unreviewed::reported(table, &text));
        let text = capped::reported(&sessions, whole, &session_requests::reported(run, text)?);
        Ok::<_, String>(affected.summary(&view, children.len(), &text))
    };
    let text = of(Some(said))?;
    // Both copies are there before the close is asked for, the loop's last: with it
    // alone nobody would make the other again.
    // As the comment has it, and a resumed loop reads it there.
    let for_all = redact_issue_text_outbound(&of(None)?)
        .map_err(|error| format!("the summary can't be made public: {error}"))?;
    let public = format!("{end}\n{for_all}");
    write_comments(forge, &epic, DECISION, &run.session().1, &public).await?;
    write_atomic(&dir.join(FILE), &format!("{end}\n{text}"))?;
    if !view.open {
        return wrote(run, (&text, &for_all), format!("already-closed {epic}"));
    }
    // Another session may have gone on meanwhile, or somebody gave the epic more work.
    let now = read().await?;
    revision::check(run, &parts::unfold(forge, &epic, &now.body).await?)?;
    let children = forge.epic_children(&epic).await;
    let children = children.map_err(|error| error.to_string())?;
    let came = still_open(forge, run, (&now, &children), &table).await?;
    if !came.is_empty() {
        return Ok(Outcome::with_code(came, 1));
    }
    close(forge, &epic).await?;
    wrote(run, (&text, &for_all), format!("closed {epic}"))
}

/// Keep the operator's own summary and the one `for_all` in `run`.
fn wrote(run: &Run, (own, for_all): (&str, &str), line: String) -> Verb {
    run.write(FOR_ALL, for_all)?;
    run.write("summary.md", own)?;
    let path = run.dir.join("summary.md");
    Ok(Outcome::ok(vec![
        line,
        format!("summary {}", path.display()),
    ]))
}

/// Close `epic`. The epic, not the reply, says whether it was.
async fn close(forge: &dyn RunForge, epic: &str) -> Result<(), String> {
    let why = match forge.close_epic(epic).await {
        Ok(()) => "the forge took the close".to_owned(),
        Err(error) => error.to_string(),
    };
    match forge.read_epic(epic).await {
        Ok(view) if !view.open => Ok(()),
        Ok(_) => Err(format!("{epic} was not closed: {why}. Run `finish` again")),
        Err(error) => Err(format!(
            "whether {epic} was closed is not known: {why}; {error}. Run `finish` again"
        )),
    }
}

/// All that keeps the epic from closing, a line each.
async fn open(
    forge: &dyn RunForge,
    run: &Run,
    (view, children): (&EpicView, &[Issue]),
    (table, progress): (&StateTable, &Progress),
    review: &Result<Review, String>,
) -> Result<Vec<String>, String> {
    let mut lines = still_open(forge, run, (view, children), table).await?;
    if let Some(landed) = landed::of_run(run)? {
        let owed = owed(table, &landed).into_iter();
        lines.extend(owed.map(|(step, pr)| format!("missing landing record of {pr} ({step})")));
    }
    let outstanding = progress.outstanding.iter();
    lines.extend(outstanding.map(|it| format!("missing {it}: it is outstanding")));
    let as_text = review.as_ref().map_err(String::as_str);
    lines.extend(closing::missing(progress.position, as_text));
    if let Ok(Review {
        resolution: Some(resolved),
        ..
    }) = review
    {
        lines.extend(unread(forge, resolved).await?);
    }
    Ok(lines)
}

/// What of the epic's own work is open, by its `children` as they are now, and each epic
/// that it holds.
async fn still_open(
    forge: &dyn RunForge,
    run: &Run,
    (view, children): (&EpicView, &[Issue]),
    table: &StateTable,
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
    Ok(lines)
}

/// The follow-up issues that are said to tell of a defect, and aren't there.
async fn unread(forge: &dyn RunForge, resolved: &Account) -> Result<Vec<String>, String> {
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
