//! Notes that many steps share, stored once (#10051).
//!
//! Before its header, `state.tsv` holds one line for each shared note:
//! `shared`, its name, a digest of its text and the text, parted by tabs. A
//! row's note names one as `|<name>|` where its text belongs, which no text of
//! a note can hold. A larch that doesn't know the form refuses the table by its
//! header, so it never reads a note without its shared part.
//!
//! [`Step::note`] is always the whole, effective note: the one place that puts
//! it together is [`SharedNotes::expand`], as a table is read, and
//! [`SharedNotes::fold`] takes it apart again as it is written. A step whose
//! note can't be made whole keeps its cell as it is and says why in
//! [`Step::note_fault`]; every command holds it, and the other steps go on.
//!
//! A finished step keeps the text it ran with: when a shared note changes, the
//! old text stays as `<name>@<n>` for the finished steps that name it.

use super::lift::{note_parts, note_without, with_note};
use super::table::{StateTable, Step, StepKind, one_line};
use super::{
    already_done, elsewhere, is_token, owed_check, unreviewed::Accepted, withheld_words::marks_in,
};
use crate::redact_issue_description_outbound;
use crate::text::hex_lower;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// A shared note's first cell.
const WORD: &str = "shared";
/// What stands on both sides of a name in a row's note.
const MARK: char = '|';
/// The characters of a text's digest that its line keeps.
const DIGEST: usize = 16;
/// What [`gather`] names the notes it finds.
const GATHERED: &str = "common-";
/// The fewest characters that a move by [`gather`] must save.
const WORTH: usize = 100;

fn digest(text: &str) -> String {
    let mut hex = hex_lower(&Sha256::digest(text.as_bytes()));
    hex.truncate(DIGEST);
    hex
}

/// Whether `line`, before a state table's header, is a shared note's.
#[must_use]
pub fn is_shared_line(line: &str) -> bool {
    line.split('\t').next() == Some(WORD)
}

/// `|<name>|`, as a row's note names a shared one.
#[must_use]
pub fn mark(name: &str) -> String {
    format!("{MARK}{name}{MARK}")
}

/// The name a kept earlier text `<name>@<n>` belongs to; any other is its own.
fn base(name: &str) -> &str {
    name.split_once('@').map_or(name, |(base, _)| base)
}

/// Whether `name` is a shared note's, a kept earlier text's included.
fn is_name(name: &str) -> bool {
    name.split_once('@').map_or_else(
        || is_token(name),
        |(base, number)| is_token(base) && super::blocks::parts::above_zero(number).is_some(),
    )
}

/// One line of the shared notes.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Line {
    Whole {
        name: String,
        text: String,
    },
    /// A line cut short or changed, kept as it is.
    Broken {
        name: String,
        line: String,
    },
}

impl Line {
    fn parse(line: &str) -> Self {
        let cells: Vec<&str> = line.split('\t').collect();
        match cells.as_slice() {
            [_, name, hash, text] if is_name(name) && !text.is_empty() && *hash == digest(text) => {
                Self::Whole {
                    name: (*name).to_owned(),
                    text: (*text).to_owned(),
                }
            }
            _ => Self::Broken {
                name: cells.get(1).copied().unwrap_or_default().to_owned(),
                line: line.to_owned(),
            },
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Whole { name, .. } | Self::Broken { name, .. } => name,
        }
    }

    fn render(&self) -> String {
        match self {
            Self::Whole { name, text } => format!("{WORD}\t{name}\t{}\t{text}", digest(text)),
            Self::Broken { line, .. } => line.clone(),
        }
    }
}

/// `text`, of a run's file or a state block, with `change` made in it.
///
/// Of the lines before a state table's header, a shared note's gets the digest of its
/// changed text, and a broken one stays as it is. A row named `shared` is a row.
#[must_use]
pub fn rewritten(text: &str, change: impl Fn(&str) -> String) -> String {
    let (shared, table) = SharedNotes::split(text);
    let header = table.lines().next().unwrap_or_default();
    let mut ahead = !shared.is_empty() && header.split('\t').any(|cell| cell == "note");
    let lines = text.split_inclusive('\n').map(|line| {
        let own = line.trim_end_matches(['\n', '\r']);
        if ahead && is_shared_line(own) {
            return match Line::parse(own) {
                Line::Whole { name, text } => {
                    let text = change(&text);
                    Line::Whole { name, text }.render() + &line[own.len()..]
                }
                Line::Broken { .. } => line.to_owned(),
            };
        }
        ahead = own == "```state.tsv" || ahead && own.trim().is_empty();
        change(line)
    });
    lines.collect()
}

