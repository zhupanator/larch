//! What a session that broke off spent after its last checkpoint (#9791):
//! recorded once its work has ended, before a later session of the loop takes
//! the costs it goes on from. Until then those costs are incomplete, by name.
//! Of one whose directory is lost, what its transcripts and its launches in the
//! epic's review still show is recorded, with the rest named as missing (#10696).

use super::{
    Run,
    checkpoint::{CARRYING, carry_costs},
    lasting::is_folder,
    ledger::{ledger, session_runs},
    lifting::loop_dir,
    open_costs::{self, Open},
    progress,
    record_session::{Late, loops_of, never_began, record},
    recovering::{COSTS, settle, still_acting, uncounted},
    watching::awaited_of,
};
use larch_core::implement_epic::{
    cost::CARRIED_PARTIAL_FILE, forge::RunForge, ledger::LedgerRow, protocol::names_reviewers,
    table::one_line,
};
use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
};

/// The run file of the ids of the broken sessions whose costs were missing when
/// the run carried them, still at work or not recorded for a fault, a line
/// each.
const WAITING: &str = "late-costs";

/// The note of a session's row that a later session recorded.
const NOTE: &str = "broke off: recorded by a later session";

/// The same of a session whose directory is lost.
const NOTE_LOST: &str = "its directory was lost: recorded by a later session";

/// How the line of a session begins whose costs are carried in part.
const UNREAD: &str = "carried unread session ";

/// What follows the id in [`WAITING`] of a session that is recorded, but for a launch or a
/// conversation that [`awaited_of`] names.
const UNSETTLED: &str = " unsettled";

/// The line that the costs of `session` are carried in part, and why.
pub(super) fn unread_line(session: &str, why: &str) -> String {
    format!("{UNREAD}{session}: {}", one_line(why))
}

/// The oldest session of an [`unread_line`] in `mark`, and why.
pub(super) fn first_unread(mark: &str) -> Option<(String, String)> {
    let gaps = mark.lines().filter_map(|line| {
        let (key, why) = line.strip_prefix(UNREAD)?.split_once(": ")?;
        Some((key.to_owned(), why.to_owned()))
    });
    gaps.min()
}

/// What of the loop's broken sessions could be recorded, and what not.
#[derive(Default)]
pub(super) struct Recorded {
    /// A `recorded` line for each session recorded now.
    pub lines: Vec<String>,
    /// A `carried unread` line for each whose costs are incomplete.
    pub faults: Vec<String>,
    waiting: String,
}

impl Recorded {
    /// Keep what became of the session `id`.
    fn keeps(&mut self, id: &str, became: Result<One, String>) {
        match became {
            Ok(One::Nothing) => {}
            Ok(One::Recorded(lines)) => self.lines.extend(lines),
            Ok(One::Unsettled(lines, why)) => {
                self.lines.extend(lines);
                let _ = writeln!(self.waiting, "{id}{UNSETTLED}");
                self.faults.push(unread_line(id, &why));
            }
            Ok(One::Partly(lines, why)) => {
                self.lines.extend(lines);
                let _ = writeln!(self.waiting, "{id}");
                self.faults.push(unread_line(id, &why));
            }
            Ok(One::AtWork(why)) | Err(why) => {
                let _ = writeln!(self.waiting, "{id}");
                self.faults.push(unread_line(id, &why));
            }
        }
    }

    /// Keep in `run` which sessions are waited for, once their costs so far
    /// are carried. A file that can't be written is a fault line.
    pub fn keep(&self, run: &Run) -> Option<String> {
        let kept = run.write(WAITING, &self.waiting).err()?;
        Some(format!("carried unread {}", one_line(&kept)))
    }
}

