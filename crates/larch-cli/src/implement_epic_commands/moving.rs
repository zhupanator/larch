//! Moving a stopped run to another installation of larch and back (#9917):
//! the files of [`larch_core::implement_epic::installation_move`], what
//! `larch patch use --epic` checks and writes, and what every other command
//! of a moved epic is held to.

use super::{
    Run, allowance,
    binding::{Pace, epic_host, with_forge},
    installation::{self, Side as Found},
    ledger::{self, ledger, read_pairs},
    locks::{self, LoopHolder, SystemProcesses, loop_holder},
    looping, real_path, recovering, write_atomic,
};
use larch_core::{
    hex_lower,
    implement_epic::{
        blocks,
        installation::Installation,
        installation_move::{MOVES_DIR, Move, Moves, Side, Stage},
        ledger::{LedgerRow, loop_key, loop_name},
        lift::{disk, lift_settings},
        operator_answers::{ASKED, parse_asked},
    },
};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// The directory beside the records that keeps the text of each pin a move
/// names, by its SHA-256.
const PINS_DIR: &str = "pins";

pub(super) fn sha(text: &str) -> String {
    hex_lower(&Sha256::digest(text))
}

fn moves_dir() -> Result<PathBuf, String> {
    Ok(super::bindings::state_dir()?.join(MOVES_DIR))
}

fn record_path(host: &str, epic: &str) -> Result<PathBuf, String> {
    Ok(moves_dir()?.join(loop_name(&loop_key(host, epic))))
}

/// How to go on when a record of a move is damaged.
fn damaged(epic: &str, path: &Path, why: &str) -> String {
    format!(
        "larch cannot tell which installation the run of {epic} moved to: {}: {why}. Put that file and the loop's {} back as they were. Nothing of the run was changed.",
        path.display(),
        ledger::LEDGER
    )
}

/// The moves of `epic`; none for an epic that was never moved.
///
/// # Errors
/// Refuses a record that can't be read, is not whole, or is another epic's.
fn read(epic: &str) -> Result<Option<Moves>, String> {
    let host = epic_host(epic)?;
    let path = record_path(&host, epic)?;
    let text = match fs::read_to_string(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        text => text.map_err(|error| damaged(epic, &path, &error.to_string()))?,
    };
    let moves = Moves::parse(&text).map_err(|why| damaged(epic, &path, &why))?;
    if moves.epic != epic || moves.host != host {
        let why = format!("it is of {} on {}", moves.epic, moves.host);
        return Err(damaged(epic, &path, &why));
    }
    Ok(Some(moves))
}

fn write(moves: &Moves) -> Result<(), String> {
    let path = record_path(&moves.host, &moves.epic)?;
    if moves.list.is_empty() {
        return ledger::remove_file(&path);
    }
    make_dir(&moves_dir()?)?;
    write_atomic(&path, &moves.render()?)
}

fn make_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))
}

/// Keep the text of `pin`, and return its SHA-256.
fn keep_pin(pin: &Installation) -> Result<String, String> {
    let text = pin.render()?;
    let name = sha(&text);
    let dir = moves_dir()?.join(PINS_DIR);
    make_dir(&dir)?;
    write_atomic(&dir.join(&name), &text)?;
    Ok(name)
}

/// The pin of `side`, as the move recorded it.
fn pin_of(side: &Side) -> Result<Installation, String> {
    let path = moves_dir()?.join(PINS_DIR).join(&side.pin);
    let text = fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let pin = Installation::parse(&text)?;
    if sha(&text) != side.pin || pin.root != side.root {
        return Err(format!("{} has changed", path.display()));
    }
    Ok(pin)
}

/// The newest move of an epic, where it stands, and the ledger that says so.
pub struct Standing {
    moves: Moves,
    pub stage: Stage,
    rows: Vec<LedgerRow>,
}

/// What a `loop-start` saw of the epic's newest move when it was admitted.
#[derive(Debug, Eq, PartialEq)]
pub struct Seen(Move, Stage);

/// The newest move of `epic` and where it stands.
///
/// # Errors
/// As [`standing`].
pub fn seen(epic: &str) -> Result<Option<Seen>, String> {
    Ok(standing(epic)?.map(|one| Seen(one.newest().clone(), one.stage)))
}

