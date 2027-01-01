//! What became of each entry under a continuation's `First` and
//! `Instructions` (#9791): `continuation-mark` keeps what was begun and what is
//! done, and `continuation-read` says it of each entry. Reading completes none.

use super::{
    ContinuationMarkArgs, Outcome, Run, Verb,
    binding::Pace,
    carrying::{CONTINUED, EPIC_CONTINUATION},
    operator_answers::{hold_ledger, hold_ledger_async},
    recovering::{Readers, loop_of, readers},
    write_atomic,
};
use larch_core::{
    implement_epic::{
        continuation::entries, handback::recording::digest, table::one_line, utc_now,
    },
    redact_issue_description_outbound,
};
use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
};

/// The loop file of the marks, a line each: `<digest of the continuation>
/// <entry> <run directory's name> <what> <time> <how>`, tab-separated. `<what>`
/// is `begun`, `done`, `kept` for a `done` whose run checkpointed since, or
/// `unsure`, which the run that wrote the continuation says of it.
pub(super) const INSTRUCTIONS: &str = "instructions.tsv";

/// The run file of the entries that its continuation has no room for: an entry under each
/// heading there names this file and stands for them (#10714).
pub(super) const WHOLE: &str = "continue-whole.md";

#[derive(Clone, Copy, Eq, PartialEq)]
enum State {
    /// No session that read it before this one broke off: it is still to do.
    Owed,
    /// An action of it was begun, and not said to be done.
    Begun,
    Done,
    /// A session that read it broke off, and may have done it, or did it and
    /// may have lost the effect; or a session before was unsure of it.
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

/// One line of the marks.
#[derive(Clone, Eq, PartialEq)]
struct Mark {
    text: String,
    entry: usize,
    run: String,
    what: String,
}

impl Mark {
    fn parse(line: &str) -> Option<Self> {
        let cells: Vec<&str> = line.split('\t').collect();
        let [text, entry, run, what, _, _] = cells.as_slice() else {
            return None;
        };
        matches!(*what, "begun" | "done" | "kept" | "unsure").then_some(())?;
        Some(Self {
            text: (*text).to_owned(),
            entry: entry.parse().ok()?,
            run: (*run).to_owned(),
            what: (*what).to_owned(),
        })
    }

