//! The one owner of a step under protocol 3 (#9829): how this host reaches it,
//! what is due to it, its account of what it alone knows, and `owner-turn`, by
//! which it takes a request, asks before a push what came since, ends its turn,
//! or waits in it where the host can't wake it.
//!
//! Only the session command writes a step's requests. The owner takes what is
//! due by a rename and marks a request as taken by a file of its own, so
//! neither can lose what the other wrote.

use super::{
    Outcome, OwnerTurnArgs, Run, Verb,
    advancing::{beside, note_words},
    all_file_names,
    binding::Pace,
    cleaning, fell_short,
    handles::{self, Holder},
    lasting,
    ledger::ledger,
    named_step, read_file, read_optional_file,
    recovering::{GIT_LEFT, loop_of},
    red_round,
    review_first::dispatch::EFFECTS,
    round_inputs::{self, last_read},
    session_requests::{back, count, last_request, requests_of},
    steps::{LOOK, at_current_heads, unanswered_fix_round},
    watching::mtime,
    write_atomic,
};
use larch_adapters::remove_file_if_present;
use larch_core::{
    implement_epic::{
        advance::{TRANSFER_FILE, Transfer, evidence},
        brief::{NEXT_PHASE, NextPhase, Phase, Role, RoundWork},
        conflict_round::Record,
        forge::RunForge,
        grand_driver::cycle_of,
        handback::remainder::{Left, NOTHING, REST},
        note_entries::changed,
        one_owner::{Mode, Owner, owed_file, owed_of, owner, still_counts},
        protocol,
        requests::{Back, Cause, Due, How, Reason, Request, owner_of},
        settings::Settings,
        split,
        table::{StateTable, Step, one_line},
        utc_now,
        withheld_words::told_note,
    },
    read_optional_text,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io::ErrorKind, path::Path};

pub(super) use larch_core::implement_epic::one_owner::join;

/// How the host reaches an owner, in the run's directory: the mode, when it
/// was told and why.
const MODE: &str = "owner-mode";
/// The owner's account, by the headings of a transfer's evidence.
pub(super) const ACCOUNT: &str = "account.md";
/// The agent that waits in its turn, the last request that it answered, and the
/// run it waits in.
const WAITS: &str = "owner-waits";
/// [`super::session_requests::count`]'s name for the waits of owners in their
/// turns, apart from what they are woken for.
const WAIT_OF: &str = "owner's wait";
/// What held the step when it was last looked at.
const HELD: &str = "held.md";
/// The number of the request whose turn its owner has ended.
const TURN_OVER: &str = "turn-over";

/// What its owner knows of the step's note.
const NOTE_KNOWN: &str = "note-known.json";

/// The words of a step's note that its owner has: a text that no request showed it
/// is never taken for known.
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct NoteKnown {
    /// Those that it had when its last turn ended, or by its brief.
    known: String,
    /// Those that `owner-turn` showed it last.
    shown: String,
}

impl NoteKnown {
    fn of(dir: &Path) -> Result<Option<Self>, String> {
        let path = dir.join(NOTE_KNOWN);
        read_optional_text(&path)?
            .map(|text| serde_json::from_str(&text).map_err(|error| unread(&path, &error)))
            .transpose()
    }

    fn keep(&self, dir: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|error| error.to_string())?;
        write_atomic(&dir.join(NOTE_KNOWN), &format!("{text}\n"))
    }
}

/// Keep that the owner has all that it was shown in the turn that ended.
fn turn_ended(dir: &Path) -> Result<(), String> {
    let Some(mut had) = NoteKnown::of(dir)?.filter(|had| had.known != had.shown) else {
        return Ok(());
    };
    had.known.clone_from(&had.shown);
    had.keep(dir)
}

/// Keep that the brief of the owner that starts now has the note of `row`.
///
/// # Errors
/// Names a file that can't be read or written.
pub(super) fn briefed(dir: &Path, table: &StateTable, row: &Step) -> Result<(), String> {
    let words = note_words(dir, table, row)?;
    NoteKnown {
        known: words.clone(),
        shown: words,
    }
    .keep(dir)
}

