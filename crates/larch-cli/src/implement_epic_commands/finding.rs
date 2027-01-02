//! `found` under protocol 2 (#9206): what a run finds is filed against a
//! step or `none`, with labels, blockers, a merge order and a step name; its
//! found row records the date, and a child-limit refusal is marked once.

pub mod judged;
pub mod sorted;

use super::{
    FoundArgs, Outcome, Repairs, Run, Verb,
    checkpoint::unadopt,
    debugging::hold_run,
    epic_driver,
    recording::StateLock,
    repair_children::{is_kept_private, keep_text},
    room::{Unfiled, unfiled},
    steps::{add_anomaly, question_reads},
    waitlist::add_row_locked,
    write_atomic,
};
use larch_core::implement_epic::{
    forge::{FailureKind, ForgeKind, Issue, RunForge},
    found::{
        AGAINST_NONE, FoundKind, NewStep, check_against, check_cell, check_new_step, filed_row,
        held_blocker, labels_for, new_step, step_name,
    },
    landed::digest,
    lift::with_note,
    ops::add_step,
    sorting::record::is_private,
    sync::NotChild,
    table::{
        ADOPT_CHILD_LIMIT, StateTable, Step, StepKind, WaitingKind, epic_for, epic_mark, list,
        project_of, same_mark,
    },
    utc_now,
    waiting::note_holding,
};
use larch_core::is_public_comment_of;

use larch_core::redact_issue_text_outbound;
use std::collections::BTreeMap;

/// How the name begins of a file with work that is not filed, in the step's directory.
pub(super) const OUTSIDE: &str = "outside-";

/// What the checks before filing settled.
struct Checked {
    against: String,
    new: NewStep,
    /// The issue to comment on: `--issue`, a retry's step's issue, or an open
    /// issue of `--project` titled exactly `--title`.
    target: Option<String>,
}

/// File or comment, add the step, write the found row, and adopt the issue.
/// The exit status is 0 once the issue is filed, even when adoption failed.
///
/// # Errors
/// Refuses, filing nothing, what the checks refuse; fails on a forge error
/// before the issue is filed.
pub async fn file_found(
    forge: &dyn RunForge,
    run: &Run,
    args: &FoundArgs,
    kind: FoundKind,
    body: &str,
) -> Verb {
    let table = run.table()?;
    if args.outside {
        return file_outside(forge, run, &table, args, kind, body).await;
    }
    // One that can't be read refuses before the issue is filed.
    run.found()?;
    let checked = check(forge, &table, args, kind).await?;
    // A person step's row is written after the issue and the step.
    if kind == FoundKind::Person {
        question_reads(run)?;
    }
    room(forge, run, args, kind, &checked).await?;
    let (line, issue) = file(forge, (run, args), kind, body, checked.target.as_deref()).await?;
    let mut lines = vec![line];
    // What was read before the forge calls may have changed since.
    let lock = StateLock::take(run, "found")?;
    let mut table = run.table()?;
    if let Some(step) = table.sharing(&issue).first() {
        lines.push(format!("already\t{}\t{}", step.name, step.state));
        // A retry puts back what an earlier `found` meant its step to hold.
        let person = unfinished_person(&table, &issue);
        if let Some(step) = person.filter(|_| kind == FoundKind::Person) {
            hold(run, &lock, &step.name, args)?;
        }
        // A session that saw the issue alone gave it a step that names no finding.
        if let Some(repairs) = &args.repairs {
            let name = step.name.clone();
            let step = table.get_mut(&name)?;
            let note = with_note(&step.note, &repairs.note);
            if !step.state.is_finished() && step.note != note {
                step.note = note;
                // It waits for what its new one would have.
                for (others, begins) in [
                    (&checked.new.blocked_by, true),
                    (&checked.new.merge_after, false),
                ] {
                    for other in others.iter().filter(|it| **it != name) {
                        waits_too(&mut table, &name, other, begins)?;
                    }
                }
                for file in &repairs.kept {
                    keep_text(run, &name, file)?;
                }
                run.save_table(&table)?;
            }
        }
    } else {
        let name = match &checked.new.name {
            Some(name) => name.clone(),
            None => step_name(kind, &issue, &table)?,
        };
        let mut step = new_step(kind, Some(&issue), &name, &checked.new);
        if kind == FoundKind::Person && !held_steps(args).is_empty() {
            // Saved with the step, so a stop right after loses no hold.
            step.note = note_holding(&step.note, &held_steps(args));
        }
        add_step(&mut table, step, true)?;
        for file in args.repairs.iter().flat_map(|it| &it.kept) {
            keep_text(run, &name, file)?;
        }
        run.save_table(&table)?;
        if kind == FoundKind::Person {
            hold(run, &lock, &name, args)?;
        }
        lines.push(format!("added\t{name}"));
    }
    let mut rows = run.found()?;
    if !rows.iter().any(|row| row.issue == issue) {
        let date = utc_now().chars().take(10).collect::<String>();
        rows.push(filed_row(&issue, &args.step, &checked.against, &date));
        run.save_found(&rows)?;
    }
    drop(lock);
    lines.extend(adopt(forge, run, &issue, &args.step).await?);
    Ok(Outcome::ok(lines))
}

