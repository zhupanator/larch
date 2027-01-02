//! Table verbs: drafting, transitions, edits, the scheduler, briefs, logs,
//! hand-backs, rounds, findings, and the waiting list.

use super::{
    AddArgs, AnomalyArgs, BriefArgs, CheckWorkerArgs, DeadlineArgs, DraftArgs, FileArgs, FoundArgs,
    LogArgs, MoveArgs, Outcome, PanelArgs, Run, RunArgs, SetArgs, SettleArgs, SplitArgs, StepArgs,
    StepOnlyArgs, Verb, WaitingAddArgs, WaitingSettleArgs,
    answering::{Answers, answers},
    binding::{Pace, is_gitlab, with_forge},
    brief_place,
    carrying::is_past,
    checkpoint::{durable, not_adopted_line, session_start, unadopt},
    fell_short, finding,
    handles::Holder,
    named_step, posting, read_file, read_optional_file, read_unchanged,
    recording::{RECORDED, StateLock, keep_line},
    recovering::refuse_hiding,
    round_names,
    session_command::phases,
    step_log,
    version::Identity,
};
use larch_core::implement_epic::{
    already_done, answers, blockers, blocks, brief, capped, caps, chore, deciding, draft,
    elsewhere, ended_by_word,
    forge::{ChangeRequest, ChangeState, Parent, RunForge},
    found::{FoundKind, anomaly_entry, next_anomaly},
    handback::{
        Verdict, WorkerClaim, check_worker as check_counts,
        compiled::{self, Compiled},
        recording::{self, RecordLine, digest},
    },
    limit,
    operator_answers::{answerable, says_accept_unread, says_end_step},
    ops::{self, ChildStatus, Effect, Op, RunLists, add_step, apply, give_up, set_field},
    owed_check, protocol,
    repair_children::entries,
    reports, rounds, scheduler, settle as tally, shared_notes, skill_step,
    split::{self, marked, split_issue_marker},
    step_panel,
    sync::{NotChild, SIGNATURE},
    table::{
        MovedRow, StateTable, Step, StepKind, StepState, WaitingKind, WaitingRow, list, one_line,
        project_of, reference_parts, reference_step, render_list,
    },
    timeline::{self, is_full_sha},
    unreviewed, utc_now, waiting, watch, withheld_words,
};
use larch_core::{is_public_comment_of, redact_issue_description_outbound};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

pub fn draft(args: &DraftArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let text = read_file(&args.file)?;
    let epic = run.epic();
    with_forge(&epic, async |forge, _| {
        let (view, children) = epic_and_children(forge, &epic).await?;
        let chores: std::collections::BTreeSet<String> = children
            .iter()
            .filter(|child| chore::is_chore(&child.body))
            .map(|child| child.reference.clone())
            .collect();
        let no_skill_steps = args.no_skill_steps || draft::declares_no_skill_steps(&view.body);
        let protocol = run.protocol()?;
        let body = blocks::parts::unfold(forge, &epic, &view.body).await?;
        let has_state = blocks::read_state(&body, &super::bindings::runs())?.is_some();
        let mut lines: Vec<String> = chores
            .iter()
            .map(|issue| format!("chore-child {issue}"))
            .collect();
        let mut table = match StateTable::parse_for(&text, protocol) {
            Ok(table) => table,
            Err(fault) => {
                lines.push(format!("fault {fault}"));
                return Ok(Outcome::with_code(lines, 1));
            }
        };
        table.adopt_shared(run.kept_table()?.shared);
        let held = table.held_notes();
        if !held.is_empty() {
            lines.extend(held.iter().map(|why| format!("fault {why}")));
            return Ok(Outcome::with_code(lines, 1));
        }
        let mut check = draft::check(&table, &chores, no_skill_steps, has_state, protocol);
        let rows = args
            .blockers
            .as_deref()
            .map_or_else(|| Ok(String::new()), read_file)?;
        let native = forge
            .epic_links(&epic)
            .await
            .map_err(|error| format!("can't read the blocking links of {epic}: {error}"))?;
        let origins = blockers::check(&table, &rows, &native);
        check.faults.extend_from_slice(&origins.faults);
        check.warnings.extend_from_slice(&origins.warnings);
        let unread = blockers::unread(&table, &rows, &children);
        check.warnings.extend(unread);
        let pacing = draft::check_parallel(&body, &table);
        check.faults.extend(pacing.faults);
        check.warnings.extend(pacing.warnings);
        lines.extend(check.faults.iter().map(|fault| format!("fault {fault}")));
        lines.extend(
            check
                .warnings
                .iter()
                .map(|warning| format!("warning {warning}")),
        );
        if !check.faults.is_empty() {
            return Ok(Outcome::with_code(lines, 1));
        }
        // Every drafted step is new: none has decided anything alone yet.
        for step in &mut table.steps {
            step.decided_alone.get_or_insert(0);
        }
        super::room::check(forge, &run, &table, &BTreeMap::new()).await?;
        let lock = StateLock::take(&run, "draft")?;
        // Its work is no draft's, and the old rows would undo it.
        let accepted = |step: &&Step| unreviewed::of(step).next().is_some();
        if let Some(step) = run.kept_table()?.steps.iter().find(accepted) {
            return Err(format!(
                "draft: the operator accepted the merge of `{}`: nothing drafted",
                step.name
            ));
        }
        run.save_table(&table)?;
        drop(lock);
        if no_skill_steps {
            run.write("no-skill-steps", "\n")?;
        }
        run.write(draft::PARALLEL_TSV, &draft::render_parallel(&body))?;
        lines.extend(noted_plan(&run, &table, &origins)?);
        lines.push(format!(
            "draft {} {}",
            table.steps.len(),
            check.warnings.len()
        ));
        Ok(Outcome::ok(lines))
    })
}

/// The accepted plan's figures and what its blockers' check found, also noted
/// in the run's log, which takes them to the epic for the operator to read.
fn noted_plan(
    run: &Run,
    table: &StateTable,
    origins: &blockers::Checked,
) -> Result<Vec<String>, String> {
    let mut plan: Vec<String> = blockers::figures(table)
        .into_iter()
        .map(|(name, value)| {
            let name = name.trim_start_matches("PLAN_").to_ascii_lowercase();
            format!("{} {value}", name.replace('_', "-"))
        })
        .collect();
    plan.extend(origins.changed.iter().map(|text| format!("changed {text}")));
    let silent = origins.unexplained.iter();
    plan.extend(silent.map(|text| format!("no-reason {text}")));
    let log = run.read("log.md");
    for line in &plan {
        let note = format!("plan: {line}");
        // A draft given again says the same.
        let said = format!(" note: {note}");
        if !log.lines().any(|had| had.ends_with(&said)) {
            run.log("-", &waiting::log_line(&utc_now(), "note", &note))?;
        }
    }
    Ok(plan)
}

/// The stderr line of `show` when the steps wait for each other in a cycle.
pub const SHOW_CYCLE: &str = "show: the steps wait for each other in a cycle";

/// `show`: the plan table, an empty line, and the state block, exactly as
/// the next checkpoint renders them, from the run directory alone. A row the
/// run's `epic.md` already gives a What keeps it; any other shows its note,
/// since the title is the checkpoint's to fetch. No forge call, no write.
pub fn show(args: &RunArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let protocol = run.protocol()?;
    if blocks::plan_cycle(&StateTable::parse_rows_for(
        &run.read("state.tsv"),
        protocol,
    )?) {
        eprintln!("{SHOW_CYCLE}");
        return Ok(Outcome::with_code(Vec::new(), 1));
    }
    let state = durable(&run)?;
    let (key, started) = session_start(&run)?;
    let writer = blocks::writer_line(&key, &started);
    let rendered = blocks::render_blocks(
        &state,
        protocol,
        &Identity::running().version,
        Some(&writer),
        &blocks::known_what(&run.read("epic.md")),
        &BTreeMap::new(),
    );
    Ok(Outcome::ok(
        format!("{}\n{}", rendered.plan, rendered.state)
            .lines()
            .map(str::to_owned)
            .collect(),
    ))
}

pub fn split(args: &SplitArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let body = read_file(&args.body_file)?;
    let epic = run.epic();
    with_forge(&epic, async |forge, _| {
        let recorded = named_step(&run.table()?, &args.step)?.issue.clone();
        let marker = split_issue_marker(&epic, &args.step);
        let earlier = split_before(forge, &args.project, recorded.as_deref(), &marker).await?;
        let again = earlier.is_some();
        let issue = match earlier {
            Some(issue) => issue,
            None => forge
                .create_issue(&args.project, &args.title, &marked(&body, &marker), &[])
                .await
                .map_err(|error| error.to_string())?,
        };
        // The issue is recorded first, so a failed add leaves no orphan for
        // a rerun to file again; child sync tries the add again.
        let lock = StateLock::take(&run, &args.step)?;
        let mut table = run.table()?;
        set_field(&mut table, &args.step, "issue", &issue, false)?;
        run.save_table(&table)?;
        drop(lock);
        let mut lines = vec![format!("split {} {issue}", args.step)];
        if again {
            lines.push(format!(
                "kept {issue}: an earlier split of this step filed it"
            ));
            if finding::a_child(forge, &epic, &issue).await? {
                return Ok(Outcome::ok(lines));
            }
        }
        if let Err(error) = forge.add_child(&epic, &issue).await {
            let Some(why) = NotChild::of(error.kind) else {
                return Err(error.to_string());
            };
            let unmarked = unadopt(forge, &run, &epic, &issue, why).await?;
            lines.push(not_adopted_line(&args.step, &issue, why, unmarked));
        }
        Ok(Outcome::ok(lines))
    })
}

/// The issue an earlier `split` of the step filed under `marker`: the one the
/// step has `recorded`, or an open one of `project` that no run recorded.
///
/// # Errors
/// Fails on a forge error, and on two such issues.
async fn split_before(
    forge: &dyn RunForge,
    project: &str,
    recorded: Option<&str>,
    marker: &str,
) -> Result<Option<String>, String> {
    let has = |body: &str| body.lines().any(|line| line.trim_end() == marker);
    if let Some(issue) = recorded {
        let read = forge
            .read_issue(issue)
            .await
            .map_err(|error| error.to_string())?;
        let home = project_of(issue).unwrap_or(project);
        if has(&read.body) && !super::splitting::outsider(forge, home, &read).await? {
            return Ok(Some(issue.to_owned()));
        }
    }
    let open = forge
        .open_issues(project)
        .await
        .map_err(|error| error.to_string())?;
    let mut found = Vec::new();
    for issue in open.iter().filter(|issue| has(&issue.body)) {
        if !super::splitting::outsider(forge, project, issue).await? {
            found.push(issue.reference.clone());
        }
    }
    match found.as_slice() {
        [] => Ok(None),
        [issue] => Ok(Some(issue.clone())),
        several => Err(format!(
            "{} are all marked as this step's split: nothing filed; close all but one",
            several.join(", ")
        )),
    }
}

/// Write one child's status, reporting a refusal as a line.
pub async fn write_status(forge: &dyn RunForge, issue: &str, status: ChildStatus) -> String {
    match forge.set_status(issue, status).await {
        Ok(()) => format!("status {issue} {}", status.as_str()),
        Err(error) => format!("differs - {issue} status not written: {error}"),
    }
}

