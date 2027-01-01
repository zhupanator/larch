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
    ledger::questions,
    lifting::loop_dir,
    operator_answers::{hold_ledger, lift_begun, pending, running, withdrawn},
    write_atomic,
};
use larch_core::implement_epic::{
    evidence::Evidence, looping::tab_question_line, operator_answers::Answered, protocol,
    table::WaitingRow,
};
use std::path::Path;

/// The loop directory's file of how far each question came: its ref, when it was asked,
/// one of the two words below and the id of the session that did it.
const TOLD: &str = "told-questions.tsv";
/// Its message was handed over. Only the next session hands it over again.
const SHOWN: &str = "shown";
/// Its message was sent, or the session's end asked it.
const PASSED: &str = "passed";

/// Those of `rows`, questions of `run` of the loop in `dir`, that still wait for the
/// operator's answer. The caller holds the loop's ledger lock.
fn unanswered(dir: &Path, run: &Run, rows: Vec<WaitingRow>) -> Result<Vec<WaitingRow>, String> {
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
fn asked(run: &Run) -> Vec<WaitingRow> {
    let mut rows = questions(Some(&run.dir));
    rows.retain(|row| is_operators(run, row));
    rows
}

/// The questions of `run` that its loop's driver is to be told of now.
///
/// # Errors
/// Names a record that can't be read, or the ledger lock.
pub(super) fn due(run: &Run, pace: &Pace) -> Result<Vec<WaitingRow>, String> {
    let Some(dir) = loop_dir(run) else {
        return Ok(Vec::new());
    };
    let told = read_ledger(&dir.join(TOLD))?;
    let own = run.session().1;
    let mut rows = asked(run);
    rows.retain(|row| {
        let mark = format!("{}\t{}\t", row.reference, row.since);
        let came = |line: &str| {
            line.strip_prefix(&mark)
                .and_then(|rest| rest.split_once('\t'))
                .is_some_and(|(word, by)| word == PASSED || by == own)
        };
        !told.lines().any(came)
    });
    if rows.is_empty() {
        return Ok(rows);
    }
    let _lock = hold_ledger(pace, &dir)?;
    unanswered(&dir, run, rows)
}

/// Note that the message of `rows` is handed over.
///
/// # Errors
/// Names the record when it can't be read or written, or the ledger lock.
pub(super) fn handed_over(run: &Run, rows: &[WaitingRow], pace: &Pace) -> Result<(), String> {
    let Some(dir) = loop_dir(run) else {
        return Ok(());
    };
    let _lock = hold_ledger(pace, &dir)?;
    note(&dir, run, rows, SHOWN)
}

fn note(dir: &Path, run: &Run, rows: &[WaitingRow], word: &str) -> Result<(), String> {
    let mut told = read_ledger(&dir.join(TOLD))?;
    let own = run.session().1;
    for row in rows {
        told.push_str(&format!(
            "{}\t{}\t{word}\t{own}\n",
            row.reference, row.since
        ));
    }
    write_atomic(&dir.join(TOLD), &told)
}

/// Note that the message this session handed over was sent.
///
/// # Errors
/// As [`handed_over`].
pub(super) fn passed(run: &Run, pace: &Pace) -> Result<(), String> {
    let Some(dir) = loop_dir(run) else {
        return Ok(());
    };
    let _lock = hold_ledger(pace, &dir)?;
    let told = read_ledger(&dir.join(TOLD))?;
    let own = run.session().1;
    let sent = told.replace(
        &format!("\t{SHOWN}\t{own}\n"),
        &format!("\t{PASSED}\t{own}\n"),
    );
    write_atomic(&dir.join(TOLD), &sent)
}

/// Note that the end of `run`'s session asked its questions, under the ledger lock that
/// the caller holds.
///
/// # Errors
/// Names the record when it can't be read or written.
pub(super) fn asked_at_end(dir: &Path, run: &Run) -> Result<(), String> {
    if !run.protocol().is_ok_and(protocol::drives_session) {
        return Ok(());
    }
    note(dir, run, &asked(run), PASSED)
}

/// `loop-answer --open`: a line for each question that the running session of the loop in
/// `dir` waits for, as its end would print it, or `none`.
///
/// # Errors
/// Names a record that can't be read, or the ledger lock.
pub(super) fn open_lines(dir: &Path, pace: &Pace) -> Result<Vec<String>, String> {
    let _lock = hold_ledger(pace, dir)?;
    let rows = match running(dir)? {
        Some((_, Some(dir_of_run))) => {
            let run = Run { dir: dir_of_run };
            unanswered(dir, &run, asked(&run))?
        }
        _ => Vec::new(),
    };
    Ok(if rows.is_empty() {
        vec!["none".to_owned()]
    } else {
        rows.iter().map(tab_question_line).collect()
    })
}
