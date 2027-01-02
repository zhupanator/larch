//! `review-first`: a step's first review by one command (#9798, #9799).
//!
//! It records the panel, reserves the round, binds it to what the PRs are now
//! in the round's own record `inputs-<n>.md`, and writes each reviewer's
//! brief, then has [`dispatch`] run the panel in a job of its own and collect
//! what it came to. Each part is kept as it is made, so the same call after an
//! interruption, or a successor's, goes on in the same round: the reservation
//! says whose it is ([`preparation`]), and a round's first record stands.

use super::{
    BriefArgs, Outcome, ReviewFirstArgs, Run, Verb, argument,
    binding::with_forge,
    named_step,
    publishing::reserved,
    read_file, read_optional_file,
    replying::newest_owner,
    restricting::{self, Reader},
    reviewers,
    round_files::{self, Context, RoundLock, RoundState},
    round_inputs, steps,
};
use larch_core::implement_epic::{
    brief::{self, Role},
    caps::REVIEW_CAP,
    checks::Files,
    forge::{ChangeRequest, ChangeState, Mergeability, RunForge},
    inputs::{self, Inputs, PrInput},
    panel_pins::Cli,
    preparation::{First, Mark, Reservation, answered, first_review, prepared},
    protocol, reformat,
    settings::reviewers_setting,
    staging::forge_merge_base,
    staging::stacked_on,
    step_panel,
    table::{StepKind, project_of},
    utc_now, waiting,
};
use std::path::{Path, PathBuf};

pub(super) mod child_inputs;
mod child_older;
pub mod child_panel;
pub(super) mod child_requests;
pub mod child_review;
pub(super) mod clean;
pub mod dispatch;
mod finish;

pub(super) use child_older::{elsewhere, gives_up, is_missing, seek, sent, unfiled};
pub use child_older::{filed, waiting as older_waiting};
use dispatch::{Collected, EFFECTS, Effects, Prepared};

/// Exit status of a step at the review cap, as `round-review` gives it.
const CAPPED_EXIT: u8 = 3;

/// Exit status of a preparation the change has moved past.
const STALE_EXIT: u8 = 4;

/// Exit status of a step past its first review.
const LATER_EXIT: u8 = 6;

/// What starts a `review-first` that a line gives to be run: the job it starts
/// belongs to the session of this process.
const OWNED: &str = "LARCH_CLAUDE_PID=\"$PPID\"";

/// The reviewers' template of protocol 2, under the plugin root. Protocol 3's
/// panel has texts of its own.
const TEMPLATE: &str = "skills/implement-epic/references/v2/review.md";

/// A first review's inputs as the forge has them now, of round 0 and with no
/// panel yet, and the PRs they are of.
struct Now {
    inputs: Inputs,
    changes: Vec<ChangeRequest>,
    /// Why a reformat's review reads the whole change.
    whole: Option<String>,
}

/// Each open PR's diff base: the merge base of its lower PR's head and its own
/// in a stack, as a reviewer's clone tells it, else the forge's merge base.
async fn diff_base(
    forge: &dyn RunForge,
    changes: &[ChangeRequest],
    heads: &[Option<String>],
    index: usize,
) -> Result<Option<String>, String> {
    let (change, Some(head)) = (&changes[index], &heads[index]) else {
        return Ok(None);
    };
    let lower = stacked_on(changes, index).and_then(|lower| heads[lower].as_ref());
    let Some(lower) = lower else {
        return forge_merge_base(change, head).map(Some);
    };
    let pr = &change.reference;
    let project = project_of(pr).unwrap_or_default();
    forge
        .merge_base(project, lower, head)
        .await
        .map_err(|error| format!("cannot read the merge base of {lower} and {head}: {error}"))?
        .map(Some)
        .ok_or_else(|| format!("the forge reports no merge base of {lower} and {head} for {pr}"))
}

