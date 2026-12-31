//! `migrate --step --head`: the answer to a head that the migration of an
//! epic from protocol 1 held (#9141). larch 61.4.0 is the last that migrates
//! an epic. The rules are [`larch_core::implement_epic::migrate`]'s; the state
//! block is written in one body write under the epic's writers' lock.

use super::{
    MigrateArgs, Outcome, Run, Verb,
    binding::{Pace, epic_host, normalize_epic, with_forge},
    checkpoint::{clean_parts, post_parts},
    ledger::{check_begun, v2_loop_dir},
    locks::{EpicLocks, hold_blocking, unlock, write_line},
    looping::epic_locks,
    reviewing::gate,
    version::Identity,
};
use larch_core::{
    ParseOptions,
    implement_epic::{
        blocks::{self, DurableState, parts},
        ci::full_sha,
        forge::RunForge,
        migrate::{
            AgreedMove, Line, MIGRATED_PREFIX, agreed_move, is_short_head, migrated_line,
            migrated_steps, send_back_to_review, summary,
        },
        table::{Review, StateTable, Step, StepKind, StepState, WaitingKind},
        utc_now,
    },
    parse_single_kv_row,
};
use std::{
    fs,
    io::Write as _,
    path::{Path, PathBuf},
};

/// The answer to one held head: its epic, scratch directory and loop
/// directory, and whether it writes.
pub struct Request<'a> {
    pub epic: &'a str,
    pub scratch: &'a Path,
    pub loop_dir: &'a Path,
    pub dry_run: bool,
    pub answer: Answer,
}

/// `--step <step> --head <PR>=<full SHA>`.
pub struct Answer {
    pub step: String,
    pub pr: String,
    pub sha: String,
}

/// What an answer did.
pub struct Migrated {
    /// The lines of `migration.md`.
    pub lines: Vec<Line>,
    /// `<loop>/migration.md`.
    pub file: PathBuf,
}

impl Migrated {
    /// The lines `migrate` prints: each line, then the summary.
    #[must_use]
    pub fn printed(&self) -> Vec<String> {
        let mut printed: Vec<String> = self.lines.iter().map(Line::render).collect();
        printed.push(self.summary());
        printed
    }

    /// `migration <file> <recorded> <changed> <held>`, tab-separated.
    #[must_use]
    pub fn summary(&self) -> String {
        summary(&self.file.display().to_string(), &self.lines)
    }
}

/// `implement-epic migrate --epic <e> --scratch <s> [--dry-run] --step <step>
/// --head <PR>=<full SHA>`.
pub fn migrate(args: &MigrateArgs) -> Verb {
    let epic = normalize_epic(&args.epic)?;
    let row = parse_single_kv_row(&args.head, ParseOptions::legacy())
        .ok_or_else(|| format!("--head `{}` is not <PR>=<full SHA>", args.head))?;
    let answer = Answer {
        step: args.step.clone(),
        pr: row.key().to_owned(),
        sha: row.value().to_owned(),
    };
    let scratch = super::real_path(&args.scratch)?;
    let host = epic_host(&epic)?;
    let loop_dir = v2_loop_dir(&scratch, &host, &epic);
    check_begun(&loop_dir)?;
    let locks = epic_locks(&epic, &scratch, &|name: &str| std::env::var(name).ok())?;
    let request = Request {
        epic: &epic,
        scratch: &scratch,
        loop_dir: &loop_dir,
        dry_run: args.dry_run,
        answer,
    };
    let migrated = run_migration(&Pace::real(), &locks, &request, || {
        super::moving::admit_other(&epic, None, None)
    })?;
    Ok(Outcome::ok(migrated.printed()))
}

/// Answer under the epic's writers' lock, once `admit` allows it there.
///
/// # Errors
/// `migration: <why>`, which `emit` prints after `refused`: as
/// [`migrate_now`], or a lock that can't be had.
pub fn run_migration(
    pace: &Pace,
    locks: &EpicLocks,
    request: &Request<'_>,
    admit: impl FnOnce() -> Result<(), String>,
) -> Result<Migrated, String> {
    let line = write_line("migrate", request.epic, "-");
    hold_blocking(pace, &locks.write, &line).map_err(|why| format!("migration: {why}"))?;
    let result = admit()
        .and_then(|()| migrate_now(request))
        .map_err(|why| format!("migration: {why}"));
    unlock(&locks.write, &line);
    result
}