    fn line(&self, how: &str) -> String {
        let Self {
            text,
            entry,
            run,
            what,
        } = self;
        format!("{text}\t{entry}\t{run}\t{what}\t{}\t{how}\n", utc_now())
    }
}

/// The marks' file: the loop's, or that of a run of no loop.
fn marks_path(run: &Run) -> PathBuf {
    loop_of(run)
        .unwrap_or_else(|| run.dir.clone())
        .join(INSTRUCTIONS)
}

/// The marks, and whether a line is none in form: it may be one of any entry.
fn marks(run: &Run) -> Result<(Vec<Mark>, bool), String> {
    let text = super::granting::read_ledger(&marks_path(run))?;
    let lines: Vec<Option<Mark>> = text.lines().map(Mark::parse).collect();
    let damaged = lines.iter().any(Option::is_none);
    Ok((lines.into_iter().flatten().collect(), damaged))
}

fn name_of(dir: &Path) -> String {
    dir.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// What the marks know the continuation `text` by that a run read.
fn key_of(text: &str) -> String {
    digest(text.trim().as_bytes())
}

/// What an `unsure` mark knows the continuation `text` by that its session
/// wrote: its public form, which a checkpoint publishes and the next session
/// reads. Two texts can share it, so it never says that an entry is done.
fn public_key(text: &str) -> String {
    let public = redact_issue_description_outbound(text.trim());
    digest(public.as_deref().unwrap_or(text).trim().as_bytes())
}

/// The state of each of the `count` entries of `text`, as this run and those
/// of the broken sessions right before it left them. A mark of another run is
/// of another asking of the same words, but for an `unsure` one of the session
/// that wrote the text.
fn states(run: &Run, text: &str, count: usize) -> Result<Vec<State>, String> {
    let (key, public) = (key_of(text), public_key(text));
    let own = name_of(&run.dir);
    let Readers {
        runs,
        names,
        writers,
        gone,
        lost,
    } = readers(run)?;
    // A text that stands in for a lost one is older than what was done.
    let same = |read: Result<String, String>| read.map_or(true, |read| public_key(&read) == public);
    let stands_in = lost && same(run.read_kept(EPIC_CONTINUATION));
    let (marks, damaged) = marks(run)?;
    let mut maybe = gone || stands_in || damaged;
    for dir in &runs {
        // What a run read that can't be told may have been this.
        maybe = maybe || same(Run { dir: dir.clone() }.read_kept(CONTINUED));
    }
    let mut states: Vec<Option<State>> = vec![None; count];
    for mark in &marks {
        let unsure = mark.what == "unsure";
        if mark.text != *(if unsure { &public } else { &key }) {
            continue;
        }
        let Some(kept) = mark.entry.checked_sub(1).and_then(|at| states.get_mut(at)) else {
            continue;
        };
        let mine = mark.run == own;
        let wrote = unsure
            && writers
                .as_ref()
                .is_none_or(|writers| writers.contains(&mark.run));
        if !mine && !wrote && !names.contains(&mark.run) {
            continue;
        }
        *kept = Some(match mark.what.as_str() {
            "begun" => State::Begun,
            "done" if mine => State::Done,
            "kept" => State::Done,
            // Its effect may have been in the broken run's own state alone.
            _ => State::Unsure,
        });
    }
    let unmarked = if maybe { State::Unsure } else { State::Owed };
    Ok(states
        .into_iter()
        .map(|state| state.unwrap_or(unmarked))
        .collect())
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
        .map(|(at, (entry, state))| {
            format!("entry {} {} {}", at + 1, state.as_str(), one_line(entry))
        })
        .collect())
}

/// The entries of the continuation that `run` read which nobody has done, in
/// its own words and layout: those under `First`, and the others.
///
/// # Errors
/// As [`entry_lines`].
pub(super) fn open_entries(run: &Run) -> Result<[Vec<String>; 2], String> {
    let text = run.read_kept(CONTINUED)?;
    let all = entries(&text);
    let [_, _, last] = larch_core::implement_epic::blocks::CONTINUATION_HEADINGS;
    let until: Vec<&str> = (text.lines())
        .take_while(|line| line.trim_end() != last)
        .collect();
    let first = entries(&until.join("\n")).len();
    let states = states(run, &text, all.len())?;
    let mut open = [Vec::new(), Vec::new()];
    for (at, (entry, state)) in all.into_iter().zip(states).enumerate() {
        if state != State::Done {
            open[usize::from(at >= first)].push(entry);
        }
    }
    Ok(open)
}

/// The words of `entry` without the mark of its list.
fn words(entry: &str) -> String {
    let mut words: Vec<&str> = entry.split_whitespace().collect();
    if words.first().is_some_and(|word| {
        matches!(*word, "-" | "*" | "+")
            || word
                .strip_suffix(['.', ')'])
                .is_some_and(|number| number.parse::<u32>().is_ok())
    }) {
        words.remove(0);
    }
    words.join(" ")
}

/// Whether `text` holds `own` whole. What goes on with a letter or digit, also after a
/// mark as in `s2-rest` and `s2.1`, is another name.
fn holds(text: &str, own: &str) -> bool {
    let goes_on = |rest: &mut dyn Iterator<Item = char>| {
        let next = rest.next();
        let after = match next {
            Some('-' | '_' | '.' | '/' | '#' | '!') => rest.next(),
            _ => next,
        };
        after.is_some_and(char::is_alphanumeric)
    };
    text.match_indices(own).any(|(at, _)| {
        let (before, after) = (&text[..at], &text[at + own.len()..]);
        // The mark may be the last one of `own`.
        let last = own.chars().last().filter(|it| !it.is_alphanumeric());
        !before.ends_with(char::is_alphanumeric)
            && !goes_on(&mut last.into_iter().chain(after.chars()))
    })
}

/// Compare the continuation `text`, which `run` just wrote, with the one it
/// read. An entry that is not done and is in no entry of the new one is a
/// `left <n> <state> <text>` line. One that may have been done, and is in the
/// new one, is `unsure` there too: the next session must not take it for owed. An entry of
/// [`WHOLE`] is in those that name that file.
///
/// # Errors
/// As [`entry_lines`], and when a mark can't be written.
pub(super) fn carry_over(run: &Run, text: &str) -> Result<Vec<String>, String> {
    let read = run.read_kept(CONTINUED)?;
    let (new, old) = (entries(text), entries(&read));
    let states = states(run, &read, old.len())?;
    let new: Vec<String> = new.iter().map(|entry| words(entry)).collect();
    let whole = format!("`{}`", run.dir.join(WHOLE).display());
    let naming = new.iter().enumerate();
    let naming = naming.filter(|(_, entry)| entry.contains(&whole));
    let naming: Vec<usize> = naming.map(|(at, _)| at).collect();
    let apart = if naming.is_empty() {
        Vec::new()
    } else {
        entries(&run.read_kept(WHOLE)?)
    };
    let apart: Vec<String> = apart.iter().map(|entry| words(entry)).collect();
    let mut left = Vec::new();
    let mut unsure = Vec::new();
    for (at, (entry, state)) in old.iter().zip(states).enumerate() {
        if state == State::Done {
            continue;
        }
        let own = words(entry);
        let mut found = false;
        let is_apart = apart.iter().any(|entry| holds(entry, &own));
        let named = naming.iter().copied().filter(|_| is_apart);
        let inside = new.iter().enumerate().filter(|(_, new)| holds(new, &own));
        for at in inside.map(|(at, _)| at).chain(named) {
            found = true;
            if state != State::Owed {
                unsure.push(at + 1);
            }
        }
        if !found {
            let line = format!("left {} {} {}", at + 1, state.as_str(), one_line(entry));
            left.push(line);
        }
    }
    let _lock = loop_of(run)
        .map(|dir| hold_ledger(&Pace::real(), &dir))
        .transpose()?;
    let (had, _) = marks(run)?;
    let mut lines = String::new();
    for entry in unsure {
        let mark = Mark {
            text: public_key(text),
            entry,
            run: name_of(&run.dir),
            what: "unsure".to_owned(),
        };
        if !had.contains(&mark) {
            lines.push_str(&mark.line("-"));
        }
    }
    append(run, &lines)?;
    Ok(left)
}

/// Add `lines` to the marks. The caller holds the loop's ledger lock.
fn append(run: &Run, lines: &str) -> Result<(), String> {
    if lines.is_empty() {
        return Ok(());
    }
    let path = marks_path(run);
    let mut text = super::granting::read_ledger(&path)?;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    let _ = write!(text, "{lines}");
    write_atomic(&path, &text)
}

/// The entries this run marked done and no checkpoint of it kept yet, to be
/// read before a checkpoint reads the run's state.
pub(super) struct Unkept(Vec<Mark>);

/// # Errors
/// Names the marks' file when it can't be read.
pub(super) fn unkept(run: &Run) -> Result<Unkept, String> {
    let own = name_of(&run.dir);
    let (marks, _) = marks(run)?;
    let mut done: Vec<Mark> = Vec::new();
    for mark in marks.into_iter().filter(|mark| mark.run == own) {
        done.retain(|had| (&had.text, had.entry) != (&mark.text, mark.entry));
        if mark.what == "done" {
            done.push(mark);
        }
    }
    Ok(Unkept(done))
}

/// Say of the entries `done` that a checkpoint has written the state their
/// effect is in, unless they were marked anew since.
///
/// # Errors
/// Names a lock or a file: the entries are then `unsure` to a later session.
pub(super) async fn keep(run: &Run, pace: &Pace, done: &Unkept) -> Result<(), String> {
    if done.0.is_empty() {
        return Ok(());
    }
    let _lock = match loop_of(run) {
        Some(dir) => Some(hold_ledger_async(pace, &dir).await?),
        None => None,
    };
    let now = unkept(run)?;
    let mut lines = String::new();
    for mark in done.0.iter().filter(|mark| now.0.contains(mark)) {
        let kept = Mark {
            what: "kept".to_owned(),
            ..mark.clone()
        };
        lines.push_str(&kept.line("-"));
    }
    append(run, &lines)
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
    let _lock = loop_of(&run)
        .map(|dir| hold_ledger(&Pace::real(), &dir))
        .transpose()?;
    let states = states(&run, &text, entries(&text).len())?;
    let state = args
        .entry
        .checked_sub(1)
        .and_then(|at| states.get(at))
        .ok_or_else(|| format!("the continuation has no entry {}", args.entry))?;
    let (what, how) = match &args.done {
        Some(how) if how.trim().is_empty() => return Err("--done says how it was done".to_owned()),
        Some(how) => ("done", one_line(how)),
        None if *state == State::Done => {
            return Err(format!("entry {} is done already", args.entry));
        }
        None => ("begun", "-".to_owned()),
    };
    let mark = Mark {
        text: key_of(&text),
        entry: args.entry,
        run: name_of(&run.dir),
        what: what.to_owned(),
    };
    append(&run, &mark.line(&how))?;
    Ok(Outcome::ok(vec![format!("entry {} {what}", args.entry)]))
}
