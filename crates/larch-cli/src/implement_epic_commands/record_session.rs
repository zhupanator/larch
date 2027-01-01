//! `record-session` (#9152): record one session that ended without its last
//! checkpoint from its transcripts, keeping what its last checkpoint
//! already recorded. It writes the session's comments only, never the body.

use super::{
    Outcome, RecordSessionArgs, Run, Verb,
    binding::{normalize_epic, with_forge},
    bindings::{read_binding, runs},
    check_pin,
    checkpoint::{shown, update_from, write_comments},
    installation::loop_dirs,
    ledger::{ledger, session_runs},
    lifting::loop_dir,
    loop_driver::{LoopRow, recorded_late},
    moving::{self, Ran},
    readers::{self, Readers},
    recovering::run_gone,
    review_anew::launches_gone,
    watching::{
        CliCosts, agent_files, agents_of_session, calls_of, check_transcript, launched_by,
        prices_of, recorded_agents, session_dir_of, step_names,
    },
};
use larch_core::implement_epic::{
    authority::session_comments,
    bindings::transcript_id,
    blocks::{self, parts},
    cost::{
        AgentFile, AgentRow, Amount, CheckpointLine, Members, Pricing, Skills, StepFigures,
        check_note, check_priced,
        cli::{CALLS_GAP, is_review_gap},
        cli_identity, dollars4, loop_missing_line, missing_lines, parse_context_line, parse_drain,
        parse_trip_line, prices_read_line, read_agents_in, recorded_late_line, render_agents,
        render_checkpoints, render_drains, render_session, session_kept, show_cents,
        transcript_line,
    },
    forge::{Comment, RunForge},
    protocol,
    records::{Costs, gather, is_session_key, parse_costs},
    utc_now,
    version::{parse_patch_line, parse_skill_line, patch_line},
    withheld_words::{self, Hidden},
};
use larch_core::review_engine::costs::{ExecutionKey, tells_as_much};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

/// The six step and average columns of the session row, in order.
const FIGURES: [&str; 6] = [
    "steps_finished",
    "average_finished",
    "steps_started",
    "average_started",
    "targets_counted",
    "average_skills",
];

/// The loop driver's transcript by protocol 2's rules: the run's
/// `transcript` record, else the session's binding, else `given`.
fn find_transcript(
    run: Option<&Run>,
    key: &str,
    epic: &str,
    given: Option<&Path>,
) -> Result<PathBuf, String> {
    if let Some(run) = run {
        let written = run.read("transcript");
        if !written.trim().is_empty() {
            return check_transcript(Path::new(written.trim()));
        }
    }
    if let Some(binding) = read_binding(key, epic)? {
        return check_transcript(Path::new(&binding.transcript));
    }
    given.map_or_else(
        || {
            Err(
                "the transcript is unknown: no run record or binding names one; pass --transcript"
                    .to_owned(),
            )
        },
        check_transcript,
    )
}

/// The session's earlier costs comment, read back, and its text.
type Earlier = Option<(Costs, String)>;

/// The session's earlier costs comment among the trusted ones; none when the
/// session was never recorded. With `again`, the run's directory is there to
/// price its calls again, so a replacement of the comment cut short is no
/// refusal: it gives none, and a line that says what is no longer known.
fn earlier_costs(
    comments: &[Comment],
    key: &str,
    again: bool,
) -> Result<(Earlier, Option<String>), String> {
    let gathered = gather(comments);
    if let Some(fault) = gathered
        .faults
        .iter()
        .find(|fault| fault.session == key && fault.block == "costs" && fault.unreadable)
    {
        if fault.unfinished && again {
            return Ok((None, Some(format!("earlier unread {key}: {}", fault.why))));
        }
        let way = if fault.unfinished {
            "; give the session's run directory with --run"
        } else {
            ""
        };
        return Err(format!(
            "the session's costs comment cannot be read: {}{way}",
            fault.why
        ));
    }
    let Some(joined) = gathered
        .sessions
        .get(key)
        .and_then(|blocks| blocks.get("costs"))
    else {
        return Ok((None, None));
    };
    let (costs, _) = parse_costs(&joined.text)
        .map_err(|why| format!("the session's costs comment cannot be read: {why}"))?;
    Ok((Some((costs, joined.text.clone())), None))
}