/// Record each session of the loop in `dir` that broke off before that of
/// `run` and whose work has ended, once for the loop, and each other one before it
/// whose last costs are not on record.
pub(super) async fn record_ended(forge: &dyn RunForge, run: &Run, dir: &Path) -> Recorded {
    let mut recorded = Recorded::default();
    let (rows, lost) = match to_record(run, dir) {
        Ok(found) => found,
        Err(why) => {
            let fault = format!("carried unread {}", one_line(&why));
            recorded.faults.push(fault);
            return recorded;
        }
    };
    for row in rows {
        let became = record_one(forge, run, (dir, false), &row).await;
        recorded.keeps(&row.id, became);
    }
    for one in lost {
        let became = match original(&run.epic(), dir, &one.key) {
            Ok(Some((dir, row))) => record_one(forge, run, (&dir, true), &row).await,
            Ok(None) => record_lost(forge, run, dir, &one).await,
            Err(why) => Err(why),
        };
        recorded.keeps(&one.key, became);
    }
    recorded
}

/// The sessions before that of `run` to record: those that the loop in `dir` knows, and
/// those of an earlier loop.
fn to_record(run: &Run, dir: &Path) -> Result<(Vec<LedgerRow>, Vec<Open>), String> {
    let mut rows = uncounted(run, dir)?;
    let mut known = ledger(dir)?;
    let mut lost = Vec::new();
    for one in open_costs::before(run, dir)? {
        if rows.iter().any(|row| row.id == one.key) {
            continue;
        }
        // It handed back, and its last costs were never published.
        match known.iter().position(|row| row.id == one.key) {
            Some(at) => rows.push(known.remove(at)),
            None => lost.push(one),
        }
    }
    Ok((rows, lost))
}

/// The loop that the session `key` of `epic` was of, when it isn't the one in `dir` and is
/// still there, and the session in its ledger: another `TMPDIR` begins a new loop, and
/// loses nothing of the old one.
fn original(epic: &str, dir: &Path, key: &str) -> Result<Option<(PathBuf, LedgerRow)>, String> {
    for looped in loops_of(epic, key)? {
        if looped != dir
            && is_folder(&looped)?
            && let Some(row) = ledger(&looped)?.into_iter().find(|row| row.id == key)
        {
            return Ok(Some((looped, row)));
        }
    }
    Ok(None)
}

/// What became of one session's costs.
enum One {
    /// It started no agent.
    Nothing,
    Recorded(Vec<String>),
    /// The same while its work may not have ended, and what of it.
    Partly(Vec<String>, String),
    /// As far as they are known, and what may still be settled.
    Unsettled(Vec<String>, String),
    /// Its work has not ended, and what of it.
    AtWork(String),
}

/// Record the session `row` of the loop in `dir` once its work has ended. With `old` that
/// is an earlier loop, and no session of this one can say what became of the work: what is
/// known is recorded all the same, and the next session looks again.
async fn record_one(
    forge: &dyn RunForge,
    run: &Run,
    (dir, old): (&Path, bool),
    row: &LedgerRow,
) -> Result<One, String> {
    let acting = still_acting(run, dir, std::slice::from_ref(row))?;
    let why = |first| format!("its work has not ended: {first}");
    let at_work = acting.first().map(why);
    if let Some(why) = at_work.as_ref().filter(|_| !old) {
        return Ok(One::AtWork(why.clone()));
    }
    if super::recovering::started_nothing(run, dir, row)? {
        open_costs::end(dir, &row.id)?;
        settle(dir, &row.id, COSTS, "it started no agent")?;
        return Ok(One::Nothing);
    }
    let mut runs = session_runs(dir, &run.epic(), row.session, &row.id)?;
    let late = Late {
        epic: run.epic(),
        session: row.session,
        key: row.id.clone(),
        run: runs.pop().map(|dir| Run { dir }),
        loop_dir: Some(dir.to_path_buf()),
        transcript: None,
        note: NOTE.to_owned(),
        keeps_note: true,
        is_lost: false,
        review: progress::review(run)?,
    };
    let one = record_late(forge, dir, &late, at_work).await?;
    settle(dir, &row.id, COSTS, "recorded")?;
    Ok(one)
}

