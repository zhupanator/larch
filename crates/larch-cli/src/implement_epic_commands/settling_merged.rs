//! `settle-merged` (#10275): end a step in review whose PRs merged on the forge
//! with what no reviewer read, on the operator's recorded word.
//!
//! A first call asks: larch writes the question from what the forge and the
//! step's own files show. A later call reads both again, and only the answer
//! to exactly the question they give now settles the step. It is no review:
//! nothing here agrees the step, and the `reviewed` gate reads nothing of it.

use super::{
    Outcome, Run, StepOnlyArgs, Verb, advancing,
    binding::{Pace, with_forge},
    cleaning::still_owned,
    lifting::loop_dir,
    named_step, one_owner,
    operator_answers::{drop_marks, settle_question, withdrawn},
    outcomes, own_merge, read_optional_file,
    recording::{StateLock, replay_left},
    recovering, reviewing, round_files, round_inputs,
    steps::{keep_count, merged_as, note_once, post_comment_once, settle_reads, write_status},
    unfinished,
    waitlist::{ask_once_locked, finish_ask, log_missing},
    write_atomic,
};
use larch_core::implement_epic::{
    forge::{ChangeRequest, ChangeState, RunForge},
    handback::remainder::{self, LEFT_TSV},
    operator_answers::{ACCEPT_UNREAD, says_accept_unread},
    ops::{Op, RunLists, add, apply, remove, settled_effect},
    owed_check, protocol,
    reviewed::{LastReading, Verdict},
    sync::SIGNATURE,
    table::{StateTable, Step, StepKind, StepState, WaitingRow, project_of},
    timeline::is_full_sha,
    unreviewed::{self, Facts, Merge},
    utc_now,
    waiting::{self, Change},
};
use std::collections::BTreeSet;

/// `settle-merged`. Where the run decides alone, it waits for no answer: the step ends with
/// an entry that hands what nobody read to the epic's final review.
pub fn settle_merged(args: &StepOnlyArgs) -> Verb {
    settle_at(&Run::open(&args.run)?, &args.step, &Pace::real())
}

/// [`settle_merged`] at `pace`. A step it ended before is finished: the
/// question it was settled by, its comment and its issue.
///
/// # Errors
/// Refuses, changing nothing, a step that is not an issue step in review with
/// all its PRs merged, one somebody may still work on, one whose review covers
/// what merged, a failed read, and an answer in other words.
pub fn settle_at(run: &Run, name: &str, pace: &Pace) -> Verb {
    let refused = |why: String| format!("settle-merged: {why}");
    run.protocol()?;
    let step = named_step(&run.table()?, name)?.clone();
    let settled_by = unreviewed::of(&step)
        .next()
        .filter(|_| step.state.is_landed());
    let mut lines = Vec::new();
    if let Some(entry) = settled_by {
        same_issue(&step)?;
        let reference = entry.question;
        let rows = run.waiting()?;
        let left = rows
            .iter()
            .find(|row| row.reference == reference && unreviewed::asked(row) == Some(name));
        if let Some(row) = left {
            answered(run, name, row, None, pace)?;
        }
    } else {
        free(run, name).map_err(refused)?;
        let read = with_forge(&run.epic(), async |forge, _| read(forge, run, &step).await)
            .map_err(refused)?;
        for line in &read.skipped {
            eprintln!("{line}");
            note_once(run, name, line)?;
        }
        let question = read.facts.question(name);
        let row = ask(run, &step, &question, unreviewed::asked, &mut lines).map_err(refused)?;
        if !answered(run, name, &row, Some((&step, &read)), pace)? {
            lines.push(format!(
                "unanswered {}: step {name} stays in review until the operator's answer to it is recorded",
                row.reference
            ));
            return Ok(Outcome::ok(lines));
        }
        lines.push(format!("settled {}", row.reference));
    }
    lines.extend(with_forge(&run.epic(), async |forge, _| {
        publish(forge, run, name).await
    })?);
    Ok(Outcome::ok(lines))
}

/// Refuse a step that an agent, or a session that broke off, may still change.
pub(super) fn free(run: &Run, name: &str) -> Result<(), String> {
    recovering::refuse(run, name)?;
    unfinished::refuse(run, name)?;
    advancing::refuse_owner(run, named_step(&run.table()?, name)?)?;
    still_owned(run, name).map_or(Ok(()), |why| {
        Err(format!(
            "{why}: once the last agent of {name} ended, `step give-up {name}` takes it off the list"
        ))
    })
}

/// What a call read of the step.
struct Read {
    facts: Facts,
    /// What the step's files showed.
    reading: LastReading,
    /// The project and merge commit of each PR.
    landed: Vec<(String, String)>,
    /// The comments the fetch skipped, one line each.
    skipped: Vec<String>,
}

