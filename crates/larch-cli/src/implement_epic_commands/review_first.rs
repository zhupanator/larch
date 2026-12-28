//! `review-first`: prepare a step's first review by one command (#9798).
//!
//! It records the panel, reserves the round, binds it to what the PRs are now
//! in the round's own record `inputs-<n>.md`, and writes each reviewer's
//! brief, then prints the calls that go on from there. It starts no clone and
//! no reviewer. Each part is kept as it is made, so the same call after an
//! interruption, or a successor's, goes on in the same round: the reservation
//! says whose it is ([`preparation`]), and a round's first record stands.

use super::{
    BriefArgs, Outcome, ReviewFirstArgs, Run, Verb,
    binding::with_forge,
    named_step, read_optional_file,
    replying::newest_owner,
    restricting, reviewers,
    round_files::{self, Context, RoundLock},
    round_inputs, steps,
};
use larch_core::implement_epic::{
    brief::Role,
    caps::REVIEW_CAP,
    checks::Files,
    forge::{ChangeRequest, Mergeability, RunForge},
    inputs::{self, Inputs, PrInput},
    panel_pins::Cli,
    preparation::{First, Mark, Reservation, first_review, prepared},
    reformat,
    settings::reviewers_setting,
    staging::forge_merge_base,
    staging::stacked_on,
    step_panel,
    table::{StepKind, project_of},
    utc_now, waiting,
};
use std::path::{Path, PathBuf};

/// Exit status of a step at the review cap, as `round-review` gives it.
const CAPPED_EXIT: u8 = 3;

/// Exit status of a preparation the change has moved past.
const STALE_EXIT: u8 = 4;

/// Exit status of a step past its first review.
const LATER_EXIT: u8 = 6;

/// The reviewers' template under the plugin root.
const TEMPLATE: &str = "skills/implement-epic/references/v2/review.md";

/// A first review's inputs as the forge has them now, of round 0 and with no
/// panel yet, and the PRs they are of.
struct Now {
    inputs: Inputs,
    changes: Vec<ChangeRequest>,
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
/// A step that is no issue's, a PR that is another step's or conflicts with
/// its target, PRs that are all merged, and a forge read that fails.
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
    let paths = if reformat::may_limit(&row.note) {
        restricting::limit(&context.dir, step, (&issue.body, &changes), None)?
    } else {
        Vec::new()
    };
    let inputs = Inputs {
        step: step.clone(),
        role: inputs::REVIEW.to_owned(),
        paths,
        prs: read,
        ..Inputs::default()
    };
    Ok(Now { inputs, changes })
}

/// What round `round` was prepared for and `now` is not, `None` while they
/// agree. A round with no record yet was given PRs alone.
fn moved(
    files: &Files,
    reservation: Option<&Reservation>,
    (round, now): (u32, &Inputs),
) -> Result<Option<String>, String> {
    if let Some(record) = inputs::of_round(files, round)? {
        return Ok(record.differs(now));
    }
    let prs = now.references();
    let had = reservation.filter(|had| had.mark == Some(Mark::First) && had.prs != prs);
    Ok(had.map(|had| format!("the PRs {}, not {}", had.prs.join(","), prs.join(","))))
}

/// The round that `round-review` gives again instead of a number of its own:
/// one prepared for `prs` as they are now, that no reviewer was called for.
///
/// # Errors
/// A file or a forge read that fails.
pub(super) async fn still_prepared(
    forge: &dyn RunForge,
    run: &Run,
    context: &Context,
) -> Result<Option<u32>, String> {
    let (files, names, reservations) = round_files::round_state(context)?;
    let Some(round) = prepared(&files, &names, &reservations, context.migrated)? else {
        return Ok(None);
    };
    let had = match inputs::of_round(&files, round)? {
        Some(record) => record.references(),
        None => reservations[&round].prs.clone(),
    };
    if had != context.prs {
        return Ok(None);
    }
    let now = read_now(forge, run, context, &had).await?;
    let moved = moved(&files, reservations.get(&round), (round, &now.inputs))?;
    Ok(moved.is_none().then_some(round))
}