/// The shared notes of a state table, in order.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SharedNotes {
    lines: Vec<Line>,
}

impl SharedNotes {
    /// The shared notes at the head of a state table's `text`, and the table
    /// after them.
    #[must_use]
    pub fn split(text: &str) -> (Self, &str) {
        let mut lines = Vec::new();
        let mut rest = text;
        while let Some(line) = rest.split_inclusive('\n').next() {
            let own = line.trim_end_matches(['\n', '\r']);
            if is_shared_line(own) {
                lines.push(Line::parse(own));
            } else if !own.trim().is_empty() {
                break;
            }
            rest = &rest[line.len()..];
        }
        if lines.is_empty() {
            return (Self::default(), text);
        }
        (Self { lines }, rest)
    }

    /// The lines before the state table's header.
    #[must_use]
    pub fn render(&self) -> String {
        self.lines.iter().fold(String::new(), |mut text, line| {
            text.push_str(&line.render());
            text.push('\n');
            text
        })
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// The names of the notes in force, without the earlier texts kept for
    /// finished steps.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        let names = self.lines.iter().map(Line::name);
        names.filter(|name| base(name) == *name)
    }

    /// The text of the shared note `name`.
    ///
    /// # Errors
    /// Refuses a name that is unknown or there twice, and a text cut short.
    pub fn text(&self, name: &str) -> Result<&str, String> {
        let mut named = self.lines.iter().filter(|line| line.name() == name);
        match (named.next(), named.next()) {
            (None, _) => Err(format!("there is no shared note `{name}`")),
            (_, Some(_)) => Err(format!("the shared note `{name}` is there twice")),
            (Some(Line::Broken { .. }), _) => Err(format!(
                "the shared note `{name}` is missing its text, or was cut short or changed"
            )),
            (Some(Line::Whole { text, .. }), None) => Ok(text),
        }
    }

    /// The effective note of a row's `cell`, and the names it has, in order:
    /// each `|<name>|` gives way to that shared note's text.
    ///
    /// # Errors
    /// Names the first shared note it can't put in, and a `|` that names none.
    pub fn expand(&self, cell: &str) -> Result<(String, Vec<String>), String> {
        let mut note = String::new();
        let mut names: Vec<String> = Vec::new();
        let mut pieces = cell.split(MARK);
        note.push_str(pieces.next().unwrap_or_default());
        while let Some(name) = pieces.next() {
            let Some(after) = pieces.next().filter(|_| is_name(name)) else {
                return Err(format!(
                    "the note holds a `{MARK}` that names no shared note"
                ));
            };
            if names.iter().any(|known| known == name) {
                return Err(format!("the note names the shared note `{name}` twice"));
            }
            note.push_str(self.text(name)?);
            note.push_str(after);
            names.push(name.to_owned());
        }
        Ok((note, names))
    }

    /// The cell of a row whose effective note is `note` and that has `names`.
    ///
    /// A text that isn't in the note any more is not named, so the cell always
    /// reads back as `note`.
    #[must_use]
    pub fn fold(&self, note: &str, names: &[String]) -> String {
        let mut cell = String::new();
        let mut rest = note;
        for name in names {
            let Ok(text) = self.text(name) else { continue };
            if let Some((before, after)) = rest.split_once(text) {
                cell.push_str(before);
                cell.push_str(&mark(name));
                rest = after;
            }
        }
        cell.push_str(rest);
        cell
    }

    /// The note cell of `step` as the table keeps it.
    #[must_use]
    pub fn cell(&self, step: &Step) -> String {
        if step.note_fault.is_some() {
            step.note.clone()
        } else {
            self.fold(&step.note, &step.shared)
        }
    }

    /// Give `step` the effective note of `cell`, or the fault that holds it.
    pub fn open(&self, step: &mut Step, cell: String) {
        match self.expand(&cell) {
            Ok((note, names)) => {
                step.note = note;
                step.shared = names;
                step.note_fault = None;
            }
            Err(why) => {
                step.note = cell;
                step.shared.clear();
                step.note_fault = Some(why);
            }
        }
    }

