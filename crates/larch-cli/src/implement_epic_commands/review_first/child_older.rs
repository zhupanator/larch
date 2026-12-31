//! What a child's review sends to be filed once it has ended (#9565, #9738): the older
//! defects that lie outside the step's work.
//!
//! It holds up no agreement. Where an open issue may be the defect, or the review's
//! words can't be published, the session's agent says so in a file, and the same
//! command goes on with that.

use super::child_panel::Round;
use crate::{
    implement_epic_commands::{
        Run,
        binding::with_forge,
        finding::judged::{Due, Looked, file_judged},
        read_optional_file,
        round_files::write_durable,
    },
    review_engine_commands::child_rounds::Child,
};
use larch_core::review_engine::discussion::Sources;
use std::path::Path;

/// What of it waits for the session's agent, in the step's directory.
const OLDER: &str = "older.md";

/// File what is to be filed of the ended review of `step`, a line for each, and keep
/// the lines that wait for the session's agent in [`OLDER`].
///
/// # Errors
/// A record that can't be read, and a forge error. The same again repeats nothing.
pub fn filed(run: &Run, step: &str, looked: &[Looked]) -> Result<Vec<String>, String> {
    let round = Round::of(run, step)?;
    let child = Child::load(&round.dir, &round.place)?;
    let all: Vec<_> = (child.rounds().iter())
        .filter_map(|of| Some((of.claims.as_ref()?, of.settlement.as_ref())))
        .map(|(inventory, settled)| {
            let positions = |named: &_| child.given(named);
            let sources = Sources {
                inventory,
                positions: &positions,
            };
            Due::of(inventory, settled.map(|it| (it, &sources, &[][..])))
        })
        .collect::<Result<_, _>>()?;
    if let Some(one) = (looked.iter()).find(|it| !all.iter().any(|due| due.has(it))) {
        return Err(format!(
            "`## {} {}`: the review sends no such defect to be filed",
            one.round, one.claim
        ));
    }
    let mut lines = Vec::new();
    for due in &all {
        let own = with_forge(&run.epic(), async |forge, _| {
            file_judged(forge, run, due, looked).await
        })?;
        lines.extend(own.lines);
    }
    let waits = |line: &&String| {
        ["look ", "maybe ", "word "]
            .iter()
            .any(|it| line.starts_with(it))
    };
    let mut open = String::new();
    for line in lines.iter().filter(waits) {
        open.push_str(line);
        open.push('\n');
    }
    write_durable(&round.dir, OLDER, open.as_bytes(), None)?;
    Ok(lines)
}

/// Keep for the session's agent why the filing of the ended review failed.
///
/// # Errors
/// It can't be written.
pub(super) fn unfiled(dir: &Path, why: &str) -> Result<(), String> {
    write_durable(dir, OLDER, format!("failed {why}\n").as_bytes(), None)
}

/// What waits in the step's directory `dir` for the session's agent, a line each.
///
/// # Errors
/// It can't be read.
pub fn waiting(dir: &Path) -> Result<Vec<String>, String> {
    let text = read_optional_file(&dir.join(OLDER))?;
    Ok(text.lines().map(str::to_owned).collect())
}