/// What the session's priced transcripts give.
struct Priced {
    members: Members,
    driver: LoopRow,
    read_date: String,
    transcript_id: Option<String>,
}

/// The costs comment's text: the session's tables from its transcripts,
/// with the earlier rows' skills and step figures, the earlier checkpoint
/// lines, the drain, and the earlier context, tripwire and skill lines kept,
/// and the line of `patch`, the patched copy the session ran.
fn compose(
    key: &str,
    session: u32,
    priced: &Priced,
    earlier: Option<&(Costs, String)>,
    draining: &str,
    note: &str,
    patch: Option<&str>,
) -> String {
    let named = format!("{key}.{session}");
    let row = earlier.and_then(|(costs, _)| costs.session_row(key));
    let cell = |name: &str| {
        row.and_then(|row| row.get(name))
            .map_or_else(|| "-".to_owned(), Clone::clone)
    };
    let figures = StepFigures(FIGURES.map(cell));
    let driver_skill = earlier
        .and_then(|(costs, _)| {
            costs
                .session
                .iter()
                .find(|row| row.get("session").map(String::as_str) == Some(key))
        })
        .and_then(|row| row.get("skill"))
        .map_or_else(|| "-".to_owned(), Clone::clone);
    let points: Vec<CheckpointLine> = earlier
        .into_iter()
        .flat_map(|(costs, _)| &costs.checkpoints)
        .filter(|line| line.get("session") == Some(&named))
        .filter_map(|line| {
            let cells: Vec<&str> = ["time", "requests", "context", "dollars", "finished"]
                .iter()
                .map(|name| line.get(*name).map_or("", String::as_str))
                .collect();
            CheckpointLine::parse(&cells.join("\t"))
        })
        .collect();
    let drain = if parse_drain(draining).is_some() {
        draining.to_owned()
    } else {
        earlier
            .into_iter()
            .flat_map(|(costs, _)| &costs.drains)
            .find(|line| line.get("session") == Some(&named))
            .map_or_default(|line| {
                let at = |name: &str| line.get(name).map_or("", String::as_str);
                format!("{}\t{}\n", at("time"), at("context"))
            })
    };
    let mut parts = vec![
        render_agents(key, session, &priced.members.rows, priced.driver.row()),
        render_session(
            key,
            session,
            &priced.members.rows,
            priced.driver.driver(),
            &format!("session {session}"),
            Skills {
                session: &cell("skill"),
                loop_driver: &driver_skill,
            },
            &figures,
            note,
            priced.members.gaps.is_empty(),
        ),
        render_checkpoints(&named, &points),
    ];
    parts.extend(render_drains(&named, &drain));
    let kept = earlier
        .map_or("", |(_, text)| text.as_str())
        .lines()
        .filter(|line| {
            parse_context_line(line).is_some()
                || parse_trip_line(line).is_some()
                || parse_skill_line(line).is_some()
        })
        .map(str::to_owned)
        .chain(patch.map(patch_line));
    let tagged = priced
        .driver
        .line()
        .map(str::to_owned)
        .into_iter()
        .chain(kept)
        .chain(missing_lines(&priced.members.rows, &priced.members.gaps))
        .chain(
            priced
                .driver
                .row()
                .and_then(|row| loop_missing_line(&row.gaps)),
        )
        .chain([prices_read_line(&priced.read_date)])
        .chain(priced.transcript_id.as_deref().map(transcript_line))
        .chain([recorded_late_line(&utc_now())]);
    parts.extend(tagged.map(|line| line + "\n"));
    parts.join("\n")
}