    /// Whether a line of the shared note `name`, broken or not, has `hash`.
    fn recorded(&self, name: &str, hash: &str) -> bool {
        self.lines
            .iter()
            .any(|line| line.name() == name && line.render().split('\t').nth(2) == Some(hash))
    }

    /// The next free `<name>@<n>`.
    fn earlier(&self, name: &str) -> String {
        let numbers = self.lines.iter().filter_map(|line| {
            let (own, number) = line.name().split_once('@')?;
            (own == name).then(|| number.parse::<usize>().ok())?
        });
        format!("{name}@{}", numbers.max().unwrap_or(0) + 1)
    }
}

impl StateTable {
    /// `state.tsv` with every effective note in full and no shared one apart,
    /// for a reader that knows columns only. No session reads it back.
    #[must_use]
    pub fn render_whole(&self) -> String {
        let mut whole = self.clone();
        whole.shared = SharedNotes::default();
        whole.render_for(2)
    }

    /// Take over `shared`, the notes that the rows of a table written without
    /// its own may name.
    pub fn adopt_shared(&mut self, shared: SharedNotes) {
        if self.shared.is_empty() {
            for step in &mut self.steps {
                let cell = self.shared.cell(step);
                shared.open(step, cell);
            }
            self.shared = shared;
        }
    }

    /// Why each step held for its note is held, in table order.
    #[must_use]
    pub fn held_notes(&self) -> Vec<String> {
        let steps = self.steps.iter();
        steps.filter_map(|step| whole(step).err()).collect()
    }
}

/// `table` with `change` made in the words of the notes of each step that `own`
/// names, and of each shared note that isn't only other steps'.
///
/// A row goes on naming its shared notes.
#[must_use]
pub fn reworded(
    table: &StateTable,
    own: impl Fn(&str) -> bool,
    change: impl Fn(&str) -> String,
) -> StateTable {
    let mut copy = table.clone();
    let mut others = BTreeSet::new();
    let mut owns = BTreeSet::new();
    let mut cells = Vec::new();
    for step in &table.steps {
        let cell = table.shared.cell(step);
        let is_own = own(&step.name);
        let pieces = cell.split(MARK).enumerate().map(|(index, piece)| {
            if index % 2 == 1 && is_name(piece) {
                let names = if is_own { &mut owns } else { &mut others };
                names.insert(piece.to_owned());
                piece.to_owned()
            } else if is_own {
                change(piece)
            } else {
                piece.to_owned()
            }
        });
        cells.push(pieces.collect::<Vec<_>>().join(&MARK.to_string()));
    }
    for line in &mut copy.shared.lines {
        if others.contains(line.name()) && !owns.contains(line.name()) {
            continue;
        }
        match line {
            Line::Whole { text, .. } => *text = change(text),
            Line::Broken { name, line } => {
                let text = line.splitn(4, '\t').nth(3).unwrap_or_default();
                *line = format!("{WORD}\t{name}\t-\t{}", change(text));
            }
        }
    }
    let shared = copy.shared.clone();
    for (step, cell) in copy.steps.iter_mut().zip(cells) {
        shared.open(step, cell);
    }
    copy
}

/// Refuse to go on with a step whose note can't be made whole.
///
/// # Errors
/// Says why it is held.
pub fn whole(step: &Step) -> Result<(), String> {
    if step.kind == StepKind::Skill
        && step
            .skill_note()
            .is_some_and(|note| !marks_in(note).is_empty())
    {
        return Err(format!(
            "`{}` is held, since this machine lacks its skill's name and arguments: set its note to `skill: <name> [<args>]`",
            step.name
        ));
    }
    step.note_fault.as_ref().map_or(Ok(()), |why| {
        Err(format!(
            "`{}` is held, since its note can't be made whole: {why}",
            step.name
        ))
    })
}