/// Where the run of `epic` stands; none for an epic that was never moved.
///
/// # Errors
/// Refuses a move whose record and ledger are missing or do not agree.
pub fn standing(epic: &str) -> Result<Option<Standing>, String> {
    let Some(moves) = read(epic)? else {
        return Ok(None);
    };
    let path = record_path(&moves.host, epic)?;
    // A parsed record has a move.
    let Some(newest) = moves.list.first() else {
        return Ok(None);
    };
    let rows = ledger(Path::new(&newest.loop_dir)).map_err(|why| damaged(epic, &path, &why))?;
    let stage = newest
        .stage(&rows)
        .map_err(|why| damaged(epic, &path, &why))?;
    Ok(Some(Standing { moves, stage, rows }))
}

impl Standing {
    /// The newest move.
    pub fn newest(&self) -> &Move {
        &self.moves.list[0]
    }

    /// Whether session `id` ran before a move of this run. A record's older
    /// moves are of the same ledger, or of a loop that is over.
    fn superseded(&self, id: &str) -> Result<bool, String> {
        self.newest().supersedes(&self.rows, id)
    }

    /// Whether the session that comes next is the move's own.
    pub fn is_prepared(&self) -> bool {
        self.stage == Stage::Prepared
    }

    fn undo_command(&self) -> String {
        format!("`larch patch use --undo --epic {}`", self.moves.epic)
    }

    /// The refusal of a command while the move waits for its first session.
    fn waits(&self) -> String {
        let to = &self.newest().to.root;
        format!(
            "the run of {epic} is to go on with larch at {to}, and its next session is not started: start it with `claude --plugin-dir {to}` and `/implement-epic {epic}`, or cancel the move with {}. Nothing was changed.",
            self.undo_command(),
            epic = self.moves.epic,
        )
    }

    /// Refuse the run at `run` when it ended before the move, or is none of
    /// the moved run's while that goes on.
    fn check_run(&self, run: &Path) -> Result<(), String> {
        let pairs = read_pairs(&run.join(ledger::RUN_TSV));
        let id = pairs.get("id").map_or("", String::as_str);
        let known = self.rows.iter().any(|row| row.id == id);
        if self.superseded(id)? || (!known && self.stage == Stage::Taken) {
            let newest = self.newest();
            return Err(format!(
                "{} is superseded: the run of {} went on from {} with larch at {}, so nothing more is done with that one. Go on in the loop {}.",
                run.display(),
                self.moves.epic,
                newest.from.root,
                newest.to.root,
                newest.loop_dir
            ));
        }
        Ok(())
    }
}

/// Whether a move of `epic` names `pin` as an installation of its run: the
/// one reason to run a larch outside the running one's plugin cache.
///
/// # Errors
/// As [`read`].
pub fn names(epic: &str, pin: &Installation) -> Result<bool, String> {
    let pinned = sha(&pin.render()?);
    let Some(moves) = read(epic)? else {
        return Ok(false);
    };
    let named = moves
        .list
        .iter()
        .flat_map(|one| [&one.from, &one.to])
        .find(|side| side.root == pin.root && side.pin == pinned);
    Ok(match named {
        Some(Side { patch: Some(_), .. }) => {
            crate::patch_commands::verified(Path::new(&pin.root)).map(|_| true)?
        }
        named => named.is_some(),
    })
}

/// What a `loop-start` of an epic with a move is held to.
pub struct Next {
    /// The installation the move goes to, while it waits for its session.
    pub pin: Option<Installation>,
    /// The steps the stopped run left of its `--limit`, when none is given.
    pub limit: Option<usize>,
}