/// The PRs of the call, else those the open round was given.
fn asked(run: &Run, context: &Context, given: &[String]) -> Result<Vec<String>, String> {
    let table = run.table()?;
    let row = named_step(&table, &context.step)?;
    if !given.is_empty() {
        if let Some(left) = row.mr.iter().find(|pr| !given.contains(pr)) {
            return Err(format!(
                "--prs leaves out {left}, which the state lists for step {}: give every PR of the step, in order",
                context.step
            ));
        }
        return Ok(given.to_vec());
    }
    let (files, names, reservations) = round_files::round_state(context)?;
    if let First::Open(round) = first_review(&files, &names, &reservations, context.migrated)? {
        if let Some(record) = inputs::of_round(&files, round)? {
            return Ok(record.references());
        }
        if let Some(had) = reservations.get(&round).filter(|had| !had.prs.is_empty()) {
            return Ok(had.prs.clone());
        }
    }
    Err(format!(
        "no first review of step {} is open: give its PRs in order with --prs",
        context.step
    ))
}

/// Record the step's panel once, under the round lock: the one recorded, else
/// the ordinary two and `added`.
///
/// # Errors
/// An added reviewer that the panel recorded for this review has not.
fn keep_panel(
    run: &Run,
    context: &Context,
    bound: Option<&Inputs>,
    added: &[Cli],
) -> Result<Vec<String>, String> {
    let log = read_optional_file(&context.dir.join("log.md"))?;
    let recorded = match bound {
        Some(record) if !record.panel.is_empty() => Some(record.panel.clone()),
        _ => step_panel::last_panel(&log).map(|panel| words(&panel)),
    };
    let Some(panel) = recorded else {
        let panel = step_panel::panel(None, added);
        let line = waiting::log_line(&utc_now(), "note", &step_panel::panel_note(&panel));
        run.log(&context.step, &line)?;
        return Ok(words(&panel));
    };
    if let Some(other) = added
        .iter()
        .find(|cli| !panel.iter().any(|had| had == cli.as_str()))
    {
        let way_on = if bound.is_some() {
            "its round is bound to that panel, so leave the `--add` out".to_owned()
        } else {
            format!(
                "leave the `--add` out, or record it with `panel --step {} --add {}` first",
                context.step,
                other.as_str()
            )
        };
        return Err(format!(
            "this review's panel is recorded as {}, without {}: {way_on}",
            panel.join(" "),
            other.as_str()
        ));
    }
    Ok(panel)
}

fn words(panel: &[Cli]) -> Vec<String> {
    panel.iter().map(|cli| cli.as_str().to_owned()).collect()
}

/// What the round lock's holder found or made.
enum Taken {
    Round(u32),
    Not(Vec<String>, u8),
}

/// Take the first review's round under the round lock: the open one when it is
/// still of the PRs as they are, else the next number.
fn take(run: &Run, context: &Context, now: &Inputs, added: &[Cli]) -> Result<Taken, String> {
    let step = &context.step;
    let who = format!("review-first of {step}");
    let _lock = RoundLock::take(&context.dir, &who, round_files::lock_seconds()?)?;
    let (files, names, reservations) = round_files::round_state(context)?;
    match first_review(&files, &names, &reservations, context.migrated)? {
        First::Capped(ran) => Ok(Taken::Not(
            vec![format!(
                "capped {REVIEW_CAP}: review rounds {}",
                round_files::joined(&ran)
            )],
            CAPPED_EXIT,
        )),
        First::Later(ran) => Ok(Taken::Not(
            vec![format!(
                "later {}: a review of step {step} ran already: triage or check its findings, and take a further review's round with `round-review`",
                round_files::joined(&ran)
            )],
            LATER_EXIT,
        )),
        First::Open(round) => {
            if let Some(why) = moved(&files, reservations.get(&round), (round, now))? {
                return Ok(Taken::Not(
                    vec![format!(
                        "stale {round}: it was prepared for {why}: take a round of its own with `round-review --step {step} --prs {}`, then run review-first again",
                        now.references().join(",")
                    )],
                    STALE_EXIT,
                ));
            }
            let bound = inputs::of_round(&files, round)?;
            keep_panel(run, context, bound.as_ref(), added)?;
            Ok(Taken::Round(round))
        }
        First::New => {
            round_files::hold(run, context)?;
            keep_panel(run, context, None, added)?;
            round_files::reserve(context, Mark::First).map(Taken::Round)
        }
    }
}