/// Read what a review of `prs` would be asked of now.
///
/// # Errors
/// A step that is no issue's, a PR that is another step's, is closed unmerged
/// or conflicts with its target, PRs that are all merged, and a forge read that fails.
async fn read_now(
    forge: &dyn RunForge,
    run: &Run,
    context: &Context,
    prs: &[String],
) -> Result<Now, String> {
    let step = &context.step;
    let table = run.table()?;
    let row = named_step(&table, step)?;
    let issue = row
        .issue
        .as_ref()
        .filter(|_| row.kind == StepKind::Issue)
        .ok_or_else(|| format!("step {step} is no issue's, so it has no review"))?;
    let issue = forge
        .read_issue(issue)
        .await
        .map_err(|error| format!("cannot read {issue}: {error}"))?;
    let (changes, _) = super::reviewing::current(forge, prs).await?;
    let files = round_inputs::trusted(&context.dir)?;
    for change in &changes {
        let foreign = round_inputs::foreign(forge, run, step, &context.dir, &files, change).await?;
        if let Some(why) = foreign {
            return Err(why);
        }
        if change.state == ChangeState::Closed {
            return Err(format!(
                "{} is closed unmerged, and no review may read it: reopen it, or, once the state lists it for step {step} no more, give the step's PRs without it",
                change.reference
            ));
        }
        if change.mergeable == Mergeability::Conflict {
            return Err(format!(
                "{} conflicts with its target, and no review may read a head that can't merge: take a conflict round, `round` then `merge-target`",
                change.reference
            ));
        }
    }
    let heads = super::review_cli::staged_heads(&changes)?;
    let tips = round_inputs::tips(forge, &changes).await?;
    let mut read = Vec::with_capacity(changes.len());
    for (index, change) in changes.iter().enumerate() {
        let base = diff_base(forge, &changes, &heads, index).await?;
        read.push(PrInput::of(
            change,
            heads[index].as_deref(),
            base.as_deref(),
            tips[index].as_deref(),
        ));
    }
    let limited = reformat::may_limit(&row.note);
    let paths = if limited {
        restricting::limit(&context.dir, step, (&issue.body, &changes), Reader::Round)?
    } else {
        Vec::new()
    };
    let whole = (limited && paths.is_empty()).then(|| {
        format!(
            "whole change: no recheck at the PRs' heads limits this review to some paths: for a limited one, run `reformat-check` on step {step} if its one PR is a scripted reformat's, then review-first again"
        )
    });
    let inputs = Inputs {
        step: step.clone(),
        role: inputs::REVIEW.to_owned(),
        paths,
        prs: read,
        ..Inputs::default()
    };
    Ok(Now {
        inputs,
        changes,
        whole,
    })
}

/// What round `round` was prepared for and `now` is not, `None` while they
/// agree. A round with no record yet was given PRs alone, by either command.
fn moved(
    files: &Files,
    reservation: Option<&Reservation>,
    (round, now): (u32, &Inputs),
) -> Result<Option<String>, String> {
    if let Some(record) = inputs::of_round(files, round)? {
        return Ok(record.differs(now));
    }
    let prs = now.references();
    let had = reservation.filter(|had| !had.prs.is_empty() && had.prs != prs);
    Ok(had.map(|had| format!("the PRs {}, not {}", had.prs.join(","), prs.join(","))))
}

/// The PRs that round `round` was given, by its record, else by its
/// reservation.
fn prs_of(
    files: &Files,
    reservation: Option<&Reservation>,
    round: u32,
) -> Result<Vec<String>, String> {
    let record = inputs::of_round(files, round)?;
    Ok(record.map_or_else(
        || reservation.map_or_default(|had| had.prs.clone()),
        |record| record.references(),
    ))
}

/// The PRs of the round that `state` has prepared for a review and that no
/// reviewer was called for; none without such a round.
///
/// # Errors
/// A round's record not in its form.
pub(super) fn prepared_prs(
    context: &Context,
    (files, names, reservations): &RoundState,
) -> Result<Vec<String>, String> {
    prepared(files, names, reservations, context.migrated)?.map_or_else(
        || Ok(Vec::new()),
        |round| prs_of(files, reservations.get(&round), round),
    )
}

/// The round that `round-review` gives again instead of a number of its own:
/// one that `state` has prepared for the PRs asked for, as they are now, and
/// that no reviewer was called for.
///
/// # Errors
/// A file or a forge read that fails, and PRs no review may read.
pub(super) async fn still_prepared(
    forge: &dyn RunForge,
    run: &Run,
    context: &Context,
    (files, names, reservations): &RoundState,
) -> Result<Option<u32>, String> {
    let Some(round) = prepared(files, names, reservations, context.migrated)? else {
        return Ok(None);
    };
    let had = prs_of(files, reservations.get(&round), round)?;
    if had.is_empty() || had != context.asked {
        return Ok(None);
    }
    let now = read_now(forge, run, context, &had).await?;
    let moved = moved(files, reservations.get(&round), (round, &now.inputs))?;
    Ok(moved.is_none().then_some(round))
}