/// The words of the note of `row` that its owner was shown, at the end of its turn.
/// Those that came since are new to it.
///
/// # Errors
/// Names a file that can't be read.
pub(super) fn shown_words(dir: &Path, table: &StateTable, row: &Step) -> Result<String, String> {
    NoteKnown::of(dir)?.map_or_else(|| note_words(dir, table, row), |had| Ok(had.shown))
}

fn unread(path: &Path, why: &dyn std::fmt::Display) -> String {
    format!("{}: {why}", path.display())
}

/// How this run's host reaches an owner, `None` until it is told.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn mode(run: &Run) -> Result<Option<Mode>, String> {
    let path = run.dir.join(MODE);
    read_optional_text(&path)?
        .map(|text| {
            let word = text.split('\t').next().unwrap_or_default();
            Mode::parse(word).ok_or_else(|| unread(&path, &format!("`{word}` is no mode")))
        })
        .transpose()
}

pub(super) fn keep_mode(run: &Run, mode: Mode) -> Result<(), String> {
    run.write(MODE, &format!("{}\t{}\n", mode.as_str(), utc_now()))
}

/// Ask the session anew how the host reaches an owner.
pub(super) fn forget_mode(run: &Run) -> Result<(), String> {
    remove_file_if_present(&run.dir.join(MODE))
}

/// The files of the step directory `dir` that hold something due: the number,
/// the request that took it, and the name, in order.
fn owed(dir: &Path) -> Result<Vec<(u32, Option<u32>, String)>, String> {
    let names = all_file_names(dir).map_err(|error| unread(dir, &error))?;
    let mut found: Vec<_> = names
        .into_iter()
        .filter_map(|name| owed_of(&name).map(|(number, by)| (number, by, name)))
        .collect();
    found.sort();
    Ok(found)
}

fn read_due(dir: &Path, name: &str) -> Result<Due, String> {
    let path = dir.join(name);
    let due = serde_json::from_str(&read_file(&path)?).map_err(|error| unread(&path, &error))?;
    Ok(here(dir, due))
}

/// `due` with its evidence in the step directory `dir`: that of an earlier
/// session's run was carried with the step.
pub(super) fn here(dir: &Path, mut due: Due) -> Due {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let steps = format!("/steps/{name}/");
    for file in &mut due.evidence {
        let own = file.split_once(&steps).map(|(_, name)| dir.join(name));
        if let Some(own) = own.filter(|own| own.exists()) {
            *file = own.display().to_string();
        }
    }
    due
}

/// Keep that `due` waits for the owner of the step directory `dir`, once.
///
/// # Errors
/// Names a file that can't be read or written.
pub(super) fn owe(dir: &Path, due: &Due) -> Result<(), String> {
    let had = owed(dir)?;
    for (_, _, name) in &had {
        if read_due(dir, name)? == *due {
            return Ok(());
        }
    }
    let text = serde_json::to_string_pretty(due).map_err(|error| error.to_string())?;
    let whole = dir.join(format!("owing-{}", uuid::Uuid::new_v4().simple()));
    write_atomic(&whole, &format!("{text}\n"))?;
    let mut number = had.last().map_or(1, |(last, _, _)| last + 1);
    let kept = loop {
        // A link never replaces what another wrote under the number.
        match fs::hard_link(&whole, dir.join(owed_file(number, None))) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => number += 1,
            kept => break kept.map_err(|error| unread(dir, &error)),
        }
    };
    remove_file_if_present(&whole)?;
    kept
}

/// Everything that request `number` took of what is due, the free ones taken
/// now. One of a head that the step's PRs have left is put aside.
///
/// # Errors
/// Names a file that can't be read or moved.
pub(super) fn take(dir: &Path, number: u32, heads: &[String]) -> Result<Vec<Due>, String> {
    for (own, _, name) in owed(dir)?.into_iter().filter(|(_, by, _)| by.is_none()) {
        let due = read_due(dir, &name)?;
        let to = if still_counts(&due, heads) {
            owed_file(own, Some(number))
        } else {
            format!("owed-{own}.history")
        };
        match fs::rename(dir.join(&name), dir.join(to)) {
            // Taken by the other side meanwhile.
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            moved => moved.map_err(|error| unread(&dir.join(name), &error))?,
        }
    }
    taken(dir, number)
}