/// The patched copy that the costs comment of the session `key` names: the one
/// its installation's records say it `ran`, else the `earlier` comment's.
///
/// # Errors
/// Refuses an earlier comment that names another copy than those records.
fn patch_of(
    ran: &Ran,
    earlier: Option<&(Costs, String)>,
    key: &str,
) -> Result<Option<String>, String> {
    let named = earlier.and_then(|(_, text)| text.lines().find_map(parse_patch_line));
    match ran {
        Ran::Copy(copy) if named.is_some() && named != *copy => Err(format!(
            "the costs comment of session {key} names the patched copy {}, and this machine recorded {} for it: nothing was recorded",
            named.unwrap_or_default(),
            copy.as_deref().unwrap_or("a release")
        )),
        Ran::Copy(copy) => Ok(copy.clone()),
        Ran::Unrecorded => {
            eprintln!(
                "this machine has no record of the installation of session {key}: its costs record names {}",
                named.as_deref().unwrap_or("no patched copy")
            );
            Ok(named)
        }
    }
}

/// The loop directories that this machine's records name for the session `key`
/// of `epic`: its binding's or, without one, each whose ledger holds the
/// session. The same reference on another host is another epic, whose damaged
/// ledger says nothing of a session that is bound.
///
/// # Errors
/// Fails on a record that can't be read.
pub(super) fn loops_of(epic: &str, key: &str) -> Result<Vec<PathBuf>, String> {
    if let Some(binding) = read_binding(key, epic)? {
        return Ok(vec![PathBuf::from(binding.loop_dir)]);
    }
    let mut dirs = Vec::new();
    for dir in loop_dirs(epic)? {
        if ledger(&dir)?.iter().any(|row| row.id == key) {
            dirs.push(dir);
        }
    }
    Ok(dirs)
}

/// The protocol of the session `key` of `epic` whose run directory is gone,
/// which its prices go by (#9549): what `state`, the epic's own record, and
/// the session's loop name.
///
/// # Errors
/// Refuses two that differ, a loop directory that is there and has lost its
/// pin, and a session whose protocol nothing names, as when its loop directory
/// was cleaned away before the epic had a state.
pub fn protocol_of(epic: &str, key: &str, state: Option<u8>) -> Result<u8, String> {
    let mut records = vec![("the epic's state block".to_owned(), state)];
    for dir in loops_of(epic, key)? {
        match fs::symlink_metadata(&dir) {
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            _ => records.push((dir.display().to_string(), Some(check_pin(&dir)?))),
        }
    }
    let records: Vec<(&str, Option<u8>)> = records
        .iter()
        .map(|(what, protocol)| (what.as_str(), *protocol))
        .collect();
    let runs = runs();
    let named = runs.agreed(&records)?;
    runs.settled(&format!("session {key}"), named)
}

/// Whose words `epic` doesn't show, by the table of the session's `run` or,
/// with that gone, by the epic's own.
///
/// # Errors
/// Fails on a forge error, and on a record that cannot be read.
async fn hidden_words(
    forge: &dyn RunForge,
    run: Option<&Run>,
    epic: &str,
) -> Result<Hidden, String> {
    let state = if let Some(run) = run {
        readers::named(run)?
    } else {
        let view = (forge.read_epic(epic).await).map_err(|error| error.to_string())?;
        let body = parts::unfold(forge, epic, &view.body).await?;
        blocks::read_state(&body, &runs())?.unwrap_or_default()
    };
    Ok(Readers::new(forge, epic).hidden(&state, run).await)
}

/// The protocol of the session `key` and the names of its steps, which keep a
/// step's agent from being charged to a work (#9184): its run's or, with the
/// run directory gone, those of the state block in the epic's body.
/// `Ok(Err(why))` is a session whose protocol can't be told.
///
/// # Errors
/// Fails on a forge error, and on a record that cannot be read.
async fn protocol_and_steps(
    forge: &dyn RunForge,
    run: Option<&Run>,
    epic: &str,
    key: &str,
) -> Result<Result<(u8, Vec<String>), String>, String> {
    if let Some(run) = run {
        return Ok(Ok((run.protocol()?, step_names(run)?)));
    }
    let view = forge
        .read_epic(epic)
        .await
        .map_err(|error| error.to_string())?;
    let body = parts::unfold(forge, epic, &view.body).await?;
    let state = blocks::check_protocol(&body, &runs())?;
    let steps = super::ledger::steps_in(&body)?;
    Ok(protocol_of(epic, key, state).map(|protocol| (protocol, steps)))
}

