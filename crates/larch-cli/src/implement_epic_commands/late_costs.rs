//! What a session that broke off spent after its last checkpoint (#9791):
//! recorded once its work has ended, before a later session of the loop takes
//! the costs it goes on from. Until then those costs are incomplete, by name.
//! Of one whose directory is lost, what its transcripts and its launches in the
//! epic's review still show is recorded, with the rest named as missing (#10696).

use super::{
    Run,
    checkpoint::carry_costs,
    ledger::{ledger, session_runs},
    lifting::loop_dir,
    open_costs::{self, Open},
    record_session::{Late, record},
    recovering::{COSTS, settle, still_acting, uncounted},
};
use larch_core::implement_epic::{
    cost::CARRIED_PARTIAL_FILE, forge::RunForge, ledger::LedgerRow, protocol::names_reviewers,
    table::one_line,
};
use std::path::Path;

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
    fn waits(&mut self, id: &str, why: &str) {
        self.waiting.push_str(id);
        self.waiting.push('\n');
        let fault = format!("{UNREAD}{id}: {}", one_line(why));
        self.faults.push(fault);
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
        match record_one(forge, run, dir, &row).await {
            Ok(One::Nothing) => {}
            Ok(One::Recorded(lines)) => recorded.lines.extend(lines),
            Ok(One::AtWork(why)) => {
                recorded.waits(&row.id, &why);
            }
            Err(why) => recorded.waits(&row.id, &why),
        }
    }
    for one in lost {
        match record_lost(forge, run, dir, &one).await {
            Ok(lines) => recorded.lines.extend(lines),
            Err(why) => recorded.waits(&one.key, &why),
        }
    }
    recorded
}

/// The sessions before that of `run` to record: those that the loop in `dir` knows, and
/// those it has lost.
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

/// What became of one session's costs.
enum One {
    /// It started no agent.
    Nothing,
    Recorded(Vec<String>),
    /// Its work has not ended, and what of it.
    AtWork(String),
}

async fn record_one(
    forge: &dyn RunForge,
    run: &Run,
    dir: &Path,
    row: &LedgerRow,
) -> Result<One, String> {
    let acting = still_acting(run, dir, std::slice::from_ref(row))?;
    if let Some(first) = acting.first() {
        return Ok(One::AtWork(format!("its work has not ended: {first}")));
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
    };
    let lines = record_late(forge, dir, &late).await?;
    settle(dir, &row.id, COSTS, "recorded")?;
    Ok(One::Recorded(lines))
}

async fn record_lost(
    forge: &dyn RunForge,
    run: &Run,
    dir: &Path,
    lost: &Open,
) -> Result<Vec<String>, String> {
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
    };
    record_late(forge, dir, &late).await
}

async fn record_late(forge: &dyn RunForge, dir: &Path, late: &Late) -> Result<Vec<String>, String> {
    let now = jiff::Timestamp::now().as_millisecond();
    let outcome = record(forge, now, late).await?;
    if outcome.code != 0 {
        return Err(outcome.lines.join("; "));
    }
    open_costs::end(dir, &late.key)?;
    Ok(outcome.lines)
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
    let mark = run.read_kept(CARRIED_PARTIAL_FILE)?;
    let gaps = mark.lines().filter_map(|line| {
        let (key, why) = line.strip_prefix(UNREAD)?.split_once(": ")?;
        Some((key.to_owned(), why.to_owned()))
    });
    Ok(gaps.min())
}

/// Whether a session that `run` waits for has no work under way.
pub(super) fn any_ended(run: &Run) -> Result<bool, String> {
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
    Ok(false)
}

/// Carry the costs again once the work of a session that `run` waits for has
/// ended, and again after a recording that failed: the carry's lines, none
/// while there is no such session or when nothing came of it.
///
/// # Errors
/// Names a file of the loop or of a run that can't be read.
pub(super) async fn carry_ended(forge: &dyn RunForge, run: &Run) -> Result<Vec<String>, String> {
    if !any_ended(run)? {
        return Ok(Vec::new());
    }
    let (_, key) = run.session();
    // One that can't be read is written anew.
    let before = run.read_kept(CARRIED_PARTIAL_FILE).ok();
    if before.is_none() {
        // Where it can't be, nothing is recorded that couldn't be carried.
        run.write(CARRIED_PARTIAL_FILE, "carrying\n")?;
    }
    let lines = carry_costs(forge, &run.epic(), run, &key, loop_dir(run).as_deref()).await;
    let nothing_new = run.read_kept(CARRIED_PARTIAL_FILE).ok() == before
        && !lines.iter().any(|line| line.starts_with("recorded "));
    Ok(if nothing_new { Vec::new() } else { lines })
}