/// Whether something became due that no request took yet.
///
/// # Errors
/// Names a directory that can't be read.
pub(super) fn has_news(dir: &Path) -> Result<bool, String> {
    Ok(owed(dir)?.iter().any(|(_, by, _)| by.is_none()))
}

/// Everything that request `number` took, before it was given or since.
///
/// # Errors
/// Names a file that can't be read.
pub(super) fn taken(dir: &Path, number: u32) -> Result<Vec<Due>, String> {
    owed(dir)?
        .iter()
        .filter(|(_, by, _)| *by == Some(number))
        .map(|(_, _, name)| read_due(dir, name))
        .collect()
}

/// Keep what holds the step of the directory `dir`, one line each, for the
/// request that its owner gets once nothing does.
///
/// # Errors
/// Names a file that can't be read or written.
pub(super) fn keep_held(dir: &Path, holds: &[String]) -> Result<(), String> {
    let (path, text) = (dir.join(HELD), holds.join("\n") + "\n");
    if holds.is_empty() || read_optional_file(&path)? == text {
        return Ok(());
    }
    write_atomic(&path, &text)
}

/// That the step was held until now, by what: for request `number`, which
/// takes the record.
///
/// # Errors
/// Names a file that can't be moved.
pub(super) fn unblocked(dir: &Path, number: u32) -> Result<Option<Due>, String> {
    let own = dir.join(format!("held-{number}.md"));
    match fs::rename(dir.join(HELD), &own) {
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        moved => moved.map_err(|error| unread(&own, &error))?,
    }
    // A preparation that was cut off took it before.
    Ok(own
        .exists()
        .then(|| Due::new(Cause::Unblocked, vec![own.display().to_string()])))
}

/// The phase that the last hand-back `more` in the step directory `dir` named.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn next_phase(dir: &Path) -> Result<Option<NextPhase>, String> {
    let next = read_optional_file(&dir.join(NEXT_PHASE))?;
    (!next.is_empty())
        .then(|| NextPhase::parse_file(&next))
        .transpose()
}

/// What the step's records say is due where nothing else does: the round its
/// owner left, by its findings. A red or a conflict of a head that the step's
/// PRs, at `heads`, have left is none.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn left_due(dir: &Path, heads: &[String]) -> Result<Option<Due>, String> {
    let next = next_phase(dir)?;
    let (round, work) = match next.as_ref().map(|next| &next.phase) {
        // What the review asks for was owed, and is asked anew at each turn.
        Some(Phase::Round(..)) if next.as_ref().is_some_and(is_of_review) => return Ok(None),
        Some(Phase::Round(round, work)) => (*round, *work),
        _ => match unanswered_fix_round(dir) {
            Some(round) => (round, RoundWork::Fix),
            None => return Ok(None),
        },
    };
    let path = dir.join(format!("findings-{round}.md"));
    // Whoever finds a red or a conflict owes it: its findings may quote one.
    let record = Record::parse(&read_optional_file(&path)?);
    let red = red_round::read(dir, round)?;
    let merged = record.is_some_and(|own| own.target.is_some());
    let evidence = path.exists().then(|| path.display().to_string());
    let mut of: Vec<String> = red.iter().map(|red| red.head.clone()).collect();
    let names = all_file_names(dir).map_err(|error| unread(dir, &error))?;
    for name in names.iter().filter(|name| name.starts_with("owed-")) {
        // Taken or put aside, it still says whose head the round is of.
        let due = read_due(dir, name)?;
        of.extend(
            due.head
                .filter(|_| due.evidence.first() == evidence.as_ref()),
        );
    }
    let left = |head: &String| !heads.is_empty() && !heads.contains(head);
    if work == RoundWork::Fix && !of.is_empty() && of.iter().all(left) {
        return Ok(None);
    }
    let cause = match work {
        RoundWork::Check => return Ok(None),
        RoundWork::Triage => Cause::Position,
        RoundWork::Fix if merged => Cause::Conflict,
        RoundWork::Fix if red.is_some() => Cause::Red,
        RoundWork::Fix => Cause::Repair,
    };
    Ok(Some(Due::new(cause, evidence.into_iter().collect())))
}

