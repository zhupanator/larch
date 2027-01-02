//! A step that goes on without its owner (#9828): where its operation stands,
//! by the records in its directory.

use super::{
    AdvanceArgs, CiWaitArgs, Outcome, ReviewFirstArgs, RoundPostArgs, Run, StepOnlyArgs,
    TransferArgs, Verb, all_file_names,
    attempts::own_job,
    binding::with_forge,
    bindings, file_names,
    landing::{CiResult, CiStop, ci_wait_at},
    named_step, one_owner, posting, read_file, read_optional_file,
    recording::{RECORDED, REFUSED, UNRECORDED, UNSTOPPED, is_recorded, read_handback},
    recovering::{loop_of, may_act},
    repair_children::is_kept_private,
    replying::{modified, newest_owner, newest_owner_of, open_fixers},
    review_cli::sorting::UNCERTAIN_EXIT,
    review_first::{
        child_panel,
        dispatch::{EFFECTS, Effects},
        review_first_at,
    },
    reviewers, reviewing,
    round_files::{self, Context},
    round_inputs,
    scripted::claim_script,
    session_requests::requests_of,
    steps::{outlives, scripted_steps},
    watching::{newest_progress, owner_context},
    write_atomic,
};
use crate::{
    bgjob_commands::entries_left_under,
    checks_run_commands::{last_of_each, lasting::goes_on},
};
use larch_adapters::remove_file_if_present;
use larch_core::implement_epic::{
    advance::{
        ADVANCE_FILE, Advance, End, Ending, Filed, Phase as Part, Standing, TRANSFER_FILE,
        Transfer, handback, standing,
    },
    brief::{NEXT_PHASE, NextPhase, Phase, Role, owner_brief_number},
    checks,
    ci::CiVerdict,
    forge::ChangeState,
    handback::{
        Verdict,
        recording::{RecordLine, digest, last_record},
        remainder::LEFT_TSV,
        short,
    },
    note_entries::words_of,
    protocol, read_optional,
    requests::{Cause, Due},
    rounds::round_of_any,
    scheduler,
    settings::reviewers_setting,
    split::told,
    step_panel,
    table::{StateTable, Step, StepKind, StepState, one_line},
    timeline::Tier,
    utc_now, waiting,
};
use std::{collections::BTreeMap, fs, path::Path};

pub mod beside;

/// Exit status of an operation that something holds: it goes on later.
const HELD_EXIT: u8 = 8;
/// How long one call waits for the owner's Agent call to end, and how often it
/// looks.
const END_SECONDS: i64 = 600;
const END_POLL_SECONDS: u64 = 15;

/// What the last `advance` of a step that left work says of it: the owner whose
/// transfer it had, its job and why, tab-separated. Kept from the call's start,
/// so that a killed one is told of too.
const LEFT_FILE: &str = "advance-left";
const CUT_OFF: &str = "it was cut off";
/// Why the end of a session holds its steps: nothing that anybody puts right.
const DRAINS: &str = "the run drains";
const TRIPPED: &str = "the run's tripwire tripped";
/// The owner and job of what `watch` told of so.
const TOLD_FILE: &str = "advance-told";
/// The `slow` lines for the reviewers.
pub(super) const SLOW_FILE: &str = "advance-slow.md";
/// When `watch` last told of an operation, in the run's directory: apart from
/// the late owners' `last-wake`, so that neither notice puts off the other.
const LAST_IDLE: &str = "last-idle";

/// The record `name` of the step, `None` without one. An empty one is damaged.
fn kept<T>(
    dir: &Path,
    name: &str,
    parse: impl Fn(&str) -> Result<T, String>,
) -> Result<Option<T>, String> {
    let Some(text) = read_optional(&dir.join(name))? else {
        return Ok(None);
    };
    if text.trim().is_empty() {
        return Err(format!("{name}: it is empty"));
    }
    parse(&text)
        .map(Some)
        .map_err(|why| format!("{name}: {why}"))
}

/// The transfer that the step's recorded hand-back leaves to be gone on with:
/// its newest owner's, of the PRs and heads the state has. `None` for an
/// ordinary hand-back, a push since, or an owner briefed since. The step's
/// receipts say that it is recorded, since a later run carries them.
fn due(run: &Run, dir: &Path, step: &Step) -> Result<Option<Transfer>, String> {
    if !matches!(step.state, StepState::Doing | StepState::Review) || dir.join(UNRECORDED).exists()
    {
        return Ok(None);
    }
    let receipts = read_optional_file(&dir.join(RECORDED))?;
    let Some(last) = last_record(&receipts).filter(|last| last.verdict == Verdict::More.as_str())
    else {
        return Ok(None);
    };
    let phase = kept(dir, NEXT_PHASE, NextPhase::parse_file)?;
    let goes_on = |next: &Phase| {
        *next == Phase::FirstReview
            || beside::goes_on(next) && run.protocol().is_ok_and(protocol::keeps_owner)
    };
    if !phase.is_some_and(|next| goes_on(&next.phase)) {
        return Ok(None);
    }
    let Some(transfer) = kept(dir, TRANSFER_FILE, Transfer::parse)? else {
        return Ok(None);
    };
    let (owner, briefed) = newest_owner_of(file_names(dir), dir, &step.name)?;
    if last.when <= jiff::Timestamp::try_from(briefed).map_err(|error| error.to_string())? {
        return Ok(None);
    }
    // One owner has no second brief: its next request takes that place.
    let asked = requests_of(dir)?.last().and_then(|last| last.given);
    if asked.is_some_and(|asked| last.when.as_second() < asked) {
        return Ok(None);
    }
    let of = transfer.is_of(&step.name, &owner, &step.mr, &step.head);
    Ok(of.then_some(transfer))
}