/// What changed in the shared notes between two states of a table, as the
/// epic's plan change tells it: a note stored or changed, and the steps not
/// finished that name it now and didn't.
#[must_use]
pub fn changes(before: &StateTable, after: &StateTable) -> Vec<String> {
    let mut changes = Vec::new();
    for name in after.shared.names() {
        let named = |table: &StateTable| -> Vec<String> {
            let steps = table.steps.iter().filter(|step| {
                !step.state.is_finished() && step.shared.iter().any(|known| known == name)
            });
            steps.map(|step| step.name.clone()).collect()
        };
        let now = named(after);
        let new: Vec<String> = match before.shared.text(name) {
            Ok(text) if after.shared.text(name) == Ok(text) => {
                let had = named(before);
                now.into_iter().filter(|step| !had.contains(step)).collect()
            }
            Ok(_) => {
                changes.push(format!("shared note {name} changed for {}", listed(&now)));
                continue;
            }
            Err(_) => now,
        };
        if !new.is_empty() {
            changes.push(format!("shared note {name} named by {}", listed(&new)));
        }
    }
    changes
}

fn listed(steps: &[String]) -> String {
    if steps.is_empty() {
        "no step".to_owned()
    } else {
        steps.join(", ")
    }
}

/// The text of a shared note as it is kept: on one line.
///
/// # Errors
/// Refuses an empty text, one with a `|`, one the epic's description can't
/// show, and one with a record that larch keeps in a step's own note.
fn checked(text: &str) -> Result<String, String> {
    let text = one_line(text);
    if text.is_empty() {
        return Err("a shared note needs a text".to_owned());
    }
    if text.contains(MARK) {
        return Err(format!("a shared note holds no `{MARK}`"));
    }
    if let Some(part) = note_parts(&text).find(|part| is_record(part)) {
        return Err(format!(
            "`{part}` is a record of one step: it stays in that step's own note"
        ));
    }
    if redact_issue_description_outbound(&text).is_ok_and(|public| public == text) {
        Ok(text)
    } else {
        Err("a shared note needs public wording: a local path or a secret in it would be redacted in the epic's description".to_owned())
    }
}

/// Whether `part` of a note is one that larch itself writes and reads in a
/// step's own note, about that step.
fn is_record(part: &str) -> bool {
    const RECORDS: [&str; 5] = [
        "holds:",
        "left:",
        "split: part 1 of the split",
        "owner asked: CI ",
        "approvals bypassed ",
    ];
    RECORDS.iter().any(|record| part.starts_with(record))
        || elsewhere::all(part).next().is_some()
        || Accepted::parse(part).is_some()
        || owed_check::is_entry(part)
        || already_done::is_entry(part)
}

/// Store `text` as the shared note `name`, new or in place of what it said.
///
/// The steps that name it and aren't finished get the new text, and a finished
/// one keeps the old. Every step held for a fault of its note is read again.
/// Gives the steps whose effective note changed.
///
/// # Errors
/// Refuses a name that is no token and a text [`checked`] refuses, and leaves
/// the table as it was.
pub fn define(table: &mut StateTable, name: &str, text: &str) -> Result<Vec<String>, String> {
    if !is_token(name) {
        return Err(format!("`{name}` is no name for a shared note"));
    }
    let text = checked(text)?;
    let mut copy = table.clone();
    let mut cells: Vec<String> = copy
        .steps
        .iter()
        .map(|step| copy.shared.cell(step))
        .collect();
    let earlier = copy.shared.earlier(name);
    let old = copy.shared.text(name).ok().map(str::to_owned);
    let mut kept = false;
    // A finished step whose text can't be read keeps its fault, unless this is
    // the text that a line recorded: what it ran with is never guessed.
    let recorded = copy.shared.recorded(name, &digest(&text));
    let mut lost = false;
    if old.as_ref() != Some(&text) {
        for (step, cell) in copy.steps.iter().zip(&mut cells) {
            if step.note_fault.is_some() {
                if step.state.is_finished() && !recorded && cell.contains(&mark(name)) {
                    *cell = cell.replace(&mark(name), &mark(&earlier));
                    lost = true;
                }
                continue;
            }
            for named in step.shared.iter().filter(|named| base(named) == name) {
                if !step.state.is_finished() {
                    *cell = cell.replace(&mark(named), &mark(name));
                } else if named == name {
                    *cell = cell.replace(&mark(name), &mark(&earlier));
                    kept = true;
                }
            }
        }
    }
    let at = copy
        .shared
        .lines
        .iter()
        .position(|line| line.name() == name);
    copy.shared.lines.retain(|line| line.name() != name);
    let at = at.unwrap_or(copy.shared.lines.len());
    copy.shared.lines.insert(
        at,
        Line::Whole {
            name: name.to_owned(),
            text,
        },
    );
    let earlier = match old {
        Some(text) if kept => Some(Line::Whole {
            name: earlier,
            text,
        }),
        _ if lost => Some(Line::parse(&format!("{WORD}\t{earlier}\t-\t"))),
        _ => None,
    };
    if let Some(line) = earlier {
        copy.shared.lines.insert(at + 1, line);
    }
    let changed = reopen(&mut copy, cells)?;
    *table = copy;
    Ok(changed)
}