/// Whether `next` is a request of the child's review, which its advice names.
fn is_of_review(next: &NextPhase) -> bool {
    let advice = next.advice.as_deref().unwrap_or_default();
    ["position-", "choice-", "repair-"]
        .iter()
        .any(|start| advice.starts_with(start))
}

/// [`Request::role`] of a step's owner.
pub(super) const OWNER: &str = "owner";

/// The agent that waits in its turn for the next request of the step directory
/// `dir` of `run`, its newest one answered: it acts on nothing.
pub(super) fn waiting(run: &Run, dir: &Path) -> Option<String> {
    let text = fs::read_to_string(dir.join(WAITS)).ok()?;
    let cells: Vec<&str> = text.trim_end().split('\t').collect();
    let [agent, answered, of] = cells[..] else {
        return None;
    };
    let last = last_request(dir).ok()??.number.to_string();
    (of == run.dir.display().to_string() && answered == last).then(|| agent.to_owned())
}

/// Hold the owner of the step directory `dir` to its account, when its hand-back
/// there answers the open request.
///
/// # Errors
/// As [`accounted`].
pub(super) fn hold_to_account(run: &Run, dir: &Path) -> Result<(), String> {
    if !protocol::keeps_owner(run.protocol()?) {
        return Ok(());
    }
    let last = last_request(dir)?.filter(|last| last.is_open() && last.role == OWNER);
    // An older one, recorded again after a break, had its own account.
    let answers = |last: &Request| mtime(&dir.join(&last.expects)) >= last.given;
    let last = last.filter(|last| last.given.is_some() && answers(last));
    let Some(last) = last else { return Ok(()) };
    accounted(dir, &last)?;
    // Its owner may have written the account itself, and stopped.
    turn_ended(dir)
}

/// Keep what a hand-back of the owner of `step` says is `left` of the issue, where it says
/// something: that nothing is, too. A loop whose folder is lost leaves it to the next one.
///
/// # Errors
/// Names the file that can't be written.
pub(super) fn keep_rest(run: &Run, step: &str, left: &Left) -> Result<(), String> {
    let text = match left {
        Left::Unsaid => return Ok(()),
        Left::Nothing => NOTHING,
        Left::Rest(text) => text,
    };
    let text = format!("{text}\n");
    lasting::keep(run, step, (REST, &text))?;
    write_atomic(&run.step_dir(step)?.join(REST), &text)
}

/// What of the issue of `step` its pull requests don't do, as its owner named it last.
///
/// # Errors
/// Names the file that can't be read.
pub(super) fn rest(run: &Run, step: &str) -> Result<Option<String>, String> {
    let mut kept = read_optional_text(&run.step_dir(step)?.join(REST))?;
    if kept.is_none() {
        let files = lasting::kept(run, step)?;
        let file = files.iter().find(|it| it.ends_with(REST));
        kept = file.map(|it| read_file(it)).transpose()?;
    }
    Ok(kept
        .map(|text| one_line(&text))
        .filter(|text| text != NOTHING))
}

/// [`rest`] of `step`, which only a protocol that keeps a step's owner has.
///
/// # Errors
/// As [`rest`], or names a pin that can't be read.
pub(super) fn standing(run: &Run, step: &str) -> Result<Option<String>, String> {
    if protocol::keeps_owner(run.protocol()?) {
        rest(run, step)
    } else {
        Ok(None)
    }
}

/// Hold a hand-back that ends the step to what stands of the issue: it says itself
/// that nothing is left.
///
/// # Errors
/// Names what still stands.
pub(super) fn hold_to_rest(run: &Run, step: &str, left: &Left) -> Result<(), String> {
    match rest(run, step)? {
        Some(rest) if *left == Left::Unsaid => Err(format!(
            "what you left of the issue still stands: {rest}: give `left: none` with `already-done` if that is done too, else do it and hand back `more`"
        )),
        _ => Ok(()),
    }
}

