//! What a session that broke off spent after its last checkpoint (#9791):
//! recorded once its work has ended, before a later session of the loop takes
//! the costs it goes on from. Until then those costs are incomplete, by name.

use super::{
    Run,
    checkpoint::carry_costs,
    ledger::session_runs,
    lifting::loop_dir,
    record_session::{Late, record},
    recovering::{COSTS, settle, still_acting, uncounted},
};
use larch_core::implement_epic::{
    cost::CARRIED_PARTIAL_FILE, forge::RunForge, ledger::LedgerRow, table::one_line,
};
use std::path::Path;

/// The run file of the ids of the broken sessions whose costs were missing when
/// the run carried them, still at work or not recorded for a fault, a line
/// each.
const WAITING: &str = "late-costs";

/// The note of a session's row that a later session recorded.
const NOTE: &str = "broke off: recorded by a later session";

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
    fn waits(&mut self, row: &LedgerRow, why: &str) {
        self.waiting.push_str(&row.id);
        self.waiting.push('\n');
        let fault = format!("carried unread session {}: {}", row.id, one_line(why));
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
/// `run` and whose work has ended, once for the loop.
pub(super) async fn record_ended(forge: &dyn RunForge, run: &Run, dir: &Path) -> Recorded {
    let mut recorded = Recorded::default();
    let rows = match uncounted(run, dir) {
        Ok(rows) => rows,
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
                recorded.waits(&row, &why);
            }
            Err(why) => recorded.waits(&row, &why),
        }
    }
    recorded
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
    };
    let now = jiff::Timestamp::now().as_millisecond();
    let outcome = record(forge, now, &late).await?;
    if outcome.code != 0 {
        return Err(outcome.lines.join("; "));
    }
    settle(dir, &row.id, COSTS, "recorded")?;
    Ok(One::Recorded(outcome.lines))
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
