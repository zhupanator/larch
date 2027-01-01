//! What a run does with its questions without the operator (#10679).
//!
//! Each question is a row of the waiting list, whoever asked it and in whichever
//! session. One at a wall stays for the operator. Of every other, the command settles
//! what code can, waits for what passes by itself, and gives the rest to the session
//! as a judgment, again and again until it decides, so no run ends on a question that is
//! no wall. A step is given up where no safe way is left. An answer that the operator has given comes first.

use super::{
    Outcome, Run, SettleAloneArgs, Verb,
    binding::Pace,
    ledger, posting,
    recording::StateLock,
    recovering::{self, answered_question, loop_of},
    rule_change, settling_merged,
    steps::{check_note, settle_elsewhere, settle_two},
    waitlist::{add_row, ask_once, log_text},
};
use larch_core::implement_epic::{
    authority, deciding, elsewhere,
    lift::with_note,
    parse_utc, protocol,
    sync::{is_any_closed_early_question, is_closed_early_question},
    table::{Step, WaitingKind, WaitingRow, one_line},
    timeline::{self, Form as _},
    unreviewed, utc_now,
};

/// The run's file of what it decided or gave up without a step's note: its hand-back
/// tells each line.
const ALONE: &str = "alone";
/// The loop's file of the steps given up that were tried once more: when, and the step.
const TRIED_AGAIN: &str = "tried-again.tsv";
/// How a question begins that waits for what passes by itself.
const PASSES: &str = "Passes by itself, no answer needed: ";

/// What becomes of a question.
enum Way {
    /// It is the operator's.
    Wall,
    /// The step is tried again after a pause.
    Pause,
    PostAgain,
    /// The epic's final review reads a merge that nobody read.
    ReadLater(String),
    ReadOther,
    /// What it asks holds nothing: it is told.
    Tell,
    /// Nothing but what safety forbids is left.
    GiveUp,
    /// The session decides.
    Judge,
}

fn way(row: &WaitingRow) -> Way {
    let why = row.why.as_str();
    if deciding::is_at_wall(why)
        || why.contains(" (lift ")
        || rule_change::is_question(why)
        || authority::is_question(why)
    {
        Way::Wall
    } else if is_pause(why) && !row.holds.is_empty() {
        Way::Pause
    } else if posting::asks(why) {
        Way::PostAgain
    } else if let Some(step) = unreviewed::asked(row) {
        Way::ReadLater(step.to_owned())
    } else if elsewhere::is_question(why) {
        Way::ReadOther
    } else if is_any_closed_early_question(why)
        || [
            "skill stopped (",
            "chore refused, ",
            "chore stopped ",
            "The recording of ",
        ]
        .iter()
        .any(|begins| why.starts_with(begins))
        || why.contains(" was closed unmerged by its author: ")
    {
        Way::GiveUp
    } else if recovering::asks(why) || why.contains(" could not be adopted: ") || is_pause(why) {
        Way::Tell
    } else {
        Way::Judge
    }
}

/// Whether the question `why` is about what passes by itself.
fn is_pause(why: &str) -> bool {
    why.starts_with(PASSES)
        || super::landing::is_unchanged(why)
        || why.contains(" can't go on after ")
}

/// Whether the question `row` is the operator's.
pub(super) fn is_wall(row: &WaitingRow) -> bool {
    matches!(way(row), Way::Wall)
}

/// Whether `row`, a question or person row of `run`, waits for the operator: the run
/// decides by itself what is no wall.
pub(super) fn is_operators(run: &Run, row: &WaitingRow) -> bool {
    row.kind != WaitingKind::Question
        || is_wall(row)
        || !run.protocol().is_ok_and(protocol::decides_alone)
}

/// The questions of `run` that are no wall, and that the operator hasn't answered.
fn open(run: &Run) -> Result<Vec<WaitingRow>, String> {
    let mut rows = run.waiting()?;
    rows.retain(|row| row.kind == WaitingKind::Question && !is_wall(row));
    rows.retain(|row| answered_question(run, &row.reference).is_err());
    Ok(rows)
}

/// Keep `line` for the hand-back, once.
fn tell(run: &Run, line: &str) -> Result<(), String> {
    let (mut told, line) = (run.read_kept(ALONE)?, one_line(line));
    if told.lines().any(|had| had == line) {
        return Ok(());
    }
    told.push_str(&line);
    told.push('\n');
    run.write(ALONE, &told)
}