/// Whether the account of the owner of request `request` is there, in form and
/// written since the request reached it.
///
/// # Errors
/// Says what is missing, and what to do.
fn accounted(dir: &Path, request: &Request) -> Result<(), String> {
    let path = dir.join(ACCOUNT);
    let written = mtime(&path).zip(request.given);
    if written.is_none_or(|(written, given)| written < given) {
        return Err(format!(
            "{} has no account of this turn: end it with `owner-turn --account <file>`",
            path.display()
        ));
    }
    evidence(&read_file(&path)?)
        .map(|_| ())
        .map_err(|why| unread(&path, &why))
}

/// `owner-turn`: the owner's side of its requests.
///
/// # Errors
/// Refuses a protocol that keeps no owner, a step with none, and an account
/// out of form.
pub fn owner_turn(args: &OwnerTurnArgs) -> Verb {
    owner_turn_at(args, &Pace::real(), &Run::settings()?)
}

pub(super) fn owner_turn_at(args: &OwnerTurnArgs, pace: &Pace, settings: &Settings) -> Verb {
    let run = Run::open(&args.run)?;
    let own = run.protocol()?;
    if !protocol::keeps_owner(own) {
        return Err(format!(
            "an epic of protocol {own} has no `owner-turn`: its owner follows its brief"
        ));
    }
    let dir = run.step_dir(&args.step)?;
    let began = pace.now();
    let mut ended = args.account.is_none();
    loop {
        let requests = requests_of(&dir)?;
        let open = requests.last();
        let open = open.filter(|last| last.is_open() && last.given.is_some());
        let answered = match open {
            Some(open) => back(&run, &dir, open)? != Back::Nothing,
            None => true,
        };
        if let Some(file) = args.account.as_ref().filter(|_| !ended) {
            if !answered {
                return Err("write your hand-back first, then end your turn".to_owned());
            }
            let text = read_file(file)?;
            evidence(&text).map_err(|why| unread(file, &why))?;
            beside::hand_over(&run, &args.step, &dir, &text)?;
            if let Some(open) = open {
                let text = read_file(&dir.join(&open.expects))?;
                let table = run.table()?;
                fell_short::tell_owner(&run, named_step(&table, &args.step)?, &text)?;
            }
            // Before the account, by which the hand-back is recorded.
            turn_ended(&dir)?;
            write_atomic(&dir.join(ACCOUNT), &text)?;
            if let Some(open) = open {
                write_atomic(&dir.join(TURN_OVER), &format!("{}\n", open.number))?;
            }
            ended = true;
        }
        if let Some(open) = open.filter(|_| !answered) {
            acts(&dir)?;
            return shown(&run, &dir, &args.step, &requests, open);
        }
        let over = || over(&run, &args.step, &requests);
        let of = (&run, dir.as_path(), args.step.clone());
        if let Some(said) = idle(of, &requests, over, (began, pace, settings))? {
            return Ok(said);
        }
    }
}

/// The agent of the directory `dir` goes on with something due: it waits no more.
pub(super) fn acts(dir: &Path) -> Result<(), String> {
    remove_file_if_present(&dir.join(WAITS))
}