/// The agents of `session` priced, and under protocol 2 the run's panel
/// CLI calls as a checkpoint prices them (#9183); `Ok(Err(why))` names an
/// unpriced model. A work agent's description a step's could also have
/// stays the step's: `steps` names them (#9184).
///
/// `earlier`, the session's last costs comment, shows that the session
/// started and keeps what it recorded, and with no run directory the panel's
/// `cli:` rows and what it says is missing of them, which can't be read again
/// (#9526, #9794). So it does for the calls of a run that is gone. `launches` are those
/// that the epic's review has on record.
///
/// # Errors
/// Fails when no agent is described `session <session>` in `transcript`'s
/// session and no costs comment is there.
fn price_session<'a>(
    runs: impl Iterator<Item = &'a Run>,
    steps: &[String],
    files: &[AgentFile],
    pricing: &Pricing,
    (session, recorded, earlier): (u32, &[String], Option<&Costs>),
    (launches, run_gone): (CliCosts, bool),
    transcript: &Path,
) -> Result<Result<Members, String>, String> {
    let runs: Vec<&Run> = runs.collect();
    let all = read_agents_in(files, pricing, steps);
    let rows = earlier.map_or(&[][..], |costs| &costs.rows);
    let mut members = session_kept(&all, session, recorded, rows, runs.is_empty() || run_gone);
    if let Err(why) = check_priced(&members.rows) {
        return Ok(Err(why));
    }
    // Neither the calls nor the shared rows kept of the earlier comment
    // account for the session's own agent.
    if members.gaps.is_empty() && !members.rows.iter().any(|row| row.role == "session") {
        if earlier.is_none() {
            return Err(format!(
                "no agent described `session {session}` in {}",
                transcript.display()
            ));
        }
        // A comment that names no agent still shows that the session started.
        members
            .gaps
            .push(format!("the agent `session {session}` has no files"));
    }
    let mut cli = match calls_of(runs.iter().copied(), pricing) {
        Ok(cli) => cli,
        Err(why) => return Ok(Err(why)),
    };
    cli.add(launches);
    members.gaps.extend(cli.gaps);
    // The session is over: what the call spends is not in it yet.
    let running = |call| format!("{CALLS_GAP}: under way {call}");
    members.gaps.extend(cli.under_way.into_iter().map(running));
    let mut calls = cli.rows;
    give_way(&mut members.rows, &mut calls);
    members.rows.extend(calls);
    if run_gone {
        members.gaps.push(format!(
            "{CALLS_GAP}: a run directory of the session is gone"
        ));
    }
    if runs.is_empty() {
        let missing = earlier.into_iter().flat_map(|costs| &costs.missing);
        members.gaps.extend(
            missing
                .filter(|(item, what)| item == "-" && what.starts_with(CALLS_GAP))
                .filter(|(_, what)| !is_review_gap(what))
                .map(|(_, what)| what.clone()),
        );
    }
    Ok(Ok(members))
}

/// What the session's agents cost to the cent; with a gap, at least that.
fn spent_shown(members: &Members) -> String {
    let spent: Amount = members.rows.iter().map(|row| row.cost).sum();
    show_cents(if members.gaps.is_empty() {
        spent
    } else {
        spent.lacking()
    })
}

/// The start of the line of a session recorded late.
const RECORDED_LATE: &str = "recorded-late ";

pub fn record_session(args: &RecordSessionArgs) -> Verb {
    check_note(&args.note)?;
    let epic = normalize_epic(&args.epic)?;
    let run = args.run.as_deref().map(Run::open).transpose()?;
    let key = match (&run, &args.key) {
        (Some(run), _) => {
            let (number, key) = run.session();
            if number != args.session {
                return Err(format!(
                    "the run is session {number}'s, not session {}'s",
                    args.session
                ));
            }
            if run.epic() != epic {
                return Err(format!("the run is {}'s, not {epic}'s", run.epic()));
            }
            key
        }
        (None, Some(key)) => key.clone(),
        (None, None) => return Err("--run or --key is required".to_owned()),
    };
    if !is_session_key(&key) {
        return Err(format!(
            "`{key}` is no session key (the session's start, YYYYMMDDTHHMMSSZ, or its id, YYYYMMDDTHHMMSSZ-<4 hex>)"
        ));
    }
    let of_run = run.as_ref().map(|run| launches_gone(run, args.session));
    let launches_gone = of_run.transpose()?.unwrap_or_default();
    let late = Late {
        epic: epic.clone(),
        session: args.session,
        key,
        run,
        loop_dir: None,
        transcript: args.transcript.clone(),
        note: args.note.clone(),
        keeps_note: false,
        is_lost: false,
        launches_gone,
    };
    with_forge(&epic, async |forge, pace| {
        record(forge, pace.now_millis(), &late).await
    })
}