/// Where the operation of `step` stands; `live` says a live process has it.
///
/// # Errors
/// Names a record that is damaged, or missing beside an operation that has not
/// ended: neither reads as nothing outstanding.
fn stands(run: &Run, dir: &Path, step: &Step, live: bool) -> Result<Option<Standing>, String> {
    let had = kept(dir, ADVANCE_FILE, Advance::parse)?;
    let new = due(run, dir, step)?;
    let mut became = Filed::Missing;
    if let Some(had) = &had {
        let (owner, briefed) = newest_owner_of(file_names(dir), dir, &step.name)?;
        let newest = owner == had.transfer.owner;
        became = match &had.end {
            // The next owner was briefed only once it was recorded or refused.
            Some(_) if !newest => Filed::Recorded,
            Some(end) => filed(dir, end)?,
            None => Filed::Missing,
        };
        if had.end.is_none() && newest {
            for name in [TRANSFER_FILE, NEXT_PHASE] {
                if !dir.join(name).exists() {
                    return Err(format!(
                        "{name} is missing, and the operation in {ADVANCE_FILE} has not ended"
                    ));
                }
            }
            // It began on this owner's receipt, so one was there.
            let receipts = read_optional_file(&dir.join(RECORDED))?;
            let since = jiff::Timestamp::try_from(briefed).map_err(|error| error.to_string())?;
            if last_record(&receipts).is_none_or(|last| last.when <= since) {
                return Err(format!(
                    "{RECORDED} is missing or damaged: its last line is no receipt of {owner}, and the operation in {ADVANCE_FILE} has not ended"
                ));
            }
        }
    }
    Ok(standing(new.as_ref(), had.as_ref(), live, became))
}

/// What became of the hand-back of the ended operation `end`. The file itself
/// tells while it is there; when it was written since, the receipts and the
/// mark of a refusal do.
fn filed(dir: &Path, end: &End) -> Result<Filed, String> {
    let there = read_optional_file(&dir.join("handback.md"))?;
    if digest(there.as_bytes()) == end.digest {
        return Ok(if is_recorded(dir, &[dir.to_path_buf()])? {
            Filed::Recorded
        } else if refused(dir, end)? {
            Filed::Refused
        } else {
            Filed::There
        });
    }
    let receipts = read_optional_file(&dir.join(RECORDED))?;
    let mut lines = receipts.lines().filter_map(RecordLine::parse);
    Ok(if lines.any(|line| line.digest == end.digest) {
        Filed::Recorded
    } else if refused(dir, end)? {
        Filed::Refused
    } else {
        Filed::Missing
    })
}

/// Whether `record` last refused the hand-back of `end`.
fn refused(dir: &Path, end: &End) -> Result<bool, String> {
    let mark = read_optional_file(&dir.join(REFUSED))?;
    Ok(mark.split('\t').next() == Some(&end.digest))
}

/// What an `advance` that ended left undone: its job, and why.
pub(super) struct Left {
    pub job: String,
    pub why: String,
}

impl Left {
    /// Whether only the end of a session held it, so that the next one goes on with it.
    pub(super) fn by_an_end(&self, step: &str) -> bool {
        let held = |why: &&str| self.why == format!("held {step}: {why}");
        [DRAINS, TRIPPED].iter().any(held)
    }
}

/// What the last `advance` of the due operation of `step` left, once no live
/// job may have it; `None` for an operation that nothing began.
pub(super) fn left_by(dir: &Path, step: &str) -> Result<Option<Left>, String> {
    if live_jobs(dir)
        .0
        .iter()
        .any(|job| job.starts_with("advance"))
    {
        return Ok(None);
    }
    let (owner, _) = newest_owner_of(file_names(dir), dir, step)?;
    let text = read_optional_file(&dir.join(LEFT_FILE))?;
    let cells: Vec<&str> = text.trim_end().splitn(3, '\t').collect();
    if let [of, job, why] = cells[..]
        && of == owner
    {
        return Ok(Some(Left {
            job: job.to_owned(),
            why: why.to_owned(),
        }));
    }
    let had = kept(dir, ADVANCE_FILE, Advance::parse)?;
    Ok(had
        // One that came to its end left nothing: its owner has pushed again since.
        .filter(|had| had.transfer.owner == owner && had.end.is_none())
        .map(|had| Left {
            job: had.job,
            why: CUT_OFF.to_owned(),
        }))
}

/// Keep `why` the `advance` of `job` left work, for [`left_by`].
fn keep_left(dir: &Path, step: &str, job: &str, why: &str) -> Result<(), String> {
    let (owner, _) = newest_owner(dir, step)?;
    let text = format!("{owner}\t{job}\t{}\n", one_line(why));
    write_atomic(&dir.join(LEFT_FILE), &text)
}

/// Each issue step that goes on without an owner, and an `uncertain` line for
/// each whose records can't tell: that step is held.
pub(super) fn operations(
    run: &Run,
    table: &StateTable,
    scripted: &[String],
) -> (BTreeMap<String, Standing>, Vec<(String, String)>) {
    let mut found = BTreeMap::new();
    let mut unsure = Vec::new();
    for step in &table.steps {
        if step.kind != StepKind::Issue || step.state.is_finished() {
            continue;
        }
        let name = &step.name;
        match stands(
            run,
            &run.dir.join("steps").join(name),
            step,
            scripted.contains(name),
        ) {
            Ok(Some(standing)) => {
                found.insert(name.clone(), standing);
            }
            Ok(None) => {}
            Err(why) => {
                let line = format!(
                    "uncertain {name} its operation can't be told: {}",
                    one_line(&why)
                );
                unsure.push((name.clone(), line));
            }
        }
    }
    (found, unsure)
}