/// Let `step` wait for `other` too, before it `begins` or only before it lands. Whether the
/// table takes that: not where the steps would then wait for each other.
///
/// # Errors
/// No such step.
pub(super) fn waits_too(
    table: &mut StateTable,
    step: &str,
    other: &String,
    begins: bool,
) -> Result<bool, String> {
    let mut after = table.clone();
    let own = after.get_mut(step)?;
    if begins && !own.blocked_by.contains(other) {
        own.blocked_by.push(other.clone());
    } else if !begins && !own.merge_after.contains(other) && !own.blocked_by.contains(other) {
        own.merge_after.push(other.clone());
    }
    if after.validate().is_err() {
        return Ok(false);
    }
    *table = after;
    Ok(true)
}

/// File work that no step of the epic does, as an issue that isn't the epic's
/// (#9558). Its marker keeps a second call from filing it again.
async fn file_outside(
    forge: &dyn RunForge,
    run: &Run,
    table: &StateTable,
    args: &FoundArgs,
    kind: FoundKind,
    body: &str,
) -> Verb {
    if kind != FoundKind::Work || args.against.as_deref() != Some(AGAINST_NONE) {
        return Err("`--outside` goes with `--kind work --against none`".to_owned());
    }
    // What a repository's owner wrote about it goes to no other project.
    let step = table.get(&args.step);
    let own = step.and_then(|step| project_of(step.issue.as_deref()?));
    if own != Some(args.project.as_str()) {
        return Err("`--outside` files in the project of `--step` alone".to_owned());
    }
    let marker = format!(
        "<!-- implement-epic:outside {} of {} {} -->",
        args.step,
        epic_mark(&run.epic(), &args.project),
        digest(body)
    );
    let told = format!("{}\n{body}", args.title);
    let (epic, step) = (run.epic(), step.ok_or("no step")?);
    let is_kept = is_kept_private(forge, (&epic, Some(run)), (table, step));
    if is_private(&told, []) || is_kept.await? {
        return kept_outside(run, args, body);
    }
    let redacted = |text: &str| redact_issue_text_outbound(text).map_err(|why| why.to_string());
    let own = FoundArgs {
        run: run.dir.clone(),
        kind: args.kind.clone(),
        step: args.step.clone(),
        project: args.project.clone(),
        title: redacted(&args.title)?.trim().to_owned(),
        against: args.against.clone(),
        labels: args.labels.clone(),
        issue: args.issue,
        marker: Some(marker.clone()),
        ..FoundArgs::default()
    };
    let checked = check(forge, table, &own, kind).await?;
    let text = format!(
        "{}\n\nFound by step {} of {}, and outside that epic.\n\n{marker}\n",
        body.trim(),
        args.step,
        epic_for(&epic, &args.project)
    );
    let target = checked.target.as_deref();
    let (line, _) = file(forge, (run, &own), kind, &redacted(&text)?, target).await?;
    Ok(Outcome::ok(vec![line]))
}

/// Keep in the step's directory what goes to no forge, since it is about security, or the
/// step repairs a private finding. `anomalies.md` says once that the step has such work.
fn kept_outside(run: &Run, args: &FoundArgs, body: &str) -> Verb {
    let text = format!("{}\n\n{}\n", args.title.trim(), body.trim());
    let file = run
        .step_dir(&args.step)?
        .join(format!("{OUTSIDE}{}.md", digest(&text)));
    write_atomic(&file, &text)?;
    let what = format!(
        "Work that step {} found outside the epic is not filed: it stays on this machine",
        args.step
    );
    let _lock = hold_run(run)?;
    if !run.read_kept("anomalies.md")?.contains(&what) {
        let place = "the `outside-` files of the step's directory";
        add_anomaly(run, &what, place, "the step went on", "- it may be private")?;
    }
    Ok(Outcome::ok(vec![format!(
        "private {}: not filed, kept in {}",
        args.step,
        file.display()
    )]))
}