/// The check of a `loop-start` of `epic` in the loop directory `dir`, before
/// anything else and again under the loop's lock.
///
/// # Errors
/// Refuses another scratch directory while the moved run goes on, a
/// continuation of a superseded run, and a prepared move with no allowance.
pub fn admit_start(start: &installation::Start, carried: Option<&Path>) -> Result<Next, String> {
    let none = Next {
        pin: None,
        limit: None,
    };
    let Some(standing) = standing(start.epic)? else {
        return Ok(none);
    };
    if let Some(run) = carried {
        standing.check_run(run)?;
    }
    let newest = standing.newest();
    let going = matches!(standing.stage, Stage::Prepared | Stage::Taken);
    if going && real_path(start.dir)? != Path::new(&newest.loop_dir) {
        let scratch = Path::new(&newest.loop_dir)
            .parent()
            .and_then(Path::parent)
            .unwrap_or_else(|| Path::new(&newest.loop_dir));
        return Err(format!(
            "the run of {} goes on in {} with larch at {}: start it with the scratch directory {}. Nothing was changed.",
            start.epic,
            newest.loop_dir,
            newest.to.root,
            scratch.display()
        ));
    }
    if !standing.is_prepared() {
        return Ok(none);
    }
    if start.given.is_some() {
        return Err(format!(
            "a start that takes a move goes on from the epic's own continuation: give no other. {}",
            standing.waits()
        ));
    }
    let held = blocks::read_block(start.body, "continuation").unwrap_or_default();
    if sha(held.trim()) != newest.continuation {
        return Err(format!(
            "the continuation of {} has changed since the move was prepared: cancel the move with {} and prepare it again. Nothing was changed.",
            start.epic,
            standing.undo_command()
        ));
    }
    let limit = match start.limit {
        Some(given) => Some(given),
        None => match allowance::left(start.dir, start.epic, &standing.rows, start.body) {
            allowance::Left::Unlimited => None,
            allowance::Left::Steps(left) => Some(left),
            left => return Err(left.line(start.epic, "")),
        },
    };
    let pin = pin_of(&newest.to).map_err(|why| format!("{why}. {}", standing.waits()))?;
    Ok(Next {
        pin: Some(pin),
        limit,
    })
}

/// The check of every other verb of the run `run` or the loop of `epic`.
///
/// # Errors
/// Refuses any while a move waits for its session, and a superseded run's.
pub fn admit_other(epic: &str, run: Option<&Path>) -> Result<(), String> {
    let Some(standing) = standing(epic)? else {
        return Ok(());
    };
    if standing.is_prepared() {
        return Err(standing.waits());
    }
    run.map_or(Ok(()), |run| standing.check_run(run))
}

/// `move-check`: whether this larch can go on with the loop in `args.at`. It
/// changes nothing. Its lines are the pin this larch would be recorded by.
///
/// # Errors
/// Names what of the run's state this larch can't read.
pub fn check(args: &super::MoveCheckArgs) -> super::Verb {
    let root = super::bindings::env("CLAUDE_PLUGIN_ROOT")
        .ok_or_else(|| "CLAUDE_PLUGIN_ROOT is unset".to_owned())?;
    let body = body_of(&args.epic)?;
    readable(&args.at, &args.epic, &body)?;
    let pin = installation::running(Path::new(&root))?;
    Ok(super::Outcome::ok(
        pin.render()?.lines().map(str::to_owned).collect(),
    ))
}

fn readable(dir: &Path, epic: &str, body: &str) -> Result<(), String> {
    let rows = ledger(dir)?;
    blocks::read_state(body, 2)?.ok_or_else(|| format!("{epic} holds no state"))?;
    ledger::choose_continuation(dir, epic, None, &rows, body)?;
    looping::read_template(
        &looping::session_template(Path::new(
            &super::bindings::env("CLAUDE_PLUGIN_ROOT").unwrap_or_default(),
        ))?,
        Path::new(&super::bindings::env("CLAUDE_PLUGIN_ROOT").unwrap_or_default()),
    )
    .map(|_| ())
}

/// The open epic's description, its parts put back.
fn body_of(epic: &str) -> Result<String, String> {
    with_forge(epic, async |forge, _| {
        let view = forge
            .read_epic(epic)
            .await
            .map_err(|error| error.to_string())?;
        if !view.open {
            return Err(format!("{epic} is closed: no run of it goes on"));
        }
        blocks::parts::unfold(forge, epic, &view.body).await
    })
}