/// What the session's watch says of the steps that go on without an owner:
/// `advanced` for each hand-back to record, and `idle` for each operation whose
/// `advance` ended with work left, at once the first time, in a drain too.
/// Else, once in `wake` seconds by [`LAST_IDLE`], what nobody works on: a due
/// operation whose step showed nothing new for as long and that nothing holds,
/// and one whose records can't tell. While the session ends only one that was
/// begun counts, held or not, since the session may wait for nothing else.
///
/// # Errors
/// Fails on a file error.
pub(super) fn watched(run: &Run, now: i64, wake: u64) -> Result<Vec<String>, String> {
    if !run.exists("state.tsv") {
        return Ok(Vec::new());
    }
    let table = run.table()?;
    let (found, unsure) = operations(run, &table, &scripted_steps(run, &table));
    let mut lines: Vec<String> = found
        .iter()
        .filter(|(_, standing)| **standing == Standing::Unrecorded)
        .map(|(step, _)| format!("advanced {step}: run `record --step {step}`"))
        .collect();
    let ends = run.drains() || run.exists("tripped");
    let waiting = run.waiting()?;
    let held = scheduler::held(&table, &waiting);
    let wake = i64::try_from(wake).unwrap_or(600);
    let last: Option<i64> = run.read(LAST_IDLE).trim().parse().ok();
    let woken = last.is_none_or(|time| now - time >= wake);
    let mut idle = Vec::new();
    for (step, _) in found.iter().filter(|(_, at)| **at == Standing::Due) {
        let dir = run.dir.join("steps").join(step);
        let left = left_by(&dir, step)?;
        if let Some(left) = &left {
            let mark = format!("{step} {}\n", left.job);
            if read_optional_file(&dir.join(TOLD_FILE))? != mark {
                write_atomic(&dir.join(TOLD_FILE), &mark)?;
                run.write(LAST_IDLE, &format!("{now}\n"))?;
                lines.push(idle_line(step, &left.job, &left.why));
                continue;
            }
        }
        let quiet = newest_progress(&dir).is_none_or(|time| now - time >= wake);
        let counts = if ends {
            left.is_some()
        } else {
            !held.contains(step.as_str()) && named_step(&table, step).is_ok()
        };
        if woken && quiet && counts {
            idle.push(left.map_or_else(
                || idle_line(step, "-", "nothing took its operation on yet"),
                |left| idle_line(step, &left.job, &left.why),
            ));
        }
    }
    if lines.is_empty() && woken {
        lines = unsure.into_iter().map(|(_, line)| line).collect();
        lines.extend(idle);
        if !lines.is_empty() {
            run.write(LAST_IDLE, &format!("{now}\n"))?;
        }
    }
    Ok(lines)
}

fn idle_line(step: &str, job: &str, why: &str) -> String {
    format!("idle {step} {job}: {why}: run `next`")
}

/// Refuse an owner for a step that goes on without one.
///
/// # Errors
/// Names the operation that holds the step, or the record that can't tell.
pub(super) fn refuse_owner(run: &Run, step: &Step) -> Result<(), String> {
    let name = &step.name;
    if step.kind != StepKind::Issue {
        return Ok(());
    }
    let dir = run.dir.join("steps").join(name);
    let holder = read_optional_file(&dir.join(super::scripted::SCRIPT_LOCK))?;
    let way_on = format!("or set it aside with `advance --step {name} --drop <why>`");
    match stands(run, &dir, step, super::locks::held(&holder)) {
        Ok(None) => Ok(()),
        Ok(Some(Standing::Unrecorded)) => Err(format!(
            "step {name} has a hand-back of its `advance` to record first: `record --step {name}`"
        )),
        Ok(Some(_)) => Err(format!(
            "step {name} goes on without an owner: run `advance --step {name}`, {way_on}"
        )),
        Err(why) => Err(format!("step {name}: {why}: put it right, {way_on}")),
    }
}

/// `step`, once an agent of `role` may be briefed for it: [`refuse_owner`]
/// for an owner.
pub(super) fn ownable<'a>(run: &Run, step: &'a Step, role: Role) -> Result<&'a Step, String> {
    if role == Role::Owner {
        refuse_owner(run, step)?;
    }
    Ok(step)
}

/// The jobs of the step that may still run, by name.
pub(super) fn live_jobs(dir: &Path) -> (Vec<String>, Option<String>) {
    let (jobs, unread) = entries_left_under(dir, &bindings::bgjob_registry_root());
    (jobs.into_iter().map(|job| job.step).collect(), unread)
}

/// The long check that an ended turn left to go on in the step directory `dir`.
pub(super) fn long_check(dir: &Path) -> Option<String> {
    let (jobs, _) = entries_left_under(dir, &bindings::bgjob_registry_root());
    jobs.into_iter().find(goes_on).map(|job| job.step)
}

/// `transfer`: the owner's record of its completed push, or `keep` where its
/// context is still small enough to go on.
pub fn transfer(args: &TransferArgs) -> Verb {
    let (run, context) = round_files::protocol_two(&args.run, &args.step, &args.prs)?;
    let (step, dir) = (&args.step, &context.dir);
    let table = run.table()?;
    let row = named_step(&table, step)?;
    if row.kind != StepKind::Issue || !matches!(row.state, StepState::Doing | StepState::Review) {
        return Err(format!("step {step} is no issue step under way"));
    }
    if args.prs.len() != args.heads.len() {
        return Err("give one head for each PR".to_owned());
    }
    if let Some(left) = row.mr.iter().find(|pr| !args.prs.contains(pr)) {
        return Err(format!("--prs leaves out {left}, which the state lists"));
    }
    if !round_files::review_rounds(&context)?.is_empty() {
        return Err(format!(
            "a review of step {step} ran already: go on with it"
        ));
    }
    let (mut jobs, unread) = live_jobs(dir);
    if let Some(why) = unread {
        return Err(format!("the step's jobs can't be read: {why}"));
    }
    // The owner may run this in a job of its own (#10646).
    let own = own_job(dir);
    jobs.retain(|job| *job != own);
    if !jobs.is_empty() {
        return Err(format!("end these jobs first: {}", jobs.join(", ")));
    }
    if let Some(round) = open_fixers(dir, step)?.first() {
        return Err(format!("the fixer of round {round} may still run"));
    }
    if !args.add.is_empty() {
        let pins = reviewers::read_pins(reviewers_setting(bindings::env))?;
        step_panel::reviewers(&args.add, &pins)?;
    }
    // Without the loop's records nothing proves that this owner ended.
    if loop_of(&run).is_none() {
        return Ok(Outcome::ok(vec!["keep: the run is no loop's".to_owned()]));
    }
    let text = read_file(&args.file)?;
    let targets = with_forge(&run.epic(), async |forge, _| {
        let (changes, _) = reviewing::current(forge, &args.prs).await?;
        let files = round_inputs::trusted(dir)?;
        let mut targets = Vec::new();
        for (change, head) in changes.iter().zip(&args.heads) {
            let pr = &change.reference;
            if let Some(why) = round_inputs::foreign(forge, &run, step, dir, &files, change).await?
            {
                return Err(why);
            }
            if change.state != ChangeState::Open || change.head != *head {
                return Err(format!("{pr} is not open at {head}: push first"));
            }
            targets.push(change.base.clone());
        }
        Ok(targets)
    })?;
    let (owner, _) = newest_owner(dir, step)?;
    let prs = (args.prs.iter().zip(&args.heads).zip(targets))
        .map(|((pr, head), target)| (pr.clone(), head.clone(), target))
        .collect();
    let name = run.dir.file_name().unwrap_or_default().to_string_lossy();
    let made = Transfer::new(
        (&name, step, &owner),
        prs,
        args.add.clone(),
        &note_words(dir, &table, row)?,
        &text,
    )?;
    if !protocol::replaces_by_context(run.protocol()?) {
        keep_transfer(dir, &made)?;
        return Ok(Outcome::ok(vec![
            "transfer: hand back `more` with `next: first review`, and end your turn".to_owned(),
        ]));
    }
    // Unread or small, the owner goes on: that is the route that always works.
    let reading = match owner_context(&run, step, args.transcripts.as_deref()) {
        Ok(reading) => reading,
        Err(why) => return Ok(Outcome::ok(vec![format!("keep context unread: {why}")])),
    };
    let tokens = reading.tokens;
    if reading.tier == Tier::GoOn {
        return Ok(Outcome::ok(vec![format!(
            "keep {tokens}: go on with `ci-wait` and `review-first` yourself"
        )]));
    }
    write_record(dir, TRANSFER_FILE, &made)?;
    Ok(Outcome::ok(vec![format!(
        "transfer {tokens}: hand back `more` with `next: first review`"
    )]))
}