/// Read every step's note again from `cells`, and give the steps whose
/// effective note changed.
fn reopen(table: &mut StateTable, cells: Vec<String>) -> Result<Vec<String>, String> {
    let shared = table.shared.clone();
    let mut changed = Vec::new();
    for (step, cell) in table.steps.iter_mut().zip(cells) {
        let before = (step.note.clone(), step.note_fault.is_some());
        shared.open(step, cell.clone());
        if step.note_fault.is_none() && shared.cell(step) != cell {
            return Err(unclear(&step.name));
        }
        if before != (step.note.clone(), step.note_fault.is_some()) {
            changed.push(step.name.clone());
        }
    }
    table.validate()?;
    Ok(changed)
}

fn unclear(step: &str) -> String {
    format!(
        "the note of `{step}` holds the text of a shared note twice, or in another order than it names them: change its own text first"
    )
}

/// Name the shared note `name` in each of `steps`: in place of its text where
/// the step's own note has it, else after the note. Gives the steps that didn't
/// name it before.
///
/// # Errors
/// Refuses an unknown or broken shared note, and a step that is unknown,
/// finished or held for a fault of its note; the table stays as it was.
pub fn join(table: &mut StateTable, name: &str, steps: &[String]) -> Result<Vec<String>, String> {
    let text = table.shared.text(name)?.to_owned();
    alter(table, steps, |shared, step| {
        let cell = shared.cell(step);
        if step.shared.iter().any(|known| base(known) == name) {
            return Ok(cell);
        }
        Ok(if cell.contains(&text) {
            cell.replacen(&text, &mark(name), 1)
        } else {
            with_note(&cell, &mark(name))
        })
    })
}

/// Take the shared note `name` out of the notes of `steps`. Gives the steps
/// that named it.
///
/// # Errors
/// As [`join`], but the shared note itself may be unknown or broken, and the
/// steps held for that.
pub fn leave(table: &mut StateTable, name: &str, steps: &[String]) -> Result<Vec<String>, String> {
    alter(table, steps, |shared, step| {
        let mark = mark(name);
        let cell = note_without(&shared.cell(step), |part| part == mark);
        Ok(cell.replace(&mark, ""))
    })
}

/// Give each of `steps` the cell that `change` makes of it, and the ones it
/// changed.
fn alter(
    table: &mut StateTable,
    steps: &[String],
    change: impl Fn(&SharedNotes, &Step) -> Result<String, String>,
) -> Result<Vec<String>, String> {
    let mut copy = table.clone();
    let mut changed = Vec::new();
    for name in steps {
        let shared = copy.shared.clone();
        let step = copy.get_mut(name)?;
        if step.state.is_finished() {
            return Err(format!(
                "`{name}` is {}: it keeps the note it ran with",
                step.state
            ));
        }
        let cell = change(&shared, step)?;
        if cell == shared.cell(step) {
            continue;
        }
        let held = step.note_fault.is_some();
        shared.open(step, cell.clone());
        if let Some(why) = step.note_fault.as_ref().filter(|_| !held) {
            return Err(format!("`{name}`: {why}"));
        }
        if shared.cell(step) != cell {
            return Err(unclear(name));
        }
        changed.push(name.clone());
    }
    copy.validate()?;
    *table = copy;
    Ok(changed)
}