pub fn review_first(args: &ReviewFirstArgs) -> Verb {
    review_first_at(args, std::env::var("CLAUDE_PLUGIN_ROOT").ok().as_deref())
}

/// `review-first` with the plugin `root` `scripts/larch.sh` exports.
///
/// # Errors
/// Refuses, reserving nothing, an unknown reviewer, a step with no owner, PRs
/// that are not the step's or cannot be read, and carried round files no fetch
/// verified; and, its round kept for the next call, a record that is not on the
/// PR or a brief not written.
pub fn review_first_at(args: &ReviewFirstArgs, root: Option<&str>) -> Verb {
    round_files::lock_seconds()?;
    let root = root.ok_or("CLAUDE_PLUGIN_ROOT is unset")?;
    let added = if args.add.is_empty() {
        Vec::new()
    } else {
        let pins = reviewers::read_pins(reviewers_setting(super::bindings::env))?;
        step_panel::reviewers(&args.add, &pins)?
    };
    let (run, mut context) =
        round_files::protocol_two(&args.run, &args.step, &args.prs, "review-first")?;
    let (owner, _) = newest_owner(&context.dir, &args.step)
        .map_err(|why| format!("step {} has no owner: {why}", args.step))?;
    let mut lines = vec![format!("owner {owner}")];
    let taken = with_forge(&run.epic(), async |forge, _| {
        lines.extend(round_files::fetch(forge, &run, &context).await?);
        if round_files::carries_counted(&context.dir) {
            return Err(format!(
                "round files of step {} carried from an earlier session are not verified: run `round-fetch` with the step's PRs",
                args.step
            ));
        }
        let prs = asked(&run, &context, &args.prs)?;
        let now = read_now(forge, &run, &context, &prs).await?;
        context.prs.clone_from(&prs);
        let round = match take(&run, &context, &now.inputs, &added)? {
            Taken::Round(round) => round,
            Taken::Not(why, code) => return Ok((Err((why, code)), prs)),
        };
        let panel = round_inputs::review_panel(&context.dir, &args.step, round)?;
        let call = round_inputs::Call {
            inputs: Inputs {
                round,
                panel,
                ..now.inputs
            },
            part: None,
            pr: &prs[0],
        };
        round_inputs::bind(forge, &run, &call, &now.changes).await?;
        Ok((Ok(round), prs))
    })?;
    let (round, prs) = match taken {
        (Ok(round), prs) => (round, prs),
        (Err((why, code)), _) => {
            lines.extend(why);
            return Ok(Outcome::with_code(lines, code));
        }
    };
    let files = round_inputs::trusted(&context.dir)?;
    let record = inputs::of_round(&files, round)?
        .ok_or_else(|| format!("round {round} has no {}", Inputs::file(round)))?;
    let counted = round_files::review_rounds(&context)?;
    let earlier = counted.iter().filter(|ran| **ran != round).count();
    lines.push(format!("review {} of {REVIEW_CAP}", earlier + 1));
    lines.push(format!("round {round}"));
    lines.push(format!("panel {}", record.panel.join(" ")));
    let prs = prs.join(",");
    let mut next = format!(
        "next review-panel --run {} --step {} --role review --round {round} --prs {prs}",
        run.dir.display(),
        args.step
    );
    for reviewer in &record.panel {
        let brief = brief(&run, args, root, (reviewer, round, &prs))?;
        lines.push(format!(
            "assignment {reviewer}\t{}\tfindings-{round}-{reviewer}.md",
            brief.display()
        ));
        lines.push(format!(
            "clone {reviewer}\tclone --run {} --step {} --prs {prs}",
            run.dir.display(),
            args.step
        ));
        next += &format!(
            " --call {reviewer} {} <{reviewer}'s clone>",
            brief.display()
        );
    }
    if !record.paths.is_empty() {
        next += &format!(" --paths {}", record.paths.join(","));
    }
    lines.push(next);
    Ok(Outcome::ok(lines))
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
            context_file: None,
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
