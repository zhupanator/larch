//! Moving a stopped run to another installation of larch and back (#9917):
//! the files of [`larch_core::implement_epic::installation_move`], what
//! `larch patch use --epic` checks and writes, and what every other command
//! of a moved epic is held to.

use super::{
    ImplementEpicCommand, Run, allowance,
    binding::{Pace, epic_host, normalize_epic, with_forge},
    bindings, cleaning,
    installation::{self, Side as Found},
    ledger::{self, ledger, read_pairs},
    locks::{self, EpicLocks, LoopHolder, SystemProcesses, loop_holder},
    looping, real_path, recovering, write_atomic,
};
use crate::patch_commands;
use larch_core::{
    hex_lower,
    implement_epic::{
        bindings::Binding,
        blocks,
        installation::{INSTALLATION_FILE, Installation},
        installation_move::{MOVES_DIR, Mark, Move, Moves, RunName, Side, Stage},
        ledger::{LedgerRow, loop_key, loop_name},
        lift::{disk, lift_settings},
        operator_answers::{ASKED, parse_asked},
        origins::{Input, typed},
        read_optional,
        records::is_session_key,
    },
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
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

/// The name of `epic`'s record: that of its loop directories.
fn name_on(host: &str, epic: &str) -> String {
    loop_name(&loop_key(host, epic))
}

/// The name of the record of the loop in `dir`; none for a directory that is
/// not named as `loop-start` names it.
fn name_of(dir: &Path) -> Option<String> {
    let name = dir.file_name()?.to_str()?;
    name.starts_with("loop-").then(|| name.to_owned())
}

/// The names that a record of `epic` may have on this machine, whichever host
/// it is on: those the evidence beside the pins has, those of its loops, whose
/// installation is recorded before any move, and that on its own forge. The
/// record of another epic is never read.
fn names_of(epic: &str) -> Result<BTreeSet<String>, String> {
    let mut names: BTreeSet<String> = installation::moved_names(epic)?.into_iter().collect();
    names.extend(
        installation::loop_dirs(epic)?
            .iter()
            .filter_map(|dir| name_of(dir)),
    );
    names.extend(epic_host(epic).ok().map(|host| name_on(&host, epic)));
    Ok(names)
}

/// How to go on when a record of a move is damaged.
fn damaged(epic: &str, path: &Path, why: &str) -> String {
    format!(
        "larch cannot tell which installation the run of {epic} moved to: {}: {why}. Put that file and the loop's {} back as they were. Nothing of the run was changed.",
        path.display(),
        ledger::LEDGER
    )
}

/// The moves of `epic` in the record `name`; none for an epic that was never
/// moved.
///
/// # Errors
/// Refuses a record that can't be read, is not whole, is another epic's, or
/// is gone while the evidence of it is there.
fn read(epic: &str, name: &str) -> Result<Option<Moves>, String> {
    let path = moves_dir()?.join(name);
    let bad = |why: &str| damaged(epic, &path, why);
    let Some(text) = read_optional(&path).map_err(|why| bad(&why))? else {
        return if installation::moved_names(epic)?
            .iter()
            .any(|own| own == name)
        {
            Err(bad("it is missing"))
        } else {
            Ok(None)
        };
    };
    let moves = Moves::parse(&text).map_err(|why| bad(&why))?;
    if moves.epic != epic || name_on(&moves.host, epic) != name {
        return Err(bad(&format!("it is of {} on {}", moves.epic, moves.host)));
    }
    Ok(Some(moves))
}

/// Write the record of `moves`, then the evidence of it; without a move left,
/// remove both the other way round. Cut short in between, the record alone is
/// there, and the same command again completes either.
fn write(moves: &Moves) -> Result<(), String> {
    let name = name_on(&moves.host, &moves.epic);
    let dir = moves_dir()?;
    if moves.list.is_empty() {
        installation::note_moved(&moves.epic, &name, false)?;
        return ledger::remove_file(&dir.join(name));
    }
    make_dir(&dir)?;
    write_atomic(&dir.join(&name), &moves.render()?)?;
    installation::note_moved(&moves.epic, &name, true)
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
    standing_in(epic, &name_on(&epic_host(epic)?, epic))
}

/// [`standing`] by the name of the record, for a command that knows no host.
fn standing_in(epic: &str, name: &str) -> Result<Option<Standing>, String> {
    let Some(moves) = read(epic, name)? else {
        return Ok(None);
    };
    let path = moves_dir()?.join(name);
    // A parsed record has a move.
    let Some(newest) = moves.list.first() else {
        return Ok(None);
    };
    let rows = rows_of(newest).map_err(|why| damaged(epic, &path, &why))?;
    let stage = newest.stage(&rows).map_err(|why| {
        let lost = if is_lost(newest) {
            format!(
                " When they are lost for good, give the move up: {}.",
                give_up_command(epic)
            )
        } else {
            String::new()
        };
        damaged(epic, &path, &why) + &lost
    })?;
    Ok(Some(Standing { moves, stage, rows }))
}

/// Every standing of `epic`: that of the record `name`, or without a name one
/// for each host.
fn standings(epic: &str, name: Option<String>) -> Result<Vec<Standing>, String> {
    let names = name.map_or_else(|| names_of(epic), |name| Ok(BTreeSet::from([name])))?;
    names
        .iter()
        .filter_map(|name| standing_in(epic, name).transpose())
        .collect()
}

/// The ledger of the loop that `one` is of. One of a move that is over may be
/// lost, and then says nothing.
fn rows_of(one: &Move) -> Result<Vec<LedgerRow>, String> {
    match ledger(Path::new(&one.loop_dir)) {
        Err(_) if one.is_over() => Ok(Vec::new()),
        rows => rows,
    }
}

/// Whether the ledger of the loop that `one` is of is gone.
fn is_lost(one: &Move) -> bool {
    let path = Path::new(&one.loop_dir).join(ledger::LEDGER);
    fs::symlink_metadata(path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

fn give_up_command(epic: &str) -> String {
    let words = give_up_words(epic);
    format!(
        "once the operator typed `{words}` as a whole message, `larch patch use --give-up --epic {epic} --words '{words}'`"
    )
}

/// The one message by which the operator gives up the moved run of `epic`.
fn give_up_words(epic: &str) -> String {
    format!("give up the moved run of {epic}")
}

/// The run at `dir`, as its `run.tsv` names it.
fn run_name(dir: &Path) -> RunName {
    let mut pairs = read_pairs(&dir.join(ledger::RUN_TSV));
    let mut take = |key: &str| pairs.remove(key).unwrap_or_default();
    RunName {
        id: take("id"),
        loop_id: take("loop_id"),
        loop_dir: take("loop"),
        by_key: false,
    }
}

/// The session `key` of `epic`, with the loop it is bound to on this machine.
/// A key that is none is left to the verb, which refuses it.
fn key_name(epic: &str, key: &str) -> Result<RunName, String> {
    let bound = if is_session_key(key) {
        bindings::read_binding(key, epic)?.unwrap_or_default()
    } else {
        Binding::default()
    };
    Ok(RunName {
        id: key.to_owned(),
        loop_id: bound.loop_id.unwrap_or_default(),
        loop_dir: bound.loop_dir,
        by_key: true,
    })
}

/// The loop directories of `epic` that its moves name, where `dir` is the one
/// that a start is of.
///
/// # Errors
/// As [`read`].
pub fn loops_moved(epic: &str, dir: &Path) -> Result<Vec<PathBuf>, String> {
    let moves = name_of(dir).map(|name| read(epic, &name)).transpose()?;
    Ok(moves.flatten().map_or_default(|moves| {
        let dirs = moves.list.into_iter().map(|one| one.loop_dir.into());
        dirs.collect()
    }))
}

impl Standing {
    /// The newest move.
    pub fn newest(&self) -> &Move {
        &self.moves.list[0]
    }

    /// The newest of the recorded moves that `run` ended before, each judged
    /// by its own loop's ledger.
    fn superseding(&self, run: &RunName) -> Result<Option<&Move>, String> {
        for one in &self.moves.list {
            if one.supersedes(&rows_of(one)?, run)? {
                return Ok(Some(one));
            }
        }
        Ok(None)
    }

    /// Whether the session that comes next is the move's own.
    pub fn is_prepared(&self) -> bool {
        self.stage == Stage::Prepared
    }

    /// The command that cancels a prepared move. A repeated `--undo` prepares
    /// the way back again, so that one is cancelled by the copy it leaves.
    fn cancel_command(&self) -> String {
        let how = if self.newest().mark == Mark::Undo {
            quoted(&self.newest().from.root)
        } else {
            "--undo".to_owned()
        };
        format!("`larch patch use {how} --epic {}`", self.moves.epic)
    }

    /// The refusal of a command while the move waits for its first session.
    fn waits(&self) -> String {
        let to = &self.newest().to.root;
        format!(
            "the run of {epic} is to go on with larch at {to}, and its next session is not started: start it with `claude --plugin-dir {to}` and `/implement-epic {epic}{}`, or cancel the move with {}. Nothing was changed.",
            super::urgent::suffix(Path::new(&self.newest().loop_dir)),
            self.cancel_command(),
            epic = self.moves.epic,
        )
    }

    /// Refuse `run`, shown as `shown`, when it ended before a move, or is none
    /// of the moved run's while that goes on.
    fn check_run(&self, run: &RunName, shown: &str) -> Result<(), String> {
        let known = self.rows.iter().any(|row| row.id == run.id);
        let superseding = self.superseding(run)?;
        if superseding.is_none() && (known || self.stage != Stage::Taken) {
            return Ok(());
        }
        let one = superseding.unwrap_or_else(|| self.newest());
        Err(format!(
            "{shown} is superseded: the run of {} went on from {} with larch at {}, so nothing more is done with that one. Go on in the loop {}.",
            self.moves.epic,
            one.from.root,
            one.to.root,
            self.newest().loop_dir
        ))
    }

    /// Refuse a loop that goes on with a move and keeps another installation
    /// than that one's target, also at the same root.
    fn check_pin(&self) -> Result<(), String> {
        let newest = self.newest();
        let path = Path::new(&newest.loop_dir).join(INSTALLATION_FILE);
        if self.stage != Stage::Taken
            || read_optional(&path)?.is_some_and(|text| sha(&text) == newest.to.pin)
        {
            return Ok(());
        }
        Err(format!(
            "{} is not the record of larch at {}, which the run of {} moved to: put it back as it was. Nothing was changed.",
            path.display(),
            newest.to.root,
            self.moves.epic
        ))
    }
}

/// One word for a POSIX shell.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Whether a move of `epic`, whose loop is in `loop_dir`, names `pin` as an
/// installation of its run: the one reason to run a larch outside the running
/// one's plugin cache.
///
/// # Errors
/// As [`read`].
pub fn names(epic: &str, loop_dir: &Path, pin: &Installation) -> Result<bool, String> {
    let pinned = sha(&pin.render()?);
    let records = name_of(loop_dir).map_or_else(|| names_of(epic), |name| Ok([name].into()))?;
    for name in records {
        let list = read(epic, &name)?.map_or_default(|moves| moves.list);
        let named = list
            .iter()
            .flat_map(|one| [&one.from, &one.to])
            .find(|side| side.root == pin.root && side.pin == pinned);
        if let Some(side) = named {
            if side.patch.is_some() {
                patch_commands::verified(Path::new(&pin.root))?;
            }
            return Ok(true);
        }
    }
    Ok(false)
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
        standing.check_run(&run_name(run), &run.display().to_string())?;
    }
    standing.check_pin()?;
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
            standing.cancel_command()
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

/// The check of every other verb of the run `run` or the loop in `dir`. The
/// record is found by the loop directory's own name, never by the current
/// directory's forge.
///
/// # Errors
/// Refuses any while a move waits for its session, a superseded run's, and a
/// moved loop with another pin than the move's.
pub fn admit_other(epic: &str, dir: Option<&Path>, run: Option<&Path>) -> Result<(), String> {
    let run = run.map(|run| (run_name(run), run.display().to_string()));
    let of_run = run.as_ref().map(|(run, _)| Path::new(&run.loop_dir));
    // Without a loop, the epic is the one of this name on its own forge.
    let name = dir.or(of_run).map_or_else(
        || epic_host(epic).ok().map(|host| name_on(&host, epic)),
        name_of,
    );
    admit(
        epic,
        name,
        run.as_ref().map(|(run, shown)| (run, shown.as_str())),
    )
}

fn admit(epic: &str, name: Option<String>, run: Option<(&RunName, &str)>) -> Result<(), String> {
    for standing in standings(epic, name)? {
        if standing.is_prepared() {
            return Err(standing.waits());
        }
        if let Some((run, shown)) = run {
            standing.check_run(run, shown)?;
        }
        standing.check_pin()?;
    }
    Ok(())
}

/// The check of the verbs that name their epic, and no run or loop: `migrate`,
/// and `record-session --key`, whose key is its session.
///
/// # Errors
/// As [`admit_other`], or a binding of the key that can't be read.
pub fn admit_by_epic(command: &ImplementEpicCommand) -> Result<(), String> {
    let (epic, key) = match command {
        ImplementEpicCommand::Migrate(args) => (&args.epic, None),
        ImplementEpicCommand::RecordSession(args) if args.run.is_none() => {
            (&args.epic, args.key.as_ref())
        }
        _ => return Ok(()),
    };
    // The verb refuses an epic argument that is none, itself.
    let Ok(epic) = normalize_epic(epic) else {
        return Ok(());
    };
    let name = epic_host(&epic).ok().map(|host| name_on(&host, &epic));
    let run = key
        .map(|key| key_name(&epic, key).map(|run| (run, format!("session {key}"))))
        .transpose()?;
    admit(
        &epic,
        name,
        run.as_ref().map(|(run, shown)| (run, shown.as_str())),
    )
}

/// Hold `epic`'s write lock for a verb that writes the epic, of the run `run`
/// if it is one's, and ask the moves again: a verb admitted before a move was
/// prepared may have waited for that preparation. `checkpoint`, `rule` and
/// `migrate` take the lock here. The others that take it are `loop-start`,
/// which has the loop's lock that no move is prepared under, `loop-end`, which
/// only lets that go, and the moves themselves.
///
/// # Errors
/// As [`locks::hold`] and [`admit_other`]; the lock is let go then.
pub async fn hold_epic(
    pace: &Pace,
    lock: &Path,
    line: &str,
    epic: &str,
    run: Option<&Run>,
) -> Result<(), String> {
    locks::hold(pace, lock, line).await?;
    admit_other(epic, None, run.map(|run| run.dir.as_path())).inspect_err(|_| {
        locks::unlock(lock, line);
    })
}

/// Keep the record of `epic`'s moves up with the loop in `dir`: a moved run
/// that ended needs its ledger no more, and the evidence of the record is
/// there. Under the epic's write lock; an epic never moved writes nothing.
///
/// # Errors
/// Fails when the lock can't be had or a file can't be read or written.
pub fn keep_up(epic: &str, dir: &Path, pace: &Pace, locks: &EpicLocks) -> Result<(), String> {
    let Some(name) = name_of(dir) else {
        return Ok(());
    };
    let up = || -> Result<Option<Moves>, String> {
        let Some(mut moves) = read(epic, &name)? else {
            return Ok(None);
        };
        let noted = installation::moved_names(epic)?.contains(&name);
        Ok((end_over(&mut moves) || !noted).then_some(moves))
    };
    if up()?.is_none() {
        return Ok(());
    }
    let line = locks::write_line("moves", epic, "-");
    locks::hold_blocking(pace, &locks.write, &line)?;
    let result = up().and_then(|moves| moves.map_or(Ok(()), |moves| write(&moves)));
    locks::unlock(&locks.write, &line);
    result
}

/// Mark each move whose run ended, by its own ledger; whether any was.
fn end_over(moves: &mut Moves) -> bool {
    let mut ended = false;
    for one in moves.list.iter_mut().filter(|one| !one.is_over()) {
        let stage = rows_of(one).and_then(|rows| one.stage(&rows));
        if matches!(stage, Ok(Stage::Ended | Stage::Past)) {
            one.mark = Mark::Over;
            ended = true;
        }
    }
    ended
}

/// The patched copy a session ran.
#[derive(Debug, Eq, PartialEq)]
pub enum Ran {
    /// This one, or none: the release.
    Copy(Option<String>),
    /// This machine has no record of the session's installation.
    Unrecorded,
}

/// The patched copy the session `key` of `epic` ran, by the pin it was issued
/// under: the copy its run `run` keeps, else what this machine recorded for
/// its loop and that loop's moves.
///
/// # Errors
/// Refuses a record that can't be read, and records that do not agree.
pub fn ran(epic: &str, run: Option<&Run>, key: &str) -> Result<Ran, String> {
    let disagree = |what: &str| {
        format!("the records of session {key} name more than one installation: {what}")
    };
    let mut loop_dir = run.map_or_default(|run| run_name(&run.dir).loop_dir);
    if loop_dir.is_empty() {
        loop_dir = key_name(epic, key)?.loop_dir;
    }
    let loop_dir = Path::new(&loop_dir);
    // The same reference on another host is another epic, whose records say
    // nothing of this session.
    let own = name_of(loop_dir);
    let names = own
        .clone()
        .map_or_else(|| names_of(epic), |name| Ok([name].into()))?;
    let mut moves = Vec::new();
    for name in &names {
        moves.extend(read(epic, name)?.map_or_default(|moves| moves.list));
    }
    let mut dirs = installation::loop_dirs(epic)?;
    dirs.retain(|dir| own.is_none() || name_of(dir) == own);
    if loop_dir.is_absolute() {
        dirs.push(loop_dir.to_owned());
    }
    let recorded = recorded_of(epic, &moves, &dirs, key)?;
    let kept = run
        .map(|run| installation::read_pin(&run.dir))
        .transpose()?
        .flatten();
    let kept = match &kept {
        Some(pin) => Some((sha(&pin.render()?), pin.root.clone())),
        None => None,
    };
    if let (Some((own, root)), Some(recorded)) = (&kept, &recorded)
        && own != recorded
    {
        return Err(disagree(root));
    }
    let Some(pinned) = recorded.or_else(|| kept.as_ref().map(|(own, _)| own.clone())) else {
        return Ok(Ran::Unrecorded);
    };
    let side = moves
        .iter()
        .flat_map(|one| [&one.from, &one.to])
        .find(|side| side.pin == pinned);
    let root = match (side, kept) {
        (Some(side), _) => Some(side.root.clone()),
        (None, Some((_, root))) => Some(root),
        (None, None) => installation::loop_dirs(epic)?
            .iter()
            .filter_map(|dir| installation::read_pin(dir).ok().flatten())
            .find(|pin| pin.render().is_ok_and(|text| sha(&text) == pinned))
            .map(|pin| pin.root),
    };
    let Some(root) = root else {
        return Ok(Ran::Unrecorded);
    };
    let placed = patch_commands::copy_at(Path::new(&root))?;
    match side {
        Some(side) if placed.is_some() && placed != side.patch => Err(disagree(&root)),
        Some(side) => Ok(Ran::Copy(side.patch.clone())),
        None => Ok(Ran::Copy(placed)),
    }
}

/// The SHA-256 of the pin that the session `key` of `epic` was issued under: a
/// move of its loop after it names it, else the machine's record of the loop.
/// `dirs` are the loop directories that may be the session's. A session that no
/// ledger holds any more is of the loop its binding names.
fn recorded_of(
    epic: &str,
    moves: &[Move],
    dirs: &[PathBuf],
    key: &str,
) -> Result<Option<String>, String> {
    for dir in dirs {
        if !dir.join(ledger::LEDGER).exists() {
            continue;
        }
        let rows = ledger(dir)?;
        let Some(at) = rows.iter().position(|row| row.id == key) else {
            continue;
        };
        // The first move that stopped the loop at the session or after it.
        let after = moves.iter().rev().find(|one| {
            let stopped = rows.iter().position(|row| row.id == one.id);
            one.loop_id == rows[at].loop_id && stopped.is_some_and(|stopped| at <= stopped)
        });
        return after.map_or_else(
            || installation::recorded_sha(epic, &rows[at].loop_id),
            |one| Ok(Some(one.from.pin.clone())),
        );
    }
    let loop_id = key_name(epic, key)?.loop_id;
    let mut pins: Vec<String> = moves
        .iter()
        .filter(|one| one.id == key || one.loop_id == loop_id)
        .map(|one| one.from.pin.clone())
        .collect();
    pins.extend(installation::recorded_sha(epic, &loop_id)?);
    pins.dedup();
    if pins.len() > 1 {
        return Err(format!(
            "the records of session {key} name more than one installation: its loop {loop_id}"
        ));
    }
    Ok(pins.pop())
}

/// The patched copy a checkpoint of `run`, the session `key`'s, names: the one
/// this larch runs from, which must be the one the session was issued under.
///
/// # Errors
/// As [`ran`], or when the two differ or the running copy can't be verified.
pub fn copy_of_checkpoint(epic: &str, run: &Run, key: &str) -> Result<Option<String>, String> {
    run.protocol()?;
    let recorded = match ran(epic, Some(run), key)? {
        Ran::Copy(copy) => Some(copy),
        Ran::Unrecorded => None,
    };
    // An executable that runs from no plugin is known by its records alone.
    if super::bindings::env("CLAUDE_PLUGIN_ROOT").is_none() {
        return Ok(recorded.flatten());
    }
    let running = patch_commands::running_copy()?.map(|copy| copy.id);
    match recorded {
        Some(copy) if copy != running => {
            let shown = |copy: Option<String>| copy.unwrap_or_else(|| "a release".to_owned());
            Err(format!(
                "session {key} was issued with {}, and this larch is {}: nothing was recorded",
                shown(copy),
                shown(running)
            ))
        }
        _ => Ok(running),
    }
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
    let protocol = protocol_two_state(epic, body)?;
    ledger::choose_continuation(dir, epic, None, &rows, body)?;
    looping::read_template(
        &looping::session_template(
            Path::new(&super::bindings::env("CLAUDE_PLUGIN_ROOT").unwrap_or_default()),
            protocol,
        )?,
        Path::new(&super::bindings::env("CLAUDE_PLUGIN_ROOT").unwrap_or_default()),
    )
    .map(|_| ())
}

/// The protocol of a description's state. Refuses one that is missing or that
/// this larch doesn't run.
fn protocol_two_state(epic: &str, body: &str) -> Result<u8, String> {
    blocks::read_state(body, &super::bindings::runs())?
        .map(|state| state.table.protocol)
        .ok_or_else(|| format!("{epic} holds no state"))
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

/// The one loop directory on this machine whose run of `epic` stopped. The
/// same reference on another host is another epic.
fn stopped_loop(epic: &str) -> Result<PathBuf, String> {
    let name = name_on(&epic_host(epic)?, epic);
    let mut found = Vec::new();
    for dir in installation::loop_dirs(epic)? {
        if name_of(&dir).as_ref() != Some(&name) || !dir.exists() {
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
            "this machine holds {} runs of {epic} that have not ended, and larch cannot tell which one to move: {}. Choose the one that goes on: move the directory of each other one, which no session is to go on with, away to another place, and give the command again",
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
/// `earlier` is the session an earlier move of the same run stopped at: it and
/// those before were quiet then.
fn quiet(
    dir: &Path,
    epic: &str,
    body: &str,
    earlier: Option<&str>,
) -> Result<(LedgerRow, String), String> {
    let rows = ledger(dir)?;
    let last = rows
        .last()
        .filter(|row| row.verdict == "blocked")
        .ok_or_else(|| {
            format!("the last session of the run of {epic} is not concluded `blocked`: end it with `loop-end`, or let the run go on until it stops")
        })?;
    let (roots, unread) = cleaning::roots_in(dir.parent().unwrap_or(dir), epic);
    let run = Run {
        dir: ledger::concluded_run(dir, epic, &roots, &unread)?,
    };
    super::check_loop_pin(dir)?;
    run.protocol()?;
    protocol_two_state(epic, body)?;
    let begun = rows
        .iter()
        .rposition(|row| {
            matches!(row.verdict.as_str(), "done" | "limit") || Some(row.id.as_str()) == earlier
        })
        .map_or(0, |at| at + 1);
    // A run that can't be told from one of the loop's may have live jobs.
    if let Some(place) = unread.first() {
        return Err(format!(
            "larch cannot tell whether a run of {epic} still works: {place}"
        ));
    }
    ledger::check_runs(dir, epic, &roots, &rows[begun..])?;
    let acting = recovering::still_acting(&run, dir, &rows[begun..])?;
    if !acting.is_empty() {
        return Err(format!(
            "the stopped run of {epic} is not quiet: {}. Wait for each, or stop the jobs with `implement-epic stop-jobs --run {}`",
            acting.join("; "),
            run.dir.display()
        ));
    }
    let asked = parse_asked(&super::granting::read_ledger(&dir.join(ASKED))?)?;
    if !asked.is_empty() || ledger::owes_answer(dir, body)? {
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
    let whole = super::readers::whole(dir.parent(), Some(dir), body);
    let whole = blocks::read_block(&whole, "continuation").unwrap_or_default();
    let written = last.continuation == "epic"
        || fs::read_to_string(&last.continuation).is_ok_and(|text| text.trim() == whole.trim());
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

/// Put the record of `epic`'s moves under `now`, its reference since its
/// repository has another name, and the loop in `dirs.0` in `dirs.1`.
///
/// # Errors
/// Refuses a damaged record, and fails when one can't be written.
pub fn relocate(epic: &str, now: &str, dirs: (&str, &str)) -> Result<(), String> {
    let name = name_on(&epic_host(epic)?, epic);
    // The evidence goes before the record: broken off between the two, the
    // record is written again.
    let Some(mut moves) = read(epic, &name)? else {
        return Ok(());
    };
    now.clone_into(&mut moves.epic);
    for one in moves.list.iter_mut().filter(|one| one.loop_dir == dirs.0) {
        dirs.1.clone_into(&mut one.loop_dir);
    }
    write(&moves)?;
    installation::note_moved(epic, &name, false)?;
    ledger::remove_file(&moves_dir()?.join(&name))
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
        let newest = standing.newest();
        if newest.mark == Mark::Undo && Path::new(&newest.from.root) == to.root {
            return cancel(epic, newest, pace);
        }
        standing.check_same(to)?;
        return again(epic, standing, pace);
    }
    let taken = earlier.as_ref().filter(|one| one.stage == Stage::Taken);
    let dir = match taken {
        Some(one) => PathBuf::from(&one.newest().loop_dir),
        None => stopped_loop(epic)?,
    };
    let stopped = taken.map(|one| one.newest().id.as_str());
    // The check runs the target, so it comes before any lock.
    quiet(&dir, epic, &body_of(epic)?, stopped)?;
    if let Some(pin) = &to.pin {
        // Nothing of an earlier installation runs before all of it is the one
        // the move left; a new copy was verified by its receipt.
        verify_left(to, pin).map_err(|why| {
            format!(
                "larch at {} is not the one the run of {epic} had before its move: {why}. Nothing was changed.",
                to.root.display()
            )
        })?;
    }
    let target = installation::ask(&to.root, &dir, epic).map_err(|why| {
        format!(
            "larch at {} cannot go on with the run of {epic}: {why}. Nothing was changed.",
            to.root.display()
        )
    })?;
    if to.pin.as_ref().is_some_and(|pin| *pin != target) {
        return Err(format!(
            "larch at {} is not the one the run of {epic} had before its move",
            target.root
        ));
    }
    let body = locked(epic, &dir, true, pace, || {
        // Another preparation may have come first.
        if let Some(standing) = standing(epic)?.filter(Standing::is_prepared) {
            standing.check_same(to)?;
            write(&standing.moves)?;
            return body_of(epic);
        }
        let body = body_of(epic)?;
        let (row, continuation) = quiet(&dir, epic, &body, stopped)?;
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
                patch: patch_commands::identifier(Path::new(&own.root))?,
                root: own.root.clone(),
                pin: keep_pin(&own)?,
            },
            to: Side {
                root: target.root.clone(),
                pin: keep_pin(&target)?,
                patch: to.patch.clone(),
            },
            mark: if to.pin.is_some() {
                Mark::Undo
            } else {
                Mark::Open
            },
        };
        let host = epic_host(epic)?;
        let mut moves = read(epic, &name_on(&host, epic))?.unwrap_or_else(|| Moves {
            host,
            epic: epic.to_owned(),
            list: Vec::new(),
        });
        end_over(&mut moves);
        moves.list.insert(0, newest);
        write(&moves)?;
        Ok(body)
    })?;
    let standing = standing(epic)?.ok_or("the move was not recorded")?;
    Ok(lines(&standing, &body))
}

/// Refuse the installation `to` that a move left when it is not `pin`, as that
/// move recorded it.
fn verify_left(to: &Found, pin: &Installation) -> Result<(), String> {
    if Path::new(&pin.root) != to.root {
        return Err(format!("its record is of {}", pin.root));
    }
    installation::unchanged(pin)?;
    if patch_commands::identifier(&to.root)? == to.patch {
        Ok(())
    } else {
        Err("it is another patched copy".to_owned())
    }
}

impl Standing {
    /// Refuse to prepare a move to `to` while one to another place waits.
    fn check_same(&self, to: &Found) -> Result<(), String> {
        let target = &self.newest().to;
        if Path::new(&target.root) == to.root && target.patch == to.patch {
            Ok(())
        } else {
            Err(self.waits())
        }
    }
}

/// The same command again, for a move that is prepared: complete its record,
/// and say how to go on.
fn again(epic: &str, standing: &Standing, pace: &Pace) -> Result<Vec<String>, String> {
    let dir = Path::new(&standing.newest().loop_dir);
    let locks = looping::epic_locks(epic, &super::bindings::env)?;
    keep_up(epic, dir, pace, &locks)?;
    Ok(lines(standing, &body_of(epic)?))
}

/// `larch patch use --undo --epic`: cancel a prepared move, or prepare the
/// move back. Repeated once the way back is prepared, it says how to go on
/// with that again.
///
/// # Errors
/// Refuses an epic whose run is on no patched copy, and as [`prepare`].
pub fn undo(epic: &str, pace: &Pace) -> Result<Vec<String>, String> {
    let nothing = || format!("the run of {epic} was not moved, so there is nothing to undo");
    let now = standing(epic)?.ok_or_else(nothing)?;
    let newest = now.newest();
    if now.is_prepared() {
        return if newest.mark == Mark::Undo {
            again(epic, &now, pace)
        } else {
            cancel(epic, newest, pace)
        };
    }
    if now.stage != Stage::Taken || newest.to.patch.is_none() {
        return Err(nothing());
    }
    let to = Found {
        root: PathBuf::from(&newest.from.root),
        patch: newest.from.patch.clone(),
        pin: Some(pin_of(&newest.from)?),
    };
    prepare(epic, &to, &|_| Ok(()), pace)
}

/// Cancel the prepared move `newest` of `epic`.
fn cancel(epic: &str, newest: &Move, pace: &Pace) -> Result<Vec<String>, String> {
    let dir = Path::new(&newest.loop_dir);
    locked(epic, dir, true, pace, || {
        let now = standing(epic)?.filter(|now| now.is_prepared() && now.newest() == newest);
        let Some(mut now) = now else {
            return Err(format!(
                "the move of {epic} was just taken or cancelled: look again before you undo it"
            ));
        };
        // A start that was cut short can have left the target's pin and its
        // own limit: put the run's back first, so that a cancel cut short can
        // be repeated.
        ledger::settle_limit(dir, &now.rows)?;
        installation::keep(dir, epic, &pin_of(&newest.from)?)?;
        now.moves.list.remove(0);
        write(&now.moves)
    })?;
    Ok(vec![
        format!("cancelled\t{epic}"),
        format!("installation\t{}", newest.from.root),
    ])
}

/// `larch patch use --give-up --epic --words`: end the moves of `epic` whose
/// loop's ledger is lost, on the operator's typed `words`, so that a new run
/// may start. The runs before stay superseded.
///
/// # Errors
/// Refuses while the ledger is there or a loop of the epic lives, a run that
/// ended, and words that are not [`give_up_words`], blanks and letter case
/// aside, or that `inputs`, the host's operator inputs, do not hold.
pub fn give_up(
    epic: &str,
    words: &str,
    inputs: &[Input],
    pace: &Pace,
) -> Result<Vec<String>, String> {
    let name = name_on(&epic_host(epic)?, epic);
    let lost = || -> Result<Moves, String> {
        let moves = read(epic, &name)?.ok_or_else(|| {
            format!("the run of {epic} was not moved: there is nothing to give up")
        })?;
        let mut open = moves.list.iter().filter(|one| !one.is_over()).peekable();
        if open.peek().is_none() {
            return Err(format!(
                "the moved run of {epic} has ended: a new one starts by the usual rules"
            ));
        }
        let kept = open.find(|one| !is_lost(one)).map(|one| {
            format!(
                "the ledger of the moved run of {epic} is in {}, so it is not given up: go on with it, or undo the move with `larch patch use --undo --epic {epic}`",
                one.loop_dir
            )
        });
        kept.map_or(Ok(moves), Err)
    };
    lost()?;
    let wanted = give_up_words(epic).to_lowercase();
    if !words
        .to_lowercase()
        .split_whitespace()
        .eq(wanted.split_whitespace())
    {
        return Err(format!(
            "the operator's words do not give up the moved run of {epic}: ask them to type `{}`, and nothing else in that message",
            give_up_words(epic)
        ));
    }
    typed(inputs, words)?;
    let dir = moves_dir()?;
    locked(epic, &dir, false, pace, || {
        let mut moves = lost()?;
        for one in &mut moves.list {
            one.mark = Mark::Over;
        }
        write(&moves)
    })?;
    Ok(vec![format!("given-up\t{epic}")])
}

/// [`give_up`] on the words the operator typed in this host.
///
/// # Errors
/// As [`give_up`], or a transcript that can't be read.
pub fn give_up_here(epic: &str, words: &str, pace: &Pace) -> Result<Vec<String>, String> {
    give_up(epic, words, &super::origins::host_inputs()?, pace)
}

/// What a test does while a command is between its look and its lock.
#[cfg(test)]
type Act = std::rc::Rc<dyn Fn()>;

#[cfg(test)]
thread_local! {
    static MEANWHILE: std::cell::RefCell<Option<Act>> = const { std::cell::RefCell::new(None) };
}

/// Do `act` once: in this thread's next admission of a start once it read the
/// moves, or before the lock of its next preparation or cancel.
#[cfg(test)]
pub fn set_meanwhile(act: Act) {
    MEANWHILE.with(|slot| *slot.borrow_mut() = Some(act));
}

#[cfg(test)]
pub fn meanwhile() {
    if let Some(act) = MEANWHILE.with(|slot| slot.borrow_mut().take()) {
        act();
    }
}

/// Run `act` under the epic's write lock and, with `ledger`, the ledger's lock
/// of `dir`, with no live loop of the epic.
pub(super) fn locked<T>(
    epic: &str,
    dir: &Path,
    ledger: bool,
    pace: &Pace,
    act: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let locks = looping::epic_locks(epic, &super::bindings::env)?;
    let line = locks::write_line("patch-use", epic, "-");
    #[cfg(test)]
    meanwhile();
    locks::hold_blocking(pace, &locks.write, &line)?;
    let result = (|| {
        let holder = read_optional(&locks.looping)?;
        // No process has the number 0, so any live loop refuses the move.
        match loop_holder(holder.as_deref(), 0, &SystemProcesses::new()) {
            LoopHolder::Free => {}
            LoopHolder::Live { pid, dir } => {
                return Err(format!(
                    "a live loop of {epic} runs: process {pid}, loop {dir}. End it first"
                ));
            }
            LoopHolder::Unknown => return Err(locks::unknown_loop(&locks.looping)),
        }
        locks.refuse_older_loop(epic, 0, &SystemProcesses::new())?;
        let _ledger = ledger
            .then(|| super::operator_answers::hold_ledger(pace, dir))
            .transpose()?;
        act()
    })();
    locks::unlock(&locks.write, &line);
    result
}

/// How to go on with a prepared move; `body` is the epic's description.
fn lines(standing: &Standing, body: &str) -> Vec<String> {
    let newest = standing.newest();
    let epic = &standing.moves.epic;
    let dir = Path::new(&newest.loop_dir);
    let left = allowance::left(dir, epic, &standing.rows, body);
    let lines = vec![
        format!("moved\t{epic}\t{}\t{}", newest.from.root, newest.to.root),
        format!("loop\t{}", newest.loop_dir),
        format!("restart\tclaude --plugin-dir {}", quoted(&newest.to.root)),
        left.line(epic, ""),
    ];
    super::urgent::resumed(dir, lines)
}