/// The effective note and names of a new note `text` for `step`, which may name
/// shared notes as `|<name>|`. The text of one the step names already counts as
/// its name.
///
/// # Errors
/// Refuses an unknown or broken shared note, and a text without one that the
/// step names: a step stops naming one only by [`leave`].
pub fn restate(
    shared: &SharedNotes,
    step: &Step,
    text: &str,
) -> Result<(String, Vec<String>), String> {
    let mut cell = text.to_owned();
    for name in &step.shared {
        if cell.contains(&mark(name)) {
            continue;
        }
        let own = shared.text(name)?;
        if !cell.contains(own) {
            return Err(format!(
                "`{}` names the shared note `{name}`: put `{}` in the new note, or take it out of the step first",
                step.name,
                mark(name)
            ));
        }
        cell = cell.replacen(own, &mark(name), 1);
    }
    let (note, names) = shared.expand(&cell)?;
    if shared.fold(&note, &names) != cell {
        return Err(unclear(&step.name));
    }
    Ok((note, names))
}

/// One text that [`gather`] moved.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Gathered {
    pub name: String,
    pub text: String,
    /// The steps that name it now, in table order.
    pub steps: Vec<String>,
}

/// Move the passages that several notes repeat into shared notes, the one that
/// saves most first, finished steps included. Every effective note stays as it
/// was, to the byte.
///
/// # Errors
/// Refuses a change to an effective note; the table stays as it was.
pub fn gather(table: &mut StateTable) -> Result<Vec<Gathered>, String> {
    let mut copy = table.clone();
    let mut gathered = Vec::new();
    while let Some(text) = repeated(&copy) {
        let taken: BTreeSet<&str> = copy.shared.names().collect();
        let name = (1..=taken.len() + 1)
            .map(|number| format!("{GATHERED}{number}"))
            .find(|name| !taken.contains(name.as_str()))
            .ok_or("no name is free for a shared note")?;
        copy.shared.lines.push(Line::Whole {
            name: name.clone(),
            text: text.clone(),
        });
        let shared = copy.shared.clone();
        let mut steps = Vec::new();
        for step in &mut copy.steps {
            let cell = shared.cell(step);
            if step.note_fault.is_some() || !cell.contains(&text) {
                continue;
            }
            let cell = cell.replacen(&text, &mark(&name), 1);
            let (note, names) = shared.expand(&cell)?;
            if note != step.note {
                return Err(format!("the note of `{}` would change", step.name));
            }
            step.shared = names;
            steps.push(step.name.clone());
        }
        gathered.push(Gathered { name, text, steps });
    }
    *table = copy;
    Ok(gathered)
}

/// The passage whose move into a shared note saves most, if one is worth it: a
/// run of whole sentences or entries that at least two notes have.
fn repeated(table: &StateTable) -> Option<String> {
    let cells: Vec<String> = table
        .steps
        .iter()
        .filter(|step| step.note_fault.is_none())
        .map(|step| table.shared.cell(step))
        .collect();
    let mut found: BTreeMap<&str, BTreeSet<usize>> = BTreeMap::new();
    for (row, cell) in cells.iter().enumerate() {
        // What stands between two names is own text; every other piece of a
        // cell is a name.
        for own in cell.split(MARK).step_by(2) {
            let cuts = cuts(own);
            for (at, start) in cuts.iter().enumerate() {
                for end in &cuts[at + 1..] {
                    let run = own[*start..*end].trim_matches([' ', ';']);
                    if run.len() >= WORTH {
                        found.entry(run).or_default().insert(row);
                    }
                }
            }
        }
    }
    let saved = |text: &str, rows: usize| {
        let name = GATHERED.len() + 4;
        let line = WORD.len() + DIGEST + name + 4 + text.chars().count();
        (text.chars().count() * rows).saturating_sub(line + name * rows)
    };
    found
        .into_iter()
        .filter(|(_, rows)| rows.len() > 1)
        .map(|(text, rows)| (saved(text, rows.len()), text))
        .filter(|(saved, text)| *saved >= WORTH && checked(text).is_ok_and(|kept| kept == *text))
        .max_by_key(|(saved, _)| *saved)
        .map(|(_, text)| text.to_owned())
}

/// Where the sentences and entries of `text` begin, and its end.
fn cuts(text: &str) -> Vec<usize> {
    let mut cuts = vec![0];
    cuts.extend(text.match_indices([';', '.']).filter_map(|(at, _)| {
        let after = at + 1;
        text[after..].starts_with(' ').then_some(after)
    }));
    cuts.push(text.len());
    cuts.dedup();
    cuts
}

#[cfg(test)]
mod tests;