/// What merged of `step`, and what no reviewer read of it.
///
/// # Errors
/// As [`settle_at`] refuses.
async fn read(forge: &dyn RunForge, run: &Run, step: &Step) -> Result<Read, String> {
    let name = &step.name;
    if step.kind != StepKind::Issue || step.state != StepState::Review || step.mr.is_empty() {
        return Err(format!(
            "it settles an issue step in review with a PR, and `{name}` is a {} step in {} with {} PRs",
            step.kind,
            step.state,
            step.mr.len()
        ));
    }
    let Some(issue) = step.issue.clone() else {
        return Err(format!("`{name}` has no issue"));
    };
    // What is published at the end is read first, so that nothing changes when
    // the issue can't be read.
    let comments = forge.comments(&issue).await;
    comments.map_err(|error| format!("cannot read {issue}'s comments: {error}"))?;
    let (changes, _) = reviewing::current(forge, &step.mr).await?;
    for change in &changes {
        if change.state != ChangeState::Merged {
            return Err(format!("{} is not merged", change.reference));
        }
        if !is_full_sha(&change.head) {
            return Err(format!(
                "the forge names no full head of {}",
                change.reference
            ));
        }
    }
    // This session may lack rounds, a fetch cut short having left some.
    let mut skipped = round_files::fetch_step(forge, run, name, &step.mr).await?;
    skipped.retain(|line| line.starts_with("skipped "));
    let heads: Vec<String> = changes.iter().map(|change| change.head.clone()).collect();
    let verdict = own_merge::judged(forge, run, step, &heads, false).await?;
    let dir = run.step_dir(name)?;
    let files = round_inputs::verified(forge, run, name, &dir, &[]).await?;
    let whole = round_inputs::complete(forge, run, name, &dir, &files).await?;
    if whole.iter().collect::<BTreeSet<_>>() != step.mr.iter().collect() {
        return Err(format!(
            "the PRs of `{name}` are {} by its records and {} by its row: put them right with `set` first",
            whole.join(","),
            step.mr.join(",")
        ));
    }
    let Verdict::Blocked { why, .. } = verdict else {
        return Err(format!(
            "a review agreed to all that merged of `{name}`: its `merged` hand-back records it"
        ));
    };
    let reading = reviewing::last_reading(run, step)?;
    let (mut merges, mut landed) = (Vec::new(), Vec::new());
    for (at, change) in changes.iter().enumerate() {
        let read = reading.heads[at].as_deref();
        let whole = reading.bases[at].as_deref().zip(read);
        let unread = unread(forge, change, whole).await?;
        merges.push(Merge::new(&change.reference, &change.head, read, &unread));
        landed.push(merged_as(change)?);
    }
    let mut facts = Facts {
        issue,
        merges,
        open: reading.open.clone(),
        gate: None,
    };
    if facts.all_read() {
        facts.gate = Some(why);
    }
    Ok(Read {
        facts,
        reading,
        landed,
        skipped,
    })
}

/// The commits that merged with `change`, less those its last reading had in
/// its diff, from its base to its head. All of them without a reading, or when
/// its round recorded no base: the target may have been another one then.
async fn unread(
    forge: &dyn RunForge,
    change: &ChangeRequest,
    reading: Option<(&str, &str)>,
) -> Result<Vec<String>, String> {
    let (pr, head) = (&change.reference, change.head.as_str());
    let project = project_of(pr).ok_or_else(|| format!("{pr} names no project"))?;
    let between = async |from: &str, to: &str| {
        let commits = forge.commits_between(project, from, to).await;
        commits.map_err(|error| format!("the commits of {pr} can't be read: {error}"))
    };
    let base = change.base_commit.as_deref();
    let base = base.ok_or_else(|| format!("merged {pr} has no recorded base commit"))?;
    let mut unread = between(base, head).await?;
    if let Some((base, read)) = reading {
        let seen = between(base, read).await?;
        unread.retain(|commit| !seen.contains(commit));
        if read.eq_ignore_ascii_case(head) {
            return Ok(unread);
        }
    }
    // Another head than the one read is never shown as read.
    if unread.is_empty() {
        unread.push(head.to_owned());
    }
    Ok(unread)
}