/// Post `text` on `issue` unless a comment with that body is already there.
///
/// # Errors
/// Fails on a forge error.
pub async fn post_comment_once(
    forge: &dyn RunForge,
    issue: &str,
    text: &str,
) -> Result<(), String> {
    let posted = forge
        .comments(issue)
        .await
        .map_err(|error| error.to_string())?
        .iter()
        .any(|comment| is_public_comment_of(&comment.body, text));
    if !posted {
        forge
            .post_comment(issue, text)
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

pub fn step(args: &StepArgs) -> Verb {
    let run = Run::open(&args.run)?;
    if let Some(answer) = &args.answer {
        if args.operation != "done" {
            return Err(format!("{}: --answer is of `done`", args.operation));
        }
        return super::ending_by_word::end(&run, &args.step, answer, &Pace::real());
    }
    let op = Op::parse_for(&args.operation, args.argument.as_deref(), run.protocol()?)?;
    let epic = run.epic();
    with_forge(&epic, async |forge, _| {
        step_op(forge, &run, &args.step, &op).await
    })
}

/// Apply one transition and write the child's wanted status.
///
/// # Errors
/// Refuses a move the step's state does not allow, or an already-done PR that
/// is not merged.
pub async fn step_op(forge: &dyn RunForge, run: &Run, name: &str, op: &Op) -> Verb {
    if let Op::Done(why) = op {
        let (table, by) = (run.table()?, fell_short::By::Words(why));
        if let Some(why) = fell_short::refusal(forge, run, named_step(&table, name)?, by).await? {
            return Err(why);
        }
        return done_op(forge, run, name, why).await;
    }
    let table = run.table()?;
    let done_by = table
        .get(name)
        .filter(|step| step.state == StepState::Done)
        .and_then(|step| already_done::of(&step.note));
    let op = match (op, done_by) {
        (Op::AlreadyDone(pr), Some(saved)) if !saved.eq_ignore_ascii_case(pr) => {
            return Err(format!("`{name}` is done already, by {saved}, not {pr}"));
        }
        // As first given: the comment made again must be the same.
        (Op::AlreadyDone(_), Some(saved)) => &Op::AlreadyDone(saved.to_owned()),
        _ => op,
    };
    let agreed = table.get(name).map(|step| step.state) == Some(StepState::Agreed);
    let merged = if *op == Op::Merged || *op == Op::Close && agreed {
        merged_now(forge, table.get(name)).await?
    } else {
        Vec::new()
    };
    let issue = table.get(name).and_then(|step| step.issue.clone());
    let comment = if let Op::AlreadyDone(pr) = op {
        let change = forge
            .read_change(pr)
            .await
            .map_err(|error| error.to_string())?;
        if change.state != ChangeState::Merged {
            return Err(format!("{pr} is not merged"));
        }
        let by = fell_short::By::Change(&change);
        if let Some(why) = fell_short::refusal(forge, run, named_step(&table, name)?, by).await? {
            return Err(why);
        }
        let commit = change.merge_commit.unwrap_or_else(|| "-".to_owned());
        Some(format!(
            "Done already by {pr} (merge commit {commit}); step `{name}` of the epic records it. {SIGNATURE}"
        ))
    } else {
        None
    };
    let lock = StateLock::take(run, name)?;
    let (line, effect) = step_merged(run, &lock, name, op, &merged)?;
    drop(lock);
    let mut lines = vec![line];
    if let (Some(text), Some(issue)) = (comment, issue) {
        post_comment_once(forge, &issue, &text).await?;
    }
    lines.extend(step_status(forge, effect).await);
    Ok(Outcome::ok(lines))
}

/// The project of the merged `change`, and its merge commit, which owes a check (#9792).
///
/// # Errors
/// Refuses a merge whose full commit the forge doesn't name yet.
pub(super) fn merged_as(change: &ChangeRequest) -> Result<(String, String), String> {
    let pr = change.reference.as_str();
    let commit = change.merge_commit.clone().filter(|sha| is_full_sha(sha));
    let commit =
        commit.ok_or_else(|| format!("the forge names no full merge commit of {pr} yet"))?;
    Ok((project_of(pr).unwrap_or(pr).to_owned(), commit))
}

/// Refuse `step merged`, and `step close` of an agreed step, unless the forge
/// shows each PR of the step merged at its agreed head, or at one the operator
/// settled (#9788). The project and merge commit of each.
async fn merged_now(
    forge: &dyn RunForge,
    step: Option<&Step>,
) -> Result<Vec<(String, String)>, String> {
    let mut merged = Vec::new();
    let Some(step) = step else { return Ok(merged) };
    if step.mr.len() != step.head.len() {
        return Err(format!(
            "step {} has {} PRs and {} agreed heads: record a hand-back that names both",
            step.name,
            step.mr.len(),
            step.head.len()
        ));
    }
    for (pr, agreed) in step.mr.iter().zip(&step.head) {
        let change = forge
            .read_change(pr)
            .await
            .map_err(|error| error.to_string())?;
        if change.state != ChangeState::Merged {
            return Err(format!("{pr} is not merged"));
        }
        if change.head != *agreed && !elsewhere::settled(&step.note, pr, &change.head) {
            return Err(format!(
                "{}: run `land` on the step, which compares the two",
                elsewhere::merged_at(pr, &change.head, agreed)
            ));
        }
        merged.push(merged_as(&change)?);
    }
    Ok(merged)
}

/// The forge's part of a transition: the child's wanted status, and the
/// `kept` line.
pub(super) async fn step_status(forge: &dyn RunForge, effect: Effect) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some((issue, status)) = effect.child {
        lines.push(write_status(forge, &issue, status).await);
    }
    lines.extend(effect.kept);
    lines
}

/// The run's own part of a transition, under its state lock: the step's
/// line, and what is left to ask of the forge.
///
/// # Errors
/// Refuses a move the step's state does not allow, writing nothing, or names
/// a file that can't be read or written.
pub(super) fn step_local(
    run: &Run,
    lock: &StateLock,
    name: &str,
    op: &Op,
) -> Result<(String, Effect), String> {
    step_merged(run, lock, name, op, &[])
}

/// [`step_local`] of a step whose PRs are `merged`, each in its project as its commit: it
/// owes the check of each (#9792) from the same write on.
fn step_merged(
    run: &Run,
    _lock: &StateLock,
    name: &str,
    op: &Op,
    merged: &[(String, String)],
) -> Result<(String, Effect), String> {
    let mut table = run.table()?;
    if *op == Op::Start {
        super::progress::check_start(run)?;
        super::landed::check_start(run, &table, named_step(&table, name)?)?;
        super::advancing::refuse_owner(run, named_step(&table, name)?)?;
    }
    if *op == Op::Drop {
        let rows = run.waiting()?;
        for entry in unreviewed::of(named_step(&table, name)?) {
            let asks = |row: &WaitingRow| {
                row.reference == entry.question && unreviewed::asked(row) == Some(name)
            };
            if rows.iter().any(asks) {
                return Err(format!(
                    "drop: {} accepted {name}'s merge and is still listed: `settle-merged --step {name}` finishes it first",
                    entry.question
                ));
            }
        }
    }
    let mut lists = run.lists()?;
    let counted = if *op == Op::Start {
        count_start(run, &table, &lists.running, name)?
    } else {
        None
    };
    let effect = if already_done::again(named_step(&table, name)?, op) {
        // What the forge or the lists still lack is made up for (#9971).
        ops::add(&mut lists.finished, name);
        ops::remove(&mut lists.running, name);
        ops::settled_effect(&table, name)
    } else if *op == Op::GiveUp {
        let called = skill_agent_called(&run.dir.join("steps").join(name));
        give_up(&mut table, &mut lists, name, called)?
    } else {
        apply(&mut table, &mut lists, name, op)?
    };
    for (project, commit) in merged {
        let step = table.get_mut(name)?;
        step.note = owed_check::owe(&step.note, project, commit);
    }
    if *op == Op::Start {
        run.step_dir(name)?;
    }
    if let Some(counted) = counted {
        run.write_counted(&render_list(&counted))?;
    }
    run.save_table(&table)?;
    run.save_lists(&lists)?;
    let state = table.get(name).map_or(StepState::Todo, |step| step.state);
    Ok((format!("step {name} {state}"), effect))
}

/// The count of a limited run once `name` starts, read under the state lock:
/// a step started from `todo` counts (#9161), once. `None` for a start that
/// counts nothing.
///
/// # Errors
/// Refuses a step not counted yet when the limit has no room for it and what
/// it must merge after, or when what is left can't be established.
fn count_start(
    run: &Run,
    table: &StateTable,
    running: &[String],
    name: &str,
) -> Result<Option<Vec<String>>, String> {
    let Some(step) = table.get(name).filter(|step| limit::counts_at_start(step)) else {
        return Ok(None);
    };
    let Some(allowance) = run
        .startable()
        .map_err(|why| format!("step {name} is not started: {why}"))?
    else {
        return Ok(None);
    };
    let mut counted = allowance.counted;
    if !counted.iter().any(|kept| kept == name) {
        let scripted = scripted_steps(run, table);
        let running = running
            .iter()
            .chain(&scripted)
            .map(String::as_str)
            .filter(|other| *other != name)
            .collect();
        if !limit::Room::new(table, allowance.limit.n, &counted, &running).affords(step) {
            return Err(format!(
                "step {name} is not started: the limit of {} steps has no room for it ({} started)",
                allowance.limit.n,
                counted.len()
            ));
        }
        counted.push(name.to_owned());
    }
    Ok(Some(counted))
}

/// The steps a scripted job of a live process holds, without an agent.
pub(super) fn scripted_steps(run: &Run, table: &StateTable) -> Vec<String> {
    table
        .steps
        .iter()
        .filter(|step| {
            let lock = run.dir.join("steps").join(&step.name);
            let holder =
                fs::read_to_string(lock.join(super::scripted::SCRIPT_LOCK)).unwrap_or_default();
            super::locks::held(&holder)
        })
        .map(|step| step.name.clone())
        .collect()
}

/// Protocol 2's `done`: a step whose issue's Done-when holds with no PR.
/// Each part is done once, so a retry after a failure logs and comments
/// nothing more: the log note, the state, the status, the comment, and the
/// close once every step sharing the issue is finished.
async fn done_op(forge: &dyn RunForge, run: &Run, name: &str, why: &str) -> Verb {
    let lock = StateLock::take(run, name)?;
    let mut table = run.table()?;
    let mut lists = run.lists()?;
    let effect = apply(&mut table, &mut lists, name, &Op::Done(why.to_owned()))?;
    note_once(run, name, &format!("done with no PR: {why}"))?;
    run.save_table(&table)?;
    run.save_lists(&lists)?;
    drop(lock);
    let mut lines = vec![format!("step {name} {}", StepState::Done)];
    let text = format!(
        "Step {name} is done with no PR or review of its own: its Done-when holds with no change to make. {why}"
    );
    lines.extend(publish_done(forge, &text, effect).await?);
    Ok(Outcome::ok(lines))
}

/// The child issue of a step moved `done` with no PR: its status, `text` as its
/// comment unless posted already, and its close once every step sharing it
/// is finished.
///
/// # Errors
/// Fails on a forge error posting the comment.
pub(super) async fn publish_done(
    forge: &dyn RunForge,
    text: &str,
    effect: Effect,
) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    let Some((issue, status)) = effect.child else {
        return Ok(lines);
    };
    if !status.is_closed() {
        lines.push(write_status(forge, &issue, status).await);
    }
    let text = format!("{text} {SIGNATURE}");
    post_comment_once(forge, &issue, &text).await?;
    if status.is_closed() {
        lines.push(write_status(forge, &issue, status).await);
    }
    lines.extend(effect.kept);
    Ok(lines)
}

/// Read the epic and its children.
///
/// # Errors
/// Fails on a forge error.
pub async fn epic_and_children(
    forge: &dyn RunForge,
    epic: &str,
) -> Result<
    (
        larch_core::implement_epic::forge::EpicView,
        Vec<larch_core::implement_epic::forge::Issue>,
    ),
    String,
> {
    let view = forge
        .read_epic(epic)
        .await
        .map_err(|error| error.to_string())?;
    let children = forge
        .epic_children(epic)
        .await
        .map_err(|error| error.to_string())?;
    Ok((view, children))
}

/// Split one `key=value` argument through the shared KV codec.
pub(super) fn pair(text: &str) -> Result<(String, String), String> {
    larch_core::parse_single_kv_row(text, larch_core::ParseOptions::legacy())
        .map(|row| (row.key().to_owned(), row.value().to_owned()))
        .ok_or_else(|| format!("`{text}` is not `key=value`"))
}

/// Add a question row holding `holds`, logging it and keeping the run's
/// question counter.
///
/// # Errors
/// Names the file that could not be written.
pub fn add_question(run: &Run, holds: &[String], why: &str) -> Result<String, String> {
    super::waitlist::add_row(run, WaitingKind::Question, "", holds, why)
        .map(|added| added.reference)
}

/// The refusal of a note the description's redaction would change: a rule in
/// it would reach the next session in other words than the operator's.
pub const NOTE_NEEDS_PUBLIC_WORDING: &str = "note needs public wording: the epic can't show this note as it is written, since a local path or a secret in it would be redacted; nothing was written, and the same text fails again: where it quotes the operator, ask the operator for wording that can be published, or from protocol 3 on leave those words out and say that they aren't shown";

/// Refuse a note the description's redaction would change.
pub(super) fn check_note(note: &str) -> Result<(), String> {
    if redact_issue_description_outbound(note).is_ok_and(|text| text == note) {
        Ok(())
    } else {
        Err(NOTE_NEEDS_PUBLIC_WORDING.to_owned())
    }
}

pub fn set(args: &SetArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let lock = StateLock::take(&run, &args.step)?;
    let mut table = run.table()?;
    for field in &args.fields {
        let (column, value) = pair(field)?;
        let note = table.get(&args.step).map(|step| step.note.clone());
        set_field(&mut table, &args.step, &column, &value, args.force)?;
        if column == "note" {
            check_note(&value)?;
            keep_person_holds(&mut table, &args.step, &note.unwrap_or_default());
        }
    }
    super::waitlist::let_go(&run, &lock, &table, &args.step)?;
    run.save_table(&table)?;
    Ok(Outcome::ok(vec![format!("set {}", args.step)]))
}

/// Keep the steps a person step's `earlier` note recorded that it holds
/// (#9773) in a new note that says nothing of them, a `holds: -` that let
/// them go too.
fn keep_person_holds(table: &mut StateTable, name: &str, earlier: &str) {
    if let Some(holds) = waiting::person_holds(earlier)
        && let Ok(step) = table.get_mut(name)
        && step.kind == StepKind::Person
        && waiting::person_holds(&step.note).is_none()
    {
        let holds: Vec<String> = holds.into_iter().map(str::to_owned).collect();
        step.note = waiting::note_holding(&step.note, &holds);
    }
}

pub fn add(args: &AddArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let kind =
        StepKind::parse(&args.kind).ok_or_else(|| format!("unknown kind `{}`", args.kind))?;
    let mut step = Step::new(&args.step, kind, args.issue.as_deref());
    step.blocked_by = list(args.blocked_by.as_deref().unwrap_or("-"));
    step.merge_after = list(args.merge_after.as_deref().unwrap_or("-"));
    let note = args.note.as_deref().map_or_default(one_line);
    check_note(&note)?;
    if kind == StepKind::Skill && run.exists("no-skill-steps") {
        return Err("the run is marked as having no skill steps".to_owned());
    }
    if let Some(issue) = args.issue.as_deref() {
        chore_guard(&run, &args.step, kind, issue)?;
    }
    let add = |table: &mut StateTable| {
        let mut step = step.clone();
        (step.note, step.shared) = shared_notes::restate(&table.shared, &step, &note)?;
        add_step(table, step, args.first)
    };
    let mut table = run.table()?;
    add(&mut table)?;
    with_forge(&run.epic(), async |forge, _| {
        super::room::check(forge, &run, &table, &BTreeMap::new()).await
    })?;
    // Read once the forge has answered: a recording may have ended meanwhile.
    let _lock = StateLock::take(&run, &args.step)?;
    let mut table = run.table()?;
    add(&mut table)?;
    run.save_table(&table)?;
    Ok(Outcome::ok(vec![format!("added {}", args.step)]))
}

/// Protocol 2's chore guard on `add --issue`: read the issue and refuse a
/// non-chore step on a chore-marked issue, a chore step on an unmarked one,
/// and an issue it can't read.
///
/// # Errors
/// Names the refusal.
fn chore_guard(run: &Run, name: &str, kind: StepKind, issue: &str) -> Result<(), String> {
    let body = with_forge(&run.epic(), async |forge, _| {
        forge
            .read_issue(issue)
            .await
            .map(|read| read.body)
            .map_err(|error| error.to_string())
    })
    .map_err(|why| format!("add: can't read {issue}: {why}"))?;
    match (kind == StepKind::Chore, chore::is_chore(&body)) {
        (false, true) => Err(format!(
            "add: step {name} is no chore, and its issue {issue} is marked one: add it as --kind chore"
        )),
        (true, false) => Err(format!(
            "add: step {name} is a chore, and its issue {issue} is not marked one"
        )),
        _ => Ok(()),
    }
}

