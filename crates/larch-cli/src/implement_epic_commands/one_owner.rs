//! The one owner of a step under protocol 3 (#9829): how this host reaches it,
//! what is due to it, its account of what it alone knows, and `owner-turn`, by
//! which it takes a request, asks before a push what came since, ends its turn,
//! or waits in it where the host can't wake it.
//!
//! Only the session command writes a step's requests. The owner takes what is
//! due by a rename and marks a request as taken by a file of its own, so
//! neither can lose what the other wrote.

use super::{
    Outcome, OwnerTurnArgs, Run, Verb, all_file_names,
    binding::Pace,
    handles::{self, Holder},
    ledger::ledger,
    named_step, read_file, read_optional_file,
    recovering::loop_of,
    session_requests::{back, count, requests_of},
    steps::unanswered_fix_round,
    watching::mtime,
    write_atomic,
};
use larch_adapters::remove_file_if_present;
use larch_core::{
    implement_epic::{
        advance::evidence,
        brief::{NextPhase, Phase, RoundWork},
        conflict_round::Record,
        one_owner::{Mode, Owner, join, owed_file, owed_of, owner, still_counts},
        protocol,
        requests::{Back, Cause, Channel, Due, Reason, Request, owner_of},
        settings::Settings,
        table::{Step, one_line},
        utc_now,
    },
    read_optional_text,
};
use std::{
    fs,
    io::{ErrorKind, Write as _},
    path::Path,
};

/// How the host reaches an owner, in the run's directory: the mode, when it
/// was told and why.
const MODE: &str = "owner-mode";
/// The owner's account, by the headings of a transfer's evidence.
pub(super) const ACCOUNT: &str = "account.md";
/// The agent that waits in its turn, and the run it waits in.
const WAITS: &str = "owner-waits";
/// [`super::session_requests::count`]'s name for the waits of owners in their
/// turns, apart from what they are woken for.
const WAIT_OF: &str = "owner's wait";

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
    serde_json::from_str(&read_file(&path)?).map_err(|error| unread(&path, &error))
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

/// Whether something due waits that no request has.
pub(super) fn owes(dir: &Path) -> Result<bool, String> {
    Ok(owed(dir)?.iter().any(|(_, by, _)| by.is_none()))
}

/// Everything that request `number` took of what is due, the free ones taken
/// now. A red of a head that the step's PRs have left is put aside.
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
    owed(dir)?
        .iter()
        .filter(|(_, by, _)| *by == Some(number))
        .map(|(_, _, name)| read_due(dir, name))
        .collect()
}

/// What the step's records say is due where nothing else does: the round its
/// owner left, by its findings.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn left_due(dir: &Path) -> Result<Option<Due>, String> {
    let next = read_optional_file(&dir.join("next-phase"))?;
    let next = (!next.is_empty())
        .then(|| NextPhase::parse_file(&next))
        .transpose()?;
    let (round, work) = match next.as_ref().map(|next| &next.phase) {
        Some(Phase::Round(round, work)) => (*round, *work),
        _ => match unanswered_fix_round(dir) {
            Some(round) => (round, RoundWork::Fix),
            None => return Ok(None),
        },
    };
    let path = dir.join(format!("findings-{round}.md"));
    let text = read_optional_file(&path)?;
    let cause = match work {
        RoundWork::Check => return Ok(None),
        RoundWork::Triage => Cause::Position,
        RoundWork::Fix if is_conflict(&text) => Cause::Conflict,
        RoundWork::Fix if is_red(&text) || dir.join(format!("red-{round}.json")).exists() => {
            Cause::Red
        }
        RoundWork::Fix => Cause::Repair,
    };
    let evidence = path.exists().then(|| path.display().to_string());
    Ok(Some(Due::new(cause, evidence.into_iter().collect())))
}

fn is_conflict(findings: &str) -> bool {
    Record::parse(findings).is_some_and(|record| record.target.is_some())
        || findings.contains("blocking: a conflict with ")
}

fn is_red(findings: &str) -> bool {
    let mut lines = findings.lines();
    lines.any(|line| line.starts_with("## ") && line.contains(" blocking: the job "))
}

/// The mark that request `number` of a waiting owner is taken, by its owner or,
/// to withdraw it, by the session.
fn served_file(number: u32) -> String {
    format!("served-{number}")
}

/// Take request `number` for `who`; whether nobody had.
pub(super) fn claim(dir: &Path, number: u32, who: &str) -> Result<bool, String> {
    let path = dir.join(served_file(number));
    match fs::File::create_new(&path) {
        Ok(mut file) => file
            .write_all(who.as_bytes())
            .map(|()| true)
            .map_err(|error| unread(&path, &error)),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(unread(&path, &error)),
    }
}