/// What the run decided and gave up by itself, for its hand-back: a line for each.
///
/// # Errors
/// The run's file can't be read.
pub(super) fn told(run: &Run) -> Result<Vec<String>, String> {
    let mut lines: Vec<String> = given_up(run)?
        .into_iter()
        .map(|(step, why)| format!("given up {step}: {why}"))
        .collect();
    lines.extend(run.read_kept(ALONE)?.lines().map(str::to_owned));
    let red = run.read_kept("red-main-left")?;
    let red = red.lines().filter(|project| !project.trim().is_empty());
    lines.extend(red.map(|project| format!("given up the red default branch of {project}")));
    Ok(lines)
}

/// The steps given up, each with why.
///
/// # Errors
/// The waiting list can't be read.
pub(super) fn given_up(run: &Run) -> Result<Vec<(String, String)>, String> {
    let rows = run.waiting()?.into_iter();
    Ok(rows
        .filter_map(|row| Some((row.reference.clone(), deciding::given_up(&row)?.to_owned())))
        .collect())
}

/// Give up each of `steps` for `why`: a row holds it, and with it what depends on it.
fn give_up_steps(run: &Run, steps: &[String], why: &str) -> Result<(), String> {
    for step in steps {
        let holds = std::slice::from_ref(step);
        let why = deciding::given_up_for(why);
        add_row(run, WaitingKind::Decision, step, holds, &why)?;
    }
    Ok(())
}

fn withdraw(run: &Run, row: &WaitingRow, why: &str) -> Result<(), String> {
    settle_two(run, &row.reference, None, Some(why), &Pace::real()).map(drop)
}

/// Give up what the question `row` holds, for `why`. Its steps are held by their own rows
/// before it goes.
fn give_up(run: &Run, row: &WaitingRow, why: &str) -> Result<(), String> {
    give_up_steps(run, &row.holds, why)?;
    if row.holds.is_empty() {
        tell(run, &format!("given up: {why}"))?;
    }
    withdraw(run, row, "larch gave it up by itself")
}

/// How often `step` was asked about in words that `is` takes, by its timeline.
fn asked_before(run: &Run, step: &str, is: impl Fn(&str) -> bool) -> Result<usize, String> {
    let log = log_text(run, step)?;
    let asks = log.lines().filter_map(|line| line.split_once(" ask: "));
    let asks = asks.filter_map(|(_, text)| timeline::Ask::parse(text));
    Ok(asks.filter(|ask| is(&ask.text)).count())
}

/// Until when the question `row` pauses its step: longer each time.
fn until(run: &Run, row: &WaitingRow) -> Result<i64, String> {
    let step = row.holds.first().map_or("-", String::as_str);
    let before = match posting::sent(&row.why) {
        // The second sending needs no pause: two whole readings come before it.
        Some(0 | 1) => return Ok(0),
        Some(sent) => usize::try_from(sent - 2).unwrap_or(usize::MAX),
        None => asked_before(run, step, is_pause)?.saturating_sub(1),
    };
    Ok(parse_utc(&row.since).unwrap_or_default() + deciding::pause(before))
}

/// Settle each question that code can, and give up what nothing is left for: a note for
/// each that can't be settled now.
///
/// # Errors
/// The waiting list can't be read.
pub(super) fn settle_rows(run: &Run, pace: &Pace) -> Result<Vec<String>, String> {
    let mut notes = Vec::new();
    for row in open(run)? {
        if let Err(why) = settle_row(run, &row, pace) {
            let why = one_line(&why);
            notes.push(format!("note {} not settled yet: {why}", row.reference));
        }
    }
    Ok(notes)
}

fn settle_row(run: &Run, row: &WaitingRow, pace: &Pace) -> Result<(), String> {
    let why = row.why.as_str();
    match way(row) {
        Way::Wall | Way::Judge => Ok(()),
        Way::Pause | Way::PostAgain if pace.now() < until(run, row)? => Ok(()),
        Way::Pause => withdraw(run, row, "its pause is over, so larch tries again"),
        Way::PostAgain => posting::settle_alone(run, row),
        Way::ReadLater(step) => {
            settling_merged::settle_at(run, &step, pace)?;
            if run.waiting()?.iter().any(|own| own == row) {
                withdraw(run, row, "it was asked about the step as it was")?;
            }
            Ok(())
        }
        Way::ReadOther => {
            let lock = StateLock::take(run, "session")?;
            settle_elsewhere(run, row, &elsewhere::later(&row.reference))?;
            drop(lock);
            withdraw(run, row, "the epic's final review reads what merged")
        }
        Way::Tell => {
            tell(run, &format!("left as it is: {why}"))?;
            withdraw(run, row, "it holds nothing")
        }
        Way::GiveUp => give_up(run, row, why),
    }
}