/// What an agent does for which nothing is due: the agent of the `requests` of
/// `dir`, counted by the given name. It ends its turn, or waits in it where the
/// host can't wake it, no longer than one call may since `began`. `None` after a
/// short wait: look again.
///
/// # Errors
/// Names a record that can't be read or written, and what `over` refuses.
pub(super) fn idle(
    (run, dir, name): (&Run, &Path, String),
    requests: &[Request],
    over: impl FnOnce() -> Result<Option<String>, String>,
    (began, pace, settings): (i64, &Pace, &Settings),
) -> Result<Option<Outcome>, String> {
    let say = |line: String| Ok(Some(Outcome::ok(vec![line])));
    if mode(run)? != Some(Mode::Waits) {
        return say(
            "end: nothing is due. End your turn: you are woken for the next request".to_owned(),
        );
    }
    if let Some(why) = over()? {
        acts(dir)?;
        return say(format!("end: {why}. End your turn"));
    }
    if let (Some((_, agent)), Some(last)) = (owner_of(requests), requests.last()) {
        let line = format!("{agent}\t{}\t{}\n", last.number, run.dir.display());
        write_atomic(&dir.join(WAITS), &line)?;
    }
    let most = i64::try_from(settings.await_seconds).unwrap_or(150);
    if pace.now() - began >= most {
        count(run, pace, (WAIT_OF, Reason::Wait.as_str(), &name))?;
        let verb = if cycle_of(&name).is_some() {
            "`grand-turn` again, without --answer"
        } else {
            "`owner-turn` again, without --account"
        };
        return say(format!(
            "wait: nothing is due yet. Run {verb}, and do nothing else"
        ));
    }
    larch_adapters::runtime::LarchRuntime::new()
        .map_err(|error| error.to_string())?
        .block_on(pace.sleep(settings.await_poll));
    Ok(None)
}

/// Whether the owner of `request` has done all that its turn asks for, its
/// hand-back written: it may still be at its account.
pub(super) fn is_over(run: &Run, dir: &Path, request: &Request) -> Result<bool, String> {
    let over = read_optional_file(&dir.join(TURN_OVER))?;
    Ok(over.trim() == request.number.to_string() || waiting(run, dir).is_some())
}

/// Every PR that can be the step's: its [`round_inputs::complete`] set, with what was
/// reserved for it, and those that its `row`, its last transfer or its review names. An
/// owner can have opened one that the state doesn't have yet.
///
/// # Errors
/// Names a record or a PR that can't be read, and one that another step claims too.
pub(super) async fn known_prs(
    forge: &dyn RunForge,
    run: &Run,
    row: &Step,
) -> Result<Vec<String>, String> {
    let dir = run.step_dir(&row.name)?;
    let files = round_inputs::verified(forge, run, &row.name, &dir, &[]).await?;
    let mut all = round_inputs::complete(forge, run, &row.name, &dir, &files).await?;
    let mut named = Vec::new();
    if let Some(text) = read_optional_text(&dir.join(TRANSFER_FILE))? {
        let prs = Transfer::parse(&text)?.prs;
        let of = (row.name.as_str(), dir.as_path(), &files);
        named.extend(round_inputs::beside(forge, run, of, (prs, false)).await?);
    }
    // The review has what its call was given, which may be nobody's.
    let mut given = round_inputs::reviewed(&dir)?;
    given.retain(|pr| !all.contains(pr) && !named.contains(pr));
    let of = (row.name.as_str(), dir.as_path(), &files);
    named.extend(round_inputs::beside(forge, run, of, (given, true)).await?);
    for pr in named {
        if !all.contains(&pr) {
            all.push(pr);
        }
    }
    // No row names what another step's owner handed over last. It counts for no PR that
    // this step's row has.
    let unlisted: Vec<&String> = all.iter().filter(|pr| !row.mr.contains(pr)).collect();
    if unlisted.is_empty() {
        return Ok(all);
    }
    for other in run.table()?.steps.iter().filter(|it| it.name != row.name) {
        let path = run.dir.join("steps").join(&other.name).join(TRANSFER_FILE);
        let Some(text) = read_optional_text(&path)? else {
            continue;
        };
        let theirs = Transfer::parse(&text)
            .map_err(|why| unread(&path, &why))?
            .prs;
        if let Some(pr) = unlisted.iter().find(|pr| theirs.contains(pr)) {
            return Err(round_inputs::claimed_by_both(&row.name, pr, &other.name));
        }
    }
    Ok(all)
}

/// The PRs that the review of `step` was given, but for those of another step by its row or
/// its rounds' records.
fn reviewed(run: &Run, dir: &Path, step: &str) -> Result<Vec<String>, String> {
    let mut prs = Vec::new();
    for pr in round_inputs::reviewed(dir)? {
        if round_inputs::taken(run, step, &pr)?.is_none() {
            prs.push(pr);
        }
    }
    Ok(prs)
}