async fn record_lost(
    forge: &dyn RunForge,
    run: &Run,
    dir: &Path,
    lost: &Open,
) -> Result<One, String> {
    if never_began(forge, &run.epic(), lost.session, &lost.key).await? {
        open_costs::end(dir, &lost.key)?;
        return Ok(One::Nothing);
    }
    let late = Late {
        epic: run.epic(),
        session: lost.session,
        key: lost.key.clone(),
        run: None,
        loop_dir: Some(dir.to_path_buf()),
        transcript: None,
        note: NOTE_LOST.to_owned(),
        keeps_note: true,
        is_lost: true,
        review: progress::review(run)?,
    };
    record_late(forge, dir, &late, None).await
}

/// Record `late`. Its session stays known as one with costs to come while a launch of it
/// may still be settled, or while `at_work` says what may not have ended.
async fn record_late(
    forge: &dyn RunForge,
    dir: &Path,
    late: &Late,
    at_work: Option<String>,
) -> Result<One, String> {
    // Before the launches are priced: one that is settled meanwhile is priced again.
    let open = awaited_of(dir, &late.key);
    let now = jiff::Timestamp::now().as_millisecond();
    let outcome = record(forge, now, late).await?;
    if outcome.code != 0 {
        return Err(outcome.lines.join("; "));
    }
    if let Some(why) = open {
        return Ok(One::Unsettled(outcome.lines, why));
    }
    if let Some(why) = at_work {
        return Ok(One::Partly(outcome.lines, why));
    }
    open_costs::end(dir, &late.key)?;
    Ok(One::Recorded(outcome.lines))
}

/// The oldest session whose costs `run` carried in part, and why: under protocol 3 alone,
/// whose texts name it.
///
/// # Errors
/// Names the run's mark when it can't be read.
pub(super) fn first_gap(run: &Run) -> Result<Option<(String, String)>, String> {
    if !names_reviewers(run.protocol()?) {
        return Ok(None);
    }
    Ok(first_unread(&run.read_kept(CARRIED_PARTIAL_FILE)?))
}

/// Whether the costs that `run` carries have to be carried again.
fn is_pending(run: &Run) -> bool {
    let mark = run.read_kept(CARRIED_PARTIAL_FILE);
    mark.map_or(true, |mark| mark.starts_with(CARRYING))
}

/// Whether a session that `run` waits for has no work under way, or has by now settled
/// what was open when it was recorded. Also whether the last carry was cut short or failed:
/// what it recorded is in no total of `run` yet. A mark that can't be read may say so.
pub(super) fn any_ended(run: &Run) -> Result<bool, String> {
    if is_pending(run) {
        return Ok(true);
    }
    let waiting = run.read_kept(WAITING)?;
    let Some(dir) = loop_dir(run).filter(|_| !waiting.trim().is_empty()) else {
        return Ok(false);
    };
    for row in uncounted(run, &dir)? {
        if waiting.lines().any(|id| id == row.id)
            && still_acting(run, &dir, std::slice::from_ref(&row))
                .is_ok_and(|acting| acting.is_empty())
        {
            return Ok(true);
        }
    }
    let mut recorded = (waiting.lines()).filter_map(|line| line.strip_suffix(UNSETTLED));
    Ok(recorded.any(|key| awaited_of(&dir, key).is_none()))
}

/// Carry the costs again once the work of a session that `run` waits for has
/// ended, and again after a recording that failed: the carry's lines, none
/// while there is no such session or when nothing came of it. A carry that failed is told
/// each time.
///
/// # Errors
/// Names a file of the loop or of a run that can't be read, or a mark that can't be written.
pub(super) async fn carry_ended(forge: &dyn RunForge, run: &Run) -> Result<Vec<String>, String> {
    if !any_ended(run)? {
        return Ok(Vec::new());
    }
    let (_, key) = run.session();
    let before = run.read_kept(CARRIED_PARTIAL_FILE).ok();
    let lines = carry_costs(forge, &run.epic(), run, &key, loop_dir(run).as_deref()).await?;
    let nothing_new = !is_pending(run)
        && run.read_kept(CARRIED_PARTIAL_FILE).ok() == before
        && !lines.iter().any(|line| line.starts_with("recorded "));
    Ok(if nothing_new { Vec::new() } else { lines })
}