fn write_record(dir: &Path, name: &str, record: &impl serde::Serialize) -> Result<(), String> {
    let text = serde_json::to_string_pretty(record).map_err(|error| error.to_string())?;
    write_atomic(&dir.join(name), &format!("{text}\n"))
}

/// The agents that may still act on a step, by name.
type Acting<'a> = &'a dyn Fn(&Run, &str) -> Result<Vec<String>, String>;

/// What an operation asks of the machine, a test's own in a test.
pub(super) struct Ports<'a> {
    pub root: Option<&'a str>,
    pub effects: &'a Effects<'a>,
    pub acting: Acting<'a>,
}

pub fn advance(args: &AdvanceArgs) -> Verb {
    let root = std::env::var("CLAUDE_PLUGIN_ROOT").ok();
    let ports = Ports {
        root: root.as_deref(),
        effects: &EFFECTS,
        acting: &may_act,
    };
    advance_at(args, &ports)
}

/// One operation under way.
struct Operation<'a> {
    run: &'a Run,
    dir: &'a Path,
    ports: &'a Ports<'a>,
    kept: Advance,
}

/// `advance` with the machine's `ports`.
///
/// # Errors
/// Refuses a step with nothing to go on with, and names a record that is
/// damaged or can't be written. What was begun is gone on with by the same call.
pub(super) fn advance_at(args: &AdvanceArgs, ports: &Ports<'_>) -> Verb {
    let (run, context) = round_files::protocol_two(&args.run, &args.step, &[])?;
    let (step, dir) = (&args.step, &context.dir);
    let Some(_claim) = claim_script(&run, step)? else {
        return Ok(held(step, "another call of the step runs"));
    };
    if let Some(why) = &args.drop {
        return set_aside(&run, step, dir, why);
    }
    let table = run.table()?;
    let row = named_step(&table, step)?;
    match stands(&run, dir, row, false)? {
        None => return Err(format!("step {step} has no transfer to go on with")),
        Some(Standing::Unrecorded) => return Ok(advanced(step)),
        Some(Standing::Due | Standing::Live) => {}
    }
    // What an earlier job left is this one's now, from before any wait.
    keep_left(dir, step, &args.job, CUT_OFF)?;
    remove_file_if_present(&dir.join(TOLD_FILE))?;
    let done = go_on(args, ports, (&run, &context), row);
    let why = match &done {
        Ok(outcome) if outcome.code == 0 => {
            remove_file_if_present(&dir.join(LEFT_FILE))?;
            return done;
        }
        Ok(outcome) => outcome.lines.join("; "),
        Err(why) => why.clone(),
    };
    match keep_left(dir, step, &args.job, &why) {
        Ok(()) => done,
        Err(also) => Err(format!("{why}; {also}")),
    }
}

/// [`advance_at`] for the call that has the step, whose operation is due.
fn go_on(
    args: &AdvanceArgs,
    ports: &Ports<'_>,
    (run, context): (&Run, &Context),
    row: &Step,
) -> Verb {
    let (step, dir) = (&args.step, &context.dir);
    let new = due(run, dir, row)?;
    let had = kept(dir, ADVANCE_FILE, Advance::parse)?
        .filter(|had| new.as_ref().is_none_or(|new| *new == had.transfer));
    if let Some(end) = had.as_ref().and_then(|had| had.end.as_ref()) {
        asks_operator(run, step, end)?;
        return file(step, dir, end);
    }
    if let Some(why) = holds(run, step, dir)? {
        return Ok(held(step, &why));
    }
    let left = with_forge(&run.epic(), async |_, pace| {
        let start = pace.now();
        loop {
            let left = (ports.acting)(run, step)?;
            if left.is_empty() || pace.now() - start >= END_SECONDS {
                return Ok(left);
            }
            pace.sleep(END_POLL_SECONDS).await;
        }
    })?;
    if !left.is_empty() {
        return Ok(held(step, &format!("may still act: {}", left.join("; "))));
    }
    // The wait took time.
    if let Some(why) = holds(run, step, dir)? {
        return Ok(held(step, &why));
    }
    let mut kept = match (had, new) {
        (Some(had), _) => had,
        (None, Some(new)) => {
            let id = format!("{}-{}", utc_now(), std::process::id());
            Advance::new(id, args.job.clone(), new)
        }
        (None, None) => return Err(format!("step {step} has no transfer to go on with")),
    };
    kept.job.clone_from(&args.job);
    let mut operation = Operation {
        run,
        dir,
        ports,
        kept,
    };
    // Kept before any work, so that a cut leaves the operation to be found.
    operation.keep()?;
    operation.note("goes on without an owner")?;
    let halt = if protocol::keeps_owner(run.protocol()?) {
        operation.beside()?
    } else if let Some(halt) = operation.pipeline()? {
        halt
    } else {
        operation.kept.phase = Part::Review;
        operation.keep()?;
        Halt::Ends(operation.review()?)
    };
    let ending = match halt {
        Halt::Held(why) => return Ok(held(step, &why)),
        Halt::Ends(ending) => ending,
    };
    let rounds = round_files::review_rounds(context)?.len();
    let transfer = &operation.kept.transfer;
    let rest = if protocol::keeps_owner(run.protocol()?) {
        super::one_owner::rest(run, step)?
    } else {
        Some(transfer.left())
    };
    let mut text = handback(transfer, &ending, rounds, rest.as_deref())?;
    if protocol::names_requests(run.protocol()?) {
        text = short::of(&format!("{step}:{}", operation.kept.id), &text)?;
    }
    let end = End {
        digest: digest(text.as_bytes()),
        handback: text,
    };
    operation.kept.end = Some(end.clone());
    operation.keep()?;
    operation.note("ended")?;
    asks_operator(run, step, &end)?;
    file(step, dir, &end)
}