/// Take out of `kept`, the rows of an earlier comment, each call that `calls`
/// have a row of their own for. Of a launch under protocol 3 the row that tells
/// more stays, since a run directory can hold an older copy.
pub(super) fn give_way(kept: &mut Vec<AgentRow>, calls: &mut [AgentRow]) {
    let call = |row: &AgentRow| {
        let key = row.cli_key.as_deref()?;
        Some(cli_identity(key, &row.first, &row.last))
    };
    let shown = |row: &AgentRow| row.cost.show(dollars4);
    for new in calls {
        // Two calls can agree in all but what they cost.
        let found = |cost: bool| {
            kept.iter()
                .position(|row| call(row) == call(new) && (!cost || shown(row) == shown(new)))
        };
        if let Some(at) = found(true).or_else(|| found(false)) {
            let old = kept.remove(at);
            let is_launch = (old.cli_key.as_deref()).and_then(ExecutionKey::parse);
            if is_launch.is_some() && !tells_as_much(new, &old) {
                *new = old;
            }
        }
    }
}

/// A session to record late.
pub struct Late {
    pub epic: String,
    pub session: u32,
    pub key: String,
    /// Its run directory, the newest of several.
    pub run: Option<Run>,
    /// The directory of its loop, when the run doesn't name it.
    pub loop_dir: Option<PathBuf>,
    /// Its loop driver's transcript, when neither its run nor its binding
    /// names one.
    pub transcript: Option<PathBuf>,
    pub note: String,
    /// Whether the note of a session already recorded late stands.
    pub keeps_note: bool,
    /// Whether it was of a loop whose directory is lost.
    pub is_lost: bool,
    /// Whether launches that it made in the epic's review may be on no record.
    pub launches_gone: bool,
}

impl Late {
    /// Whether a run directory that the loop noted for the session is gone.
    fn run_gone(&self) -> Result<bool, String> {
        if self.is_lost {
            return Ok(true);
        }
        let named = self.run.as_ref().and_then(loop_dir);
        let Some(dir) = self.loop_dir.clone().or(named).filter(|dir| dir.is_dir()) else {
            return Ok(false);
        };
        let runs = session_runs(&dir, &self.epic, self.session, &self.key)?;
        run_gone(&dir, self.session, &runs)
    }
}

/// The other run directories of the session of `run`, whose panel calls are the
/// session's too: a `start-run` run again makes a further one.
///
/// # Errors
/// Names a run root that can't be read.
pub(super) fn other_runs(run: &Run) -> Result<Vec<Run>, String> {
    let Some(dir) = loop_dir(run).filter(|dir| dir.is_dir()) else {
        return Ok(Vec::new());
    };
    let (session, key) = run.session();
    let own = fs::canonicalize(&run.dir).ok();
    Ok(session_runs(&dir, &run.epic(), session, &key)?
        .into_iter()
        .filter(|dir| fs::canonicalize(dir).ok() != own)
        .map(|dir| Run { dir })
        .collect())
}

/// Whether the session `key` of `epic` has no costs comment and its transcript shows no
/// agent of it: it broke off before it spent anything.
///
/// # Errors
/// Names a record that can't be read.
pub(super) async fn never_began(
    forge: &dyn RunForge,
    epic: &str,
    session: u32,
    key: &str,
) -> Result<bool, String> {
    let transcript = find_transcript(None, key, epic, None)?;
    if !agents_of_session(&session_dir_of(&transcript), session)?.is_empty() {
        return Ok(false);
    }
    let comments = session_comments(forge, epic).await?;
    Ok(earlier_costs(&comments, key, false)?.0.is_none())
}

