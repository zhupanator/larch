//! The questions that the loop's driver is told of while the session works (#10686).
//!
//! The `session` command hands over one message for all that are new, by the way of the
//! debugger's notices. It names the questions and holds no word of them: the driver reads
//! those that are still open from the run itself, with `loop-answer --open`. So one that
//! was answered or withdrawn meanwhile is shown to nobody.

use super::{
    Run,
    binding::Pace,
    deciding_alone::is_operators,
    granting::read_ledger,
    issuing::occurrence,
    ledger::remove_file,
    lifting::loop_dir,
    operator_answers::{hold_ledger, lift_begun, pending, running, withdrawn},
    write_atomic,
};
use larch_core::implement_epic::{
    evidence::Evidence,
    ledger::is_session_id,
    looping::tab_question_line,
    operator_answers::{Answered, answerable},
    protocol,
    table::WaitingRow,
};
use std::path::Path;

/// The loop directory's file of the questions that the operator was asked: the ref, when
/// it was asked, and the id of the session that told it, or [`AT_END`]. What a session
/// told holds for that session alone, so the next one tells again what got lost.
const TOLD: &str = "told-questions.tsv";
/// The last end put it to the operator: no session tells it before its own end.
const AT_END: &str = "end";

/// A line of [`TOLD`].
struct Told {
    reference: String,
    since: String,
    by: By,
}

/// Who told the operator of a question.
#[derive(PartialEq, Eq)]
enum By {
    Session(String),
    End,
}

impl Told {
    fn new(row: &WaitingRow, by: By) -> Self {
        Self {
            reference: row.reference.clone(),
            since: row.since.clone(),
            by,
        }
    }

    fn parse(line: &str) -> Option<Self> {
        let [reference, since, by] = line.split('\t').collect::<Vec<_>>().try_into().ok()?;
        let by = match by {
            AT_END => By::End,
            id => By::Session(Some(id).filter(|id| is_session_id(id))?.to_owned()),
        };
        let is_whole = ![reference, since].contains(&"");
        is_whole.then(|| Self {
            reference: reference.to_owned(),
            since: since.to_owned(),
            by,
        })
    }

    fn line(&self) -> String {
        let by = match &self.by {
            By::Session(id) => id,
            By::End => AT_END,
        };
        format!("{}\t{}\t{by}\n", self.reference, self.since)
    }
}

/// The lines of the loop in `dir`.
fn read_told(dir: &Path) -> Result<Vec<Told>, String> {
    let file = dir.join(TOLD);
    let text = read_ledger(&file)?;
    let lines = text.split_inclusive('\n');
    lines
        .map(|line| line.strip_suffix('\n').and_then(Told::parse))
        .collect::<Option<_>>()
        .ok_or_else(|| format!("{}: a line of it can't be read", file.display()))
}

fn write_told(dir: &Path, told: &[Told]) -> Result<(), String> {
    let text: String = told.iter().map(Told::line).collect();
    write_atomic(&dir.join(TOLD), &text)
}

/// Those of `rows`, questions of `run` of the loop in `dir`, that still wait for the
/// operator's answer. The caller holds the loop's ledger lock.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn unanswered(
    dir: &Path,
    run: &Run,
    rows: Vec<WaitingRow>,
) -> Result<Vec<WaitingRow>, String> {
    let answered = Evidence::<Answered>::read(dir)?;
    let mut open = Vec::new();
    for row in rows {
        let asked = occurrence(dir, Some(&run.dir), &row)?;
        let is_answered = answered.already(&asked)
            || pending(dir, &answered, &asked)?.is_some()
            || lift_begun(dir, Some(&run.dir), &asked)?
            || withdrawn(dir, &row)?;
        if !is_answered {
            open.push(row);
        }
    }
    Ok(open)
}

/// The questions of `run` that are the operator's, answered or not.
fn asked(run: &Run) -> Result<Vec<WaitingRow>, String> {
    let waiting = run.waiting();
    let mut rows = waiting.map_err(|why| format!("{}/waiting.tsv: {why}", run.dir.display()))?;
    rows.retain(|row| answerable(row.kind) && is_operators(run, row));
    Ok(rows)
}

/// The questions of `run` that its loop's driver is to be told of now.
///
/// # Errors
/// Names a record that can't be read, or the ledger lock.
pub(super) fn due(run: &Run, pace: &Pace) -> Result<Vec<WaitingRow>, String> {
    let Some(dir) = loop_dir(run) else {
        return Ok(Vec::new());
    };
    let (told, own) = (read_told(&dir)?, By::Session(run.session().1));
    let mut rows = asked(run)?;
    rows.retain(|row| {
        let is_it = |it: &Told| it.reference == row.reference && it.since == row.since;
        let holds = |it: &Told| it.by == By::End || it.by == own;
        !told.iter().any(|it| is_it(it) && holds(it))
    });
    if rows.is_empty() {
        return Ok(rows);
    }
    let _lock = hold_ledger(pace, &dir)?;
    unanswered(&dir, run, rows)
}

/// Note that `run`'s session hands over the message of `rows`.
///
/// # Errors
/// Names the record when it can't be read or written, or the ledger lock.
pub(super) fn handed_over(run: &Run, rows: &[WaitingRow], pace: &Pace) -> Result<(), String> {
    let Some(dir) = loop_dir(run) else {
        return Ok(());
    };
    let _lock = hold_ledger(pace, &dir)?;
    let mut told = read_told(&dir)?;
    let own = run.session().1;
    let new = |row| Told::new(row, By::Session(own.clone()));
    told.extend(rows.iter().map(new));
    write_told(&dir, &told)
}

/// Whether an answer to a question of `run` came after its session last looked. The caller
/// holds the ledger lock.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn is_late(dir: &Path, run: &Run) -> Result<bool, String> {
    if !protocol::drives_session(run.protocol()?) {
        return Ok(false);
    }
    let mut asked = asked(run)?;
    let seen = super::declined::seen(run)?;
    asked.retain(|row| !seen.contains(&row.reference));
    Ok(unanswered(dir, run, asked.clone())?.len() < asked.len())
}

/// Note what an end put to the operator: the questions of the run `asking`, or nothing, so
/// that the next session tells of what is still open. The caller holds the ledger lock.
///
/// # Errors
/// Names a record that can't be read or written.
pub(super) fn ended(dir: &Path, asking: Option<&Run>) -> Result<(), String> {
    let Some(run) = asking.filter(|run| run.protocol().is_ok_and(protocol::drives_session)) else {
        return remove_file(&dir.join(TOLD));
    };
    let rows = asked(run)?;
    let told: Vec<Told> = rows.iter().map(|row| Told::new(row, By::End)).collect();
    write_told(dir, &told)
}

/// `loop-answer --open`: a line for each question of `named`, refs with commas between,
/// that the running session of the loop in `dir` waits for, as its end would print it, or
/// `none`.
///
/// # Errors
/// Names a record that can't be read, or the ledger lock.
pub(super) fn open_lines(dir: &Path, named: &str, pace: &Pace) -> Result<Vec<String>, String> {
    let _lock = hold_ledger(pace, dir)?;
    let rows = match running(dir)? {
        Some((_, Some(dir_of_run))) => {
            let run = Run { dir: dir_of_run };
            let mut rows = asked(&run)?;
            rows.retain(|row| named.split(',').any(|name| name.trim() == row.reference));
            unanswered(dir, &run, rows)?
        }
        _ => Vec::new(),
    };
    Ok(if rows.is_empty() {
        vec!["none".to_owned()]
    } else {
        rows.iter().map(tab_question_line).collect()
    })
}