/// Once `end` is kept: what of the review of `step` it asks the operator about.
fn asks_operator(run: &Run, step: &str, end: &End) -> Result<(), String> {
    if !protocol::keeps_owner(run.protocol()?) {
        return Ok(());
    }
    child_panel::asked_operator(run, step, &end.handback)
}

/// Keep `made` for the operation. The same push handed over again is one of its own.
fn keep_transfer(dir: &Path, made: &Transfer) -> Result<(), String> {
    let had = kept(dir, ADVANCE_FILE, Advance::parse)?;
    if had.is_some_and(|had| had.end.is_some() && had.transfer == *made) {
        aside(dir, ADVANCE_FILE, &free(dir, "advance-ended", ".json")?)?;
    }
    write_record(dir, TRANSFER_FILE, made)
}

/// The first wait for the CI of `pr` at `head`.
fn ci_words(run: &Run, step: &str, (pr, head): (&str, &str)) -> CiWaitArgs {
    CiWaitArgs {
        run: run.dir.clone(),
        pr: pr.to_owned(),
        head: head.to_owned(),
        start: false,
        ended: false,
        step: Some(step.to_owned()),
    }
}

/// The wait that is due after that of `words`, which ended red with a job that still
/// ran: it may fail too, and one round has them all.
fn to_the_end(words: &CiWaitArgs, waited: &Result<CiResult, CiStop>) -> Option<CiWaitArgs> {
    let result = waited.as_ref().ok()?;
    let runs = |line: &String| line.starts_with("running ");
    (result.verdict == CiVerdict::Red && result.lines.iter().any(runs)).then(|| CiWaitArgs {
        run: words.run.clone(),
        pr: words.pr.clone(),
        head: words.head.clone(),
        start: false,
        ended: true,
        step: None,
    })
}

fn held(step: &str, why: &str) -> Outcome {
    Outcome::with_code(vec![format!("held {step}: {}", one_line(why))], HELD_EXIT)
}

fn advanced(step: &str) -> Outcome {
    Outcome::ok(vec![format!(
        "advanced {step}: run `record --step {step}`, as for an owner's hand-back"
    )])
}

/// Why nothing is written over a hand-back that no record read: a late owner's.
const HANDBACK_CHANGED: &str = "its handback.md changed after its record";

/// Why the step may start nothing now.
fn holds(run: &Run, step: &str, dir: &Path) -> Result<Option<String>, String> {
    if run.drains() {
        return Ok(Some(DRAINS.to_owned()));
    }
    if run.exists("tripped") {
        return Ok(Some(TRIPPED.to_owned()));
    }
    let (table, waiting) = (run.table()?, run.waiting()?);
    if scheduler::held(&table, &waiting).contains(step) {
        return Ok(Some("a waiting row holds it".to_owned()));
    }
    if dir.join(UNSTOPPED).exists() {
        return Ok(Some(format!(
            "its owner's jobs may still run: run `stop-jobs --step {step}`"
        )));
    }
    let there = dir.join("handback.md").exists();
    Ok((there && !is_recorded(dir, &[dir.to_path_buf()])?).then(|| HANDBACK_CHANGED.to_owned()))
}

