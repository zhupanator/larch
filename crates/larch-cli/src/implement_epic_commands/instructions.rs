//! What became of each entry under a continuation's `First` and
//! `Instructions` (#9791): `continuation-mark` keeps what was begun and what is
//! done, and `continuation-read` says it of each entry. Reading completes none.

use super::{
    ContinuationMarkArgs, Outcome, Run, Verb,
    carrying::CONTINUED,
    recovering::{just_broken, loop_of},
    write_atomic,
};
use larch_core::implement_epic::{
    continuation::entries, handback::recording::digest, table::one_line, utc_now,
};
use std::{
    collections::BTreeSet,
    fmt::Write as _,
    path::{Path, PathBuf},
};

/// The loop file of the marks, a line each: `<digest of the continuation>
/// <entry> <session id> <begun|done> <time> <how>`, tab-separated.
pub(super) const INSTRUCTIONS: &str = "instructions.tsv";

/// Most characters of an entry that a line shows.
const SHOWN: usize = 160;

#[derive(Clone, Copy, Eq, PartialEq)]
enum State {
    /// No session that read it before this one broke off: it is still to do.
    Owed,
    /// An action of it was begun, and not said to be done.
    Begun,
    Done,
    /// A session that read it broke off, and may have done it unsaid.
    Unsure,
}

impl State {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Owed => "owed",
            Self::Begun => "begun",
            Self::Done => "done",
            Self::Unsure => "unsure",
        }
    }
}

/// The marks' file: the loop's, or that of a run of no loop.
fn marks_path(run: &Run) -> PathBuf {
    loop_of(run)
        .unwrap_or_else(|| run.dir.clone())
        .join(INSTRUCTIONS)
}

fn key_of(text: &str) -> String {
    digest(text.trim().as_bytes())
}

/// The state of each of the `count` entries of `text`, as this session and the
/// broken ones right before it left them. A mark of another session is of
/// another asking of the same words.
fn states(run: &Run, text: &str, count: usize) -> Result<Vec<State>, String> {
    let key = key_of(text);
    let broken = just_broken(run)?;
    let (_, own) = run.session();
    let ids: BTreeSet<&str> = broken
        .iter()
        .map(|(row, _)| row.id.as_str())
        .chain([own.as_str()])
        .collect();
    let read_it = |dir: &PathBuf| -> Result<bool, String> {
        let read = Run { dir: dir.clone() }.read_kept(CONTINUED)?;
        Ok(key_of(&read) == key)
    };
    let mut maybe = false;
    for dir in broken.iter().flat_map(|(_, runs)| runs) {
        maybe = maybe || read_it(dir)?;
    }
    let mut states = vec![None; count];
    for line in super::granting::read_ledger(&marks_path(run))?.lines() {
        let cells: Vec<&str> = line.split('\t').collect();
        let mark = match cells.as_slice() {
            [text, entry, id, "begun", _, _] => Some((text, entry, id, State::Begun)),
            [text, entry, id, "done", _, _] => Some((text, entry, id, State::Done)),
            _ => None,
        };
        let mark = mark.and_then(|(text, entry, id, state)| {
            Some((*text, entry.parse::<usize>().ok()?, *id, state))
        });
        let Some((text, entry, id, state)) = mark else {
            maybe = true; // It may be a mark of any entry.
            continue;
        };
        if text == key
            && ids.contains(id)
            && let Some(kept) = entry.checked_sub(1).and_then(|at| states.get_mut(at))
        {
            *kept = Some(state);
        }
    }
    let unmarked = if maybe { State::Unsure } else { State::Owed };
    Ok(states
        .into_iter()
        .map(|state| state.unwrap_or(unmarked))
        .collect())
}

fn shown(text: &str) -> String {
    let line = one_line(text);
    let mut cut: String = line.chars().take(SHOWN).collect();
    if cut.len() < line.len() {
        cut.push('…');
    }
    cut
}

/// The `entry <n> <state> <text>` line of each entry of the continuation
/// `text`, which `run` read.
///
/// # Errors
/// Names a file of the loop or of a broken session's run that can't be read.
pub(super) fn entry_lines(run: &Run, text: &str) -> Result<Vec<String>, String> {
    let entries = entries(text);
    let states = states(run, text, entries.len())?;
    Ok(entries
        .iter()
        .zip(states)
        .enumerate()
        .map(|(at, (entry, state))| format!("entry {} {} {}", at + 1, state.as_str(), shown(entry)))
        .collect())
}

/// The `left <n> <state> <text>` line of each entry of the continuation `run`
/// read that is not done and whose words the new one, `text`, doesn't have.
///
/// # Errors
/// As [`entry_lines`].
pub(super) fn left_lines(run: &Run, text: &str) -> Result<Vec<String>, String> {
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let read = run.read_kept(CONTINUED)?;
    let (new, entries) = (words(text), entries(&read));
    let states = states(run, &read, entries.len())?;
    Ok(entries
        .iter()
        .zip(states)
        .enumerate()
        .filter(|(_, (entry, state))| *state != State::Done && !new.contains(&words(entry)))
        .map(|(at, (entry, state))| format!("left {} {} {}", at + 1, state.as_str(), shown(entry)))
        .collect())
}

fn append(path: &Path, line: &str) -> Result<(), String> {
    let mut text = super::granting::read_ledger(path)?;
    let _ = writeln!(text, "{line}");
    write_atomic(path, &text)
}

/// `continuation-mark`: keep that an entry's action is about to begin, or how
/// it was done.
///
/// # Errors
/// Refuses a run that read no continuation, an entry it doesn't have, a `--done`
/// that says nothing, and a `--begun` of an entry that is done.
pub(super) fn mark(args: &ContinuationMarkArgs) -> Verb {
    let run = Run::open(&args.run)?;
    run.protocol()?;
    let text = run.read_kept(CONTINUED)?;
    if text.trim().is_empty() {
        return Err("the run has read no continuation: run continuation-read first".to_owned());
    }
    let entries = entries(&text);
    let states = states(&run, &text, entries.len())?;
    let state = args
        .entry
        .checked_sub(1)
        .and_then(|at| states.get(at))
        .ok_or_else(|| format!("the continuation has no entry {}", args.entry))?;
    let (what, how) = match &args.done {
        Some(how) if how.trim().is_empty() => return Err("--done says how it was done".to_owned()),
        Some(how) => (State::Done, one_line(how)),
        None if *state == State::Done => {
            return Err(format!("entry {} is done already", args.entry));
        }
        None => (State::Begun, "-".to_owned()),
    };
    let (_, id) = run.session();
    append(
        &marks_path(&run),
        &format!(
            "{}\t{}\t{id}\t{}\t{}\t{how}",
            key_of(&text),
            args.entry,
            what.as_str(),
            utc_now()
        ),
    )?;
    Ok(Outcome::ok(vec![format!(
        "entry {} {}",
        args.entry,
        what.as_str()
    )]))
}