/// Check that the description has room for the step before its issue is filed;
/// an issue that has a step adds none.
async fn room(
    forge: &dyn RunForge,
    run: &Run,
    args: &FoundArgs,
    kind: FoundKind,
    checked: &Checked,
) -> Result<(), String> {
    let mut table = run.table()?;
    let mut new = BTreeMap::new();
    let issue = checked.target.clone().unwrap_or_else(|| {
        let issue = unfiled(&args.project, 0);
        let title = args.title.clone();
        let private = args.repairs.as_ref().is_some_and(|it| it.private);
        new.insert(issue.clone(), Unfiled { title, private });
        issue
    });
    if !table.sharing(&issue).is_empty() {
        return Ok(());
    }
    let name = match &checked.new.name {
        Some(name) => name.clone(),
        None => step_name(kind, &issue, &table)?,
    };
    let step = new_step(kind, Some(&issue), &name, &checked.new);
    add_step(&mut table, step, true)?;
    super::room::check(forge, run, &table, &new).await
}

/// The unfinished person step on `issue`, whose row a retry puts back.
fn unfinished_person<'a>(table: &'a StateTable, issue: &str) -> Option<&'a Step> {
    table
        .sharing(issue)
        .into_iter()
        .find(|step| step.kind == StepKind::Person && !step.state.is_finished())
}

/// The checks before anything is filed, each a refusal that files nothing.
async fn check(
    forge: &dyn RunForge,
    table: &StateTable,
    args: &FoundArgs,
    kind: FoundKind,
) -> Result<Checked, String> {
    if args.bug_of.is_some() {
        return Err("`--bug-of` is protocol 1's; protocol 2 takes `--against`".to_owned());
    }
    for (option, value) in [
        ("kind", Some(&args.kind)),
        ("step", Some(&args.step)),
        ("project", Some(&args.project)),
        ("title", Some(&args.title)),
        ("against", args.against.as_ref()),
        ("labels", args.labels.as_ref()),
        ("name", args.name.as_ref()),
        ("blocked-by", args.blocked_by.as_ref()),
        ("merge-after", args.merge_after.as_ref()),
        ("holds", args.holds.as_ref()),
    ] {
        if let Some(value) = value {
            check_cell(option, value)?;
        }
    }
    let against = check_against(args.against.as_deref(), table)?;
    if args.step != "-" && table.get(&args.step).is_none() {
        return Err(format!("no step `{}`", args.step));
    }
    let new = NewStep {
        name: args.name.clone(),
        blocked_by: list(args.blocked_by.as_deref().unwrap_or("-")),
        merge_after: list(args.merge_after.as_deref().unwrap_or("-")),
        note: (args.repairs.as_ref()).map_or_else(String::new, |it| it.note.clone()),
    };
    check_new_step(kind, &new, table)?;
    let mut target = match args.issue {
        Some(number) => Some(named_issue(forge, args, number).await?),
        None => None,
    };
    if let Some(step) = args.name.as_deref().and_then(|name| table.get(name)) {
        let retried = retried_issue(forge, step, args).await?.ok_or_else(|| {
            format!(
                "`--name` `{}` is already a step, and its issue is no open issue of `{}` titled `--title`",
                step.name, args.project
            )
        })?;
        if target.as_ref().is_some_and(|issue| *issue != retried) {
            return Err(format!(
                "`--issue` names another issue than step `{}`'s {retried}",
                step.name
            ));
        }
        target = Some(retried);
    }
    if target.is_none()
        && args.repairs.is_none()
        && let Some(marker) = &args.marker
    {
        // Its title may have been changed since. Where the list can't be read
        // whole, the title below still tells it.
        let open = forge.open_issues(&args.project).await.unwrap_or_default();
        target = marked_issue(forge, &open, marker).await?;
    }
    if target.is_none() && args.repairs.is_none() {
        target = forge
            .find_open_issue(&args.project, &args.title)
            .await
            .map_err(|error| error.to_string())?;
    }
    if kind == FoundKind::Person {
        // A retry's step also waits for what its first `found` named.
        let there = target
            .as_deref()
            .and_then(|issue| unfinished_person(table, issue));
        let mut blockers = new.blocked_by.clone();
        blockers.extend(there.into_iter().flat_map(|step| step.blocked_by.clone()));
        if let Some(step) = held_blocker(table, &blockers, &held_steps(args)) {
            return Err(format!(
                "`--holds` names `{step}`, which the step's `--blocked-by` waits for"
            ));
        }
    }
    Ok(Checked {
        against,
        new,
        target,
    })
}

