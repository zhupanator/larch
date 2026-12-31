//! The checkpoint a run was made from (#9740). Under protocol 3 a run writes
//! the epic's state only over the state that it loaded or wrote itself: another
//! session's checkpoint in between holds what this run never saw, and to read
//! the description again just before the write doesn't change that.

use super::Run;
use larch_core::implement_epic::{blocks, handback::recording::digest, protocol, table::one_line};
use std::fmt::Write as _;

/// The run's file of revisions, one digest in a line: the state it loaded or
/// last wrote, and then each write that no answer confirmed.
const REVISION: &str = "revision";

/// The revision of a description, unfolded: its `state` and `continuation`,
/// however a browser that edited the rest of it ends the lines.
fn of(body: &str) -> String {
    let mut text = String::new();
    for name in ["state", "continuation"] {
        let _ = writeln!(text, "{name}");
        for line in blocks::read_block(body, name).unwrap_or_default().lines() {
            let _ = writeln!(text, "{}", line.trim_end());
        }
    }
    digest(text.as_bytes())
}

/// The run's mark that another session's state is on the epic: why this run may
/// go on no more.
pub(super) const SUPERSEDED: &str = "superseded";

fn binds(run: &Run) -> Result<bool, String> {
    run.protocol().map(protocol::binds_revision)
}

/// Bind `run` to the state in `body`, which it loaded or has written.
///
/// # Errors
/// Names a file that can't be read or written.
pub(super) fn bind(run: &Run, body: &str) -> Result<(), String> {
    if binds(run)? {
        run.write(REVISION, &format!("{}\n", of(body)))?;
    }
    Ok(())
}

/// Keep that `run` is about to write `body`, so that it knows its own state
/// again when the answer is lost, or the session breaks off.
///
/// # Errors
/// Names a file that can't be read or written.
pub(super) fn writing(run: &Run, body: &str) -> Result<(), String> {
    if !binds(run)? {
        return Ok(());
    }
    let mut kept = run.read_kept(REVISION)?;
    let _ = writeln!(kept, "{}", of(body));
    run.write(REVISION, &kept)
}

/// Refuse to write over a state in `body` that `run` neither loaded nor wrote.
///
/// # Errors
/// The refusal, or a file that can't be read.
pub(super) fn check(run: &Run, body: &str) -> Result<(), String> {
    if !binds(run)? {
        return Ok(());
    }
    let now = of(body);
    if run.read_kept(REVISION)?.lines().any(|own| own == now) {
        return Ok(());
    }
    let writer = blocks::read_block(body, "state")
        .and_then(|content| blocks::read_writer(&content))
        .map_or_default(|(key, _)| format!(", written by session {key}"));
    let why = format!(
        "the epic holds a state that this run never loaded{writer}: the epic is left as it is; run `start-run` again, which loads it, and record there what this run has more"
    );
    Err(supersede(run, why))
}

/// Keep that `run` may go on no more, for `why`, and give that.
pub(super) fn supersede(run: &Run, why: String) -> String {
    let kept = match binds(run) {
        Ok(true) => run.write(SUPERSEDED, &format!("{}\n", one_line(&why))),
        Ok(false) => Ok(()),
        Err(error) => Err(error),
    };
    match kept {
        Ok(()) => why,
        Err(also) => format!("{why}; {also}"),
    }
}