/// The PRs a call is for.
enum Asked {
    Prs(Vec<String>),
    /// Nothing to prepare: why, and the exit status.
    Not(String, u8),
}

/// Whether the step's first review is still to come and no round on record has its PRs.
///
/// # Errors
/// As [`asked`], for a record that can't be read.
fn without_prs(context: &Context) -> Result<bool, String> {
    let (files, names, reservations) = round_files::round_state(context)?;
    let first = first_review(&files, &names, &reservations, context.migrated, None)?;
    Ok(match first {
        First::New => true,
        First::Open(round) => prs_of(&files, reservations.get(&round), round)?.is_empty(),
        First::Capped(_) | First::Later(_) => false,
    })
}

/// The PRs of the call, else those the open round was given. `owing` is the
/// round with a file that is not on the PR.
fn asked(run: &Run, context: &Context, given: bool, owing: Option<u32>) -> Result<Asked, String> {
    let step = &context.step;
    let table = run.table()?;
    let listed = &named_step(&table, step)?.mr;
    let (files, names, reservations) = round_files::round_state(context)?;
    if given {
        let asked = &context.asked;
        hold_first(context, listed.first(), &files, asked)?;
        return Ok(Asked::Prs(asked.clone()));
    }
    let first = first_review(&files, &names, &reservations, context.migrated, owing)?;
    if let Some((why, code)) = past(step, &first) {
        return Ok(Asked::Not(why, code));
    }
    if let First::Open(round) = first {
        let had = prs_of(&files, reservations.get(&round), round)?;
        if !had.is_empty() {
            if listed.iter().all(|pr| had.contains(pr))
                && listed
                    .first()
                    .is_none_or(|first| had.first() == Some(first))
            {
                return Ok(Asked::Prs(had));
            }
            let mut every = listed.clone();
            every.extend(had.iter().filter(|pr| !listed.contains(pr)).cloned());
            let why = format!("the PRs {}, not {}", had.join(","), every.join(","));
            return Ok(Asked::Not(
                stale(step, &files, (round, &why), &every, TEMPLATE),
                STALE_EXIT,
            ));
        }
    }
    Err(format!(
        "no first review of step {step} is open: give its PRs in order with --prs"
    ))
}

/// Refuse an order whose first PR is not the step's: the round's record could
/// not be posted there, and a round taken for it could not be used.
fn hold_first(
    context: &Context,
    listed: Option<&String>,
    files: &Files,
    asked: &[String],
) -> Result<(), String> {
    let step = &context.step;
    if let Some(first) = listed {
        if asked.first() == Some(first) {
            return Ok(());
        }
        return Err(format!(
            "step {step}'s first PR is {first}, as the state lists it: give it first in --prs"
        ));
    }
    let mut orders = reserved(&context.dir)?;
    orders.extend(inputs::records(step, files).map(|record| record.references()));
    let mut firsts = orders.iter().filter_map(|prs| prs.first());
    firsts
        .find(|first| asked.first() != Some(*first))
        .map_or(Ok(()), |other| {
            Err(format!(
                "a round of step {step} names {other} as its first PR: give it first in --prs, or hand back, so that the state table records the step's PRs"
            ))
        })
}

/// The line of round `round`, prepared for `why` and not for `prs`, and its
/// way on: once a reviewer answered it, `review-first` has no first review to
/// prepare, so the next round's briefs are filled one by one.
fn stale(
    step: &str,
    files: &Files,
    (round, why): (u32, &str),
    prs: &[String],
    template: &str,
) -> String {
    let prs = prs.join(",");
    let take = format!("`round-review --step {step} --prs {prs}`");
    let way_on = if answered(files, round) {
        format!(
            "a review of it ran, so take a further review's round with {take}, then fill each reviewer's brief with `brief --step {step} --role review --reviewer <reviewer> --number <that round> --template <plugin root>/{template} --set prs={prs}`"
        )
    } else {
        format!("take a round of its own with {take}, then run review-first again")
    };
    format!("stale {round}: it was prepared for {why}: {way_on}")
}