/// The one loop directory on this machine whose run of `epic` stopped.
fn stopped_loop(epic: &str) -> Result<PathBuf, String> {
    let mut found = Vec::new();
    for dir in installation::loop_dirs(epic)? {
        if !dir.exists() {
            continue;
        }
        let rows = ledger(&dir)?;
        if rows
            .last()
            .is_some_and(|row| !matches!(row.verdict.as_str(), "done" | "limit"))
        {
            found.push(dir);
        }
    }
    match found.as_slice() {
        [dir] => Ok(dir.clone()),
        [] => Err(format!("this machine holds no stopped run of {epic}")),
        many => Err(format!(
            "this machine holds {} runs of {epic} that have not ended, and larch cannot tell which one to move: {}",
            many.len(),
            many.iter()
                .map(|dir| dir.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// Refuse a run of `epic` in `dir` that is not quiet, and return the row of
/// its stopped session and the digest of the continuation the epic holds.
fn quiet(dir: &Path, epic: &str, body: &str) -> Result<(LedgerRow, String), String> {
    let rows = ledger(dir)?;
    let last = rows
        .last()
        .filter(|row| row.verdict == "blocked")
        .ok_or_else(|| {
            format!("the last session of the run of {epic} is not concluded `blocked`: end it with `loop-end`, or let the run go on until it stops")
        })?;
    let roots = ledger::run_root_dirs(dir)?;
    let run = Run {
        dir: ledger::concluded_run(dir, epic, &roots, &[])?,
    };
    let acting = recovering::still_acting(&run, dir, last)?;
    if !acting.is_empty() {
        return Err(format!(
            "the stopped run of {epic} is not quiet: {}. Wait for each, or stop the jobs with `implement-epic stop-jobs --run {}`",
            acting.join("; "),
            run.dir.display()
        ));
    }
    let asked = parse_asked(&super::granting::read_ledger(&dir.join(ASKED))?)?;
    if ledger::answered(dir) || !asked.is_empty() {
        return Err(format!(
            "an answer of the run of {epic} is pending: give it to a session of the installation the run has now, with `/implement-epic {epic}`, before the run moves"
        ));
    }
    let lifts = lift_settings(super::bindings::env)
        .and_then(|settings| disk::unrestored(&settings.state_dir, None))
        .map_err(|why| format!("larch cannot tell whether an approval restoration is outstanding ({why}): run `implement-epic approvals restore`"))?;
    if !lifts.is_empty() {
        return Err(
            "an approval restoration is outstanding: run `implement-epic approvals restore` first"
                .to_owned(),
        );
    }
    let held = blocks::read_block(body, "continuation").unwrap_or_default();
    // The hand-back's own file is on the epic word for word, or the epic's is
    // what the session handed back.
    let written = last.continuation == "epic"
        || fs::read_to_string(&last.continuation).is_ok_and(|text| text.trim() == held.trim());
    if held.trim().is_empty()
        || !written
        || ledger::choose_continuation(dir, epic, None, &rows, body)? != "epic"
    {
        return Err(format!(
            "{epic} does not hold the continuation of session {}: write it there with a checkpoint of {} first",
            last.session,
            run.dir.display()
        ));
    }
    Ok((last.clone(), sha(held.trim())))
}

/// Prepare the move of `epic`'s stopped run to the installation at `to`: the
/// patched copy `patch`, or on the way back the one the move left.
/// `fits` judges the installation the run has now, by its pin.
///
/// # Errors
/// Refuses a run that is not quiet, and an installation that is not whole,
/// not of the run, or can't read the run's state.
pub fn prepare(
    epic: &str,
    to: &Found,
    fits: &dyn Fn(&Installation) -> Result<(), String>,
    pace: &Pace,
) -> Result<Vec<String>, String> {
    let earlier = standing(epic)?;
    if let Some(standing) = earlier.as_ref().filter(|one| one.is_prepared()) {
        // The same command again: the move is there.
        return if standing.newest().to.root == to.root.display().to_string() {
            lines(standing)
        } else {
            Err(standing.waits())
        };
    }
    let dir = match &earlier {
        Some(one) if one.stage == Stage::Taken => PathBuf::from(&one.newest().loop_dir),
        _ => stopped_loop(epic)?,
    };
    // The check runs the target, so it comes before any lock.
    quiet(&dir, epic, &body_of(epic)?)?;
    let target = installation::ask(&to.root, &dir, epic).map_err(|why| {
        format!(
            "larch at {} cannot go on with the run of {epic}: {why}. Nothing was changed.",
            to.root.display()
        )
    })?;
    locked(epic, &dir, pace, || {
        let body = body_of(epic)?;
        let (row, continuation) = quiet(&dir, epic, &body)?;
        let own = installation::kept_pin(&dir, epic)?;
        fits(&own)?;
        if own.root == target.root {
            return Err(format!("the run of {epic} has that installation already"));
        }
        let newest = Move {
            loop_dir: real_path(&dir)?.display().to_string(),
            session: row.session,
            id: row.id,
            loop_id: row.loop_id,
            continuation,
            from: Side {
                patch: crate::patch_commands::identifier(Path::new(&own.root))?,
                root: own.root.clone(),
                pin: keep_pin(&own)?,
            },
            to: Side {
                root: target.root.clone(),
                pin: keep_pin(&target)?,
                patch: to.patch.clone(),
            },
        };
        if to.pin.as_ref().is_some_and(|pin| *pin != newest.to.pin) {
            return Err(format!(
                "larch at {} is not the one the run of {epic} had before its move",
                target.root
            ));
        }
        let mut moves = read(epic)?.unwrap_or(Moves {
            host: epic_host(epic)?,
            epic: epic.to_owned(),
            list: Vec::new(),
        });
        moves.list.insert(0, newest);
        write(&moves)
    })?;
    let standing = standing(epic)?.ok_or("the move was not recorded")?;
    lines(&standing)
}

/// `larch patch use --undo --epic`: cancel a prepared move, or prepare the
/// move back.
///
/// # Errors
/// Refuses an epic whose run is on no patched copy, and as [`prepare`].
pub fn undo(epic: &str, pace: &Pace) -> Result<Vec<String>, String> {
    let nothing = || format!("the run of {epic} was not moved, so there is nothing to undo");
    let now = standing(epic)?.ok_or_else(nothing)?;
    let newest = now.newest().clone();
    if !now.is_prepared() {
        if now.stage != Stage::Taken || newest.to.patch.is_none() {
            return Err(nothing());
        }
        let to = Found {
            root: PathBuf::from(&newest.from.root),
            patch: newest.from.patch.clone(),
            pin: Some(newest.from.pin),
        };
        return prepare(epic, &to, &|_| Ok(()), pace);
    }
    let dir = Path::new(&newest.loop_dir);
    locked(epic, dir, pace, || {
        let mut now = standing(epic)?.ok_or_else(nothing)?;
        if !now.is_prepared() || *now.newest() != newest {
            return Err(format!(
                "the move of {epic} was just taken: undo that instead"
            ));
        }
        // A start that failed late can have left the target's pin: put the
        // run's own back first, so that a cancel cut short can be repeated.
        installation::keep(dir, epic, &pin_of(&newest.from)?)?;
        now.moves.list.remove(0);
        write(&now.moves)
    })?;
    Ok(vec![
        format!("cancelled\t{epic}"),
        format!("installation\t{}", newest.from.root),
    ])
}

/// Run `act` under the epic's write lock and the ledger's lock of `dir`, with
/// no live loop of the epic.
fn locked(
    epic: &str,
    dir: &Path,
    pace: &Pace,
    act: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let locks = looping::epic_locks(epic, dir, &super::bindings::env)?;
    let line = locks::write_line("patch-use", epic, "-");
    locks::hold_blocking(pace, &locks.write, &line)?;
    let result = (|| {
        let holder = fs::read_to_string(&locks.looping).ok();
        // No process has the number 0, so any live loop refuses the move.
        if let LoopHolder::Live { pid, dir } =
            loop_holder(holder.as_deref(), 0, &SystemProcesses::new())
        {
            return Err(format!(
                "a live loop of {epic} runs: process {pid}, loop {dir}. End it first"
            ));
        }
        let _ledger = super::operator_answers::hold_ledger(pace, dir)?;
        act()
    })();
    locks::unlock(&locks.write, &line);
    result
}

/// How to go on with a prepared move.
fn lines(standing: &Standing) -> Result<Vec<String>, String> {
    let newest = standing.newest();
    let epic = &standing.moves.epic;
    let dir = Path::new(&newest.loop_dir);
    let left = allowance::left(dir, epic, &standing.rows, &body_of(epic)?);
    let quoted = newest.to.root.replace('\'', r"'\''");
    Ok(vec![
        format!("moved\t{epic}\t{}\t{}", newest.from.root, newest.to.root),
        format!("loop\t{}", newest.loop_dir),
        format!("restart\tclaude --plugin-dir '{quoted}'"),
        left.line(epic, ""),
    ])
}