/// The answer, with the lock held. Without `dry_run`, its lines go to
/// `migration.md` once the body is written.
///
/// # Errors
/// As [`answer_epic`].
pub fn migrate_now(request: &Request<'_>) -> Result<Migrated, String> {
    let work = Work::new(request.scratch)?;
    let mut lines = with_forge(request.epic, async |forge, _| {
        answer_epic(forge, request, &work).await
    })?;
    let file = request.loop_dir.join("migration.md");
    // The epic is changed once its body is written: a local record that
    // can't be written after that is a warning line, not a refusal.
    if !request.dry_run
        && let Err(why) = append_lines(&file, &lines)
    {
        lines.push(Line::Note(format!(
            "migration warning: the epic is migrated, but its local records were not all written: {why}"
        )));
    }
    Ok(Migrated { lines, file })
}

/// Read the epic, apply the answer, and write the state block in one body
/// write. Nothing is written with `dry_run`.
///
/// # Errors
/// Refuses an epic with no state block, one of protocol 1, a record its
/// public form would change, a forge or git failure, or a body write that
/// fails.
async fn answer_epic(
    forge: &dyn RunForge,
    request: &Request<'_>,
    work: &Work,
) -> Result<Vec<Line>, String> {
    let epic = request.epic;
    let before = forge
        .read_epic(epic)
        .await
        .map_err(|error| error.to_string())?
        .body;
    let unfolded = parts::unfold(forge, epic, &before).await?;
    let mut state = blocks::read_state(&unfolded, &super::bindings::runs())?
        .ok_or_else(|| format!("{epic} has no state block: there is nothing to migrate"))?;
    let writer =
        blocks::read_block(&unfolded, "state").and_then(|content| blocks::read_writer(&content));
    let mut lines = Vec::new();
    apply_answer(forge, work, epic, &mut state, &request.answer, &mut lines).await?;
    let mut content =
        blocks::render_state_written(&state, state.table.protocol, &Identity::running().version);
    if let Some((key, started)) = writer {
        content = format!("{}\n{content}", blocks::writer_line(&key, &started));
    }
    // Made public before it is folded and hashed (#9784).
    let body = blocks::public_body(&blocks::write_block(&unfolded, "state", Some(&content))?)?;
    blocks::read_state(&body, &super::bindings::runs())
        .map_err(|why| format!("the migrated records are not protocol 2's: {why}"))?;
    if !request.dry_run {
        write_body(forge, epic, &before, &body).await?;
    }
    Ok(lines)
}

/// Apply `--step <step> --head <PR>=<full SHA>`: the step's short head for
/// the PR becomes the SHA, the question that held it goes, and once no
/// other head question holds the step its rules 9 to 11 run.
async fn apply_answer(
    forge: &dyn RunForge,
    work: &Work,
    epic: &str,
    state: &mut DurableState,
    answer: &Answer,
    lines: &mut Vec<Line>,
) -> Result<(), String> {
    full_sha(&answer.sha)?;
    let full = answer.sha.to_ascii_lowercase();
    let step = state.table.get_mut(&answer.step)?;
    let slot = step
        .mr
        .iter()
        .position(|pr| *pr == answer.pr)
        .ok_or_else(|| format!("step {} has no PR {}", answer.step, answer.pr))?;
    let short = step.head.get(slot).cloned().unwrap_or_default();
    if !is_short_head(&short) {
        return Err(format!(
            "step {}'s head of {} is `{short}`, no short head",
            answer.step, answer.pr
        ));
    }
    if !full.starts_with(&short.to_ascii_lowercase()) {
        return Err(format!("{full} does not start with the short head {short}"));
    }
    step.head[slot].clone_from(&full);
    lines.push(Line::Head {
        step: answer.step.clone(),
        pr: answer.pr.clone(),
        short: short.clone(),
        full,
    });
    let asked = format!("head {short} of {} resolves to ", answer.pr);
    let holds_step = |row: &larch_core::implement_epic::table::WaitingRow| {
        row.kind == WaitingKind::Question && row.holds.contains(&answer.step)
    };
    state
        .waiting
        .retain(|row| !(holds_step(row) && row.why.starts_with(&asked)));
    let still_held = state
        .waiting
        .iter()
        .any(|row| holds_step(row) && row.why.starts_with("head "));
    if !still_held {
        settle_agreed(forge, work, epic, state, &answer.step, lines).await?;
    }
    let mut steps = migrated_steps(state.migrated.as_deref());
    if !steps.contains(&answer.step) {
        steps.push(answer.step.clone());
    }
    let at = state
        .migrated
        .as_deref()
        .and_then(|line| line.strip_prefix(MIGRATED_PREFIX))
        .and_then(|rest| rest.split_once(": "))
        .map_or_else(utc_now, |(at, _)| at.to_owned());
    state.migrated = Some(migrated_line(&at, &steps));
    Ok(())
}