/// Record the step's panel once, under the round lock: the one recorded, else
/// the ordinary two and `added`. The panel of a `bound` record that names none,
/// an earlier larch's, is the one the log has.
///
/// # Errors
/// An added reviewer that the panel recorded for this review has not, and a
/// bound record and a log that both name no panel.
fn keep_panel(
    run: &Run,
    context: &Context,
    bound: Option<&Inputs>,
    added: &[Cli],
) -> Result<Vec<String>, String> {
    let log = read_optional_file(&context.dir.join("log.md"))?;
    let named = bound.filter(|record| !record.panel.is_empty());
    let recorded = named.map_or_else(
        || step_panel::last_panel(&log).map(|panel| words(&panel)),
        |record| Some(record.panel.clone()),
    );
    let Some(panel) = recorded else {
        if let Some(record) = bound {
            return Err(no_panel(&context.step, record.round));
        }
        let panel = step_panel::panel(None, added);
        let line = waiting::log_line(&utc_now(), "note", &step_panel::panel_note(&panel));
        run.log(&context.step, &line)?;
        return Ok(words(&panel));
    };
    lacks_none(&context.step, (&panel, named.is_some()), added)?;
    Ok(panel)
}

/// Refuse a reviewer of `added` that `panel` has not. `bound` says that the
/// round's own record names that panel.
fn lacks_none(step: &str, (panel, bound): (&[String], bool), added: &[Cli]) -> Result<(), String> {
    let Some(other) = added
        .iter()
        .find(|cli| !panel.iter().any(|had| had == cli.as_str()))
    else {
        return Ok(());
    };
    let way_on = if bound {
        "its round is bound to that panel, so leave the `--add` out".to_owned()
    } else {
        format!(
            "leave the `--add` out, or record it with `panel --step {step} --add {}` first",
            other.as_str()
        )
    };
    Err(format!(
        "this review's panel is recorded as {}, without {}: {way_on}",
        panel.join(" "),
        other.as_str()
    ))
}

/// [`lacks_none`] of round `round`, whose `panel` is known.
fn not_lacking(
    step: &str,
    files: &Files,
    (round, panel): (u32, &[String]),
    added: &[Cli],
) -> Result<(), String> {
    let bound = inputs::of_round(files, round)?.is_some_and(|record| !record.panel.is_empty());
    lacks_none(step, (panel, bound), added)
}

/// Why the bound round `round` can go no further: nothing names its panel.
fn no_panel(step: &str, round: u32) -> String {
    format!(
        "neither {} nor the step's log names a panel, so round {round} has no reviewers: run `panel --step {step}` with an `--add` for each reviewer the operator added, then review-first again",
        Inputs::file(round)
    )
}

fn words(panel: &[Cli]) -> Vec<String> {
    panel.iter().map(|cli| cli.as_str().to_owned()).collect()
}

/// What the round lock's holder found or made.
enum Taken {
    /// The round, and the panel recorded for it.
    Round(u32, Vec<String>),
    Not(String, u8),
}

/// Why a step past its first review has none to prepare, and the exit status.
fn past(step: &str, first: &First) -> Option<(String, u8)> {
    match first {
        First::New | First::Open(_) => None,
        First::Capped(ran) => Some((
            format!(
                "capped {REVIEW_CAP}: review rounds {}",
                round_files::joined(ran)
            ),
            CAPPED_EXIT,
        )),
        First::Later(ran) => Some((
            format!(
                "later {}: a review of step {step} ran already: triage or check its findings, and take a further review's round with `round-review` and fill its briefs with `brief`",
                round_files::joined(ran)
            ),
            LATER_EXIT,
        )),
    }
}