/// The step `row` with its PRs, those of its last transfer too, at the heads
/// that they have on the forge: an owner may have pushed past the recorded ones
/// and got no further. With it the heads that tell whether something due is
/// history: none where only the record of a round names the PRs, since that
/// proves no PR to be the step's.
///
/// # Errors
/// Names a record or a PR that can't be read.
pub(super) fn current(run: &Run, row: &Step, dir: &Path) -> Result<(Step, Vec<String>), String> {
    let mut known = row.clone();
    if let Some(text) = read_optional_text(&dir.join(TRANSFER_FILE))? {
        let made = Transfer::parse(&text)?;
        if made.step != row.name {
            let why = format!("it is of the step {}", made.step);
            return Err(unread(&dir.join(TRANSFER_FILE), &why));
        }
        for (pr, head) in made.prs.iter().zip(&made.heads) {
            if !known.mr.contains(pr) {
                known.mr.push(pr.clone());
                known.head.push(head.clone());
            }
        }
        if known.head.is_empty() {
            // The state has none of a PR that was pushed since.
            known.head.clone_from(&made.heads);
        }
    }
    let own = known.mr.clone();
    // With none at all, those of a record stand in below.
    if !own.is_empty() {
        let read = if row.mr.is_empty() {
            last_read(dir, &row.name)?
        } else {
            reviewed(run, dir, &row.name)?
        };
        known
            .mr
            .extend(read.into_iter().filter(|pr| !own.contains(pr)));
    }
    let now = at_current_heads(run, &known, dir, Role::Owner, &BTreeMap::new())?;
    let heads = now.mr.iter().zip(&now.head);
    let heads = heads
        .filter(|(pr, _)| own.contains(pr))
        .map(|(_, head)| head.clone())
        .collect();
    Ok((now, heads))
}

/// Why an owner that waits in its turn has nothing more to wait for.
fn over(run: &Run, step: &str, requests: &[Request]) -> Result<Option<String>, String> {
    let table = run.table()?;
    if named_step(&table, step)?.state.is_finished() {
        return Ok(Some("the step is done".to_owned()));
    }
    if let Owner::Lost(why) = owner(requests) {
        return Ok(Some(format!("the step has another owner: {why}")));
    }
    session_over(run, requests)
}

/// Why an agent that waits in its turn is asked nothing more: its session's end,
/// or a successor.
///
/// # Errors
/// Names a ledger that can't be read.
pub(super) fn session_over(run: &Run, requests: &[Request]) -> Result<Option<String>, String> {
    if let Owner::Lost(why) = owner(requests) {
        return Ok(Some(format!("another agent took over: {why}")));
    }
    if run.exists("tripped") || run.drains() {
        return Ok(Some("the session ends".to_owned()));
    }
    let key = run.session().1;
    let last = match loop_of(run) {
        Some(dir) => ledger(&dir)?.pop(),
        None => None,
    };
    Ok(last.and_then(|last| {
        if last.id == key {
            (last.verdict != "-").then(|| "the session has ended".to_owned())
        } else {
            Some("another session has the step".to_owned())
        }
    }))
}

/// A line for each clone that the owners of `step` worked in, those of earlier sessions
/// too: what one that is gone never pushed is only there.
fn clones(run: &Run, step: &str) -> Vec<String> {
    let (clones, unread) = cleaning::clones_of_owners(run, step);
    let clones = clones.iter().map(|clone| {
        let (path, git) = (clone.path.display(), if clone.is_left { GIT_LEFT } else { ".git" });
        let head = read_optional_file(&clone.path.join(git).join("HEAD")).unwrap_or_default();
        let branch = head.trim().strip_prefix("ref: refs/heads/");
        let on = branch.map_or_else(String::new, |branch| format!(" on {branch}"));
        if clone.is_left {
            format!("clone {path}{on}: its agent fell silent, and may still write there. Copy its work from it, with {GIT_LEFT} as its .git")
        } else {
            format!("clone {path}{on}")
        }
    });
    let unread = unread.iter().map(|why| {
        format!(
            "note a clone of the step may be where nothing can be read: {}",
            one_line(why)
        )
    });
    clones.chain(unread).collect()
}