/// Ask `question` of the operator, once, holding the step. Its row. A question that
/// `asked` finds to be about the step in other words is named: no answer to it counts.
pub(super) fn ask(
    run: &Run,
    step: &Step,
    question: &str,
    asked: fn(&WaitingRow) -> Option<&str>,
    lines: &mut Vec<String>,
) -> Result<WaitingRow, String> {
    let name = &step.name;
    let lock = StateLock::take(run, name)?;
    free(run, name)?;
    if run.table()?.get(name) != Some(step) {
        return Err(format!("step {name} changed meanwhile: run it again"));
    }
    let added = ask_once_locked(run, &lock, std::slice::from_ref(name), question)?;
    let row = added.row;
    if !row.holds.contains(name) {
        return Err(format!(
            "{} asks this and does not hold {name}",
            row.reference
        ));
    }
    let verb = if added.change == Change::Added {
        "added"
    } else {
        "kept"
    };
    lines.push(format!("waiting {} {verb}", row.reference));
    for other in run.waiting()? {
        let is_about = asked(&other) == Some(name.as_str());
        if is_about && other.reference != row.reference {
            lines.push(format!(
                "stale {}: it asks about {name} as it was; take it back with `waiting-settle --withdrawn <why>`",
                other.reference
            ));
        }
    }
    Ok(row)
}

/// Link the step `name` of `table` to the work that its owner left of the issue, which
/// stays open for it as after an agreement.
///
/// # Errors
/// What can't be read or written.
pub(super) fn keep_rest(run: &Run, name: &str, table: &mut StateTable) -> Result<(), String> {
    let dir = run.step_dir(name)?;
    let Some(rest) = one_owner::standing(run, name)? else {
        return Ok(());
    };
    let path = dir.join(LEFT_TSV);
    let tsv = read_optional_file(&path)?;
    let (_, chosen) = remainder::link(table, name, &rest, &tsv)?;
    write_atomic(
        &path,
        &remainder::keep(&tsv, &rest, &remainder::names(&chosen)),
    )
}

/// What the session is asked for the work that the owner of the step `name` left, while
/// no step holds it.
///
/// # Errors
/// What can't be read or written.
pub(super) fn rest_asked(run: &Run, name: &str) -> Result<Vec<String>, String> {
    let dir = run.step_dir(name)?;
    let Some(rest) = one_owner::standing(run, name)? else {
        return Ok(Vec::new());
    };
    let tsv = read_optional_file(&dir.join(LEFT_TSV))?;
    replay_left(run, name, &dir, &rest, &tsv)
}

/// Where the loop's folder was lost after `step` was agreed, and with it what the session
/// was asked for the rest of the issue: keep that again as the result `told_as`, while no
/// step holds the rest. The note names the step that was to. Whether something is asked.
///
/// # Errors
/// What can't be read or written.
pub(super) fn ask_lost_rest(run: &Run, step: &Step, told_as: &str) -> Result<bool, String> {
    let (name, dir) = (step.name.as_str(), run.step_dir(&step.name)?);
    let Some(rest) = one_owner::standing(run, name)? else {
        return Ok(false);
    };
    let tsv = read_optional_file(&dir.join(LEFT_TSV))?;
    let noted = remainder::noted_steps(&step.note, &rest);
    let Some(steps) = noted.filter(|_| remainder::recorded(&tsv, &rest).is_none()) else {
        return Ok(false);
    };
    let tsv = remainder::keep(&tsv, &rest, &steps);
    let asked = remainder::replay(&run.table()?, name, &rest, &tsv)?;
    if let Some((line, _)) = &asked {
        outcomes::add(&dir, told_as, std::slice::from_ref(line))?;
    }
    // Last: with this it counts as asked.
    write_atomic(&dir.join(LEFT_TSV), &tsv)?;
    Ok(asked.is_some())
}