/// Rules 9 and 11 for the step `name`: a disputed review is kept as it is;
/// an agreed step not landed moves as its kind needs.
async fn settle_agreed(
    forge: &dyn RunForge,
    work: &Work,
    epic: &str,
    state: &mut DurableState,
    name: &str,
    lines: &mut Vec<Line>,
) -> Result<(), String> {
    let table = state.table.clone();
    let step = table.get(name).ok_or_else(|| format!("no step `{name}`"))?;
    if step.review == Review::Disputed {
        lines.push(Line::Kept {
            step: name.to_owned(),
            why: "review disputed: its person step decides".to_owned(),
        });
        return Ok(());
    }
    if step.state != StepState::Agreed {
        return Ok(());
    }
    let evidence =
        step.kind == StepKind::Issue && panel_evidence(forge, work, epic, &table, step).await?;
    match agreed_move(step, evidence) {
        Some(AgreedMove::BackToReview) => {
            send_back_to_review(state.table.get_mut(name)?);
            release_approvals(state, name);
            lines.push(Line::Review {
                step: name.to_owned(),
            });
        }
        Some(AgreedMove::Keep) => lines.push(Line::Kept {
            step: name.to_owned(),
            why: if step.kind == StepKind::Reformat {
                "agreed: its formatter recheck is its gate"
            } else {
                "agreed: the reviewed gate passes"
            }
            .to_owned(),
        }),
        Some(AgreedMove::Untouched) | None => {}
    }
    Ok(())
}

/// An issue step sent back to `review` is held by no approval row: version
/// 58's `review-required` row is released, since only an `agreed` step's
/// row is ever settled by `waiting-check`, and the landing asks for the
/// approval again when it is still owed.
fn release_approvals(state: &mut DurableState, name: &str) {
    let Some(step) = state.table.get(name) else {
        return;
    };
    let prs = step.mr.clone();
    state.waiting.retain_mut(|row| {
        if row.kind != WaitingKind::Approval
            || !prs.contains(&row.reference)
            || !row.holds.iter().any(|held| held == name)
        {
            return true;
        }
        row.holds.retain(|held| held != name);
        !row.holds.is_empty()
    });
}

/// Whether the `reviewed` gate passes the agreed issue `step` at its heads,
/// its round files fetched from its PRs into a run of the migration's own.
async fn panel_evidence(
    forge: &dyn RunForge,
    work: &Work,
    epic: &str,
    table: &StateTable,
    step: &Step,
) -> Result<bool, String> {
    let run = work.run(epic, table)?;
    let verdict = gate(forge, &run, step, &step.mr, &step.head, true).await?;
    Ok(matches!(
        verdict,
        larch_core::implement_epic::reviewed::Verdict::Reviewed(_)
    ))
}

/// The one body write: the composed body folded as a checkpoint folds it.
pub(super) async fn write_body(
    forge: &dyn RunForge,
    epic: &str,
    before: &str,
    composed: &str,
) -> Result<(), String> {
    let plan = parts::plan_fold(composed, forge.kind())?;
    let mut posted = Vec::new();
    let ids = post_parts(forge, epic, &plan, &parts::listings(before)?, &mut posted).await?;
    let body = plan.render(&ids)?;
    if body != before {
        forge
            .write_epic_body(epic, before, &body)
            .await
            .map_err(|failure| format!("the epic could not be written: {failure}"))?;
    }
    for line in clean_parts(forge, epic, &body).await {
        eprintln!("{line}");
    }
    Ok(())
}

fn append_lines(file: &Path, lines: &[Line]) -> Result<(), String> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    }
    let mut out = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
        .map_err(|error| format!("{}: {error}", file.display()))?;
    for line in lines {
        writeln!(out, "{}", line.render())
            .map_err(|error| format!("{}: {error}", file.display()))?;
    }
    Ok(())
}

/// The answer's own scratch, for the gate's run, removed when it ends.
struct Work {
    dir: PathBuf,
}

impl Work {
    fn new(scratch: &Path) -> Result<Self, String> {
        let dir = scratch
            .join("implement-epic")
            .join(format!("migration-{}", std::process::id()));
        if dir.exists() {
            fs::remove_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        }
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        Ok(Self { dir })
    }

    /// A protocol-2 run of `epic` holding `table`, for the `reviewed` gate.
    /// The gate reads the answered step alone.
    fn run(&self, epic: &str, table: &StateTable) -> Result<Run, String> {
        let dir = self.dir.join("run-1");
        fs::create_dir_all(dir.join("steps"))
            .map_err(|error| format!("{}: {error}", dir.display()))?;
        let run = Run { dir };
        run.write("epic", &format!("{epic}\n"))?;
        run.write("protocol", "2\n")?;
        run.write("state.tsv", &table.render_for(2))?;
        Ok(run)
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}