/// The first of `<stem>-<k><end>` that is not in `dir`.
fn free(dir: &Path, stem: &str, end: &str) -> Result<String, String> {
    let names = all_file_names(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    (1..=u32::MAX)
        .map(|k| format!("{stem}-{k}{end}"))
        .find(|name| !names.contains(name))
        .ok_or_else(|| format!("{} has no free name for {stem}", dir.display()))
}

fn aside(dir: &Path, name: &str, to: &str) -> Result<(), String> {
    fs::rename(dir.join(name), dir.join(to)).map_err(|error| format!("{name}: {error}"))
}

/// Write the hand-back of `end`, unless one that no record read is there: once
/// that is moved aside, the next call writes it.
fn file(step: &str, dir: &Path, end: &End) -> Verb {
    if dir.join("handback.md").exists() {
        let (_, bytes, _) = read_handback(dir)?;
        if digest(&bytes) != end.digest && !is_recorded(dir, &[dir.to_path_buf()])? {
            return Ok(held(step, HANDBACK_CHANGED));
        }
    }
    write_atomic(&dir.join("handback.md"), &end.handback)?;
    Ok(advanced(step))
}

/// Whether the ended operation of the step directory `dir` wrote the hand-back
/// `text`, whose digest it keeps.
///
/// # Errors
/// Names the operation's file when it can't be read.
pub(super) fn wrote(dir: &Path, text: &str) -> Result<bool, String> {
    let kept = kept(dir, ADVANCE_FILE, Advance::parse)?;
    let end = kept.and_then(|kept| kept.end);
    Ok(end.is_some_and(|end| end.digest == digest(text.as_bytes())))
}

/// `advance --drop`: the ordinary route again, with the records kept aside.
fn set_aside(run: &Run, step: &str, dir: &Path, why: &str) -> Verb {
    let mut lines = Vec::new();
    for (name, stem) in [(ADVANCE_FILE, "advance"), (TRANSFER_FILE, "transfer")] {
        if dir.join(name).exists() {
            let to = free(dir, &format!("{stem}-dropped"), ".json")?;
            aside(dir, name, &to)?;
            lines.push(format!("dropped {name} {to}"));
        }
    }
    if lines.is_empty() {
        return Err(format!("step {step} has no operation to set aside"));
    }
    let text = format!("advance dropped: {}", one_line(why));
    run.log(step, &waiting::log_line(&utc_now(), "note", &text))?;
    Ok(Outcome::ok(lines))
}

/// Why an operation stops before its review.
enum Halt {
    /// Something holds it, and it is kept as it is.
    Held(String),
    Ends(Ending),
}

/// How the reason begins where words of the step's note changed.
const NOTE_CHANGED: &str = "the step's note changed since the owner's push";

/// What others than larch wrote in the note of `row` of `table`, whose directory is
/// `dir`, as its owner is told it.
pub(super) fn note_words(dir: &Path, table: &StateTable, row: &Step) -> Result<String, String> {
    let left = read_optional_file(&dir.join(LEFT_TSV))?;
    Ok(told(table, row, &words_of(table, row, &left)).into_owned())
}

/// An owner that starts at the first review, told why.
fn again(why: &str) -> Ending {
    Ending::More(format!("first review: {}", one_line(why)))
}

/// The operator's question in `why`, about a post that nobody knows the end of:
/// alone, or after the `blocked`, the `pending` and the names that a command puts before it.
pub(super) fn asked(why: &str) -> Option<Ending> {
    let why = why.strip_prefix(child_panel::BLOCKED).unwrap_or(why);
    let from = if why.starts_with("pending ") || why.starts_with(posting::PENDING) {
        why.find("Whether ")?
    } else {
        0
    };
    let question = &why[from..];
    posting::asks(question).then(|| Ending::Escalate(format!("question {question}")))
}

impl Operation<'_> {
    fn keep(&self) -> Result<(), String> {
        write_record(self.dir, ADVANCE_FILE, &self.kept)
    }

    fn note(&self, what: &str) -> Result<(), String> {
        let text = format!("advance {} {what}", self.kept.id);
        let step = &self.kept.transfer.step;
        self.run
            .log(step, &waiting::log_line(&utc_now(), "note", &text))
    }

    /// Why the PRs are no longer what the owner transferred.
    fn moved(&self) -> Result<Option<String>, String> {
        let made = &self.kept.transfer;
        let (changes, _) = with_forge(&self.run.epic(), async |forge, _| {
            reviewing::current(forge, &made.prs).await
        })?;
        let mut each = made.open();
        Ok(each.find_map(|(pr, head, target)| {
            let change = changes.iter().find(|it| it.reference == *pr)?;
            let now =
                change.state == ChangeState::Open && change.head == *head && change.base == *target;
            (!now).then(|| {
                format!(
                    "{} is no longer open at {head} on {target}, as its owner left it",
                    change.reference
                )
            })
        }))
    }

    /// The ending when the words of the step's note, which the session puts a new
    /// rule in, are no longer what they were at the push: what that asks for is an
    /// owner's to judge. Larch's own records there are nobody's to answer.
    fn ruled(&self) -> Result<Option<Ending>, String> {
        let made = &self.kept.transfer;
        let table = self.run.table()?;
        let now = note_words(self.dir, &table, named_step(&table, &made.step)?)?;
        let told = |what| again(&format!("{NOTE_CHANGED}: {what}"));
        Ok(made.changed(&now).map(told))
    }

    /// What stops the operation after a wait, before anything is written.
    fn stopped(&self) -> Result<Option<Halt>, String> {
        if let Some(why) = holds(self.run, &self.kept.transfer.step, self.dir)? {
            return Ok(Some(Halt::Held(why)));
        }
        Ok(self.ruled()?.map(Halt::Ends))
    }

    /// The CI of each PR at its own head: `None` when all may be reviewed.
    fn pipeline(&mut self) -> Result<Option<Halt>, String> {
        let ends = |why: &str| Ok(Some(Halt::Ends(again(why))));
        if let Some(ending) = self.ruled()? {
            return Ok(Some(Halt::Ends(ending)));
        }
        if let Some(why) = self.moved()? {
            return ends(&why);
        }
        let made = &self.kept.transfer;
        let pairs: Vec<_> = (made.prs.iter().cloned())
            .zip(made.heads.iter().cloned())
            .collect();
        for (pr, head) in pairs {
            let words = ci_words(self.run, &self.kept.transfer.step, (&pr, &head));
            let mut waited = ci_wait_at(&words)?;
            if let Some(words) = to_the_end(&words, &waited) {
                if let Some(halt) = self.stopped()? {
                    return Ok(Some(halt));
                }
                waited = ci_wait_at(&words)?;
            }
            if let Some(halt) = self.stopped()? {
                return Ok(Some(halt));
            }
            let result = match waited {
                Ok(result) => result,
                Err(stop) => return ends(&stop.why),
            };
            if let Some(ending) = self.told(&pr, &result)? {
                return Ok(Some(Halt::Ends(ending)));
            }
        }
        // The waits took time: a review is of what the owner left.
        let moved = self.moved()?;
        if let Some(halt) = self.stopped()? {
            return Ok(Some(halt));
        }
        moved.map_or(Ok(None), |why| ends(&why))
    }

    /// What a CI wait on `pr` that ended in `result` leads to.
    fn told(&mut self, pr: &str, result: &CiResult) -> Result<Option<Ending>, String> {
        Ok(match result.verdict {
            CiVerdict::Green | CiVerdict::None => {
                // One gone on with has those of its first wait already.
                for line in result.lines.iter().filter(|line| line.starts_with("slow ")) {
                    if !self.kept.slow.contains(line) {
                        self.kept.slow.push(line.clone());
                    }
                }
                self.keep()?;
                None
            }
            CiVerdict::Manual => Some(again(&result.lines.join(" "))),
            CiVerdict::Conflict => {
                let round = self.round("")?;
                Some(Ending::More(format!(
                    "round {round} fix: {pr} conflicts with its target: run merge-target for round {round}"
                )))
            }
            CiVerdict::Red => match checks::red(&result.lines.join("\n"))? {
                checks::Red::Infra(url) => Some(Ending::Escalate(format!("infra {url}"))),
                checks::Red::Findings { text, .. } => {
                    let round = self.round(&text)?;
                    let name = format!("findings-{round}.md");
                    write_atomic(&self.dir.join(&name), &text)?;
                    Some(self.post(round, &name))
                }
            },
        })
    }

    /// The step's one owner owes the repair of `round`, of a PR at `head`.
    fn owe(&self, cause: Cause, round: u32, head: &str) -> Result<(), String> {
        let findings = self.dir.join(format!("findings-{round}.md"));
        let due = Due {
            head: Some(head.to_owned()),
            ..Due::new(cause, vec![findings.display().to_string()])
        };
        one_owner::owe(self.dir, &due)
    }

    /// The round of a red or a conflict, taken once whatever is cut.
    fn round(&mut self, findings: &str) -> Result<u32, String> {
        let (run, step) = (self.run, self.kept.transfer.step.clone());
        let own = [digest(findings.as_bytes())];
        let had = self.kept.round;
        let (dir, kept) = (self.dir, &mut self.kept);
        round_files::reserve_kept(run, &step, had, &own, |number| {
            kept.round = Some(number);
            write_record(dir, ADVANCE_FILE, kept)
        })
    }

    /// Post the findings of `round`, then the fix is an owner's.
    fn post(&self, round: u32, file: &str) -> Ending {
        let made = &self.kept.transfer;
        // The file of a step that repairs a private finding stays here, and its owner
        // reads it here.
        match self.stays_here() {
            Ok(true) => return Ending::More(format!("round {round} fix")),
            Ok(false) => {}
            Err(why) => return asked(&why).unwrap_or_else(|| unposted(round, file, &why)),
        }
        let posted = round_files::round_post(&RoundPostArgs {
            run: self.run.dir.clone(),
            step: made.step.clone(),
            file: file.to_owned(),
            what: None,
            pr: made.prs.first().cloned(),
            answered: None,
            comment: None,
            again: false,
        });
        match posted {
            Ok(outcome) if outcome.code == 0 => Ending::More(format!("round {round} fix")),
            Ok(outcome) => {
                let last = outcome.lines.last().map_or("", String::as_str);
                let whole = || unposted(round, file, &outcome.lines.join(" "));
                asked(last).unwrap_or_else(whole)
            }
            Err(why) => asked(&why).unwrap_or_else(|| unposted(round, file, &why)),
        }
    }

    fn stays_here(&self) -> Result<bool, String> {
        let (table, epic) = (self.run.table()?, self.run.epic());
        let step = named_step(&table, &self.kept.transfer.step)?;
        with_forge(&epic, async |forge, _| {
            is_kept_private(forge, (&epic, Some(self.run)), (&table, step)).await
        })
    }

    /// The first review, by the same command an owner runs.
    fn review(&self) -> Result<Ending, String> {
        let made = &self.kept.transfer;
        let slow = self.kept.slow.join("\n");
        let context_file = if slow.is_empty() {
            None
        } else {
            let path = self.dir.join(SLOW_FILE);
            write_atomic(&path, &format!("{slow}\n"))?;
            Some(path)
        };
        let call = |in_job| {
            review_first_at(
                &ReviewFirstArgs {
                    run: self.run.dir.clone(),
                    step: made.step.clone(),
                    prs: made.prs.clone(),
                    add: made.add.clone(),
                    context_file: context_file.clone(),
                    spent: Vec::new(),
                    clone: Vec::new(),
                    pr_text: Vec::new(),
                    target: Vec::new(),
                    request: None,
                    answer: None,
                    in_job,
                },
                self.ports.root,
                self.ports.effects,
            )
        };
        // The first call makes the review here; the second, which starts no
        // job once all is collected, settles it.
        let outcome = match call(true) {
            Ok(outcome) if outcome.code == 0 => {
                if let Some(ending) = self.ruled()? {
                    return Ok(ending);
                }
                call(false)
            }
            ended => ended,
        };
        Ok(match outcome {
            Ok(outcome) => reviewed(&outcome),
            Err(why) => asked(&why).unwrap_or_else(|| again(&why)),
        })
    }
}