pub fn next(run: &Run) -> Verb {
    super::waitlist::recover_holds(run)?;
    let table = run.table()?;
    let waiting = run.waiting()?;
    let mut running = run.lists()?.running;
    let scripted = scripted_steps(run, &table);
    for name in &scripted {
        larch_core::implement_epic::ops::add(&mut running, name);
    }
    let mut handed_back = Vec::new();
    for step in &table.steps {
        let dir = run.dir.join("steps").join(&step.name);
        if dir.join(HANDBACK_RECORDED).exists() {
            handed_back.push(step.name.clone());
        }
    }
    let settings = Run::settings()?;
    let (caps, warnings) = parallel_caps(run);
    for warning in warnings {
        eprintln!("{warning}");
    }
    // With what is left unknown, nothing fresh has room: the steps under way
    // go on, and the pass says why.
    let (limit, unknown) = match run.startable() {
        Ok(kept) => (kept.map(|kept| (kept.limit.n, kept.counted)), None),
        Err(why) => (Some((0, Vec::new())), Some(why)),
    };
    let (recovering, mut held) = super::recovering::held(run)?;
    let (mut unfinished, lines) = super::unfinished::held(run)?;
    held.extend(lines);
    let (operations, unsure) = super::advancing::operations(run, &table, &scripted);
    for (name, line) in unsure {
        larch_core::implement_epic::ops::add(&mut unfinished, &name);
        held.push(line);
    }
    // A step whose note can't be made whole starts nothing (#10051).
    for step in table.steps.iter().filter(|step| !step.state.is_finished()) {
        if let Err(why) = shared_notes::whole(step) {
            larch_core::implement_epic::ops::add(&mut unfinished, &step.name);
            held.push(format!("held {why}"));
        }
    }
    let recovering: Vec<String> = recovering.into_iter().collect();
    let mut unstartable = super::session_requests::unstartable(run, &table)?;
    let repaired = super::session_requests::repaired(run, &table)?;
    let looks_outside = protocol::drives_session(table.protocol);
    let (mut looked, mut outside) = (BTreeSet::new(), Vec::new());
    let (mut lines, held_back) = loop {
        let passed = scheduler::pass(scheduler::Inputs {
            unstartable: &unstartable,
            repaired: &repaired,
            recovering: &recovering,
            unfinished: &unfinished,
            table: &table,
            waiting: &waiting,
            running: &running,
            agents: settings.agents,
            draining: run.drains(),
            no_skill_steps: run.exists("no-skill-steps"),
            handed_back: &handed_back,
            scripted: &scripted,
            operations: &operations,
            caps: &caps,
            limit: limit
                .as_ref()
                .map(|(n, counted)| scheduler::Limit { n: *n, counted }),
        })?;
        // Others get the places of the steps that something outside the epic blocks.
        let kept = if looks_outside {
            super::outside::kept_back(run, &table, &passed.0, &mut looked)
        } else {
            Vec::new()
        };
        if kept.is_empty() {
            break passed;
        }
        unstartable.extend(kept.iter().map(|kept| kept.step.clone()));
        outside.extend(kept);
    };
    super::outside::note(run, &outside)?;
    held.extend(outside.into_iter().map(|kept| kept.line));
    for note in capped::changes(&run.read("log.md"), &held_back) {
        run.log("-", &waiting::log_line(&utc_now(), "note", &note))?;
    }
    // The verdict stays last.
    let verdict = lines.len().saturating_sub(1);
    if unknown.is_some()
        && let Some(line) = lines.last_mut().filter(|line| *line == "limit 0")
    {
        "blocked".clone_into(line);
    }
    let said = lines.last().map_or("", String::as_str);
    let owed = super::owed_checks::lines(run, &table, said)?;
    // Where the epic keeps phases, its steps are not all that it does.
    let phase = phases::told(run, said, !owed.is_empty())?;
    let (phase, word) = phase.map_or((None, "done"), |(line, word)| (Some(line), word));
    if let Some(line) = lines.last_mut().filter(|line| *line == "done") {
        word.clone_into(line);
    }
    lines.splice(
        verdict..verdict,
        held.into_iter().chain(unknown).chain(owed).chain(phase),
    );
    Ok(Outcome::ok(lines))
}

/// The caps protocol 2's `next` reads from the saved `Parallel:` lines, and
/// the stderr lines it prints for their faults.
pub fn parallel_caps(run: &Run) -> (BTreeMap<String, usize>, Vec<String>) {
    let (caps, warnings) = draft::read_parallel(&run.read(draft::PARALLEL_TSV));
    let warnings = warnings
        .into_iter()
        .map(|warning| format!("next: warning: {warning}"))
        .collect();
    (caps, warnings)
}

/// The step-directory marker of a recorded hand-back: `record`
/// and `skill-record` write it, and the next owner's or skill agent's `brief`
/// removes it. A step on the running list that has it waits for no hand-back,
/// so a drain does not count it.
pub const HANDBACK_RECORDED: &str = "handback-recorded";

/// Mark the step's agent as handed back.
pub(super) fn mark_handed_back(run: &Run, dir: &Path) -> Result<(), String> {
    run.protocol()?;
    super::write_atomic(&dir.join(HANDBACK_RECORDED), &format!("{}\n", utc_now()))
}