/// `--issue <number>`: an open issue of `--project` titled exactly `--title`. The
/// caller verified one that repairs findings by more than its title.
async fn named_issue(
    forge: &dyn RunForge,
    args: &FoundArgs,
    number: u64,
) -> Result<String, String> {
    let reference = format!("{}#{number}", args.project);
    let issue = forge
        .read_issue(&reference)
        .await
        .map_err(|error| format!("`--issue` {reference}: {error}"))?;
    if !issue.open {
        return Err(format!("`--issue` {reference} is closed"));
    }
    if args.repairs.is_none() && issue.title != args.title {
        return Err(format!("`--issue` {reference} is not titled `--title`"));
    }
    Ok(reference)
}

/// A retry: `step`'s issue, when it is in `--project`, open, and titled
/// exactly `--title`, read from the forge.
async fn retried_issue(
    forge: &dyn RunForge,
    step: &Step,
    args: &FoundArgs,
) -> Result<Option<String>, String> {
    let Some(reference) = step
        .issue
        .as_deref()
        .filter(|issue| project_of(issue) == Some(args.project.as_str()))
    else {
        return Ok(None);
    };
    let issue = forge
        .read_issue(reference)
        .await
        .map_err(|error| format!("step `{}`'s {reference}: {error}", step.name))?;
    Ok((issue.open && issue.title == args.title).then(|| reference.to_owned()))
}

impl Repairs {
    /// Keep that `issue` is there for the repair, or that it is about to be made.
    fn keep(&self, issue: Option<&str>) -> Result<(), String> {
        let text = format!("{}\n{}", issue.unwrap_or("-"), self.findings);
        write_atomic(&self.pending, &text)
    }

    /// The same right before the forge is written to, unless the session is over.
    fn begin(&self, run: &Run, issue: Option<&str>) -> Result<(), String> {
        epic_driver::stops(run).map_or_else(|| self.keep(issue), Err)
    }
}

/// Comment on `target`, else file a new issue with the labels. Returns the
/// first line and the issue.
async fn file(
    forge: &dyn RunForge,
    (run, args): (&Run, &FoundArgs),
    kind: FoundKind,
    body: &str,
    target: Option<&str>,
) -> Result<(String, String), String> {
    if let Some(issue) = target {
        if filed_as(forge, issue, args.marker.as_deref(), body).await? {
            let url = issue_url(forge, issue).await;
            return Ok((format!("commented\t{issue}\t{url}"), issue.to_owned()));
        }
        if let Some(repairs) = &args.repairs {
            repairs.begin(run, Some(issue))?;
        }
        let id = forge
            .post_comment(issue, body)
            .await
            .map_err(|error| error.to_string())?;
        let anchor = match forge.kind() {
            ForgeKind::GitHub => format!("#issuecomment-{id}"),
            ForgeKind::GitLab => format!("#note_{id}"),
        };
        let url = issue_url(forge, issue).await;
        let url = if url == "-" { url } else { url + &anchor };
        return Ok((format!("commented\t{issue}\t{url}"), issue.to_owned()));
    }
    let labels = labels_for(kind, &list(args.labels.as_deref().unwrap_or("-")));
    if let Some(repairs) = &args.repairs {
        repairs.begin(run, None)?;
    }
    let issue = forge
        .create_issue(&args.project, &args.title, body, &labels)
        .await
        .map_err(|error| error.to_string())?;
    if let Some(repairs) = &args.repairs {
        repairs.keep(Some(&issue))?;
    }
    let url = issue_url(forge, &issue).await;
    Ok((format!("filed\t{issue}\t{url}"), issue))
}

/// The issue among `open` that the run's account filed with the line `marker`.
pub(super) async fn marked_issue(
    forge: &dyn RunForge,
    open: &[Issue],
    marker: &str,
) -> Result<Option<String>, String> {
    let bears = |issue: &&Issue| issue.body.lines().any(|line| same_mark(line, marker));
    let mut bearing = open.iter().filter(bears).peekable();
    if bearing.peek().is_none() {
        return Ok(None);
    }
    let account = forge.current_user().await.map_err(|why| why.to_string())?;
    let own = |issue: &&Issue| filed_by(issue, &account.login);
    Ok(bearing.find(own).map(|issue| issue.reference.clone()))
}