fn unposted(round: u32, file: &str, why: &str) -> Ending {
    Ending::More(format!(
        "round {round} fix: {file} is not posted yet, so post it first: {}",
        one_line(why)
    ))
}

/// What the lines of `review-first` lead to. Findings are among them, so only
/// the places are read where the command puts its own last lines.
fn reviewed(outcome: &Outcome) -> Ending {
    let lines = &outcome.lines;
    let last = lines.last().map_or("", String::as_str);
    if outcome.code == 0 && last.starts_with("next ") {
        let from = lines.iter().rposition(|line| line.starts_with("agreed "));
        let of = lines[from.unwrap_or(lines.len())..].iter();
        return Ending::Agreed(
            of.filter(|line| line.starts_with("handback "))
                .cloned()
                .collect(),
        );
    }
    let before = lines
        .len()
        .checked_sub(2)
        .map_or("", |at| lines[at].as_str());
    let triage = before
        .strip_prefix("triage ")
        .and_then(|rest| rest.split_once(':'))
        .and_then(|(round, _)| round.parse::<u32>().ok());
    if let Some(round) = triage.filter(|_| outcome.code == 0) {
        return Ending::More(format!("round {round} triage"));
    }
    // Whether such a call was spent is a judgment, so an owner makes it.
    if outcome.code == UNCERTAIN_EXIT {
        let calls: Vec<&str> = (lines.iter().map(String::as_str))
            .filter(|line| line.starts_with("uncertain "))
            .collect();
        return again(&calls.join("; "));
    }
    if outcome.code != 0 && last.starts_with("unanswered ") {
        return Ending::Escalate(format!("stuck no-reviewer {last}"));
    }
    if outcome.code != 0 && last.starts_with("infrastructure: account") {
        return Ending::Escalate(format!("infra {last}"));
    }
    asked(last).unwrap_or_else(|| again(last))
}