/// Take the first review's round under the round lock: the open one when it is
/// still of the PRs as they are, else the next number. `owing` is the round
/// with a file that is not on the PR.
fn take(
    run: &Run,
    context: &Context,
    now: &Inputs,
    added: &[Cli],
    owing: Option<u32>,
) -> Result<Taken, String> {
    let step = &context.step;
    let who = format!("review-first of {step}");
    let _lock = RoundLock::take(&context.dir, &who, round_files::lock_seconds()?)?;
    let (files, names, reservations) = round_files::round_state(context)?;
    let first = first_review(&files, &names, &reservations, context.migrated, owing)?;
    if let Some((why, code)) = past(step, &first) {
        return Ok(Taken::Not(why, code));
    }
    if let First::Open(round) = first {
        if let Some(why) = moved(&files, reservations.get(&round), (round, now))? {
            return Ok(Taken::Not(
                stale(step, &files, (round, &why), &now.references(), TEMPLATE),
                STALE_EXIT,
            ));
        }
        let bound = inputs::of_round(&files, round)?;
        let panel = keep_panel(run, context, bound.as_ref(), added)?;
        return Ok(Taken::Round(round, panel));
    }
    round_files::hold(run, context)?;
    let panel = keep_panel(run, context, None, added)?;
    let round = round_files::reserve(context, Mark::First)?;
    Ok(Taken::Round(round, panel))
}

pub fn review_first(args: &ReviewFirstArgs) -> Verb {
    let root = std::env::var("CLAUDE_PLUGIN_ROOT").ok();
    review_first_at(args, root.as_deref(), &EFFECTS)
}

/// The call's run and step, once its context file and its PRs can be used.
fn opened(args: &ReviewFirstArgs) -> Result<(Run, Context), String> {
    if let Some(path) = &args.context_file {
        brief::refuse_rewrite_in("context", &read_file(path)?)?;
    }
    let (run, context) = round_files::protocol_two(&args.run, &args.step, &args.prs)?;
    if let Some(left) =
        (context.prs.iter()).find(|pr| !args.prs.is_empty() && !args.prs.contains(pr))
    {
        return Err(format!(
            "--prs leaves out {left}, which the state lists for step {}: give every PR of the step, in order",
            args.step
        ));
    }
    Ok((run, context))
}

/// What was collected of the step's review, gone on from outside its job.
async fn collected(
    forge: &dyn RunForge,
    run: &Run,
    context: &Context,
    args: &ReviewFirstArgs,
    added: &[Cli],
) -> Result<Collected, String> {
    match dispatch::collected(forge, run, (&args.step, &context.dir), added).await? {
        Collected::Done(round, done) if !args.in_job => {
            let of = (round, !args.prs.is_empty());
            let done = finish::on_from(forge, run, context, of, done).await?;
            Ok(Collected::Done(round, done))
        }
        collected => Ok(collected),
    }
}

/// The reviewers that `--add` names.
fn added(args: &ReviewFirstArgs) -> Result<Vec<Cli>, String> {
    if args.add.is_empty() {
        return Ok(Vec::new());
    }
    let pins = reviewers::read_pins(reviewers_setting(super::bindings::env))?;
    step_panel::reviewers(&args.add, &pins)
}

/// `review-first` with the plugin `root` `scripts/larch.sh` exports.
///
/// # Errors
/// Refuses, reserving nothing, an unknown reviewer, a context file that can't
/// be read or that no brief may hold, a step with no owner, PRs that are not the
/// step's, are in no order it can record or cannot be read, and carried round
/// files no fetch verified; and, its round kept for the next call, a record that
/// is not on the PR or a brief not written.
pub fn review_first_at(args: &ReviewFirstArgs, root: Option<&str>, effects: &Effects<'_>) -> Verb {
    round_files::lock_seconds()?;
    let root = root.ok_or("CLAUDE_PLUGIN_ROOT is unset")?;
    let run = Run::open(&args.run)?;
    if protocol::names_reviewers(run.protocol()?) {
        return child_panel::child_panel(&run, args, root, effects);
    }
    if !args.clone.is_empty() || !args.pr_text.is_empty() || !args.target.is_empty() {
        return Err("--clone, --pr-text and --target are protocol 3's".to_owned());
    }
    by_cli(args, root, effects)
}

