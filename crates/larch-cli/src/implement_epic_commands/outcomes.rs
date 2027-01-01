//! What a recorded result asks of the session (#9740). The `session` command
//! records each result itself, and keeps the lines that need a judgment in the
//! step's directory until the session says that it acted on them. A session
//! that breaks off in between loses none: what a recording printed is made
//! again from the hand-back and the waiting list.

use super::{Run, answering::settled_request, write_atomic};
use larch_core::{
    implement_epic::{
        handback::{
            recording::{approval_line, session_lines},
            v2::parse_owner_v2,
        },
        table::{WaitingKind, one_line},
    },
    read_optional_text,
};
use std::{fmt::Write as _, path::Path};

/// The step's file: the names of the results whose lines were kept, the newest
/// last, in one tab-separated line, then a line for each thing of the newest that
/// the session has yet to act on.
pub(super) const OUTCOME: &str = "outcome";

pub(super) struct Kept {
    /// The request, or the operation, whose result it is.
    pub name: String,
    /// The results before it.
    before: Vec<String>,
    pub lines: Vec<String>,
}

/// # Errors
/// Names the file when it is there and can't be read.
pub(super) fn read(dir: &Path) -> Result<Option<Kept>, String> {
    let Some(text) = read_optional_text(&dir.join(OUTCOME))? else {
        return Ok(None);
    };
    let mut lines = text.lines().map(str::to_owned);
    let Some(names) = lines.next() else {
        return Ok(None);
    };
    let mut names: Vec<String> = names.split('\t').map(str::to_owned).collect();
    Ok(names.pop().map(|name| Kept {
        name,
        before: names,
        lines: lines.collect(),
    }))
}

/// Keep the result `name` of the step directory `dir`, with what of `lines` asks
/// for a judgment.
///
/// # Errors
/// Names the file when it can't be read or written.
pub(super) fn keep(dir: &Path, name: &str, lines: &[String]) -> Result<(), String> {
    let mut names = read(dir)?.map_or_default(|kept| {
        let mut names = kept.before;
        names.push(kept.name);
        names
    });
    names.retain(|had| had != name);
    names.push(name.to_owned());
    let mut text = names.join("\t") + "\n";
    // Its owner is asked again, and reads there what blocked the landing.
    let owners = lines.iter().any(|line| line.starts_with("owner "));
    let own = |line: &&String| owners && line.starts_with("blocked ");
    for line in lines.iter().filter(|line| asks(line) && !own(line)) {
        let _ = writeln!(text, "{}", one_line(line));
    }
    write_atomic(&dir.join(OUTCOME), &text)
}

/// Keep `lines` of what the command did by itself in the step directory `dir` with those
/// that wait there already.
///
/// # Errors
/// Names the file when it can't be read or written.
pub(super) fn add(dir: &Path, name: &str, lines: &[String]) -> Result<(), String> {
    let had = read(dir)?.filter(|kept| !kept.lines.is_empty());
    let (name, mut all) = had.map_or_else(
        || (name.to_owned(), Vec::new()),
        |kept| (kept.name, kept.lines),
    );
    let new = lines.iter().map(|line| one_line(line));
    for line in new.filter(|line| asks(line)) {
        if !all.contains(&line) {
            all.push(line);
        }
    }
    if all.is_empty() {
        return Ok(());
    }
    keep(dir, &name, &all)
}

/// Whether a result in `dir` still asks something of the session.
///
/// # Errors
/// Names the file when it can't be read.
pub(super) fn waits(dir: &Path) -> Result<bool, String> {
    Ok(read(dir)?.is_some_and(|kept| !kept.lines.is_empty()))
}

/// Forget the settled result `name` in `dir`: a job of that name begins anew, and
/// has none. An earlier session's jobs had the same names.
///
/// # Errors
/// Names the file when it can't be read or written.
pub(super) fn forget(dir: &Path, name: &str) -> Result<(), String> {
    let Some(mut kept) = read(dir)?.filter(|kept| kept.lines.is_empty()) else {
        return Ok(());
    };
    kept.before.push(kept.name);
    kept.before.retain(|had| {
        had.strip_prefix(name)
            .is_none_or(|rest| !rest.is_empty() && !rest.starts_with(':'))
    });
    let path = dir.join(OUTCOME);
    if kept.before.is_empty() {
        return larch_adapters::remove_file_if_present(&path);
    }
    write_atomic(&path, &(kept.before.join("\t") + "\n"))
}

/// Whether a recording's line leaves the session something to do. What the
/// scheduler or the waiting list tells by itself does not, and a line that isn't
/// known here does.
fn asks(line: &str) -> bool {
    const TOLD: [&str; 10] = [
        // A landing's: the state has the step, and its owner is asked by itself.
        "step ",
        "findings ",
        "owner ",
        "replay ",
        "remainder linked ",
        "question ",
        "resolved ",
        "mr ",
        "landed ",
        // A job of the owner's that its log names too.
        "stopped ",
    ];
    // A skill whose work is done has its step closed.
    let next = line
        .strip_prefix("next ")
        .is_some_and(|next| next != "close");
    !next && !TOLD.iter().any(|told| line.starts_with(told))
}

/// The result of an agent that is recorded in `dir`, and of which no lines are
/// kept: its request.
///
/// # Errors
/// Names a file that can't be read.
pub(super) fn missing(run: &Run, dir: &Path) -> Result<Option<String>, String> {
    let kept = read(dir)?;
    // A job's result, or a refused one, may have come since.
    let has = |request: &String| {
        (kept.iter()).any(|kept| kept.name == *request || kept.before.contains(request))
    };
    Ok(settled_request(run, dir)?.filter(|request| !has(request)))
}

/// `lines` of a recording made again, which says less than the first did, with
/// what the first one had to say of the hand-back in `dir`.
///
/// # Errors
/// Names a file that can't be read.
pub(super) fn made_again(
    run: &Run,
    step: &str,
    dir: &Path,
    mut lines: Vec<String>,
) -> Result<Vec<String>, String> {
    let text = read_optional_text(&dir.join("handback.md"))?.unwrap_or_default();
    // A skill's hand-back is recorded whole again, with every line.
    let mut told = parse_owner_v2(&text, step).map_or_default(|owner| session_lines(&owner));
    told.extend(owed_approvals(run, step)?);
    for line in told {
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    Ok(lines)
}

/// The `approval` lines of the reviews that `step` waits for.
///
/// # Errors
/// Names the waiting list when it can't be read.
pub(super) fn owed_approvals(run: &Run, step: &str) -> Result<Vec<String>, String> {
    let rows = run.waiting()?;
    let of_step = rows.iter().filter(|row| {
        row.kind == WaitingKind::Approval && row.holds.iter().any(|held| held == step)
    });
    Ok(of_step
        .filter_map(|row| approval_line(&row.reference, &row.why))
        .collect())
}