/// Questions that wait for what passes by itself, each with until when.
type Paused = Vec<(String, String)>;

/// What the questions left ask of a look: those that wait for what passes by itself, each
/// with until when, and those that the session judges.
///
/// # Errors
/// The waiting list can't be read.
pub(super) fn left(run: &Run, pace: &Pace) -> Result<(Paused, Vec<WaitingRow>), String> {
    let (mut paused, mut judged) = (Vec::new(), Vec::new());
    for row in open(run)? {
        match way(&row) {
            Way::Judge => judged.push(row),
            Way::Pause | Way::PostAgain => {
                let why = match until(run, &row)? {
                    until if pace.now() < until => {
                        let at = jiff::Timestamp::from_second(until);
                        at.map_or_else(|_| "later".to_owned(), |at| at.to_string())
                    }
                    _ => "now".to_owned(),
                };
                paused.push((row.reference, format!("is tried again {why}")));
            }
            _ => {}
        }
    }
    Ok((paused, judged))
}

/// What the run decided before on what `row` asks, by the notes of the steps it holds.
///
/// # Errors
/// The state can't be read.
pub(super) fn earlier(run: &Run, row: &WaitingRow) -> Result<Vec<String>, String> {
    let told = run.read_kept(ALONE)?;
    let table = run.table()?;
    let steps = row.holds.iter().filter_map(|step| table.get(step));
    let notes = steps.flat_map(|step| deciding::entries(&step.note));
    let own = told.lines().filter(|_| row.holds.is_empty());
    let all = deciding::earlier(notes.chain(own), &row.why);
    Ok(all.map(str::to_owned).collect())
}

/// Try the steps that were given up once more: each once at the start of a run that a
/// person made, and when nothing else is left, once after each step that landed since:
/// with nothing changed the cause is the same. Whether there was any.
///
/// # Errors
/// A file of the run or its loop that can't be read or written.
pub(super) fn try_again(run: &Run, at_start: bool) -> Result<bool, String> {
    let Some(dir) = loop_of(run) else {
        return Ok(false);
    };
    let person = ledger::started_by_person(&dir)?.unwrap_or_default();
    let when = if at_start {
        "start".to_owned()
    } else {
        let steps = run.table()?.steps;
        let landed = steps.iter().filter(|step| step.state.is_finished());
        format!("end-{}", landed.count())
    };
    let path = dir.join(TRIED_AGAIN);
    let mut text = super::granting::read_ledger(&path)?;
    let mut any = false;
    for row in run.waiting()? {
        let key = format!("{person}\t{when}\t{}\n", row.reference);
        let is_closed = deciding::given_up(&row).is_none_or(is_any_closed_early_question);
        if is_closed || text.contains(&key) {
            continue;
        }
        text.push_str(&key);
        super::write_atomic(&path, &text)?;
        settle_two(run, &row.reference, None, None, &Pace::real())?;
        any = true;
    }
    Ok(any)
}

/// Whether the host may be asked for agents by one more session, once for each start by a
/// person.
///
/// # Errors
/// As [`try_again`].
pub(super) fn host_again(run: &Run) -> Result<bool, String> {
    let Some(dir) = loop_of(run) else {
        return Ok(false);
    };
    let person = ledger::started_by_person(&dir)?.unwrap_or_default();
    let path = dir.join(TRIED_AGAIN);
    let text = super::granting::read_ledger(&path)?;
    let key = format!("{person}\thost\t-\n");
    if text.contains(&key) {
        return Ok(false);
    }
    super::write_atomic(&path, &format!("{text}{key}"))?;
    Ok(true)
}

/// Whether the forge says that the issue of the step which `row` gave up is open again.
pub(super) fn waits_for_issue<'a>(row: &WaitingRow, step: &'a Step) -> Option<&'a String> {
    let issue = step.issue.as_ref()?;
    let why = deciding::given_up(row)?;
    is_closed_early_question(why, issue, &step.name).then_some(issue)
}