/// When its owner took request `number`.
pub(super) fn served(dir: &Path, number: u32) -> Option<i64> {
    let path = dir.join(served_file(number));
    let who = fs::read_to_string(&path).ok()?;
    (who == OWNER).then(|| mtime(&path)).flatten()
}

const OWNER: &str = "owner";

/// The agent that waits in its turn for the next request of the step directory
/// `dir` of `run`, its last answer written before: it acts on nothing.
pub(super) fn waiting(run: &Run, dir: &Path) -> Option<String> {
    let path = dir.join(WAITS);
    let text = fs::read_to_string(&path).ok()?;
    let (agent, of) = text.trim_end().split_once('\t')?;
    let since = mtime(&path)?;
    let quiet = mtime(&dir.join("handback.md")).is_none_or(|answer| answer <= since);
    (of == run.dir.display().to_string() && quiet).then(|| agent.to_owned())
}

/// Whether the account of the owner of request `request` is there, in form and
/// written since the request reached it.
///
/// # Errors
/// Says what is missing, and what to do.
pub(super) fn accounted(dir: &Path, request: &Request) -> Result<(), String> {
    let path = dir.join(ACCOUNT);
    let written = mtime(&path).zip(request.given);
    if !written.is_some_and(|(written, given)| written >= given) {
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
    let most = i64::try_from(settings.await_seconds).unwrap_or(150);
    let began = pace.now();
    let mut ended = args.account.is_none();
    loop {
        let requests = requests_of(&dir)?;
        let open = requests.last().filter(|last| last.is_open());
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
            write_atomic(&dir.join(ACCOUNT), &text)?;
            ended = true;
        }
        if let Some(open) = open.filter(|_| !answered) {
            let first = open.channel == Channel::Serve && claim(&dir, open.number, OWNER)?;
            if first || open.channel != Channel::Serve || served(&dir, open.number).is_some() {
                remove_file_if_present(&dir.join(WAITS))?;
                return shown(&run, &dir, &args.step, &requests, open);
            }
        }
        if mode(&run)? != Some(Mode::Waits) {
            return Ok(Outcome::ok(vec![
                "end: nothing is due. End your turn: you are woken for the next request".to_owned(),
            ]));
        }
        if let Some(why) = over(&run, &args.step, &requests)? {
            remove_file_if_present(&dir.join(WAITS))?;
            return Ok(Outcome::ok(vec![format!("end: {why}. End your turn")]));
        }
        if let Some((_, agent)) = owner_of(&requests) {
            let line = format!("{agent}\t{}\n", run.dir.display());
            write_atomic(&dir.join(WAITS), &line)?;
        }
        if pace.now() - began >= most {
            count(&run, pace, (WAIT_OF, Reason::Wait.as_str(), &args.step))?;
            return Ok(Outcome::ok(vec![
                "wait: nothing is due yet. Run `owner-turn` again, without --account, and do nothing else"
                    .to_owned(),
            ]));
        }
        larch_adapters::runtime::LarchRuntime::new()
            .map_err(|error| error.to_string())?
            .block_on(pace.sleep(settings.await_poll));
    }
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
    if run.exists("tripped") || run.exists("draining") {
        return Ok(Some("the session ends".to_owned()));
    }
    let key = run.session().1;
    let later = match loop_of(run) {
        Some(dir) => ledger(&dir)?.last().is_some_and(|last| last.id != key),
        None => false,
    };
    Ok(later.then(|| "another session has the step".to_owned()))
}

/// The open request as its owner reads it, with everything that came since.
fn shown(run: &Run, dir: &Path, step: &str, requests: &[Request], open: &Request) -> Verb {
    let table = run.table()?;
    let row: &Step = named_step(&table, step)?;
    let mut due = open.due.clone();
    join(&mut due, take(dir, open.number, &row.head)?);
    let mut lines = vec![format!("request {}", open.name())];
    lines.extend(due.iter().map(Due::line));
    let heads = row.mr.iter().zip(&row.head);
    lines.extend(heads.map(|(pr, head)| format!("pr {pr} {head}")));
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
    let before = requests.iter().rev().skip(1).find_map(|request| {
        let end = request.ended.as_ref()?;
        (end.why != "-").then(|| format!("before {} {}", request.name(), one_line(&end.why)))
    });
    lines.extend(before);
    lines.push(format!("expects {}", dir.join(&open.expects).display()));
    Ok(Outcome::ok(lines))
}