/// The round a landing conflict or red CI left for a fixer, if any.
fn fix_round(dir: &Path) -> Option<u32> {
    fs::read_to_string(dir.join("fix-round"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// The round of a landing's repair that no answer is written for yet.
pub(super) fn unanswered_fix_round(dir: &Path) -> Option<u32> {
    fix_round(dir).filter(|round| !answered(&super::file_names(dir), *round))
}

/// The round the step files `names` show is under way: the last one with a
/// file or a reservation, else, once it is answered, the next. `None` when no
/// round began.
fn round_under_way(names: &[String]) -> Option<u32> {
    let last = names
        .iter()
        .filter_map(|name| rounds::round_of_any(name))
        .max()?;
    Some(if answered(names, last) {
        last.saturating_add(1)
    } else {
        last
    })
}

fn answered(names: &[String], round: u32) -> bool {
    names.contains(&format!("answers-{round}.md"))
}

/// The step as a new owner takes it over: each PR at the head it has on the
/// forge, since an owner that broke off may have pushed past the state's
/// (#10077). A step still `todo` with a predecessor is under way: its session
/// broke off before the state had the step's start. An agreed step keeps the
/// heads that were agreed, a start line of `next-phase` those its hand-back
/// recorded, and any other agent's brief the state's. An owner that left no
/// hand-back left no PR in the state: those of its last round record stand in.
/// A PR in the state with no head and no round is not yet ready, and stays so.
///
/// # Errors
/// Names a PR the forge cannot read, or gives no head of.
pub(super) fn at_current_heads(
    run: &Run,
    step: &Step,
    dir: &Path,
    role: brief::Role,
    values: &BTreeMap<String, String>,
) -> Result<Step, String> {
    let mut step = step.clone();
    if role != brief::Role::Owner || values.contains_key("start_line") {
        return Ok(step);
    }
    let names = super::file_names(dir);
    if step.state == StepState::Todo && has_predecessor(&step, &names, &step_log(run, dir)?) {
        step.state = StepState::Doing;
    }
    if !matches!(step.state, StepState::Doing | StepState::Review) {
        return Ok(step);
    }
    let is_listed = !step.mr.is_empty();
    if !is_listed {
        step.mr = super::round_inputs::last_read(dir, &step.name)?;
    }
    let unready = is_listed
        && step.state == StepState::Doing
        && step.head.is_empty()
        && round_under_way(&names).is_none()
        && super::round_inputs::reviewed(dir)?.is_empty();
    if step.mr.is_empty() || unready {
        return Ok(step);
    }
    step.head = with_forge(&run.epic(), async |forge, _| {
        let mut heads = Vec::new();
        for pr in &step.mr {
            let change = forge.read_change(pr).await;
            let head = change
                .map_err(|error| format!("cannot read {pr}: {error}"))?
                .head;
            if head.is_empty() {
                return Err(format!("cannot read {pr}: the forge gave no head of it"));
            }
            heads.push(head);
        }
        Ok(heads)
    })?;
    Ok(step)
}

/// Each PR of `step` at its head, `, ` between them.
fn prs_at_heads(step: &Step) -> String {
    let prs = step.mr.iter().zip(&step.head);
    let prs: Vec<String> = prs.map(|(pr, head)| format!("{pr} at {head}")).collect();
    prs.join(", ")
}

/// The start line of a landing's fix round `fix`: each PR of `step` at the
/// head the landing tested, and apart from them the heads pushed since.
fn repair_line(step: &Step, now: &Step, fix: u32) -> String {
    let landed = prs_at_heads(step);
    let agreed = step.mr.iter().zip(&step.head);
    let pushed: Vec<String> = now
        .mr
        .iter()
        .zip(&now.head)
        .filter(|at| !agreed.clone().any(|agreed| agreed == *at))
        .map(|(pr, head)| format!("{pr} at {head}"))
        .collect();
    let since = if pushed.is_empty() {
        String::new()
    } else {
        format!(" Pushed since, and not agreed on: {}.", pushed.join(", "))
    };
    format!(
        "Agreed on {landed}, then red or in conflict at landing: round {fix} is next, its fix on findings-{fix}.md first (on a conflict, merge-target merges the PR's target branch in).{since}"
    )
}

/// What an owner with no PR to name is told, after `with `.
pub(super) const LOOK: &str = "no PR recorded: look for an open PR and branch of the issue";

/// The start line of the owner of `step`, which [`at_current_heads`] gives as
/// `now`.
fn start_line(
    step: &Step,
    now: &Step,
    names: &[String],
    next: u32,
    fix_round: Option<u32>,
) -> String {
    // The owner makes each round's fixes itself. An answered fix is behind it:
    // the marker stays until a hand-back is recorded.
    if let Some(fix) = fix_round.filter(|fix| !answered(names, *fix)) {
        return repair_line(step, now, fix);
    }
    let prs = prs_at_heads(now);
    let round = round_under_way(names);
    match now.state {
        StepState::Todo => "New step: start at the default branch.".to_owned(),
        StepState::Doing if round.is_none() && now.mr.is_empty() => {
            format!("An earlier session left the step under way with {LOOK}.")
        }
        StepState::Doing if round.is_none() && now.head.is_empty() => format!(
            "PR {}: continue the implementation on its branch.",
            now.mr.join(", ")
        ),
        StepState::Doing if round.is_none() => {
            format!("PR {prs}, ready: wait for CI, then the first review.")
        }
        StepState::Doing | StepState::Review => {
            let round = round.unwrap_or(1);
            if now.mr.is_empty() {
                format!("In review at round {round}, with {LOOK}, then continue at that round.")
            } else {
                format!("In review at round {round}, {prs}: continue at that round.")
            }
        }
        StepState::Agreed => format!(
            "Agreed on {prs}, then red or in conflict: round {next} is next, its fix on those findings first."
        ),
        _ => format!("In review at round {next}: continue at that round."),
    }
}

/// The owner brief's land line: the session agent lands a step that merges
/// after others or has a check around its merge; the owner lands any other.
fn land_line(step: &Step) -> String {
    if let Some(why) = session_lands(step) {
        // #9207: the session agent, never a loop driver, lands it.
        return format!(
            "The session agent lands this step ({why}): at agreement, hand back `agreed`."
        );
    }
    let keep = if step.keeps_commits() {
        " The step keeps its commits."
    } else {
        ""
    };
    // #9207: the owner lands before the session records its PRs, so it
    // names them and their agreed heads.
    format!(
        "You land this step: `\"${{CLAUDE_PLUGIN_ROOT}}/scripts/larch.sh\" implement-epic land --handle <handle> --prs <PRs> --heads <heads>`, the step's PRs in order and each one's agreed head, 40 hex digits.{keep}"
    )
}

/// Why the session agent lands `step`, `None` where its owner does.
pub(super) fn session_lands(step: &Step) -> Option<&'static str> {
    let note = step.note.to_ascii_lowercase();
    let check = ["before the merge", "after the merge", "around the merge"]
        .iter()
        .any(|phrase| note.contains(phrase));
    if !step.merge_after.is_empty() {
        Some("it merges after other steps")
    } else if check {
        Some("a check runs around the merge")
    } else {
        None
    }
}

pub(super) fn dashed(items: &[String]) -> String {
    if items.is_empty() {
        "-".to_owned()
    } else {
        items.join(",")
    }
}

/// `template` with its `values`, of which `paths` are some.
fn filled(
    template: &str,
    values: &BTreeMap<String, String>,
    paths: &[&Path],
) -> Result<String, String> {
    let text = brief::fill(template, values, &["context", "findings"])?;
    Ok(brief::tell_plain(text, paths))
}

/// The values every brief template may use, for `step` as [`at_current_heads`]
/// gives it, `now`, each path as the run's protocol has it.
fn builtins(
    (run, table): (&Run, &StateTable),
    (step, now): (&Step, &Step),
    dir: &Path,
    description: &str,
    (round, next): (u32, u32),
    context: Option<&str>,
) -> Result<[(&'static str, String); 17], String> {
    let place = brief_place(run.protocol()?);
    let context_line = context.map_or_else(String::new, |text| {
        format!("\n**Context**: {}", one_line(text))
    });
    let note = split::told(table, step, &step.note);
    let note = if note.is_empty() { "-" } else { &note };
    Ok([
        ("step", step.name.clone()),
        ("epic", run.epic()),
        ("run", place(&run.dir)),
        ("step_dir", place(dir)),
        (
            "issue",
            step.issue.clone().unwrap_or_else(|| "-".to_owned()),
        ),
        (
            "repo",
            step.issue
                .as_deref()
                .and_then(project_of)
                .unwrap_or("-")
                .to_owned(),
        ),
        (
            "project",
            step.issue
                .as_deref()
                .and_then(project_of)
                .unwrap_or("-")
                .to_owned(),
        ),
        // The session whose transcript `context` reads for the step's owner.
        ("session", run.session().0.to_string()),
        ("prs", dashed(&now.mr)),
        ("heads", dashed(&now.head)),
        ("description", description.to_owned()),
        ("round", round.to_string()),
        ("next", next.to_string()),
        (
            "note_line",
            format!(
                "**The step's note**: {}{context_line}",
                brief::note_text(&withheld_words::told_note(note))
            ),
        ),
        ("context_line", context_line),
        (
            "start_line",
            round_names::in_text(
                run,
                &step.name,
                &start_line(step, now, &super::file_names(dir), next, fix_round(dir)),
            ),
        ),
        ("land_line", land_line(step)),
    ])
}

pub fn brief(args: &BriefArgs) -> Verb {
    brief_at(args, std::env::var("CLAUDE_PLUGIN_ROOT").ok().as_deref())
}

/// `brief` with the plugin `root` `scripts/larch.sh` exports: under protocol
/// 2 it replaces every `${CLAUDE_PLUGIN_ROOT}` of the template and the land
/// line, and leaves the values filled into them as they are.
///
/// # Errors
/// Under protocol 2, refuses a missing root or one a brief cannot quote.
pub fn brief_at(args: &BriefArgs, root: Option<&str>) -> Verb {
    let run = Run::open(&args.run)?;
    args.work.as_ref().map_or_else(
        || step_brief(&run, args, root),
        |qref| super::work::brief(&run, args, qref, root),
    )
}

/// Refuse a brief of a role that `protocol` doesn't have.
fn refuse_role(role: brief::Role, protocol: u8) -> Result<(), String> {
    match role {
        brief::Role::Implementer => Err(NO_IMPLEMENTER.to_owned()),
        brief::Role::Fixer if !protocol::has_fixer(protocol) => {
            Err("this protocol has no fixer: the step's owner makes every repair".to_owned())
        }
        _ => Ok(()),
    }
}

/// What `brief --role implementer` refuses under protocol 2: version 58's
/// implementer went with protocol 1 (#9212).
const NO_IMPLEMENTER: &str = "no implementer under protocol 2: the owner writes the step's code";

/// [`brief_at`] for an agent of a step.
fn step_brief(run: &Run, args: &BriefArgs, root: Option<&str>) -> Verb {
    let role =
        brief::Role::parse(&args.role).ok_or_else(|| format!("unknown role `{}`", args.role))?;
    run.protocol()?;
    refuse_role(role, run.protocol()?)?;
    let root = root.ok_or_else(|| "CLAUDE_PLUGIN_ROOT is unset".to_owned())?;
    brief::check_root(root)?;
    let template = template_text(&args.template, role, root, run.protocol()?)?;
    let root = Some(root);
    let table = run.table()?;
    let step = super::advancing::ownable(run, named_step(&table, &args.step)?, role)?;
    let dir = run.step_dir(&args.step)?;
    let mut values: BTreeMap<String, String> = BTreeMap::new();
    for text in &args.values {
        let (key, value) = pair(text)?;
        values.insert(key, value);
    }
    let context = args.context_file.as_deref().map(read_file).transpose()?;
    let context = sized_context(args.size.as_deref(), context)?;
    let findings = args.findings_file.as_deref().map(read_file).transpose()?;
    place_files(
        args,
        &template,
        context.as_deref(),
        findings.as_deref(),
        &mut values,
    )?;
    if matches!(role, brief::Role::Owner | brief::Role::Skill) {
        // One that can't be read refuses before the agent has a brief.
        run.lists()?;
    }
    let names = super::file_names(&dir);
    let (number, own_line) = if role == brief::Role::Owner {
        owner_number(args, step, &dir, &names, &template, &mut values)?
    } else {
        (args.number.unwrap_or(1), None)
    };
    // Protocol 2's reviewer CLIs' and fixer's briefs (#9192).
    let panel = super::panel_briefs::panel(
        args,
        (run, step),
        (&dir, &names),
        role,
        &template,
        context.as_deref(),
        &values,
    )?;
    // Protocol 2's fixer starts only past the fixer limit, bound by the
    // owner's decisions, at most twice a round (#9175).
    let fixer_file = (role == brief::Role::Fixer)
        .then(|| super::fixing::fixer_brief((&dir, &names), args.number, &template, &mut values))
        .transpose()?;
    let description = panel
        .description
        .unwrap_or_else(|| brief::description(&args.step, role, number));
    let next = rounds::next_round(names.iter().map(String::as_str));
    let round = args.number.filter(|_| role.is_worker()).unwrap_or(next);
    let builtins = builtins(
        (run, &table),
        (step, &at_current_heads(run, step, &dir, role, &values)?),
        &dir,
        &description,
        (round, next),
        context.as_deref(),
    )?;
    place_builtins(&template, root, builtins, panel.values, &mut values)?;
    let attempt = fixer_file.as_ref().map(|(_, attempt)| *attempt);
    let at = (dir.as_path(), step.name.as_str());
    let clone_note = (role.is_worker() && template.contains("{{clone}}"))
        .then(|| super::fixing::place_clone(at, role, attempt, &panel.changes, &mut values))
        .transpose()?
        .flatten();
    owner_values(run, (role, step), &template, &mut values)?;
    let agent = (role, number, round, attempt);
    place_handle(run, &args.step, &template, agent, &mut values)?;
    let filled = filled(&template, &values, &[&run.dir, &dir])?;
    let part =
        super::debugging::brief_part(run, (&args.step, role.is_panel(), &description), root)?;
    let filled = filled + &brief::name_part(role, part, root, &run.dir);
    let suffix = if number > 1 {
        format!("-{number}")
    } else {
        String::new()
    };
    let path = fixer_file
        .map(|(path, _)| path)
        .or_else(|| panel.file.map(|file| dir.join(file)))
        .unwrap_or_else(|| dir.join(format!("brief-{}{suffix}.md", role.word())));
    let slot = matches!(role, brief::Role::Owner | brief::Role::Skill)
        .then(|| StateLock::take(run, &args.step))
        .transpose()?;
    // Read before the brief is there, which alone makes the agent the newest.
    if slot.is_some() {
        run.lists()?;
    }
    super::write_atomic(&path, &filled)?;
    if let Some(line) = own_line {
        run.log(&args.step, &line)?;
    }
    if let Some(lock) = slot {
        take_slot(run, &lock, &args.step, &dir)?;
    }
    let mut lines = brief_lines(&path, &description, !role.is_panel());
    super::assignments::add_launch(run.protocol()?, role, &mut lines)?;
    lines.extend(clone_note);
    Ok(Outcome::ok(lines))
}

/// The step now has an agent: it holds a slot until its hand-back. The lists
/// are read under `_lock`, so what another command just wrote to them stays
/// (#9971).
pub(super) fn take_slot(
    run: &Run,
    _lock: &StateLock,
    step: &str,
    dir: &Path,
) -> Result<(), String> {
    let mut lists = run.lists()?;
    let _ = fs::remove_file(dir.join(HANDBACK_RECORDED));
    ops::add(&mut lists.running, step);
    run.save_lists(&lists)
}

/// The handle of an owner's or a fixer's calls, for a template that has one
/// (#10050): `agent` is its role, its number, its round and its attempt.
///
/// # Errors
/// Refuses another role's template, and names a record it can't write.
fn place_handle(
    run: &Run,
    step: &str,
    template: &str,
    (role, number, round, attempt): (brief::Role, u32, u32, Option<u32>),
    values: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    if !template.contains("{{handle}}") {
        return Ok(());
    }
    let holder = match (role, attempt) {
        (brief::Role::Owner, _) => Holder::Owner(number),
        (brief::Role::Fixer, Some(attempt)) => Holder::Fixer { round, attempt },
        _ => return Err(format!("no handle for a {}'s brief", role.word())),
    };
    let handle = super::handles::make(run, Some(step), holder)?;
    values.insert("handle".to_owned(), handle);
    Ok(())
}

/// Protocol 2's owner brief's values beyond the built-ins (#9207): the
/// issue's URL, read from the forge, and `<clone>` for the clone the owner
/// makes with `clone` after its brief.
///
/// # Errors
/// Refuses a step with no issue, and an issue the forge cannot read.
fn owner_values(
    run: &Run,
    (role, step): (brief::Role, &Step),
    template: &str,
    values: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    if role != brief::Role::Owner {
        return Ok(());
    }
    // #9207: the owner makes its clones with `clone`, after its brief, so
    // its clone-call sentence names the one `clone` printed.
    if template.contains("{{clone}}") {
        values.insert("clone".to_owned(), "<clone>".to_owned());
    }
    if template.contains("{{issue_url}}") {
        values.insert(
            "issue_url".to_owned(),
            super::panel_briefs::issue_url(run, step)?,
        );
    }
    Ok(())
}

/// The template's text, its plugin `root` filled, from [`owner_template`]'s
/// file.
///
/// # Errors
/// Names a file that can't be read, and a root the brief cannot quote.
fn template_text(
    template: &Path,
    role: brief::Role,
    root: &str,
    protocol: u8,
) -> Result<String, String> {
    let text = read_file(&owner_template(template, role, protocol))?;
    Ok(brief::name_paths(
        role,
        &brief::fill_root(&text, root)?,
        root,
    ))
}

/// The template an owner's brief is filled from:
/// `references/owner.md` gives way to the protocol's own, `references/v2/owner.md`
/// (#9207).
/// #9212 removed version 58's `references/owner.md`, but a session brief
/// filled before then still names it. Any other template is used as given.
fn owner_template(template: &Path, role: brief::Role, protocol: u8) -> PathBuf {
    let parent = template.parent();
    let shipped = template.file_name().is_some_and(|name| name == "owner.md")
        && parent
            .and_then(Path::file_name)
            .is_some_and(|name| name == "references");
    let newer = parent.map(|parent| parent.join(protocol::briefs(protocol)).join("owner.md"));
    match newer {
        Some(newer) if role == brief::Role::Owner && shipped && newer.is_file() => newer,
        _ => template.to_path_buf(),
    }
}

/// What `brief` prints after [`brief_lines`] for a role with an agent type of
/// its own (#9827).
pub(super) fn launch_lines(role: brief::Role) -> Vec<String> {
    role.launch().map_or_else(Vec::new, |(agent, effort)| {
        vec![format!("agent-type {agent}"), format!("effort {effort}")]
    })
}

/// What `brief` prints: the brief's path and description, then, for a brief
/// an Agent call runs, its model and prompt lines. A reviewer CLI's brief
/// goes to `review-cli --brief`, which runs the reviewer's pinned model, so
/// it gets neither.
pub(super) fn brief_lines(path: &Path, description: &str, agent: bool) -> Vec<String> {
    let mut lines = vec![
        format!("brief {}", path.display()),
        format!("description {description}"),
    ];
    if agent {
        lines.push("model opus".to_owned());
        lines.push(format!(
            "prompt {}",
            brief::prompt_line(&path.display().to_string())
        ));
    }
    lines
}

/// Puts each built-in the template uses into `values`, a protocol-2 brief's
/// `extra` value in its place, then each other `extra` value it uses; a
/// `--set` of the same name wins.
///
/// # Errors
/// Refuses a land line the plugin root cannot fill.
fn place_builtins(
    template: &str,
    root: Option<&str>,
    builtins: impl IntoIterator<Item = (&'static str, String)>,
    mut extra: BTreeMap<&'static str, String>,
    values: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    for (key, value) in builtins {
        let value = extra.remove(key).unwrap_or(value);
        if template.contains(&format!("{{{{{key}}}}}")) {
            let value = match root {
                Some(root) if key == "land_line" => {
                    brief::name_root(&brief::fill_root(&value, root)?, root)
                }
                _ => value,
            };
            values.entry(key.to_owned()).or_insert(value);
        } else {
            // A `--set` of a built-in name this template doesn't use, such as
            // the owner brief's `heads` for a fixer, is skipped like the
            // built-in itself; any other unused key is still refused.
            values.remove(key);
        }
    }
    for (key, value) in extra {
        if template.contains(&format!("{{{{{key}}}}}")) {
            values.entry(key.to_owned()).or_insert(value);
        } else {
            values.remove(key);
        }
    }
    Ok(())
}

/// Puts the given context and findings texts into `values` for the slots
/// the template has. A context the template has none of `{{context}}`,
/// `{{note_line}}`, and `{{context_line}}` for, or findings with no
/// `{{findings}}`, is refused, so a given file is never dropped without a
/// word.
///
/// # Errors
/// Refuses a text that asks for a history rewrite, and a text with no slot.
fn place_files(
    args: &BriefArgs,
    template: &str,
    context: Option<&str>,
    findings: Option<&str>,
    values: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    let context_flag = if args.context_file.is_some() {
        "--context-file"
    } else {
        "--size"
    };
    for (key, text, flag) in [
        ("context", context, context_flag),
        ("findings", findings, "--findings-file"),
    ] {
        if let Some(text) = text {
            brief::refuse_rewrite_in(key, text)?;
            if template.contains(&format!("{{{{{key}}}}}")) {
                values.insert(key.to_owned(), text.to_owned());
            } else if key == "findings"
                || !(template.contains("{{note_line}}") || template.contains("{{context_line}}"))
            {
                let slots = if key == "context" {
                    "`{{context}}`, `{{note_line}}`, or `{{context_line}}`"
                } else {
                    "`{{findings}}`"
                };
                return Err(format!(
                    "brief {flag}: the {} template has no {slots} to hold it",
                    args.role
                ));
            }
        }
    }
    Ok(())
}

/// The context text with its `size: <words>` line first when `--size` is
/// given.
///
/// # Errors
/// Refuses a size `brief::size_line` refuses.
fn sized_context(size: Option<&str>, context: Option<String>) -> Result<Option<String>, String> {
    let Some(words) = size else {
        return Ok(context);
    };
    let line = brief::size_line(words)?;
    Ok(Some(context.map_or_else(
        || format!("{line}\n"),
        |text| format!("{line}\n{text}"),
    )))
}

/// A new owner's number and its `own` log line. A `next-phase` file's start
/// line also fills `{{start_line}}`, and a `--set start_line` is refused.
///
/// # Errors
/// Refuses a reason the protocol refuses, a `--set start_line` beside a
/// `next-phase` file, and a `next-phase` file that does not parse.
fn owner_number(
    args: &BriefArgs,
    step: &Step,
    dir: &Path,
    names: &[String],
    template: &str,
    values: &mut BTreeMap<String, String>,
) -> Result<(u32, Option<String>), String> {
    let log = step_log(&Run::open(&args.run)?, dir)?;
    let (number, line, start) = owner_v2(step, dir, names, &log, args.why.as_deref())?;
    if let Some(start) = start {
        if values.contains_key("start_line") {
            return Err(format!(
                "the start line comes from {} under --why more: drop --set start_line",
                dir.join(brief::NEXT_PHASE).display()
            ));
        }
        if template.contains("{{start_line}}") {
            let run = Run::open(&args.run)?;
            let start = round_names::in_text(&run, &step.name, &start);
            values.insert("start_line".to_owned(), start);
        }
    }
    Ok((number, line))
}

/// The step's log, without what the run decided by itself.
fn step_log(run: &Run, dir: &Path) -> Result<String, String> {
    let log = fs::read_to_string(dir.join("log.md")).unwrap_or_default();
    Ok(if protocol::decides_alone(run.protocol()?) {
        brief::undecided(&log)
    } else {
        log
    })
}

/// Whether an owner of `step` was at work before, by its state, or by the
/// files `names` and the `log` of its directory, carried ones too.
fn has_predecessor(step: &Step, names: &[String], log: &str) -> bool {
    step.state != StepState::Todo
        || names
            .iter()
            .any(|name| brief::owner_brief_number(name).is_some())
        || round_under_way(names).is_some()
        || brief::logged_work(log)
}

/// Protocol 2's new owner: its number, its `own` note when it has a reason,
/// and the start line a `next-phase` file gives it.
///
/// # Errors
/// Refuses a reason that breaks its form, a missing one for an owner with a
/// predecessor, and a `next-phase` file that does not parse.
fn owner_v2(
    step: &Step,
    dir: &Path,
    names: &[String],
    log: &str,
    why: Option<&str>,
) -> Result<(u32, Option<String>, Option<String>), String> {
    let briefs: Vec<(u32, &str)> = names
        .iter()
        .filter_map(|name| brief::owner_brief_number(name).map(|n| (n, name.as_str())))
        .collect();
    let reason = brief::owner_reason_v2(why, has_predecessor(step, names, log))?;
    let numbers: Vec<u32> = briefs.iter().map(|(n, _)| *n).collect();
    let number = brief::owners_seen(log, &numbers) + 1;
    let word = reason.as_deref().and_then(|why| why.split(' ').next());
    let start = next_phase_start(dir, word, &briefs, step)?;
    let line = reason.map(|reason| {
        timeline::line(
            &utc_now(),
            "note",
            &timeline::Own { number, reason }.to_string(),
        )
    });
    Ok((number, line, start))
}

/// Whether a `next-phase` file `written` then is newer than each of the owner
/// `briefs` in `dir`: no owner has gone past its phase since.
pub(super) fn outlives(dir: &Path, written: SystemTime, briefs: &[(u32, &str)]) -> bool {
    briefs.iter().all(|(_, name)| {
        fs::metadata(dir.join(name))
            .and_then(|meta| meta.modified())
            .is_ok_and(|brief| written > brief)
    })
}

/// Protocol 2: the start line a `next-phase` file gives a new owner started
/// `--why more`, or `--why stale` when the file is newer than every other
/// owner's brief in the step directory; `None` without one.
///
/// # Errors
/// Names a `next-phase` file that does not parse.
fn next_phase_start(
    dir: &Path,
    why: Option<&str>,
    briefs: &[(u32, &str)],
    step: &Step,
) -> Result<Option<String>, String> {
    let path = dir.join(brief::NEXT_PHASE);
    let Ok(written) = fs::metadata(&path).and_then(|meta| meta.modified()) else {
        return Ok(None);
    };
    let counts = match why {
        Some("more") => true,
        Some("stale") => outlives(dir, written, briefs),
        _ => false,
    };
    if !counts {
        return Ok(None);
    }
    let next = brief::NextPhase::parse_file(&read_file(&path)?)
        .map_err(|why| format!("{}: {why}", path.display()))?;
    Ok(Some(next.start_line(
        &dir.display().to_string(),
        &step.mr,
        &step.head,
    )))
}

/// Keep the phase a `more` hand-back names for the step's next owner in
/// `<step dir>/next-phase` (the phase on line 1, its advice on line 2), and
/// remove the file for any other hand-back, so no later owner reads a phase
/// gone by.
///
/// # Errors
/// Names the file that could not be written or removed.
pub fn keep_next_phase(
    dir: &Path,
    verdict: Verdict,
    next: Option<&brief::NextPhase>,
) -> Result<(), String> {
    let path = dir.join(brief::NEXT_PHASE);
    match next {
        Some(next) if verdict == Verdict::More => super::write_atomic(&path, &next.render_file()),
        _ => larch_adapters::remove_file_if_present(&path),
    }
}

pub fn log(args: &LogArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let protocol = run.protocol()?;
    // Only the records of earlier runs hold a risk (#9990).
    if args.phase == "risk" {
        return Err("unknown phase `risk`".to_owned());
    }
    // A review's seats may be given apart by blanks: the log gets the form.
    let text = match timeline::check(protocol, &args.phase, &args.text)? {
        // An older brief's owner gives a line that is there already (#9800).
        Some(timeline::Text::Review(review)) if args.step != "-" => {
            step_log::review(&run, &args.step, &review)?;
            None
        }
        Some(timeline::Text::Triage(triage)) if args.step != "-" => {
            step_log::triage(&run, &args.step, &triage)?;
            None
        }
        Some(timeline::Text::Review(review)) => Some(review.to_string()),
        _ => Some(args.text.clone()),
    };
    if let Some(text) = text {
        run.log(
            &args.step,
            &waiting::log_line(&utc_now(), &args.phase, &text),
        )?;
    }
    // These phases' texts start with their round's bare number.
    if ["review", "triage", "discuss", "decided"].contains(&args.phase.as_str())
        && let Some(Ok(round)) = args.text.split([' ', '-']).next().map(str::parse)
    {
        round_names::note(&run, &args.step, round)?;
    }
    Ok(Outcome::ok(Vec::new()))
}

/// Print a step's review panel and record it: the panel recorded before, else
/// the two ordinary reviewers, then each `--add` reviewer once.
///
/// # Errors
/// Refuses a reviewer the pins file does not list, and a log that exists but cannot be read.
pub fn panel(args: &PanelArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let added = if args.add.is_empty() {
        Vec::new()
    } else {
        let pins = super::reviewers::read_pins(
            larch_core::implement_epic::settings::reviewers_setting(super::bindings::env),
        )?;
        step_panel::reviewers(&args.add, &pins)?
    };
    if !larch_core::implement_epic::is_token(&args.step) {
        return Err(format!("`{}` is not a step name", args.step));
    }
    // A step with no log has no panel yet; any other read failure is an
    // error, not an absent record.
    let path = run.dir.join("steps").join(&args.step).join("log.md");
    let recorded = step_panel::last_panel(&read_optional_file(&path)?);
    let panel = step_panel::panel(recorded.clone(), &added);
    // A round's record names the panel the step was given.
    if recorded.as_ref() != Some(&panel) {
        let line = waiting::log_line(&utc_now(), "note", &step_panel::panel_note(&panel));
        run.log(&args.step, &line)?;
    }
    Ok(Outcome::ok(vec![step_panel::panel_line(&panel)]))
}

/// The deadline the step's newest agent was given, `None` before its first:
/// a deadline from before that agent's brief is a predecessor's.
fn given_deadline(dir: &Path) -> Option<watch::Deadline> {
    let path = dir.join("deadline");
    let text = fs::read_to_string(&path).ok()?;
    let given = watch::Deadline::parse(&text, super::watching::mtime(&path)?)?;
    let briefed = fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("brief-own") || name.starts_with("brief-skill")
        })
        .filter_map(|entry| super::watching::mtime(&entry.path()))
        .max();
    briefed
        .is_none_or(|briefed| briefed <= given.cutoff)
        .then_some(given)
}

/// The time a new owner starts at: a second after that of its predecessor's
/// hand-back in `dir`, waited for where the two are the same, so the cutoff
/// tells them apart and is never in the future.
fn owner_start(dir: &Path) -> i64 {
    let handback = super::watching::mtime(&dir.join("handback.md"));
    loop {
        let now = Pace::real().now();
        if handback != Some(now) {
            return now;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// `deadline --late`: `handback <step>` for one no `record` has read, an
/// earlier session's too, carried here; `stopped <step>` once the harness's
/// records show that every agent of the step has ended; `stop <step> <time>`,
/// once an owner; `fixer <step> <time>` while its fixer may work, within
/// the limit; else `over <step>: <what may still act>`.
fn late_owner(run: &Run, step: &str, dir: &Path) -> Verb {
    let given = given_deadline(dir);
    let handback = super::watching::mtime(&dir.join("handback.md"));
    if given.is_some_and(|given| given.handed_back(handback))
        && !super::carrying::was_read(run, step)?
    {
        return Ok(Outcome::ok(vec![format!("handback {step}")]));
    }
    let left = match super::recovering::may_act(run, step) {
        Ok(left) if left.is_empty() => {
            let carried = super::recovering::late_handback(run, step)?;
            let word = if carried.is_some() {
                "handback"
            } else {
                "stopped"
            };
            let mut lines = carried.unwrap_or_default();
            lines.push(format!("{word} {step}"));
            return Ok(Outcome::ok(lines));
        }
        Ok(left) => left.join("; "),
        Err(why) => format!("its agents can't be read: {}", one_line(&why)),
    };
    let fixer = !super::replying::open_fixers(dir, step)?.is_empty();
    let late = given.map_or(watch::LateStep::Over, |given| {
        given.late(Pace::real().now(), fixer)
    });
    let (word, next) = match late {
        watch::LateStep::Stop(next) => ("stop", next),
        watch::LateStep::Fixer(next) => ("fixer", next),
        watch::LateStep::Over => {
            return Ok(Outcome::ok(vec![format!("over {step}: {left}")]));
        }
    };
    super::write_atomic(&dir.join("deadline"), &next.text())?;
    Ok(Outcome::ok(vec![format!(
        "{word} {step} {}",
        larch_core::implement_epic::utc_seconds(next.due)
    )]))
}

/// `deadline`: a new owner's first deadline, or more time for the owner under
/// way, whose hand-back written since its start is named instead, by the
/// watcher's own test.
pub fn deadline(args: &DeadlineArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let minutes = watch::deadline_minutes(args.minutes, args.ci);
    let dir = run.step_dir(&args.step)?;
    if args.late {
        return late_owner(&run, &args.step, &dir);
    }
    let next = match given_deadline(&dir) {
        Some(given) if given.handed_back(super::watching::mtime(&dir.join("handback.md"))) => {
            return Ok(Outcome::ok(vec![format!("handback {}", args.step)]));
        }
        Some(given) => {
            let now = Pace::real().now();
            given.renewed(now, minutes, now)
        }
        None => watch::Deadline::new(owner_start(&dir), minutes),
    };
    super::write_atomic(&dir.join("deadline"), &next.text())?;
    Ok(Outcome::ok(vec![format!(
        "deadline {} {}",
        args.step,
        larch_core::implement_epic::utc_seconds(next.due)
    )]))
}

/// `record`: the owner's hand-back, checked whole before anything changes. It
/// is recorded once, or with a clear remainder ([`super::recording`]).
pub fn record(args: &StepOnlyArgs) -> Verb {
    let run = Run::open(&args.run)?;
    run.protocol()?;
    let dir = run.step_dir(&args.step)?;
    super::recording::record(&run, &args.step, &dir)
}

/// `check-worker`: a reviewer's `findings` file checked by its counts;
/// `answers` by its grammar, against `--findings` and `--decisions`
/// (#9182); `--kind compiled` checks a round's compiled list against the
/// tally (#9187), and `--kind checked` a reviewer's check of a round of
/// fixes (#9188). Version 58's answers by counts and its findings' review
/// evidence went with protocol 1 (#9212).
pub fn check_worker(args: &CheckWorkerArgs) -> Verb {
    // The kind comes first: a wrong one is told its form whatever else the
    // call got wrong. `compiled` alone takes a directory, and no file.
    let kind = args.kind.as_str();
    let of_file = match kind {
        "findings" | "answers" | "checked" => true,
        "compiled" => false,
        _ => return Err(kind_form(kind)),
    };
    if of_file != args.file.is_some() {
        return Err(kind_form(kind));
    }
    let Some(file) = &args.file else {
        let (Some(dir), Some(round)) = (&args.dir, args.round) else {
            unreachable!("clap requires --file unless --dir and --round are given");
        };
        return check_compiled(dir, round);
    };
    if kind == "checked" {
        return super::checks::check_checked(args, file);
    }
    if args.blocking.is_some() || args.not_blocking.is_some() || args.only.is_some() {
        return Err(
            "--blocking, --not-blocking and --only are protocol 2's --kind checked".to_owned(),
        );
    }
    if kind == "answers" {
        return check_answers(args, file);
    }
    if args.fixed.is_some()
        || args.disputed.is_some()
        || args.later.is_some()
        || args.findings.is_some()
    {
        return Err(
            "--fixed, --disputed, --later and --findings are protocol 2's answers'".to_owned(),
        );
    }
    let text = if file.exists() {
        read_file(file)?
    } else {
        return Err(format!("{} does not exist", file.display()));
    };
    let counts: Vec<usize> = args
        .counts
        .as_deref()
        .ok_or_else(|| kind_form(kind))?
        .split(',')
        .map(|count| {
            count
                .trim()
                .parse::<usize>()
                .map_err(|_| format!("`{count}` is not a count"))
        })
        .collect::<Result<_, _>>()?;
    let [blocking, not_blocking] = counts[..] else {
        return Err(kind_form(kind));
    };
    let claim = WorkerClaim::Findings {
        blocking,
        not_blocking,
    };
    check_counts(&text, claim)?;
    Ok(Outcome::ok(vec!["ok".to_owned()]))
}

const FINDINGS_FORM: &str = "`--kind findings --file <file> --counts <blocking>,<not blocking>`";
const COMPILED_FORM: &str = "`--kind compiled --dir <step dir> --round <n>`";
const ANSWERS_FORM: &str = "`--kind answers --run <run> --step <step> --file <answers> --findings <findings-<n>.md> [--decisions <file>] --fixed <n> --disputed <n> --later <n> [--prs <PRs>]`";
const CHECKED_FORM: &str = "`--kind checked --file <findings-<m>-<cli>.md> --findings <findings-<n>.md> --blocking <n> --not-blocking <n> [--only <numbers>]`";

/// The refusal of arguments that are not `kind`'s: the form that kind takes,
/// or those of both protocols for a kind `check-worker` does not know.
pub(super) fn kind_form(kind: &str) -> String {
    let form = match kind {
        "findings" => FINDINGS_FORM,
        "compiled" => COMPILED_FORM,
        "answers" => ANSWERS_FORM,
        "checked" => CHECKED_FORM,
        "triage" => {
            return "a triage has no kind of check-worker: `settle --dir <step dir> --round <n>` checks it".to_owned();
        }
        _ => {
            return format!(
                "no such --kind: check-worker takes {FINDINGS_FORM}, {ANSWERS_FORM} or {CHECKED_FORM}"
            );
        }
    };
    format!("check-worker takes {form}")
}

/// `check-worker --kind compiled --dir <step dir> --round <n>` (protocol 2):
/// check `findings-<n>.md` against the tally of `settle`, then append the
/// round's records to the step's log, each once. The run is the step
/// directory's `<run>/steps/<step>`.
fn check_compiled(dir: &Path, round: u32) -> Verb {
    let (run, step) = step_of(dir)?;
    run.protocol()?;
    let compiled = checked_list(&run, &step, dir, round)?;
    Ok(Outcome::ok(vec![format!(
        "findings-{round}.md: {} blocking, {} not blocking",
        compiled.blocking, compiled.not_blocking
    )]))
}

/// Round `round`'s compiled list, checked, its records in the step's log.
///
/// # Errors
/// A list that is not what the tally makes, and a log not read or written.
pub(super) fn checked_list(
    run: &Run,
    step: &str,
    dir: &Path,
    round: u32,
) -> Result<Compiled, String> {
    protocol::check_vote(run.protocol()?)?;
    let migrated = super::checkpoint::migrated(run, step);
    let compiled = compiled::check(round, &settle_files(dir)?, migrated)
        .map_err(|faults| faults.join("; "))?;
    for note in &compiled.notes {
        note_once(run, step, note)?;
    }
    Ok(compiled)
}

/// The run and step of a step directory, `<run>/steps/<step>`.
///
/// # Errors
/// Refuses a directory that is no step directory of a run.
pub(super) fn step_of(dir: &Path) -> Result<(Run, String), String> {
    let no_step = || format!("{} is no step directory of a run", dir.display());
    let step = dir
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(no_step)?;
    let run = dir
        .parent()
        .filter(|steps| steps.file_name().is_some_and(|name| name == "steps"))
        .and_then(Path::parent)
        .ok_or_else(no_step)?;
    let run = Run::open(run).map_err(|_| no_step())?;
    Ok((run, step.to_owned()))
}

/// Append `text` to the step's log as a `note`, unless a note of that text
/// is there already: a round's records (`findings`, `panel`, `checked`) are
/// written once.
///
/// # Errors
/// Refuses a text that breaks its note form, and names a log that cannot be
/// read or written.
pub(super) fn note_once(run: &Run, step: &str, text: &str) -> Result<(), String> {
    timeline::check(2, "note", text)?;
    let path = run.step_dir(step)?.join("log.md");
    let log = match fs::read_to_string(&path) {
        Ok(log) => log,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let (entries, _) = timeline::parse_timeline(&format!("### step\n{log}"));
    if entries
        .iter()
        .any(|entry| entry.phase == "note" && entry.text == text)
    {
        return Ok(());
    }
    run.log(step, &waiting::log_line(&utc_now(), "note", text))
}

/// Protocol 2's `check-worker --kind answers`: every fault on its own line,
/// exit 1; nothing is recorded or posted.
fn check_answers(args: &CheckWorkerArgs, file: &Path) -> Verb {
    if args.counts.is_some() {
        return Err(
            "protocol 2's answers take --fixed, --disputed and --later, not --counts".to_owned(),
        );
    }
    let (Some(fixed), Some(disputed), Some(later)) = (args.fixed, args.disputed, args.later) else {
        return Err(format!(
            "protocol 2's answers need --fixed, --disputed and --later: {}",
            kind_form("answers")
        ));
    };
    if let (Some(run), Some(step)) = (&args.run, &args.step) {
        Run::open(run)?.step_dir(step)?;
    }
    let name = file.file_name().map_or_else(
        || file.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let text = match read_worker_file(file)? {
        Ok(text) => text,
        Err(missing) => return Ok(missing),
    };
    let findings = args.findings.as_deref().map(read_file).transpose()?;
    let decisions = args.decisions.as_deref().map(read_file).transpose()?;
    let claim = answers::Counts {
        fixed,
        disputed,
        later,
    };
    let panel = match args.findings.as_deref() {
        Some(path) => panel_later(path, &text)?,
        None => Vec::new(),
    };
    match answers::check(&text, claim, findings.as_deref(), decisions.as_deref()) {
        Ok(counts) if panel.is_empty() => {
            let (faults, unread) = landing_answers(args, &text)?;
            if !faults.is_empty() {
                return Ok(Outcome::with_code(faults, 1));
            }
            let mut lines = vec![format!(
                "{name}: {} fixed, {} disputed, {} later",
                counts.fixed, counts.disputed, counts.later
            )];
            lines.extend(unread);
            Ok(Outcome::ok(lines))
        }
        Ok(_) => Ok(Outcome::with_code(panel, 1)),
        Err(mut faults) => {
            faults.extend(panel);
            Ok(Outcome::with_code(faults, 1))
        }
    }
}

/// With `--prs`, what the landing would refuse of the answers at the PRs'
/// heads now, and the resolutions it would hold for a reading (#9910).
fn landing_answers(
    args: &CheckWorkerArgs,
    text: &str,
) -> Result<(Vec<String>, Vec<String>), String> {
    let (Some(prs), Some(run), Some(step)) = (&args.prs, &args.run, &args.step) else {
        return Ok(Default::default());
    };
    let round = args
        .findings
        .as_deref()
        .and_then(Path::file_name)
        .and_then(|name| larch_core::implement_epic::reviewed::list_round(name.to_str()?))
        .ok_or("--prs needs --findings <step dir>/findings-<n>.md")?;
    let run = Run::open(run)?;
    let table = run.table()?;
    let step = named_step(&table, step)?;
    with_forge(&run.epic(), async |forge, _| {
        let prs = larch_core::implement_epic::clone::parse_prs(prs, forge.kind())?;
        super::reviewing::answered(forge, &run, step, &prs, (round, text)).await
    })
}

/// Rule 6 of the caps (#9189): the faults of `later` answers to a panel
/// round's list, `findings` a step directory's `findings-<p>.md`.
fn panel_later(findings: &Path, text: &str) -> Result<Vec<String>, String> {
    let round = findings
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("findings-")?.strip_suffix(".md"))
        .and_then(|round| round.parse::<u32>().ok());
    let Some(round) = round else {
        return Ok(Vec::new());
    };
    let dir = findings
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let later = answers::later_numbers(text, false);
    if later.is_empty() {
        return Ok(Vec::new());
    }
    Ok(caps::panel_later_faults(
        &settle_files(dir)?,
        round,
        &later,
        "answer",
    ))
}

/// The text of a file `check-worker` checks, or, when it is missing, the
/// exit-1 outcome that says so.
pub(super) fn read_worker_file(file: &Path) -> Result<Result<String, Outcome>, String> {
    if !file.exists() {
        return Ok(Err(Outcome::with_code(
            vec![format!("{} does not exist", file.display())],
            1,
        )));
    }
    read_file(file).map(Ok)
}

/// The files `settle` reads, by name, in one scan of the step directory.
pub(super) fn settle_files(dir: &Path) -> Result<BTreeMap<String, String>, String> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(dir).map_err(|error| format!("{}: {error}", dir.display()))? {
        let entry = entry.map_err(|error| format!("{}: {error}", dir.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if tally::reads(&name) && entry.file_type().is_ok_and(|kind| kind.is_file()) {
            let path = entry.path();
            let text =
                read_unchanged(&path).map_err(|error| format!("{}: {error}", path.display()))?;
            files.insert(name, text);
        }
    }
    Ok(files)
}

/// `settle` (#9185): read the round's triage, findings and vote files in
/// one scan of the step directory, then tally them. A step the run's
/// migration line names counts its version-58 rounds toward its cap (#9141).
/// Its `settled` line goes to the step's log.
pub fn settle(args: &SettleArgs) -> Verb {
    let step = step_of(&args.dir).ok();
    if let Some((run, _)) = &step {
        protocol::check_vote(run.protocol()?)?;
    }
    let migrated = step
        .as_ref()
        .is_some_and(|(run, step)| super::checkpoint::migrated(run, step));
    let lines = tally::settle(args.round, &settle_files(&args.dir)?, migrated)
        .map_err(|faults| faults.join("; "))?;
    if let Some((run, step)) = &step {
        // The line that a cut between the post and it left out.
        let triage = format!("triage-{}.md", args.round);
        let text = read_file(&args.dir.join(&triage))?;
        if posting::confirmed(&args.dir, &triage, &text)? == Some(true) {
            step_log::triaged(run, step, args.round)?;
        }
        for line in lines.iter().filter(|line| line.starts_with("settled ")) {
            log_settled(run, step, line)?;
        }
    }
    Ok(Outcome::ok(lines))
}

/// Log `settle`'s `settled` line, unless a call before it logged the same
/// line and no review, triage or discussion was logged since.
fn log_settled(run: &Run, step: &str, line: &str) -> Result<(), String> {
    let log = read_optional_file(&run.step_dir(step)?.join("log.md"))?;
    let (entries, _) = timeline::parse_timeline(&format!("### {step}\n{log}"));
    let logged = entries
        .iter()
        .rev()
        .find(|entry| ["settled", "review", "triage", "discuss"].contains(&entry.phase.as_str()))
        .is_some_and(|entry| entry.phase == "settled" && entry.text == line);
    if logged {
        return Ok(());
    }
    run.log(step, &waiting::log_line(&utc_now(), "settled", line))
}

pub(super) fn log_anomaly(
    run: &Run,
    what: &str,
    place: &str,
    instead: &str,
    filed: &str,
) -> Result<u32, String> {
    let _lock = super::debugging::hold_run(run)?;
    add_anomaly(run, what, place, instead, filed)
}

/// [`log_anomaly`] under the run's ledger lock, which the caller holds.
pub(super) fn add_anomaly(
    run: &Run,
    what: &str,
    place: &str,
    instead: &str,
    filed: &str,
) -> Result<u32, String> {
    let text = run.read_kept("anomalies.md")?;
    let number = next_anomaly(&text);
    let mut updated = text;
    if !updated.is_empty() && !updated.ends_with("\n\n") {
        updated.push('\n');
    }
    updated.push_str(&anomaly_entry(number, what, place, instead, filed));
    run.write("anomalies.md", &updated)?;
    Ok(number)
}

/// The skill's hand-back `text` in `file`. Where a hand-back names its request,
/// one out of form is kept as refused: its agent is asked again once it has
/// ended, as an owner is.
fn skill_hand_back(
    file: &Path,
    text: &str,
    step: &str,
    protocol: u8,
) -> Result<skill_step::SkillHandback, String> {
    if !protocol::names_requests(protocol) {
        return skill_step::parse_for(text, step, protocol);
    }
    // One of the long form names no request.
    super::answering::in_form(text)
        .and_then(|()| skill_step::parse_for(text, step, protocol))
        .map_err(
            |why| match super::carrying::keep_refused(file, &digest(text.as_bytes())) {
                Ok(()) => why,
                Err(also) => format!("{why}; {also}"),
            },
        )
}

/// The run's state with a skill's hand-back in it, before it is saved.
struct SkillTaken {
    table: StateTable,
    lists: RunLists,
    waiting: Vec<WaitingRow>,
    /// The `next` line.
    next: String,
    /// It has steps that the state lacks.
    adds: bool,
}

/// Take `handback` into the run's state, with the forge's `states` of its PRs.
///
/// # Errors
/// Names a file that can't be read, or why the state can't take it.
fn take_skill(
    run: &Run,
    handback: &skill_step::SkillHandback,
    states: &[String],
) -> Result<SkillTaken, String> {
    let (mut table, mut lists, mut waiting) = (run.table()?, run.lists()?, run.waiting()?);
    let (moved, now, had) = (run.moved()?, utc_now(), table.steps.len());
    let next = if handback.finished {
        skill_step::record_read(
            &mut table,
            &mut lists,
            &mut waiting,
            &moved,
            handback,
            states,
            &now,
        )
    } else {
        skill_step::record(&mut table, &mut lists, &mut waiting, &moved, handback, &now)
    }?;
    Ok(SkillTaken {
        adds: table.steps.len() > had,
        table,
        lists,
        waiting,
        next,
    })
}

/// The line that says why the skill's hand-back `text` in `file` has nothing to record:
/// its request has its result, and the step's work is another one's by now. `None` for
/// one to record.
///
/// # Errors
/// Refuses another result of a recorded request, and a late one.
fn skill_replay(run: &Run, step: &str, file: &Path, text: &str) -> Result<Option<String>, String> {
    let dir = run.step_dir(step)?;
    match answers(run, &dir, text)? {
        Answers::Changed(why) | Answers::Late(why) => Err(format!("{}: {why}", file.display())),
        Answers::Open => Ok(None),
        Answers::Again => Ok(super::answering::followed_by(&dir, text)?.map(|newer| {
            let file = file.display();
            format!("replay {step}: {file} was recorded, and request {newer} came after it: nothing changed")
        })),
    }
}

/// Whether `ledger` has the `row` of the hand-back of `digest`, whose text names its
/// request. Its receipt is written after its row, and a recovery leaves it out when no
/// checkpoint followed: then the last of more rows than `receipts` is its own.
fn has_handback_row(receipts: &[RecordLine], digest: &str, ledger: &str, row: &[String]) -> bool {
    let known: BTreeSet<&str> = receipts.iter().map(|line| &*line.digest).collect();
    let rows = ledger.lines().skip(1);
    known.contains(digest)
        || rows.clone().count() > known.len() && rows.last() == Some(&*row.join("\t"))
}

pub fn skill_record(args: &StepOnlyArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let protocol = run.protocol()?;
    let dir = run.step_dir(&args.step)?;
    let file = dir.join("handback.md");
    // Before its text, so that one written meanwhile is not taken for recorded.
    let written = super::recording::modified(&file);
    let text = read_file(&file)?;
    let written = written?;
    let handback = skill_hand_back(&file, &text, &args.step, protocol)?;
    if let Some(replay) = skill_replay(&run, &args.step, &file, &text)? {
        return Ok(Outcome::ok(vec![replay]));
    }
    run.waiting()?;
    let prs: Vec<String> = (handback.merged.iter())
        .chain(&handback.waiting)
        .filter(|_| handback.finished)
        .cloned()
        .collect();
    let (states, mut lines) = if prs.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        with_forge(&run.epic(), async |forge, _| {
            Ok(read_pr_states(forge, &prs).await)
        })?
    };
    let taken = take_skill(&run, &handback, &states)?;
    if taken.adds {
        with_forge(&run.epic(), async |forge, _| {
            super::room::check(forge, &run, &taken.table, &BTreeMap::new()).await
        })?;
    }
    let lock = StateLock::take(&run, &args.step)?;
    // Another call may have recorded it meanwhile.
    if let Some(replay) = skill_replay(&run, &args.step, &file, &text)? {
        return Ok(Outcome::ok(vec![replay]));
    }
    let taken = take_skill(&run, &handback, &states)?;
    // Read before anything is saved, as every refusal is.
    let ledger_path = dir.join(reports::HANDBACK_LEDGER);
    let ledger = read_optional_file(&ledger_path)?;
    let digest = digest(text.as_bytes());
    let row = handback.row(&skill_agent(&dir, &args.step));
    let receipts = recording::records(&read_optional_file(&dir.join(RECORDED))?);
    let has_row = protocol::names_requests(protocol)
        && has_handback_row(&receipts, &digest, &ledger, &row[1..]);
    let past = (taken.table.get(&args.step)).is_some_and(|step| is_past(step.state));
    if past {
        refuse_hiding(&run, &args.step, text.as_bytes())?;
    }
    run.save_table(&taken.table)?;
    run.save_lists(&taken.lists)?;
    run.save_waiting(&taken.waiting)?;
    if handback.finished
        && let Some((begins, question)) = handback.stop()
    {
        let holds = std::slice::from_ref(&args.step);
        lines.push(super::waitlist::ask_stop(
            &run,
            &lock,
            holds,
            (&begins, &question),
            super::waitlist::resolved,
        )?);
    }
    if !has_row {
        super::write_atomic(
            &ledger_path,
            &reports::add_ledger_row(&ledger, &reports::HANDBACK_COLUMNS, &row[1..]),
        )?;
    }
    let line = RecordLine {
        digest,
        path: file.display().to_string(),
        verdict: handback.verdict().to_owned(),
        when: jiff::Timestamp::now(),
        written: Some(written),
    };
    keep_line(&dir, &line)?;
    super::answering::settle(&run, &dir, &text)?;
    mark_handed_back(&run, &dir)?;
    lines.push(taken.next);
    Ok(Outcome::ok(lines))
}

/// Each PR's state as the forge gives it (`merged`, `open`, `closed`, or `-`
/// when it cannot be read), and its `mr <PR> <state> <URL>` or
/// `mr <PR> - <why>` line.
async fn read_pr_states(forge: &dyn RunForge, prs: &[String]) -> (Vec<String>, Vec<String>) {
    let mut states = Vec::new();
    let mut lines = Vec::new();
    for pr in prs {
        match forge.read_change(pr).await {
            Ok(change) => {
                let state = match change.state {
                    ChangeState::Merged => "merged",
                    ChangeState::Open => "open",
                    ChangeState::Closed => "closed",
                };
                lines.push(format!("mr {pr} {state} {}", change.url));
                states.push(state.to_owned());
            }
            Err(error) => {
                lines.push(format!("mr {pr} - {}", one_line(&error.to_string())));
                states.push("-".to_owned());
            }
        }
    }
    (states, lines)
}

/// The description of the skill step's latest agent: `<step> skill`, or
/// `<step> skill <n>` for the highest `brief-skill-<n>.md` in its directory.
pub(super) fn skill_agent(dir: &Path, step: &str) -> String {
    brief::description(step, brief::Role::Skill, skill_brief_number(dir))
}

/// The number of the skill step's latest agent's brief: `n` for the highest
/// `brief-skill-<n>.md` in its directory, else 1 (`brief-skill.md`).
pub(super) fn skill_brief_number(dir: &Path) -> u32 {
    super::file_names(dir)
        .iter()
        .filter_map(|name| {
            name.strip_prefix("brief-skill-")?
                .strip_suffix(".md")?
                .parse::<u32>()
                .ok()
        })
        .max()
        .unwrap_or(1)
}

/// What a skill step's agent writes just before its skill starts.
pub(super) const CALLED: &str = "called";

/// Whether the step's directory shows that a skill agent of the step was
/// given its Agent call (#9208): `called`, which the skill-step brief has
/// every agent write first, before it runs or resumes its skill; a
/// `handback.md` it wrote, recorded or not; a file the brief has it keep
/// (`skill-run`, `targets`, `stopped`); a report gathered or relayed; or a
/// finish agent's brief, which follows a first agent's `finished: no`.
/// `brief --role skill` and `step start` write none of these, and an agent
/// writes `called` before its skill starts, so a step with none of them
/// never had its skill started and may go back to `todo`.
fn skill_agent_called(dir: &Path) -> bool {
    [
        CALLED,
        "handback.md",
        "skill-run",
        "targets",
        "stopped",
        "reports",
        "reports.md",
        "relayed.md",
    ]
    .iter()
    .any(|name| dir.join(name).exists())
        || skill_brief_number(dir) > 1
}

pub fn found(args: &FoundArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let kind =
        FoundKind::parse(&args.kind).ok_or_else(|| format!("unknown kind `{}`", args.kind))?;
    run.protocol()?;
    let body = read_file(&args.body_file)?;
    if let Some(commit) = &args.commit {
        return super::owed_checks::found(&run, args, commit, &body);
    }
    let epic = run.epic();
    with_forge(&epic, async |forge, _| {
        finding::file_found(forge, &run, args, kind, &body).await
    })
}

/// The run's question counter, 0 when there is none.
///
/// # Errors
/// Names `questions` when it is there but can't be read.
pub(super) fn questions_given(run: &Run) -> Result<u32, String> {
    Ok(run.read_kept("questions")?.trim().parse().unwrap_or(0))
}

/// Raise the run's question counter to a question ref's number.
pub(super) fn keep_count(run: &Run, reference: &str) -> Result<(), String> {
    if let Some(number) = waiting::question_number(reference) {
        run.write(
            "questions",
            &format!("{}\n", number.max(questions_given(run)?)),
        )?;
    }
    Ok(())
}

/// Give `issue`, which leaves the run of `epic`, the parent `to`, or none.
/// One that somebody else took out of the epic keeps the parent it has.
///
/// # Errors
/// Names a failed read or write, reads that contradict each other, and an
/// issue under another epic than `to`. An issue that `to` did not take goes
/// back to `epic`; one whose parent that leaves unknown is said to be so.
async fn reparent(
    forge: &dyn RunForge,
    epic: &str,
    issue: &str,
    to: Option<&str>,
) -> Result<(), String> {
    let parent = async |of: &str| {
        forge
            .parent_of(issue, of)
            .await
            .map_err(|error| format!("{issue}'s parent: {error}"))
    };
    let now = parent(epic).await?;
    if now == Parent::This {
        forge.remove_child(epic, issue).await.map_err(|error| {
            format!("{error}: {issue} may still be {epic}'s child or not; run the same move again")
        })?;
    } else {
        // GitHub says "no parent" with a 404, which an issue out of reach
        // gets too, and names a renamed epic as another one.
        let read = forge
            .read_issue(issue)
            .await
            .map_err(|error| error.to_string())?;
        if !read.reference.eq_ignore_ascii_case(issue) {
            return Err(format!(
                "the forge's answer for {issue} names `{}`; nothing changed",
                read.reference
            ));
        }
        if finding::a_child(forge, epic, issue).await? {
            return Err(format!(
                "{epic} lists {issue} as its child, but the issue names no such parent; nothing changed"
            ));
        }
    }
    let Some(to) = to else {
        return Ok(());
    };
    if now == Parent::Other {
        return if parent(to).await? == Parent::This {
            Ok(())
        } else {
            Err(format!(
                "{issue} is another epic's child by now, not {to}'s; nothing changed. Leave out --to to take the step out alone"
            ))
        };
    }
    let Err(refused) = forge.add_child(to, issue).await else {
        return Ok(());
    };
    // The write may have landed though its answer was lost, and GitLab's would
    // take the issue from whoever has it by now: only a read tells (#9971).
    let now_with = match parent(to).await {
        Ok(Parent::This) => return Ok(()),
        Ok(Parent::Other) => "it is another epic's child by now".to_owned(),
        Ok(Parent::None) if now == Parent::This => match forge.add_child(epic, issue).await {
            Ok(()) => format!("it is {epic}'s child again"),
            Err(error) => format!(
                "the move is unresolved: giving it back to {epic} failed too ({error}), so it may have no parent"
            ),
        },
        Ok(Parent::None) => "it has no parent, as before".to_owned(),
        Err(error) => {
            format!("the move is unresolved: it may be {to}'s child or have no parent ({error})")
        }
    };
    Err(format!(
        "{to} did not take {issue}: {refused}; {now_with}. The step stays; run the same move again"
    ))
}

/// Take a step's issue out of the epic, with the link by which it blocks the epic
/// (#10689): left there, it would refuse the epic's next start. Where the link stays,
/// the move goes on, and the hand-back tells of it ([`super::outside::links_left`]).
pub fn move_out(args: &MoveArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let epic = run.epic();
    let table = run.table()?;
    let step = table
        .get(&args.step)
        .ok_or_else(|| format!("no step `{}`", args.step))?;
    let issue = step
        .issue
        .clone()
        .ok_or("a step with no issue cannot move")?;
    if step.state != StepState::Todo || !step.mr.is_empty() {
        return Err("only a todo step with no PR can move".to_owned());
    }
    if table.steps.iter().any(|other| {
        other
            .blocked_by
            .iter()
            .chain(&other.merge_after)
            .any(|item| reference_step(item).0 == args.step)
    }) {
        return Err("another step depends on it".to_owned());
    }
    if table.sharing(&issue).len() > 1
        || issue.eq_ignore_ascii_case(&epic)
        || args
            .to
            .as_ref()
            .is_some_and(|to| to.eq_ignore_ascii_case(&epic))
    {
        return Err("a shared issue or the run's own epic cannot move".to_owned());
    }
    // One that can't be read refuses before the issue moves.
    run.moved()?;
    with_forge(&epic, async |forge, _| {
        reparent(forge, &epic, &issue, args.to.as_deref()).await?;
        let unblocked = forge.unblock_epic(&epic, &issue).await;
        let _lock = StateLock::take(&run, &args.step)?;
        let mut table = run.table()?;
        let mut moved = run.moved()?;
        let mut lines = vec![format!(
            "moved {issue} {}",
            args.to.as_deref().unwrap_or("-")
        )];
        // The step leaves last: until then the move can be made again.
        lines.extend(super::outside::keep_link(&run, (&epic, &issue), unblocked)?);
        moved.retain(|row| row.issue != issue);
        moved.push(MovedRow {
            issue: issue.clone(),
            to: args.to.clone(),
            repairs: (table.get(&args.step)).and_then(|it| entries(&it.note)),
        });
        run.save_moved(&moved)?;
        table.steps.retain(|step| step.name != args.step);
        run.save_table(&table)?;
        Ok(Outcome::ok(lines))
    })
}

pub fn anomaly(args: &AnomalyArgs) -> Verb {
    let run = Run::open(&args.run)?;
    // The debugger files and repairs its bugs, not `SKILL_BUGS_REPO`.
    if super::debugging::debugged(&run)? {
        return super::debugging::anomaly(&run, args);
    }
    // What follows is published.
    if super::debugging::reports(args) {
        return Err(
            "anomaly --by, --step, --blocking and --private are for a run under /run-and-debug; nothing written"
                .to_owned(),
        );
    }
    let (Some(what), Some(place), Some(instead)) = (&args.what, &args.place, &args.instead) else {
        return Err("anomaly --entry and --open are for a run under /run-and-debug".to_owned());
    };
    let settings = Run::settings()?;
    let Some(repo) = settings.skill_bugs_repo else {
        let number = log_anomaly(
            &run,
            what,
            place,
            instead,
            "- SKILL_BUGS_REPO is unset; named in the hand-back",
        )?;
        return Ok(Outcome::ok(vec![format!("anomaly A{number} -")]));
    };
    with_forge(&run.epic(), async |forge, _| {
        let mut title = format!("/implement-epic: {}", one_line(what));
        let mut body = format!("What: {what}\nWhere: {place}\nInstead: {instead}\n");
        if let Some(mark) = super::readers::mark_outside(&run, forge, &repo, &body).await? {
            title = format!("/implement-epic: an anomaly {mark}");
            body = format!("{mark}\n\n{}\n", withheld_words::ANOMALY);
        }
        // An earlier call may have filed it, whose answer was lost.
        let there = match forge.find_open_issue(&repo, &title).await {
            Ok(Some(issue)) => (forge.read_issue(&issue).await)
                .map(|read| is_public_comment_of(&read.body, &body).then_some(issue)),
            other => other,
        };
        let filed = match there.map_err(|error| error.to_string())? {
            Some(issue) => issue,
            None => forge
                .create_issue(&repo, &title, &body, &["bug".to_owned()])
                .await
                .map_err(|error| error.to_string())?,
        };
        let number = log_anomaly(&run, what, place, instead, &filed)?;
        Ok(Outcome::ok(vec![format!("anomaly A{number} {filed}")]))
    })
}

pub fn waiting_add(args: &WaitingAddArgs) -> Verb {
    let run = Run::open(&args.run)?;
    run.protocol()?;
    let kind =
        WaitingKind::parse(&args.kind).ok_or_else(|| format!("unknown kind `{}`", args.kind))?;
    if let Some(pr) = &args.lift {
        return super::lifting::add(&run, kind, args, pr, &Pace::real());
    }
    if protocol::decides_alone(run.protocol()?) && kind == WaitingKind::Question {
        let wall = args.wall.as_deref().ok_or(
            "waiting-add: the operator is asked at a wall alone: name it with --wall, or decide with `settle-alone`",
        )?;
        let why = deciding::at_wall(wall, &args.why)?;
        return super::waitlist::waiting_add(&run, kind, args, &why);
    }
    super::waitlist::waiting_add(&run, kind, args, &args.why)
}

/// Check an `author` row: its ref is a PR in the epic's forge's
/// form and no issue the run knows (on GitHub an issue has a PR's form), and
/// it holds a step.
pub(super) fn check_author(run: &Run, reference: &str, holds: &[String]) -> Result<(), String> {
    const NOT_A_PR: &str = "waiting-add: an author's ref is its PR";
    let epic = run.epic();
    let separator = if is_gitlab(&epic) { '!' } else { '#' };
    let Some(parts) = reference_parts(reference, separator) else {
        return Err(NOT_A_PR.to_owned());
    };
    let table = run.table()?;
    let found = run.found()?;
    let moved = run.moved()?;
    let mut issues = std::iter::once(epic.as_str())
        .chain(table.steps.iter().filter_map(|step| step.issue.as_deref()))
        .chain(found.iter().map(|row| row.issue.as_str()))
        .chain(moved.iter().map(|row| row.issue.as_str()));
    if issues.any(|issue| reference_parts(issue, separator) == Some(parts)) {
        return Err(NOT_A_PR.to_owned());
    }
    if holds.is_empty() {
        return Err("an author row holds the agreed steps whose PR it is".to_owned());
    }
    Ok(())
}

pub fn waiting_settle(args: &WaitingSettleArgs) -> Verb {
    let run = Run::open(&args.run)?;
    run.protocol()?;
    if let Some(pr) = &args.lift {
        if args.answer.is_some() {
            return Err("--answer: a lift settles on the operator's recorded words".to_owned());
        }
        return super::lifting::settle(&run, &args.reference, pr, &Pace::real());
    }
    settle_two(
        &run,
        &args.reference,
        args.answer.as_deref(),
        args.withdrawn.as_deref(),
        &Pace::real(),
    )
}

/// Hold the question `row` to what `settle-merged` does with it (#10275), or `step
/// done` (#10700). Whether its recorded `answer` accepts the merge, or ends the step.
///
/// # Errors
/// Refuses it once its answer ended the step, whether or not this loop has the
/// answer, and an acceptance that is not withdrawn: used up here, it would end
/// nothing.
fn keep_acceptance(
    run: &Run,
    row: &WaitingRow,
    answer: Option<&str>,
    withdrawn: Option<&str>,
) -> Result<bool, String> {
    let reference = &row.reference;
    let table = run.table()?;
    let Some(step) = unreviewed::asked(row) else {
        let Some(step) = ended_by_word::asked(row) else {
            return Ok(false);
        };
        let ends = answer.is_some_and(says_end_step);
        let ended = table.get(step).and_then(ended_by_word::of);
        let has_ended = ended.is_some_and(|it| it.question == *reference);
        if has_ended || ends && withdrawn.is_none_or(|why| why.trim().is_empty()) {
            return Err(format!(
                "waiting-settle: {reference} ends {step}: `step done {step} --answer {reference}` settles it{}",
                if has_ended {
                    ""
                } else {
                    ", or --withdrawn <why> takes the question back"
                }
            ));
        }
        return Ok(ends);
    };
    let accepts = answer.is_some_and(says_accept_unread);
    let ended = table.get(step).is_some_and(|step| {
        let mut entries = unreviewed::of(step);
        entries.any(|entry| entry.question == *reference)
    });
    if ended {
        return Err(format!(
            "waiting-settle: {reference} already ended {step}: `settle-merged --step {step}` finishes it"
        ));
    }
    if accepts && withdrawn.is_none_or(|why| why.trim().is_empty()) {
        return Err(format!(
            "waiting-settle: {reference} accepts a merge no reviewer read: `settle-merged --step {step}` settles it, or --withdrawn <why> takes the question back"
        ));
    }
    Ok(accepts)
}

/// Protocol 2's `waiting-settle` (#9159): a question row's answer is the
/// operator's words `loop-answer` recorded in the loop's `answered.tsv`,
/// taken and marked used under the loop's ledger lock; `--answer` is
/// refused for it. A person row's recorded answer is marked used the same
/// way (#9408). No row records a given answer, so `--answer` is refused
/// for every row. With no recorded answer, a question or person row settles
/// only as `withdrawn`, for a why that is logged (#9734).
///
/// # Errors
/// Refuses a ref not listed, any `--answer`, a question or person row with
/// neither a recorded answer nor `withdrawn`, or a ledger lock that can't
/// be taken.
pub fn settle_two(
    run: &Run,
    reference: &str,
    given: Option<&str>,
    withdrawn: Option<&str>,
    pace: &Pace,
) -> Verb {
    settle_after(run, reference, (given, withdrawn), pace, None)
}

/// [`settle_two`] of a question that the run decides by itself (#10679): what follows from
/// that is done `first`, under the same ledger lock, so that no answer comes between.
///
/// # Errors
/// As [`settle_two`] and `first`, and, with nothing done, where the operator has answered.
pub(super) fn settle_undecided(
    run: &Run,
    reference: &str,
    why: &str,
    pace: &Pace,
    first: &dyn Fn() -> Result<(), String>,
) -> Verb {
    settle_after(run, reference, (None, Some(why)), pace, Some(first))
}

fn settle_after(
    run: &Run,
    reference: &str,
    (given, withdrawn): (Option<&str>, Option<&str>),
    pace: &Pace,
    first: Option<&dyn Fn() -> Result<(), String>>,
) -> Verb {
    let row = run
        .waiting()?
        .into_iter()
        .find(|row| row.reference == reference)
        .ok_or_else(|| format!("`{reference}` is not on the waiting list"))?;
    settle_reads(run)?;
    let now = utc_now();
    let asks = answerable(row.kind);
    let read = |now: &WaitingRow| {
        now.reference == reference
            && now.kind == row.kind
            && now.why == row.why
            && now.since == row.since
    };
    let changed =
        || format!("waiting-settle: `{reference}` changed while it was settled; nothing settled");
    // Under the ledger lock when an answer may settle the row, the state
    // lock is taken second, and the row is read again under it.
    let settle = |answer: Option<&str>,
                  used: &dyn Fn() -> Result<(), String>|
     -> Result<WaitingRow, String> {
        if let Some(first) = first {
            if answer.is_some() {
                return Err(format!(
                    "the operator answered {reference}: act on that, and `waiting-settle` it"
                ));
            }
            if !run.waiting()?.iter().any(&read) {
                return Err(changed());
            }
            first()?;
        }
        let lock = StateLock::take(run, reference)?;
        let mut rows = run.waiting()?;
        let mut parked = settle_reads(run)?;
        if !rows.iter().any(&read) {
            return Err(changed());
        }
        if asks && answer.is_none() && withdrawn.is_none_or(|why| why.trim().is_empty()) {
            return Err(format!(
                "waiting-settle: the operator's answer to {reference} is not recorded; a question no longer asked is settled with --withdrawn <why>"
            ));
        }
        if withdrawn.is_none_or(|why| why.trim().is_empty())
            && let Some(step) = super::review_first::gives_up(run, &row.why, answer)?
        {
            return Err(format!(
                "waiting-settle: {reference} gives up what the review of {step} sent to be filed: run `file-older --step {step}` first, or --withdrawn <why> takes the question back"
            ));
        }
        let accepted = keep_acceptance(run, &row, answer, withdrawn)?;
        if accepted {
            super::operator_answers::mark_withdrawn(run, &row)?;
        }
        if row.kind == WaitingKind::Person {
            // The work may still be outstanding: only the step's end lets go
            // of what it holds.
            super::waitlist::person_intent(run, &lock, reference, &[])?;
        }
        super::waitlist::finish_ask(run, &lock, &row)?;
        super::waitlist::finish_decision(run, &row)?;
        let table = run.table()?;
        let has = |step: &str| table.get(step).is_some();
        let (row, mut logs) = waiting::settle_recorded(&mut rows, reference, answer, &now, &has)?;
        if let Some(why) = withdrawn.filter(|_| answer.is_none() || accepted) {
            let text = waiting::withdrawn(reference, &one_line(why));
            let step = logs.first().map_or("-", |log| log.step.as_str()).to_owned();
            logs.push(waiting::LogLine {
                step,
                line: timeline::line(&now, "note", &text),
            });
        }
        // The row leaves last, right after its answer is used: a settle cut
        // short is made again, and writes only what is missing.
        super::waitlist::log_missing(run, &logs, &row.since)?;
        if answer.is_some() {
            let by = elsewhere::Standing::Settled(row.reference.clone());
            settle_elsewhere(run, &row, &by)?;
        }
        keep_count(run, reference)?;
        super::waitlist::park_new(run, &mut parked, &row.holds)?;
        used()?;
        run.save_waiting(&rows)?;
        if asks && answer.is_none() {
            super::operator_answers::drop_marks(run, reference)?;
        }
        Ok(row)
    };
    if given.is_some() {
        return Err(if answerable(row.kind) {
            "--answer: a question's answer is the operator's recorded words".to_owned()
        } else {
            format!(
                "--answer: {} rows take no answer under protocol 2",
                row.kind
            )
        });
    }
    let settled = if answerable(row.kind) {
        let pairs = super::ledger::read_pairs(&run.dir.join(super::ledger::RUN_TSV));
        let dir = pairs.get("loop").map(Path::new);
        super::operator_answers::settle_question(
            pace,
            dir.map(|dir| (dir, run.dir.as_path())),
            &row,
            &now,
            settle,
        )?
    } else {
        settle(None, &|| Ok(()))?
    };
    Ok(Outcome::ok(vec![format!("settled\t{}", settled.reference)]))
}

/// Keep that the merge at another head which `row` asked about is settled as `by` says
/// (#9788), before the row that holds the step leaves the list.
pub(super) fn settle_elsewhere(
    run: &Run,
    row: &WaitingRow,
    by: &elsewhere::Standing,
) -> Result<(), String> {
    let mut table = run.table()?;
    let mut changed = false;
    for step in &mut table.steps {
        let asked = elsewhere::all(&step.note).find(|merge| {
            merge.standing == elsewhere::Standing::Differs && merge.asked_by(&row.why)
        });
        if let Some(merge) = asked.filter(|_| row.holds.contains(&step.name)) {
            let settled = elsewhere::Elsewhere {
                standing: by.clone(),
                ..merge
            };
            step.note = settled.noted(&step.note);
            changed = true;
        }
    }
    if changed {
        run.save_table(&table)?;
    }
    Ok(())
}

/// The steps parked so far.
///
/// # Errors
/// Names `parked` when it is there but can't be read.
pub(super) fn parked(run: &Run) -> Result<Vec<String>, String> {
    Ok(larch_core::implement_epic::table::parse_list(
        &run.read_kept("parked")?,
    ))
}

/// Read the run files a settle rewrites after its first write, `questions`
/// and `parked`, so one that can't be read refuses the settle with nothing
/// written. The steps parked so far.
///
/// # Errors
/// Names the file that can't be read.
pub(super) fn settle_reads(run: &Run) -> Result<Vec<String>, String> {
    questions_given(run)?;
    parked(run)
}

/// Read every run file a question add rewrites, so one that can't be read
/// refuses a command that may ask before its first write: the waiting list
/// and `questions`, `adds` and `parked`.
///
/// # Errors
/// Names the file that can't be read.
pub(super) fn question_reads(run: &Run) -> Result<(), String> {
    run.waiting()?;
    super::waitlist::add_reads(run).map(drop)
}

/// Record steps released from the waiting list that need a fresh agent:
/// add them to `parked`, the steps parked so far, which the caller read
/// before its first write, and write the list.
///
/// # Errors
/// Names the file that could not be written.
pub fn park(run: &Run, parked: &mut Vec<String>, steps: &[String]) -> Result<(), String> {
    parked.extend(steps.iter().cloned());
    run.write(
        "parked",
        &larch_core::implement_epic::table::render_list(parked),
    )
}

pub fn continuation(args: &FileArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let text = read_file(&args.file)?;
    check_continuation_file(&run, &args.file, &text)?;
    super::progress::check_continuation(&run, &text)?;
    run.write("continue.md", &text)?;
    let mut lines = vec!["continuation ok".to_owned()];
    lines.extend(super::instructions::carry_over(&run, &text)?);
    Ok(Outcome::ok(lines))
}

/// Check the continuation `text` of the file `file` as `continuation` does:
/// by `run`'s protocol, held to the run when the file is in its directory.
///
/// # Errors
/// Names the first fault.
pub fn check_continuation_file(
    run: &Run,
    file: &Path,
    text: &str,
) -> Result<Vec<larch_core::implement_epic::continuation::Named>, String> {
    let held = match (fs::canonicalize(file), fs::canonicalize(&run.dir)) {
        (Ok(file), Ok(dir)) => file.starts_with(dir),
        _ => false,
    };
    check_continuation_for(run, text, held)
}

/// Check a continuation's form and step paths under this machine's run root,
/// and, when `held`, rule 4's hold on the run (#9168). Gives the step paths it
/// names.
///
/// # Errors
/// Names the first fault.
pub fn check_continuation_for(
    run: &Run,
    text: &str,
    held: bool,
) -> Result<Vec<larch_core::implement_epic::continuation::Named>, String> {
    run.protocol()?;
    let root = run
        .dir
        .parent()
        .ok_or_else(|| format!("{} has no run root", run.dir.display()))?;
    let mut roots = vec![root.display().to_string()];
    if let Ok(canonical) = std::fs::canonicalize(root) {
        roots.push(canonical.display().to_string());
    }
    // A work outside steps (#9184) is named by its key, whatever the run
    // holds: a new run has no directory of it before it is carried.
    let steps: Vec<String> = run
        .table()?
        .steps
        .into_iter()
        .map(|step| step.name)
        .collect();
    let named = larch_core::implement_epic::continuation::check(text, &roots, &steps)?;
    if held {
        held_to_run(run, &named)?;
    }
    Ok(named)
}

const fn under_way(step: &Step) -> bool {
    matches!(step.state, StepState::Doing | StepState::Review)
}

/// The steps under way that are still on `run`'s running list.
///
/// # Errors
/// Names the state when it can't be read.
pub(super) fn left_running(run: &Run) -> Result<Vec<String>, String> {
    let table = run.table()?;
    let mut steps = larch_core::implement_epic::table::parse_list(&run.read("running"));
    steps.retain(|name| table.get(name).is_some_and(under_way));
    Ok(steps)
}

/// A step or work that a continuation written in its run has to name.
pub(super) struct OwedName {
    pub step: String,
    /// Its whole directory, not only a file of it.
    whole: bool,
    /// What is said of a continuation that doesn't.
    fault: String,
}

/// What a continuation written in `run` has to name.
///
/// # Errors
/// Names the state or a step's file that can't be read.
pub(super) fn owed_names(run: &Run) -> Result<Vec<OwedName>, String> {
    let since = checkpointed_since(run);
    let by_evidence = protocol::lands_by_evidence(run.protocol()?);
    let mut owed = Vec::new();
    for step in &run.table()?.steps {
        let dir = run.dir.join("steps").join(&step.name);
        let mut owe = |whole, fault| {
            let step = step.name.clone();
            owed.push(OwedName { step, whole, fault });
        };
        if under_way(step) && dir.is_dir() {
            let fault = format!(
                "{} is under way and its directory {} is not named",
                step.name,
                dir.display()
            );
            owe(true, fault);
        }
        // It lands by its review's records, which are there alone.
        if by_evidence && step.state == StepState::Agreed && dir.is_dir() {
            let fault = format!(
                "{} is agreed and hasn't landed, and its directory {} is not named",
                step.name,
                dir.display()
            );
            owe(true, fault);
        }
        if !under_way(step) && super::unfinished::stands(run, &dir, step)? {
            let fault = format!(
                "{}'s hand-back is recorded only in part and its directory {} is not named",
                step.name,
                dir.display()
            );
            owe(true, fault);
        }
        // Its files say what the session was asked, to the next one too.
        if !under_way(step) && super::outcomes::waits(&dir)? {
            let fault = format!(
                "{}'s recorded result waits for the session and its directory {} is not named",
                step.name,
                dir.display()
            );
            owe(true, fault);
        }
        let recorded = fs::metadata(dir.join(super::recording::RECORDED))
            .and_then(|meta| meta.modified())
            .ok();
        if recorded.is_some_and(|when| when > since) {
            let fault = format!(
                "{}'s hand-back was recorded after the last checkpoint and is not named",
                step.name
            );
            owe(false, fault);
        }
    }
    // A work with no `result` yet has its sessions, answers and files of
    // what is left to carry.
    for key in run.work_keys() {
        let dir = run.dir.join("steps").join(&key);
        let ended = dir
            .join(larch_core::implement_epic::work::RESULT_FILE)
            .exists();
        if !ended {
            let fault = format!(
                "work {key} is under way and its directory {} is not named",
                dir.display()
            );
            owed.push(OwedName {
                step: key,
                whole: true,
                fault,
            });
        }
    }
    Ok(owed)
}

/// Protocol 2's rule 4: a continuation written in its run names every step
/// under way, every work outside steps not ended (#9184), and every
/// hand-back recorded since the last checkpoint, and is written only once
/// no owner the session started is still working.
///
/// # Errors
/// Names every such step in one message.
fn held_to_run(
    run: &Run,
    named: &[larch_core::implement_epic::continuation::Named],
) -> Result<(), String> {
    let run_dir = run
        .dir
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let is_named = |step: &str, whole: bool| {
        named.iter().any(|path| {
            path.run_dir == run_dir && path.step == step && (!whole || path.path.is_empty())
        })
    };
    let mut faults = Vec::new();
    for step in left_running(run)? {
        // An early end gives up each step no owner will hand back for
        // (`step give-up`, which keeps its PR): the one move for every
        // step left on the running list, whatever left it there.
        faults.push(format!(
            "{step} is still running (once no owner will hand it back this session, `step give-up` takes it off the running list)"
        ));
    }
    for owed in owed_names(run)? {
        if !is_named(&owed.step, owed.whole) {
            faults.push(owed.fault);
        }
    }
    if faults.is_empty() {
        Ok(())
    } else {
        Err(format!("held to its run: {}", faults.join("; ")))
    }
}

/// The run's last confirmed checkpoint (`checkpointed`), else its start
/// (`run.tsv`), else the epoch.
fn checkpointed_since(run: &Run) -> std::time::SystemTime {
    ["checkpointed", super::ledger::RUN_TSV]
        .iter()
        .find_map(|name| {
            fs::metadata(run.dir.join(name))
                .and_then(|meta| meta.modified())
                .ok()
        })
        .unwrap_or(std::time::UNIX_EPOCH)
}