/// The open request as its owner reads it, with everything that came since.
fn shown(run: &Run, dir: &Path, step: &str, requests: &[Request], open: &Request) -> Verb {
    let table = run.table()?;
    let row: &Step = named_step(&table, step)?;
    let (now, unread) = match current(run, row, dir) {
        Ok(now) => (now, None),
        // Without the forge nothing says that a red is history.
        Err(why) => ((row.clone(), Vec::new()), Some(why)),
    };
    let (now, heads) = now;
    let mut due = open.due.clone();
    join(&mut due, take(dir, open.number, &heads)?);
    due.retain(|one| still_counts(one, &heads));
    let mut lines = vec![format!("request {}", open.name())];
    lines.extend(due.iter().map(Due::line));
    // What the operator decided stands in the note, which its brief had before.
    let decided = |one: &Due| matches!(one.cause, Cause::Unblocked | Cause::Answered);
    let words = note_words(dir, &table, row)?;
    let mut had = NoteKnown::of(dir)?.unwrap_or_else(|| NoteKnown {
        known: words.clone(),
        ..NoteKnown::default()
    });
    if due.iter().any(decided) {
        lines.push(format!(
            "step-note {}",
            told_note(&one_line(&split::told(&table, row, &row.note)))
        ));
    } else if let Some(what) = changed(&had.known, &words) {
        // Why `advance` ended may have told it.
        let told = |one: &Due| one.evidence.iter().any(|it| it.ends_with(&what));
        if !due.iter().any(told) {
            lines.push(format!("step-note changed: {}", told_note(&what)));
        }
    }
    lines.extend(super::declined::notes(run)?);
    let heads = now.mr.iter().zip(&now.head);
    lines.extend(heads.map(|(pr, head)| {
        let recorded = row.mr.iter().zip(&row.head).find(|(own, _)| *own == pr);
        match recorded.filter(|(_, recorded)| *recorded != head) {
            Some((_, recorded)) => format!("pr {pr} {head}, pushed since {recorded}"),
            None => format!("pr {pr} {head}"),
        }
    }));
    let heads_known = unread.is_none();
    if let Some(why) = unread {
        let why = one_line(&why);
        lines.push(format!(
            "note the heads are the recorded ones, look at the PRs first: {why}"
        ));
    }
    // The run and the handle change with the session; the owner stays.
    lines.push(format!("run {}", run.dir.display()));
    lines.push(format!("step_dir {}", dir.display()));
    if let Some(number) = handles::newest_owner(dir) {
        let handle = handles::make(run, Some(step), Holder::Owner(number))?;
        lines.push(format!("handle {handle}"));
    }
    if dir.join(ACCOUNT).exists() {
        lines.push(format!("account {}", dir.join(ACCOUNT).display()));
    }
    lines.extend(rest(run, step)?.map(|rest| format!("left {rest}")));
    let before = requests.iter().rev().skip(1).find_map(|request| {
        let end = request.ended.as_ref()?;
        (end.how != How::Result)
            .then(|| format!("before {} {}", request.name(), one_line(&end.why)))
    });
    // A successor has no clone, also where the last hand-back was as it should be.
    let is_successor = open.due.iter().any(|one| one.cause == Cause::Stale);
    if before.is_some() || is_successor {
        if heads_known && now.mr.is_empty() {
            lines.push(format!("note {LOOK}"));
        }
        lines.extend(clones(run, step));
    }
    lines.extend(before);
    if open.asked.is_some() {
        lines.push("stop: you have no more time: hand back `more` now".to_owned());
    }
    // Without the PRs' heads nothing says what the review is of.
    if heads_known {
        let prs: Vec<_> = now
            .mr
            .iter()
            .cloned()
            .zip(now.head.iter().cloned())
            .collect();
        lines.extend(beside::asks(run, step, &prs, &EFFECTS)?);
    }
    lines.push(format!("expects {}", dir.join(&open.expects).display()));
    // Last: a call that failed before showed its owner nothing.
    had.shown = words;
    had.keep(dir)?;
    Ok(Outcome::ok(lines))
}