/// `view`: the step as its records have it, for a successor. It passes no
/// gate, and names each record it can't read.
pub fn view(args: &StepOnlyArgs) -> Verb {
    let (run, context) = round_files::protocol_two(&args.run, &args.step, &[])?;
    let (step, dir) = (&args.step, &context.dir);
    let table = run.table()?;
    let row = named_step(&table, step)?;
    let mut lines = vec![format!("step {step} {}", row.state)];
    let mut unread = Vec::new();
    match kept(dir, NEXT_PHASE, NextPhase::parse_file) {
        Ok(Some(_)) => {
            let text = one_line(&read_file(&dir.join(NEXT_PHASE))?);
            if gone_by(dir)? {
                unread.push(format!(
                    "contradictory {NEXT_PHASE}: `{text}` is from before a later owner, who left no hand-back"
                ));
            } else {
                lines.push(format!("next {text}"));
            }
        }
        Ok(None) => unread.push("missing next-phase: no hand-back says what is left".to_owned()),
        Err(why) => unread.push(format!("damaged {why}")),
    }
    let made = kept(dir, TRANSFER_FILE, Transfer::parse).unwrap_or_else(|why| {
        unread.push(format!("damaged {why}"));
        None
    });
    for (at, pr) in row.mr.iter().enumerate() {
        let head = row.head.get(at).map_or("-", String::as_str);
        lines.push(format!("pr {pr} {head}"));
    }
    if row.mr.is_empty() {
        lines.push("pr none in the state: look on the forge".to_owned());
    }
    let log = read_optional_file(&dir.join("log.md"))?;
    let noted = |mark: &str| {
        let found = log.lines().rev().find_map(|line| line.split_once(mark));
        found.map(|(_, text)| text.trim().to_owned())
    };
    match noted(" note: clone ") {
        Some(clone) if Path::new(&clone).is_dir() => lines.push(format!("clone {clone}")),
        Some(clone) => unread.push(format!("missing the clone {clone}, which log.md names")),
        None => unread.push("missing a clone: log.md names none".to_owned()),
    }
    if let Some(pipeline) = noted(" pipeline: ") {
        lines.push(format!("pipeline {pipeline}"));
    }
    match stands(&run, dir, row, false) {
        Ok(Some(at)) => lines.push(format!("operation {at:?}").to_lowercase()),
        Ok(None) => {}
        Err(why) => unread.push(format!("uncertain the operation: {why}")),
    }
    let (jobs, unseen) = live_jobs(dir);
    lines.extend(jobs.iter().map(|job| format!("job {job} may still run")));
    unread.extend(unseen.map(|why| format!("uncertain the step's jobs: {why}")));
    for round in open_fixers(dir, step)? {
        lines.push(format!("fixer {step} fix {round} may run"));
    }
    match round_line(dir) {
        Ok(line) => lines.extend(line),
        Err(why) => unread.push(format!("damaged the round files: {why}")),
    }
    match posting::unposted(dir) {
        Ok(files) => lines.extend(files.iter().map(|file| format!("unposted {file}"))),
        Err(why) => unread.push(format!("damaged the record of posts: {why}")),
    }
    match check_lines(dir, &log) {
        Ok(checks) => lines.extend(checks),
        Err(why) => unread.push(format!("damaged the record of checks: {why}")),
    }
    if let Some(made) = made {
        if !made.is_of(step, &made.owner, &row.mr, &row.head) {
            unread.push(format!(
                "contradictory {TRANSFER_FILE}: it is of other PRs or heads than the state's"
            ));
        }
        lines.push(format!(
            "evidence {} of {}",
            dir.join(TRANSFER_FILE).display(),
            made.owner
        ));
    }
    lines.extend(evidence_lines(dir));
    if !unread.is_empty() {
        lines.extend(unread);
        lines.push(format!(
            "read {} for what is named above",
            dir.join("log.md").display()
        ));
    }
    Ok(Outcome::ok(lines))
}

/// The checks of the step whose last run failed or never ended, by their
/// launch records. Only a check with no record is told by its last note in
/// `log`, which is no verdict.
fn check_lines(dir: &Path, log: &str) -> Result<Vec<String>, String> {
    let recorded = last_of_each(&dir.join("checks"))?;
    let mut noted = BTreeMap::new();
    for line in log.lines() {
        if let Some((name, end)) = line
            .split_once(" note: ran ")
            .and_then(|(_, text)| text.split_once(": "))
            && !recorded.iter().any(|(check, _)| check == name)
        {
            noted.insert(name, end);
        }
    }
    let noted = noted
        .into_iter()
        .map(|(name, end)| format!("noted {name}: {end}"));
    let open = recorded.iter().filter_map(|(_, open)| open.clone());
    Ok(open.chain(noted).collect())
}

/// Whether an owner before the newest was started after the hand-back that
/// `next-phase` is from, so that its phase is gone by. The newest is the one
/// that the phase was given to.
fn gone_by(dir: &Path) -> Result<bool, String> {
    let path = dir.join(NEXT_PHASE);
    let written = modified(&path).ok_or_else(|| format!("{}: no time", path.display()))?;
    let names = file_names(dir);
    let mut briefs: Vec<(u32, &str)> = names
        .iter()
        .filter_map(|name| owner_brief_number(name).map(|n| (n, name.as_str())))
        .collect();
    briefs.sort_unstable();
    briefs.pop();
    Ok(!outlives(dir, written, &briefs))
}

/// The newest round and its files; `None` before the first.
fn round_line(dir: &Path) -> Result<Option<String>, String> {
    let mut names = round_files::names_in(dir)?;
    let Some(round) = names.iter().filter_map(|name| round_of_any(name)).max() else {
        return Ok(None);
    };
    names.retain(|name| round_of_any(name) == Some(round));
    Ok(Some(format!("round {round}: {}", names.join(" "))))
}

/// The step's own files that say how its work went, `log.md` last.
fn evidence_lines(dir: &Path) -> Vec<String> {
    let stems = [
        "findings-",
        "triage-",
        "answers-",
        "decisions-",
        "fixer-",
        "pr-draft",
    ];
    let mut names = file_names(dir);
    names.retain(|name| stems.iter().any(|stem| name.starts_with(stem)));
    names.sort();
    names.push("log.md".to_owned());
    names
        .iter()
        .map(|name| format!("evidence {}", dir.join(name).display()))
        .collect()
}