/// Settle the question `row` of the step `name` on the operator's recorded
/// answer, and with `asked`, the step as it was read and its facts, end the
/// step. Whether an answer is recorded.
///
/// # Errors
/// Refuses other words than [`ACCEPT_UNREAD`], and a step or a row that
/// changed, writing nothing.
fn answered(
    run: &Run,
    name: &str,
    row: &WaitingRow,
    asked: Option<(&Step, &Read)>,
    pace: &Pace,
) -> Result<bool, String> {
    let reference = row.reference.as_str();
    let now = utc_now();
    let dir = loop_dir(run);
    let later = protocol::decides_alone(run.protocol()?);
    let settle = |answer: Option<&str>, used: &dyn Fn() -> Result<(), String>| {
        // The entry of an ended step is its acceptance: a new loop has no
        // record of the answer, and an answer given since changes nothing.
        if asked.is_some() {
            // Without an answer the epic's final review reads what nobody read (#10679).
            if answer.is_none() && !later {
                return Ok(false);
            }
            if let Some(answer) = answer
                && !says_accept_unread(answer)
            {
                return Err(format!(
                    "settle-merged: the operator's answer to {reference} is not `{ACCEPT_UNREAD}`: step {name} stays in review; settle {reference} with `waiting-settle` and act on the answer"
                ));
            }
            if answer.is_some()
                && let Some(dir) = &dir
                && withdrawn(dir, row)?
            {
                return Err(format!(
                    "settle-merged: {reference} was taken back: settle it with `waiting-settle --withdrawn <why>`, and run this again to ask anew"
                ));
            }
        }
        let lock = StateLock::take(run, name)?;
        let changed = || format!("settle-merged: {name} or {reference} changed meanwhile");
        settle_reads(run)?;
        let rows = run.waiting()?;
        let mut table = run.table()?;
        let mut lists = run.lists()?;
        if !rows.contains(row) {
            return Err(changed());
        }
        if let Some((step, read)) = asked {
            // Nobody may have begun on the step, or reviewed it, meanwhile.
            free(run, name)?;
            if table.get(name) != Some(step) || reviewing::last_reading(run, step)? != read.reading
            {
                return Err(changed());
            }
            keep_rest(run, name, &mut table)?;
            let op = Op::SettleMerged(read.facts.accepted(reference, answer.is_none()));
            apply(&mut table, &mut lists, name, &op)?;
            let ended = table.get_mut(name)?;
            for (project, commit) in &read.landed {
                ended.note = owed_check::owe(&ended.note, project, commit);
            }
            // The write below takes the note as it is, with the owner's words in it.
            ended.note = owed_check::kept(&step.note, &ended.note);
        } else {
            add(&mut lists.finished, name);
            remove(&mut lists.running, name);
        }
        let mut entries = unreviewed::of(named_step(&table, name)?);
        let accepted = entries.all(|entry| !entry.later).then_some(ACCEPT_UNREAD);
        let settling = Settling {
            name,
            row,
            words: accepted,
            notes: unreviewed::lines(named_step(&table, name)?),
            now: &now,
        };
        save_settled(run, &lock, &settling, (&table, &lists, rows), used)?;
        if accepted.is_none() {
            drop_marks(run, reference)?;
        }
        Ok(true)
    };
    let places = dir.as_deref().map(|dir| (dir, run.dir.as_path()));
    settle_question(pace, places, row, &now, settle)
}

/// How a question that ends its step is settled.
pub(super) struct Settling<'a> {
    pub name: &'a str,
    pub row: &'a WaitingRow,
    /// The words that it is logged to be answered with: the same each time, so that it
    /// is logged once.
    pub words: Option<&'a str>,
    /// What the step's log is told.
    pub notes: Vec<String>,
    pub now: &'a str,
}

/// Save the ended step of `table`, and then settle its question in `rows`, whose
/// answer `used` marks.
///
/// # Errors
/// Names what can't be written.
pub(super) fn save_settled(
    run: &Run,
    lock: &StateLock,
    settling: &Settling<'_>,
    (table, lists, mut rows): (&StateTable, &RunLists, Vec<WaitingRow>),
    used: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    let row = settling.row;
    let (name, reference) = (settling.name, &row.reference);
    finish_ask(run, lock, row)?;
    let has = |step: &str| table.get(step).is_some();
    let (_, logs) =
        waiting::settle_recorded(&mut rows, reference, settling.words, settling.now, &has)?;
    // The step first: a settle cut short finds its entry and writes the
    // rest, the question last.
    run.save_accepting(table)?;
    run.save_lists(lists)?;
    log_missing(run, &logs, &row.since)?;
    for line in &settling.notes {
        note_once(run, name, line)?;
    }
    keep_count(run, reference)?;
    used()?;
    run.save_waiting(&rows)
}

/// Refuse a settled `step` whose issue is not the one the operator was told of:
/// their word closes no other.
fn same_issue(step: &Step) -> Result<(), String> {
    let other = |entry: &unreviewed::Accepted| step.issue.as_ref() != Some(&entry.issue);
    unreviewed::of(step).find(other).map_or(Ok(()), |entry| {
        Err(format!(
            "settle-merged: the operator's word was about {}, and `{}` has another issue now",
            entry.issue, step.name
        ))
    })
}

/// Say on the settled step's issue what no reviewer read, once, and close the
/// issue when every step that shares it is finished.
async fn publish(forge: &dyn RunForge, run: &Run, name: &str) -> Result<Vec<String>, String> {
    let table = run.table()?;
    let step = named_step(&table, name)?;
    same_issue(step)?;
    let mut lines = vec![format!("step {name} {}", step.state)];
    lines.extend(unreviewed::lines(step));
    lines.extend(rest_asked(run, name)?);
    let effect = settled_effect(&table, name);
    if let Some((issue, status)) = effect.child {
        let text = format!("{} {SIGNATURE}", unreviewed::lines(step).join("\n"));
        post_comment_once(forge, &issue, &text).await?;
        lines.push(write_status(forge, &issue, status).await);
    }
    lines.extend(effect.kept);
    Ok(lines)
}
