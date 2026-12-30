//! A step that goes on without its owner (#9828): where its operation stands,
//! by the records in its directory.

use super::{
    AdvanceArgs, CiWaitArgs, Outcome, ReviewFirstArgs, RoundPostArgs, Run, StepOnlyArgs,
    TransferArgs, Verb, all_file_names,
    binding::with_forge,
    bindings, file_names,
    landing::{CiResult, ci_wait_at},
    named_step, posting, read_file, read_optional_file,
    recording::{RECORDED, UNRECORDED, UNSTOPPED, is_recorded, read_handback},
    recovering::{loop_of, may_act},
    replying::{newest_owner, newest_owner_of, open_fixers},
    review_first::{
        dispatch::{EFFECTS, Effects},
        review_first_at,
    },
    reviewers, reviewing, round_files, round_inputs,
    scripted::claim_script,
    steps::{HANDBACK_RECORDED, scripted_steps},
    watching::{newest_progress, owner_context},
    write_atomic,
};
use crate::bgjob_commands::entries_left_under;
use larch_core::implement_epic::{
    advance::{
        ADVANCE_FILE, Advance, End, Ending, Filed, Phase as Part, Standing, TRANSFER_FILE,
        Transfer, handback, standing,
    },
    brief::{NextPhase, Phase, Role},
    checks,
    ci::CiVerdict,
    forge::ChangeState,
    handback::recording::{RecordLine, digest},
    scheduler,
    settings::reviewers_setting,
    step_panel,
    table::{StateTable, Step, StepKind, StepState, one_line},
    timeline::Tier,
    utc_now, waiting,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

/// Exit status of an operation that something holds: it goes on later.
const HELD_EXIT: u8 = 8;
/// How long one call waits for the owner's Agent call to end, and how often it
/// looks.
const END_SECONDS: i64 = 600;
const END_POLL_SECONDS: u64 = 15;

/// The record `name` of the step, `None` without one.
fn kept<T>(
    dir: &Path,
    name: &str,
    parse: impl Fn(&str) -> Result<T, String>,
) -> Result<Option<T>, String> {
    let text = read_optional_file(&dir.join(name))?;
    if text.is_empty() {
        return Ok(None);
    }
    parse(&text)
        .map(Some)
        .map_err(|why| format!("{name}: {why}"))
}

/// The transfer that the step's recorded hand-back leaves to be gone on with:
/// its newest owner's, of the PRs and heads the state has. `None` for an
/// ordinary hand-back, a push since, or an owner briefed since.
fn due(dir: &Path, step: &Step) -> Result<Option<Transfer>, String> {
    if !matches!(step.state, StepState::Doing | StepState::Review)
        || !dir.join(HANDBACK_RECORDED).exists()
        || dir.join(UNRECORDED).exists()
    {
        return Ok(None);
    }
    let phase = kept(dir, "next-phase", NextPhase::parse_file)?;
    if phase.is_none_or(|next| next.phase != Phase::FirstReview) {
        return Ok(None);
    }
    let Some(transfer) = kept(dir, TRANSFER_FILE, Transfer::parse)? else {
        return Ok(None);
    };
    let (owner, _) = newest_owner_of(file_names(dir), dir, &step.name)?;
    let of = transfer.is_of(&step.name, &owner, &step.mr, &step.head);
    Ok(of.then_some(transfer))
}

/// Where the operation of `step` stands; `live` says a live process has it.
///
/// # Errors
/// Names a record that is damaged, which never reads as nothing outstanding.
fn stands(dir: &Path, step: &Step, live: bool) -> Result<Option<Standing>, String> {
    let had = kept(dir, ADVANCE_FILE, Advance::parse)?;
    let end = had.as_ref().and_then(|had| had.end.as_ref());
    let filed = end.map_or(Ok(Filed::Missing), |end| filed(dir, end))?;
    Ok(standing(
        due(dir, step)?.as_ref(),
        had.as_ref(),
        live,
        filed,
    ))
}

/// What became of the hand-back of the ended operation `end`. The file itself
/// tells while it is there; one written since is a later owner's, and then the
/// receipts do.
fn filed(dir: &Path, end: &End) -> Result<Filed, String> {
    let there = read_optional_file(&dir.join("handback.md"))?;
    if digest(there.as_bytes()) == end.digest {
        return Ok(if is_recorded(dir, &[dir.to_path_buf()])? {
            Filed::Recorded
        } else {
            Filed::There
        });
    }
    let receipts = read_optional_file(&dir.join(RECORDED))?;
    let mut lines = receipts.lines().filter_map(RecordLine::parse);
    Ok(if lines.any(|line| line.digest == end.digest) {
        Filed::Recorded
    } else {
        Filed::Missing
    })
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
        if table.protocol != 2 || step.kind != StepKind::Issue || step.state.is_finished() {
            continue;
        }
        let name = &step.name;
        match stands(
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
/// `advanced` for each hand-back to record, else, once in `wake` seconds, what
/// nobody works on: a due operation whose step showed nothing new for as long
/// and that nothing holds, and one whose records can't tell.
///
/// # Errors
/// Fails on a file error.
pub(super) fn watched(
    run: &Run,
    now: i64,
    last_wake: Option<i64>,
    wake: u64,
) -> Result<Vec<String>, String> {
    if !run.exists("state.tsv") {
        return Ok(Vec::new());
    }
    let table = run.table()?;
    let (found, unsure) = operations(run, &table, &scripted_steps(run, &table));
    let ended: Vec<String> = found
        .iter()
        .filter(|(_, standing)| **standing == Standing::Unrecorded)
        .map(|(step, _)| format!("advanced {step}: run `record --step {step}`"))
        .collect();
    let wake = i64::try_from(wake).unwrap_or(600);
    if !ended.is_empty() || last_wake.is_some_and(|time| now - time < wake) {
        return Ok(ended);
    }
    let held = scheduler::held(&table, &run.waiting()?)
        .into_iter()
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
    let mut lines: Vec<String> = unsure.into_iter().map(|(_, line)| line).collect();
    for step in found
        .iter()
        .filter(|(step, standing)| **standing == Standing::Due && !held.contains(*step))
        .map(|(step, _)| step)
        .filter(|_| !run.exists("draining"))
    {
        let dir = run.dir.join("steps").join(step);
        if newest_progress(&dir).is_some_and(|time| now - time < wake) {
            continue;
        }
        let job =
            kept(&dir, ADVANCE_FILE, Advance::parse)?.map_or_else(|| "-".to_owned(), |had| had.job);
        lines.push(format!(
            "idle {step} {job}: nothing takes its operation on: run `next`"
        ));
    }
    if !lines.is_empty() {
        run.write("last-wake", &format!("{now}\n"))?;
    }
    Ok(lines)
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
    match stands(&dir, step, super::locks::held(&holder)) {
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
fn live_jobs(dir: &Path) -> (Vec<String>, Option<String>) {
    let (jobs, unread) = entries_left_under(dir, &bindings::bgjob_registry_root());
    (jobs.into_iter().map(|job| job.step).collect(), unread)
}

/// `transfer`: the owner's record of its completed push, or `keep` where its
/// context is still small enough to go on.
pub fn transfer(args: &TransferArgs) -> Verb {
    let (run, context) = round_files::protocol_two(&args.run, &args.step, &args.prs, "transfer")?;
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
    let (jobs, unread) = live_jobs(dir);
    if let Some(why) = unread {
        return Err(format!("the step's jobs can't be read: {why}"));
    }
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
    let made = Transfer::new((&name, step, &owner), prs, args.add.clone(), &text)?;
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
    let (run, context) = round_files::protocol_two(&args.run, &args.step, &[], "advance")?;
    let (step, dir) = (&args.step, &context.dir);
    let Some(_claim) = claim_script(&run, step)? else {
        return Ok(held(step, "another call of the step runs"));
    };
    if let Some(why) = &args.drop {
        return set_aside(&run, step, dir, why);
    }
    let table = run.table()?;
    let row = named_step(&table, step)?;
    match stands(dir, row, false)? {
        None => return Err(format!("step {step} has no transfer to go on with")),
        Some(Standing::Unrecorded) => return Ok(advanced(step)),
        Some(Standing::Due | Standing::Live) => {}
    }
    let new = due(dir, row)?;
    let had = kept(dir, ADVANCE_FILE, Advance::parse)?
        .filter(|had| new.as_ref().is_none_or(|new| *new == had.transfer));
    if let Some(end) = had.as_ref().and_then(|had| had.end.as_ref()) {
        return file(step, dir, end);
    }
    if let Some(why) = holds(&run, step, dir)? {
        return Ok(held(step, &why));
    }
    let left = with_forge(&run.epic(), async |_, pace| {
        let start = pace.now();
        loop {
            let left = (ports.acting)(&run, step)?;
            if left.is_empty() || pace.now() - start >= END_SECONDS {
                return Ok(left);
            }
            pace.sleep(END_POLL_SECONDS).await;
        }
    })?;
    if !left.is_empty() {
        return Ok(held(step, &format!("may still act: {}", left.join("; "))));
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
        run: &run,
        dir,
        ports,
        kept,
    };
    // Kept before any work, so that a cut leaves the operation to be found.
    operation.keep()?;
    operation.note("goes on without an owner")?;
    let ending = if let Some(ending) = operation.pipeline()? {
        ending
    } else {
        if let Some(why) = holds(&run, step, dir)? {
            return Ok(held(step, &why));
        }
        operation.kept.phase = Part::Review;
        operation.keep()?;
        operation.review()
    };
    let rounds = round_files::review_rounds(&context)?.len();
    let text = handback(&operation.kept.transfer, &ending, rounds)?;
    let end = End {
        digest: digest(text.as_bytes()),
        handback: text,
    };
    operation.kept.end = Some(end.clone());
    operation.keep()?;
    operation.note("ended")?;
    file(step, dir, &end)
}

fn held(step: &str, why: &str) -> Outcome {
    Outcome::with_code(vec![format!("held {step}: {}", one_line(why))], HELD_EXIT)
}

fn advanced(step: &str) -> Outcome {
    Outcome::ok(vec![format!(
        "advanced {step}: run `record --step {step}`, as for an owner's hand-back"
    )])
}

/// Why the step may start nothing now.
fn holds(run: &Run, step: &str, dir: &Path) -> Result<Option<String>, String> {
    if run.exists("draining") {
        return Ok(Some("the run drains".to_owned()));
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
    Ok((there && !is_recorded(dir, &[dir.to_path_buf()])?)
        .then(|| "its handback.md changed after its record".to_owned()))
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

/// Write the hand-back of `end`, first keeping aside one that no record read:
/// a late owner's.
fn file(step: &str, dir: &Path, end: &End) -> Verb {
    let mut lines = Vec::new();
    if dir.join("handback.md").exists() {
        let (_, bytes) = read_handback(dir)?;
        if digest(&bytes) != end.digest && !is_recorded(dir, &[dir.to_path_buf()])? {
            let to = free(dir, "handback-changed", ".md")?;
            aside(dir, "handback.md", &to)?;
            lines.push(format!("changed {step} {to}"));
        }
    }
    write_atomic(&dir.join("handback.md"), &end.handback)?;
    lines.extend(advanced(step).lines);
    Ok(Outcome::ok(lines))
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

/// An owner that starts at the first review, told why.
fn again(why: &str) -> Ending {
    Ending::More(format!("first review: {}", one_line(why)))
}

/// The operator's question in `why`, about a post that nobody knows the end of:
/// alone, or after the `pending` and the names that a command puts before it.
fn asked(why: &str) -> Option<Ending> {
    let from = if why.starts_with("pending ") {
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
        let had = made.heads.iter().zip(&made.targets);
        let mut each = changes.iter().zip(had);
        Ok(each.find_map(|(change, (head, target))| {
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

    /// The CI of each PR at its own head: `None` when all may be reviewed.
    fn pipeline(&mut self) -> Result<Option<Ending>, String> {
        if let Some(why) = self.moved()? {
            return Ok(Some(again(&why)));
        }
        let made = &self.kept.transfer;
        let pairs: Vec<_> = (made.prs.iter().cloned())
            .zip(made.heads.iter().cloned())
            .collect();
        for (pr, head) in pairs {
            let mut words = CiWaitArgs {
                run: self.run.dir.clone(),
                pr: pr.clone(),
                head,
                start: false,
                ended: false,
                step: Some(self.kept.transfer.step.clone()),
            };
            let mut result = match ci_wait_at(&words)? {
                Ok(result) => result,
                Err(stop) => return Ok(Some(again(&stop.why))),
            };
            let runs = |line: &String| line.starts_with("running ");
            if result.verdict == CiVerdict::Red && result.lines.iter().any(runs) {
                // A job that still ran may fail too: one round has them all.
                words.ended = true;
                words.step = None;
                result = match ci_wait_at(&words)? {
                    Ok(result) => result,
                    Err(stop) => return Ok(Some(again(&stop.why))),
                };
            }
            if let Some(ending) = self.told(&pr, &result)? {
                return Ok(Some(ending));
            }
        }
        // The waits took time: a review is of what the owner left.
        Ok(self.moved()?.map(|why| again(&why)))
    }

    /// What a CI wait on `pr` that ended in `result` leads to.
    fn told(&mut self, pr: &str, result: &CiResult) -> Result<Option<Ending>, String> {
        Ok(match result.verdict {
            CiVerdict::Green | CiVerdict::None => None,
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

    /// The first review, by the same command an owner runs.
    fn review(&self) -> Ending {
        let made = &self.kept.transfer;
        let call = |in_job| {
            review_first_at(
                &ReviewFirstArgs {
                    run: self.run.dir.clone(),
                    step: made.step.clone(),
                    prs: made.prs.clone(),
                    add: made.add.clone(),
                    context_file: None,
                    spent: Vec::new(),
                    in_job,
                },
                self.ports.root,
                self.ports.effects,
            )
        };
        // The first call makes the review here; the second, which starts no
        // job once all is collected, settles it.
        let outcome = match call(true) {
            Ok(outcome) if outcome.code == 0 => call(false),
            ended => ended,
        };
        match outcome {
            Ok(outcome) => reviewed(&outcome),
            Err(why) => asked(&why).unwrap_or_else(|| again(&why)),
        }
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
    let (run, context) = round_files::protocol_two(&args.run, &args.step, &[], "view")?;
    let (step, dir) = (&args.step, &context.dir);
    let table = run.table()?;
    let row = named_step(&table, step)?;
    let mut lines = vec![format!("step {step} {}", row.state)];
    let mut unread = Vec::new();
    match kept(dir, "next-phase", NextPhase::parse_file) {
        Ok(Some(_)) => {
            let text = read_optional_file(&dir.join("next-phase"))?;
            lines.push(format!("next {}", one_line(&text)));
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
    match stands(dir, row, false) {
        Ok(Some(at)) => lines.push(format!("operation {at:?}").to_lowercase()),
        Ok(None) => {}
        Err(why) => unread.push(format!("damaged {why}")),
    }
    let (jobs, unseen) = live_jobs(dir);
    lines.extend(jobs.iter().map(|job| format!("job {job} may still run")));
    unread.extend(unseen.map(|why| format!("uncertain the step's jobs: {why}")));
    for round in open_fixers(dir, step)? {
        lines.push(format!("fixer {step} fix {round} may run"));
    }
    match posting::open_posts(dir) {
        Ok(files) => lines.extend(files.iter().map(|file| format!("unposted {file}"))),
        Err(why) => unread.push(format!("damaged the record of posts: {why}")),
    }
    // Each check's last run counts.
    let mut ran = BTreeMap::new();
    for line in log.lines() {
        if let Some((name, end)) = line
            .split_once(" note: ran ")
            .and_then(|(_, text)| text.split_once(": "))
        {
            ran.insert(name, end);
        }
    }
    let failed = ran.iter().filter(|(_, end)| !end.starts_with("passed"));
    lines.extend(failed.map(|(name, end)| format!("check {name}: {end}")));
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