/// [`review_first_at`] under protocol 2.
fn by_cli(args: &ReviewFirstArgs, root: &str, effects: &Effects<'_>) -> Verb {
    let added = added(args)?;
    let (run, mut context) = opened(args)?;
    let (owner, _) = newest_owner(&context.dir, &args.step)
        .map_err(|why| format!("step {} has no owner: {why}", args.step))?;
    let mut lines = vec![format!("owner {owner}")];
    if !args.in_job {
        let mut waits = dispatch::under_way(&run, &args.step, &context.dir, effects)?;
        if !waits.is_empty() {
            // Without a round of its own no later call knows what this one gives.
            if without_prs(&context)? {
                dispatch::go_on_with(args, &mut waits)?;
            }
            lines.extend(waits);
            return Ok(Outcome::ok(lines));
        }
    }
    let read = with_forge(&run.epic(), async |forge, _| {
        lines.extend(round_files::fetch(forge, &run, &context).await?);
        // An owed one is no evidence yet: its own call posts it or sets it aside.
        if round_files::carries_unowed(&context.dir) {
            return Err(format!(
                "round files of step {} carried from an earlier session are not verified: run `round-fetch` with the step's PRs",
                args.step
            ));
        }
        // What was collected stands, whatever the PRs are now.
        let owing = match collected(forge, &run, &context, args, &added).await? {
            Collected::Done(_, done) => {
                lines.extend(done.lines);
                return Ok(Err((None, done.code)));
            }
            Collected::Not { owing } => owing,
        };
        Ok(match asked(&run, &context, !args.prs.is_empty(), owing)? {
            Asked::Prs(prs) => Ok((read_now(forge, &run, &context, &prs).await?, prs, owing)),
            Asked::Not(why, code) => Err((Some(why), code)),
        })
    })?;
    let (now, prs, owing) = match read {
        Ok(read) => read,
        Err((why, code)) => {
            lines.extend(why);
            return Ok(Outcome::with_code(lines, code));
        }
    };
    context.asked.clone_from(&prs);
    let (round, panel) = match take(&run, &context, &now.inputs, &added, owing)? {
        Taken::Round(round, panel) => (round, panel),
        Taken::Not(why, code) => {
            lines.push(why);
            return Ok(Outcome::with_code(lines, code));
        }
    };
    let call = round_inputs::Call {
        inputs: Inputs {
            round,
            panel: round_inputs::review_panel(&context.dir, &args.step, round)?,
            ..now.inputs
        },
        part: None,
        pr: &prs[0],
    };
    with_forge(&run.epic(), async |forge, _| {
        round_inputs::bind(forge, &run, &call, &now.changes).await
    })?;
    let files = round_inputs::trusted(&context.dir)?;
    let record = inputs::of_round(&files, round)?
        .ok_or_else(|| format!("round {round} has no {}", Inputs::file(round)))?;
    // The record posted first is the round's; an earlier larch's names none.
    let panel = if record.panel.is_empty() {
        panel
    } else {
        record.panel
    };
    lines.extend(now.whole);
    let counted = round_files::review_rounds(&context)?;
    let earlier = counted.iter().filter(|ran| **ran != round).count();
    lines.push(format!("review {} of {REVIEW_CAP}", earlier + 1));
    lines.push(format!("round {round}"));
    lines.push(format!("panel {}", panel.join(" ")));
    for reviewer in &panel {
        let brief = brief(&run, args, root, (reviewer, round, &prs.join(",")))?;
        lines.push(format!(
            "assignment {reviewer}\t{}\tfindings-{round}-{reviewer}.md",
            brief.display()
        ));
    }
    if !record.paths.is_empty() {
        lines.push(format!("paths {}", record.paths.join(",")));
    }
    let prepared = Prepared {
        run: &run,
        args,
        root,
        dir: &context.dir,
        round,
        prs: prs.join(","),
        paths: record.paths,
    };
    if args.in_job {
        dispatch::conduct(&prepared, lines, effects)
    } else {
        dispatch::launch(&prepared, lines, effects)
    }
}

/// Write `reviewer`'s brief of round `round`: its path.
fn brief(
    run: &Run,
    args: &ReviewFirstArgs,
    root: &str,
    (reviewer, round, prs): (&str, u32, &str),
) -> Result<PathBuf, String> {
    let written = steps::brief_at(
        &BriefArgs {
            run: run.dir.clone(),
            step: args.step.clone(),
            work: None,
            role: Role::Reviewer.word().to_owned(),
            template: Path::new(root).join(TEMPLATE),
            why: None,
            number: Some(round),
            context_file: args.context_file.clone(),
            findings_file: None,
            values: vec![format!("prs={prs}")],
            size: None,
            reviewer: Some(reviewer.to_owned()),
        },
        Some(root),
    )?;
    written
        .lines
        .first()
        .and_then(|line| line.strip_prefix("brief "))
        .map(PathBuf::from)
        .ok_or_else(|| format!("no brief of {reviewer} was written"))
}