pub(super) fn filed_by(issue: &Issue, login: &str) -> bool {
    (issue.author.as_ref()).is_some_and(|author| author.login == login)
}

/// Whether the run's account already filed the finding of `marker`, or of
/// `body` without one, as `issue`, or commented it there: an earlier run
/// stopped before it recorded that.
async fn filed_as(
    forge: &dyn RunForge,
    issue: &str,
    marker: Option<&str>,
    body: &str,
) -> Result<bool, String> {
    let is_it = |text: &str| {
        marker.map_or_else(
            || is_public_comment_of(text, body),
            |marker| text.lines().any(|line| same_mark(line, marker)),
        )
    };
    let own = async {
        let account = forge.current_user().await?;
        let read = forge.read_issue(issue).await?;
        if filed_by(&read, &account.login) && is_it(&read.body) {
            return Ok(true);
        }
        let comments = forge.comments(issue).await?;
        Ok((comments.iter()).any(|one| one.author == account.login && is_it(&one.body)))
    };
    own.await
        .map_err(|error: larch_core::implement_epic::forge::Failure| error.to_string())
}

/// The issue's page, or `-` when it cannot be read: the issue is filed, so a
/// failed read never fails `found`.
async fn issue_url(forge: &dyn RunForge, issue: &str) -> String {
    forge
        .read_issue(issue)
        .await
        .map_or_else(|_| "-".to_owned(), |issue| issue.url)
}

/// Put a person step on the waiting list, holding `--holds`.
fn hold(run: &Run, lock: &StateLock, name: &str, args: &FoundArgs) -> Result<(), String> {
    let holds = held_steps(args);
    add_row_locked(run, lock, WaitingKind::Person, name, &holds, &args.title).map(drop)
}

/// The steps `--holds` names.
fn held_steps(args: &FoundArgs) -> Vec<String> {
    list(args.holds.as_deref().unwrap_or("-"))
}

/// Make the issue a child of the epic, clearing an earlier child-limit
/// mark. A child-limit or another-parent refusal of an issue that is already
/// a child counts as adoption (#9473). A child-limit refusal of one that is
/// no child yet marks `adopt` and the epic once; any other failure leaves
/// `adopt` at `-` for child sync to try again, and asks nothing.
///
/// # Errors
/// Fails when the found rows cannot be read or saved.
pub(super) async fn adopt(
    forge: &dyn RunForge,
    run: &Run,
    issue: &str,
    found_in: &str,
) -> Result<Option<String>, String> {
    let epic = run.epic();
    let why = match forge.add_child(&epic, issue).await {
        Ok(()) => return adopted(run, issue).map(|()| None),
        Err(why) if NotChild::of(why.kind).is_some() => match a_child(forge, &epic, issue).await {
            Ok(true) => return adopted(run, issue).map(|()| None),
            Ok(false) if why.kind == FailureKind::ChildLimit => {
                match unadopt(forge, run, &epic, issue, NotChild::ChildLimit).await? {
                    None => return Ok(Some(format!("adopt\t{issue}\t{ADOPT_CHILD_LIMIT}"))),
                    Some(error) => error,
                }
            }
            Ok(false) => why.to_string(),
            Err(error) => error,
        },
        Err(why) => why.to_string(),
    };
    Ok(Some(format!(
        "differs\t{found_in}\t{issue}\tnot adopted: {why}"
    )))
}

/// Clear the child-limit mark of `issue`'s found row, which an earlier
/// `found` set, now that the issue is a child.
fn adopted(run: &Run, issue: &str) -> Result<(), String> {
    let mut found = run.found()?;
    let mut changed = false;
    for row in found
        .iter_mut()
        .filter(|row| row.issue == issue && row.child_limit)
    {
        row.child_limit = false;
        changed = true;
    }
    if changed {
        run.save_found(&found)
    } else {
        Ok(())
    }
}

/// Whether `issue` is already a child of `epic`, which a forge may refuse
/// to add twice.
pub(super) async fn a_child(forge: &dyn RunForge, epic: &str, issue: &str) -> Result<bool, String> {
    Ok(forge
        .epic_children(epic)
        .await
        .map_err(|error| error.to_string())?
        .iter()
        .any(|child| child.reference.eq_ignore_ascii_case(issue)))
}