/// Take `line` of `step`'s recorded result where it waits for what passes by itself, for
/// a login, or for a post that nobody knows the end of. Whether it is one.
///
/// # Errors
/// The question can't be written.
pub(super) fn takes(run: &Run, step: &str, line: &str) -> Result<bool, String> {
    let holds = [step.to_owned()];
    let why = if let Some(why) = line.strip_prefix("escalate infra ") {
        if why.contains("account") {
            deciding::at_wall("login", why)?
        } else {
            format!("{PASSES}{why}")
        }
    } else if let Some(why) = line.strip_prefix("escalate stuck ")
        && why.starts_with("CI never started")
    {
        format!("{PASSES}{why}")
    } else if let Some(why) = line.strip_prefix("escalate question ")
        && posting::asks(why)
    {
        why.to_owned()
    } else if let Some(why) = line.strip_prefix(&format!("blocked {step} "))
        && (why.contains(" is queued at ") || why.contains(" can't be read"))
        // Of the run's own files that is none.
        && !why.ends_with("record it again")
    {
        format!("{PASSES}{why}")
    } else {
        return Ok(false);
    };
    ask_once(run, &holds, &why)?;
    Ok(true)
}

/// `settle-alone`: the session's decision on a question, or that a step is given up.
///
/// # Errors
/// Refuses a wall, a question that the operator has answered and words that the epic can't
/// show.
pub fn settle_alone(args: &SettleAloneArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let refused = |why: String| format!("settle-alone: {why}");
    let protocol = run.protocol()?;
    if !larch_core::implement_epic::protocol::decides_alone(protocol) {
        return Err(refused(format!("protocol {protocol} asks the operator")));
    }
    let row = match &args.question {
        None => None,
        Some(reference) => {
            let mut rows = run.waiting()?.into_iter();
            let row =
                rows.find(|row| row.reference == *reference && row.kind == WaitingKind::Question);
            let row = row.ok_or_else(|| refused(format!("{reference} is no open question")))?;
            if is_wall(&row) {
                return Err(refused(format!(
                    "{reference} waits for the operator: {}",
                    row.why
                )));
            }
            if answered_question(&run, reference).is_ok() {
                return Err(refused(format!(
                    "the operator answered {reference}: act on that, and `waiting-settle` it"
                )));
            }
            Some(row)
        }
    };
    let (holds, asked) = match (&row, &args.step, &args.asked) {
        (Some(row), None, None) => (row.holds.clone(), row.why.clone()),
        (None, Some(step), Some(asked)) if step == "-" => (Vec::new(), asked.clone()),
        (None, Some(step), Some(asked)) => {
            super::named_step(&run.table()?, step)?;
            (vec![step.clone()], asked.clone())
        }
        _ => {
            return Err(refused(
                "give --question <q>, or --step <step or -> with --asked <what is open>".to_owned(),
            ));
        }
    };
    let why = one_line(&args.why);
    let Some(choice) = &args.decision else {
        check_note(&why).map_err(refused)?;
        give_up_steps(&run, &holds, &why)?;
        if holds.is_empty() {
            tell(&run, &format!("given up: {why}"))?;
        }
        if let Some(row) = &row {
            withdraw(&run, row, "the session gave it up")?;
        }
        return Ok(Outcome::ok(vec![format!(
            "given-up {}",
            super::steps::dashed(&holds)
        )]));
    };
    let noted = |had: usize| {
        let entry = deciding::entry(had, &asked, choice, &why);
        check_note(&entry).map(|()| entry)
    };
    let mut made = Vec::new();
    if holds.is_empty() {
        let told = run.read_kept(ALONE)?;
        made.push(("-", noted(told.lines().count()).map_err(refused)?));
    } else {
        let _lock = StateLock::take(&run, "session")?;
        let mut table = run.table()?;
        for name in &holds {
            let step = table.get_mut(name)?;
            let entry = noted(deciding::entries(&step.note).count()).map_err(refused)?;
            step.note = with_note(&step.note, &entry);
            made.push((name, entry));
        }
        run.save_table(&table)?;
    }
    for (step, entry) in &made {
        let of = if *step == "-" {
            String::new()
        } else {
            format!("{step}: ")
        };
        tell(&run, &format!("{of}{entry}"))?;
        run.log(step, &timeline::line(&utc_now(), "note", entry))?;
    }
    if let Some(row) = &row {
        withdraw(&run, row, "the session decided it")?;
    }
    Ok(Outcome::ok(vec![format!(
        "decided {}",
        super::steps::dashed(&holds)
    )]))
}