/// Record the session `late` at `now` (Unix milliseconds).
///
/// # Errors
/// As `record-session` refuses, with the epic unchanged.
pub async fn record(forge: &dyn RunForge, now: i64, late: &Late) -> Verb {
    let Late {
        epic,
        session,
        key,
        run,
        ..
    } = late;
    let ran = moving::ran(epic, run.as_ref(), key)?;
    let anomalies = run
        .as_ref()
        .map(|run| update_from(run, "anomalies.md"))
        .transpose()?
        .flatten();
    let draining = run.as_ref().map_or_default(|run| run.read(super::DRAINING));
    let others = run.as_ref().map_or_else(|| Ok(Vec::new()), other_runs)?;
    let transcript = find_transcript(run.as_ref(), key, epic, late.transcript.as_deref())?;
    let (files, mut gaps) = agent_files(&session_dir_of(&transcript));
    let recorded = recorded_agents(key, epic, &mut gaps);
    let transcript_id = transcript
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(transcript_id)
        .map(str::to_owned);
    let told = protocol_and_steps(forge, run.as_ref(), epic, key).await?;
    let (protocol, steps) = match told {
        Ok(told) => told,
        Err(why) => return Ok(Outcome::with_code(vec![format!("unpriced {why}")], 1)),
    };
    let table = prices_of(protocol, &Run::settings()?)?;
    let read_date = table.read_date().to_owned();
    let pricing = Pricing::Table(table);
    let comments = session_comments(forge, epic).await?;
    let (earlier, unread) = earlier_costs(&comments, key, run.is_some())?;
    let kept = earlier.as_ref().map(|(costs, _)| costs);
    // Those of a run that is there are among its calls.
    let launches = (late.loop_dir.as_deref())
        .filter(|_| run.is_none() && protocol::names_reviewers(protocol))
        .map_or_default(|dir| launched_by(dir, key));
    let mut members = match price_session(
        run.iter().chain(&others),
        &steps,
        &files,
        &pricing,
        (*session, &recorded, kept),
        (launches, late.run_gone()?),
        &transcript,
    )? {
        Ok(members) => members,
        Err(why) => return Ok(Outcome::with_code(vec![format!("unpriced {why}")], 1)),
    };
    members.gaps.extend(gaps.iter().cloned());
    if late.launches_gone {
        let gone = format!("{CALLS_GAP}: the records of the epic's review are gone");
        members.gaps.push(gone);
    }
    let driver = match recorded_late(
        run.as_ref(),
        epic,
        *session,
        key,
        &transcript,
        &pricing,
        now,
    ) {
        Ok(driver) => driver.or_recorded(earlier.as_ref()),
        Err(why) => return Ok(Outcome::with_code(vec![format!("unpriced {why}")], 1)),
    };
    let priced = Priced {
        members,
        driver,
        read_date,
        transcript_id,
    };
    let had = earlier.as_ref().and_then(|(costs, text)| {
        let late = text.lines().any(|line| line.starts_with(RECORDED_LATE));
        costs.session_row(key)?.get("note").filter(|_| late)
    });
    let note = had.filter(|_| late.keeps_note).unwrap_or(&late.note);
    let patch = patch_of(&ran, earlier.as_ref(), key)?;
    let text = compose(
        key,
        *session,
        &priced,
        earlier.as_ref(),
        &draining,
        note,
        patch.as_deref(),
    );
    let hidden = hidden_words(forge, run.as_ref(), epic).await?;
    let public = shown(&hidden, withheld_words::costs, text);
    write_comments(forge, epic, "costs", key, &public).await?;
    // The loop driver's cut is recorded once its comment is written.
    priced.driver.record()?;
    if let Some(anomalies) = anomalies {
        let public = shown(&hidden, withheld_words::anomalies, anomalies);
        write_comments(forge, epic, "anomalies", key, &public).await?;
    }
    let recorded = format!("recorded {key} {} {epic}", spent_shown(&priced.members));
    Ok(Outcome::ok(unread.into_iter().chain([recorded]).collect()))
}
