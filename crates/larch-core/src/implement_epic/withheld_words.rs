//! What the epic shows of a step whose project its readers may not all read.
//!
//! Larch's fixed words, counts, step names and references stay. Each other
//! text, which a person or an agent wrote or which came from the project,
//! gives way to a mark: `[words withheld <id>]`. The words themselves stay in
//! the run's own files. The id is keyed by the run, so it tells nothing of the
//! words, and a later session on the same machine finds them by it
//! ([`restored`]); on another machine the mark stays as it is.
//!
//! The published copy of a state, a log and each comment are all made here.

use super::{
    already_done,
    blocks::DurableState,
    cost::{AGENTS_HEADER, SESSION_HEADER},
    elsewhere, is_token, owed_check, parse_utc,
    records::parse_anomalies,
    remainder_record, repair_children,
    reports::SkillSteps,
    shared_notes, split, sync,
    table::{WaitingRow, is_issue_ref, reference_parts},
    timeline::{Form as _, LandingNote, PHASES_2, Start, Text, parse},
    unreviewed::{self, Accepted},
    waiting::question_number,
    withheld_paths,
};
use crate::text::hex_lower;
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

/// What stands for free words where no session reads them back.
pub const WITHHELD: &str = "words withheld";
/// The plan's What of such a step.
pub const WHAT: &str = "withheld: not everyone who reads this epic can read the step's project";
/// The characters of an id.
const ID: usize = 16;
/// What larch acts on in a step's free words, so it stays readable in a mark.
const ACTED_ON: [&str; 5] = [
    "never rebased",
    "commits kept",
    "before the merge",
    "after the merge",
    "around the merge",
];

/// Whose words the epic doesn't show: none's, or everyone's but the steps
/// whose projects all its readers can read.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Hidden {
    any: bool,
    shown: BTreeSet<String>,
}

impl Hidden {
    /// Every step's.
    #[must_use]
    pub const fn all() -> Self {
        Self {
            any: true,
            shown: BTreeSet::new(),
        }
    }

    /// By whether the epic's readers can read each step's projects; `None` for
    /// a step that names no project, which is as hidden as any other is.
    #[must_use]
    pub fn of<'a>(steps: impl IntoIterator<Item = (&'a str, Option<bool>)>) -> Self {
        let mut hidden = Self::default();
        for (step, readable) in steps {
            match readable {
                Some(true) => {
                    hidden.shown.insert(step.to_owned());
                }
                Some(false) => hidden.any = true,
                None => {}
            }
        }
        hidden
    }

    /// Whether any words are withheld, and so the whole session's.
    #[must_use]
    pub const fn any(&self) -> bool {
        self.any
    }

    /// Whether those of `step` are, or of anything that is no such step.
    #[must_use]
    pub fn is(&self, step: &str) -> bool {
        self.any && !self.shown.contains(step)
    }
}

/// The marks of one run, and the words that each made one stands for.
#[derive(Debug)]
pub struct Marks {
    key: String,
    made: RefCell<BTreeMap<String, String>>,
}

impl Marks {
    /// Those made with the run's `key`.
    #[must_use]
    pub const fn new(key: String) -> Self {
        Self {
            key,
            made: RefCell::new(BTreeMap::new()),
        }
    }

    /// The words of each mark made, by id.
    #[must_use]
    pub fn into_words(self) -> BTreeMap<String, String> {
        self.made.into_inner()
    }

    fn id(&self, text: &str) -> String {
        let mut id = hex_lower(&Sha256::digest(format!("{}\n{text}", self.key).as_bytes()));
        id.truncate(ID);
        self.made.borrow_mut().insert(id.clone(), text.to_owned());
        id
    }

    /// The mark for `text`; a text that is one already, or empty, stays.
    #[must_use]
    pub fn words(&self, text: &str) -> String {
        if text.is_empty() || is_mark(text) {
            return text.to_owned();
        }
        let lower = text.to_ascii_lowercase();
        let acted: Vec<&str> = ACTED_ON
            .into_iter()
            .filter(|phrase| lower.contains(phrase))
            .collect();
        let acted = if acted.is_empty() {
            String::new()
        } else {
            format!(": {}", acted.join(", "))
        };
        format!("[{WITHHELD} {}{acted}]", self.id(text))
    }

    fn paths(&self, text: &str) -> String {
        if text.is_empty() || is_mark(text) {
            return text.to_owned();
        }
        let count = text.split(", ").count();
        format!("[{count} paths withheld {}]", self.id(text))
    }

    /// One part of a note, trimmed: a record of larch's stays, one that ends in
    /// free words keeps its head, and any other text is withheld.
    fn part(&self, part: &str) -> String {
        if part == "-" || is_fixed(part) {
            return part.to_owned();
        }
        if let Some((head, why)) = owed_check::unknown_why(part) {
            return format!("{head}{}", self.words(why));
        }
        for head in [
            "approvals bypassed ",
            "reformat failed:",
            "reformat paths:",
            "reformat:",
            "size:",
            "skill:",
        ] {
            let Some(rest) = part.strip_prefix(head) else {
                continue;
            };
            let words = rest.trim_start();
            let gap = &rest[..rest.len() - words.len()];
            let words = if head == "reformat paths:" {
                self.paths(words)
            } else {
                self.words(words)
            };
            return format!("{head}{gap}{words}");
        }
        // `left: <text>, in step <steps>`, or an end of it.
        let (head, rest) = part
            .strip_prefix("left:")
            .map_or(("", part), |rest| ("left:", rest));
        let (rest, end) = match rest.rfind(", in step ") {
            Some(at) if are_steps(&rest[at + ", in step ".len()..]) => rest.split_at(at),
            _ => (rest, ""),
        };
        let words = rest.trim_start();
        let gap = &rest[..rest.len() - words.len()];
        format!("{head}{gap}{}{end}", self.words(words))
    }

    /// `note`, or a piece of one, part by part, with what parts them.
    fn note(&self, note: &str) -> String {
        let parts = note.split("; ").map(|part| {
            let words = part.trim();
            let start = part.len() - part.trim_start().len();
            let end = start + words.len();
            format!("{}{}{}", &part[..start], self.part(words), &part[end..])
        });
        parts.collect::<Vec<_>>().join("; ")
    }

    /// Why a waiting row waits. A question that larch words from references
    /// alone stays, so a session finds that it was asked.
    #[must_use]
    pub fn why(&self, why: &str) -> String {
        if why == "-" || elsewhere::is_question(why) || sync::is_any_closed_early_question(why) {
            return why.to_owned();
        }
        let head = unreviewed::asks_of(why)
            .and_then(|_| why.find(": "))
            .map_or(0, |at| at + 2);
        format!("{}{}", &why[..head], self.words(&why[head..]))
    }
}

fn are_steps(text: &str) -> bool {
    text.split(',').all(|step| is_token(step.trim()))
}

/// Whether `part` of a note is a record of larch's with no free words.
fn is_fixed(part: &str) -> bool {
    elsewhere::all(part).next().is_some()
        || Accepted::parse(part).is_some()
        || owed_check::is_entry(part) && owed_check::unknown_why(part).is_none()
        || already_done::is_entry(part)
        || remainder_record::is_entry(part)
        || repair_children::is_entry(part)
        || split::is_entry(part)
        || part
            .strip_prefix("holds: ")
            .is_some_and(|steps| steps == "-" || are_steps(steps))
        || part
            .strip_prefix("owner asked: CI ")
            .is_some_and(|digest| digest.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

/// The length and the id of the mark that `text` begins with.
fn mark_at(text: &str) -> Option<(usize, &str)> {
    let inner = &text[..text.find(']')?];
    let (what, rest) = inner.strip_prefix('[')?.split_once(" withheld ")?;
    let counted = |what: &str| {
        what.strip_suffix(" paths")
            .is_some_and(|count| count.parse::<usize>().is_ok())
    };
    let id = rest.split(": ").next()?;
    let whole = id.len() == ID
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'));
    ((what == "words" || counted(what)) && whole).then_some((inner.len() + 1, id))
}

/// Whether `text` is one mark and nothing else.
#[must_use]
pub fn is_mark(text: &str) -> bool {
    mark_at(text).is_some_and(|(length, _)| length == text.len())
}

/// The ids of the marks in `text`.
#[must_use]
pub fn marks_in(text: &str) -> BTreeSet<String> {
    text.match_indices('[')
        .filter_map(|(at, _)| mark_at(&text[at..]))
        .map(|(_, id)| id.to_owned())
        .collect()
}

/// `text` with the words back in place of each mark that `words` knows.
#[must_use]
pub fn restored(text: &str, words: &BTreeMap<String, String>) -> String {
    let mut whole = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('[') {
        let (before, from) = rest.split_at(at);
        whole.push_str(before);
        let known = mark_at(from).and_then(|(length, id)| Some((length, words.get(id)?)));
        let length = if let Some((length, words)) = known {
            whole.push_str(words);
            length
        } else {
            whole.push('[');
            1
        };
        rest = &from[length..];
    }
    whole + rest
}

/// `state` as the epic shows it.
#[must_use]
pub fn published(state: &DurableState, hidden: &Hidden, marks: &Marks) -> DurableState {
    let mut shown = state.clone();
    if !hidden.any() {
        return shown;
    }
    shown.table = shared_notes::reworded(
        &state.table,
        |step| hidden.is(step),
        |text| marks.note(text),
    );
    for row in &mut shown.waiting {
        if withholds(hidden, row) {
            row.why = marks.why(&row.why);
        }
    }
    shown
}

/// Whether `row` is of a step whose words are withheld, or of no step.
fn withholds(hidden: &Hidden, row: &WaitingRow) -> bool {
    hidden.any() && (row.holds.is_empty() || row.holds.iter().any(|step| hidden.is(step)))
}

/// The log of such a step as the timeline shows it: each line's time, phase and
/// form stay. A line in no form is left out.
#[must_use]
pub fn log(log: &str) -> String {
    let mut text = String::new();
    for line in withheld_paths::withheld(log).lines() {
        let Some((time, rest)) = line.strip_prefix("- ").and_then(|it| it.split_once(' ')) else {
            continue;
        };
        let Some((phase, said)) = rest.split_once(": ") else {
            continue;
        };
        if parse_utc(time).is_none() || !PHASES_2.contains(&phase) {
            continue;
        }
        let (phase, said) = match parse(phase, said) {
            Ok(Some(form)) => (phase, formed(form, said)),
            Ok(None) => (phase, unformed(phase, said)),
            Err(_) => ("note", WITHHELD.to_owned()),
        };
        let _ = writeln!(text, "- {time} {phase}: {said}");
    }
    text
}

/// A text of a fixed form with its free fields withheld.
fn formed(form: Text, said: &str) -> String {
    let withheld = || WITHHELD.to_owned();
    match form {
        Text::Risk(mut it) => {
            it.reason = withheld();
            it.to_string()
        }
        Text::Decided(mut it) => {
            it.why = withheld();
            it.to_string()
        }
        Text::Ask(mut it) => {
            it.text = withheld();
            it.to_string()
        }
        Text::Answer(mut it) => {
            it.answer = it.answer.map(|_| withheld());
            it.to_string()
        }
        Text::Pushed(mut it) => {
            it.what = withheld();
            it.to_string()
        }
        Text::Ran(mut it) => {
            it.target = withheld();
            it.result = withheld();
            it.to_string()
        }
        Text::Context(mut it) => {
            if Start::parse(&it.description).is_none() {
                it.description = withheld();
            }
            it.to_string()
        }
        Text::Own(mut it) => {
            it.reason = format!("{} {WITHHELD}", it.why());
            it.to_string()
        }
        Text::Waived(mut it) => {
            it.jobs = [format!("{} checks withheld", it.jobs.len())].into();
            it.to_string()
        }
        Text::Landing(LandingNote::Conflict { .. })
        | Text::Rows(_)
        | Text::Conflict(_)
        | Text::Start(_)
        | Text::Wait(_)
        | Text::Pipeline(_)
        | Text::Review(_)
        | Text::Triage(_)
        | Text::Discuss(_)
        | Text::Settled(_)
        | Text::Agreed(_)
        | Text::Merged(_)
        | Text::Landing(_)
        | Text::Findings(_)
        | Text::Panel(_)
        | Text::Checked(_) => said.to_owned(),
    }
}

/// A free text of `phase`, with the head that readers go by.
fn unformed(phase: &str, said: &str) -> String {
    const ENDS: [&str; 6] = [
        "agreed",
        "more",
        "escalate",
        "merged",
        "review-required",
        "already-done",
    ];
    let first = said.split([' ', ':']).next().unwrap_or_default();
    if phase == "end" && ENDS.contains(&first) {
        return if first == said {
            said.to_owned()
        } else {
            format!("{first} {WITHHELD}")
        };
    }
    let held = said
        .strip_prefix("held for ")
        .and_then(|rest| rest.split_once(": "))
        .map(|(reference, _)| reference)
        .filter(|reference| question_number(reference).is_some() || is_reference(reference));
    held.filter(|_| phase == "escalate").map_or_else(
        || WITHHELD.to_owned(),
        |reference| format!("held for {reference}: {WITHHELD}"),
    )
}

fn is_reference(text: &str) -> bool {
    ['#', '!', '&']
        .iter()
        .any(|mark| reference_parts(text, *mark).is_some())
}

/// The tables of the skill steps: the cells after a row's step, agent and time
/// stay where they are references or fixed words alone.
#[must_use]
pub fn tables(tables: &SkillSteps, hidden: &Hidden) -> SkillSteps {
    let mut shown = tables.clone();
    for (rows, kept) in [(&mut shown.handbacks, 3), (&mut shown.reports, 1)] {
        for row in rows.iter_mut() {
            if !row.first().is_some_and(|step| hidden.is(step)) {
                continue;
            }
            for cell in row.iter_mut().skip(kept) {
                let fixed =
                    ["-", "none", "yes", "no", "gathered", "relayed"].contains(&cell.as_str());
                if !fixed && !cell.split(',').all(|item| is_reference(item.trim())) {
                    "withheld".clone_into(cell);
                }
            }
        }
    }
    shown
}

/// The anomalies' comment: how many there are, and what each was filed as.
#[must_use]
pub fn anomalies(text: &str) -> String {
    let (entries, other) = parse_anomalies(text);
    let mut shown = String::new();
    if !other.is_empty() {
        let _ = writeln!(shown, "{WITHHELD}");
    }
    for entry in entries {
        let _ = writeln!(
            shown,
            "{}. {WITHHELD}\nWhere: {WITHHELD}\nInstead: {WITHHELD}",
            entry.entry
        );
        let filed = entry.filed.split_whitespace().next().unwrap_or_default();
        if is_issue_ref(filed) {
            let _ = writeln!(shown, "Filed as: {filed}");
        } else if !entry.filed.is_empty() {
            let _ = writeln!(shown, "Filed as: - {WITHHELD}");
        }
    }
    shown
}

/// The costs' comment: an agent's description stays where it is larch's own,
/// and the session's note goes.
#[must_use]
pub fn costs(text: &str) -> String {
    let mut free: Option<usize> = None;
    let mut shown = String::with_capacity(text.len());
    for line in text.lines() {
        let column = [(AGENTS_HEADER, "description"), (SESSION_HEADER, "note")]
            .into_iter()
            .find(|(header, _)| line == *header)
            .and_then(|(header, name)| header.split('\t').position(|cell| cell == name));
        if column.is_some() || line.is_empty() {
            free = column;
        } else if let Some(cell) = free {
            let mut cells: Vec<&str> = line.split('\t').collect();
            if let Some(cell) = cells.get_mut(cell)
                && !matches!(*cell, "-" | "loop driver")
                && !is_own_description(cell)
            {
                *cell = WITHHELD;
            }
            shown.push_str(&cells.join("\t"));
            shown.push('\n');
            continue;
        }
        shown.push_str(line);
        shown.push('\n');
    }
    shown
}

/// Whether larch gives an agent this description: `<step> <role>[ <n>]`, or
/// `session <n>`.
fn is_own_description(text: &str) -> bool {
    Start::parse(text).is_some()
        || text
            .strip_prefix("session ")
            .is_some_and(|number| number.parse::<u32>().is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::implement_epic::{
        blocks::render_state_for,
        reports::HANDBACK_COLUMNS,
        shared_notes::{define, rewritten},
        table::{StateTable, Step, StepKind, StepState, WaitingKind},
        timeline::parse_timeline_for,
    };

    fn marks() -> Marks {
        Marks::new("0123".to_owned())
    }

    /// `note` with each mark as `*`, and as its marks give it back.
    fn shown(note: &str) -> (String, String) {
        let marks = marks();
        let text = marks.note(note);
        assert_eq!(marks.note(&text), text, "made again");
        let ids = marks_in(&text);
        let words = marks.into_words();
        let stars = ids.into_iter().map(|id| (id, "*".to_owned())).collect();
        (restored(&text, &stars), restored(&text, &words))
    }

    #[test]
    fn a_note_keeps_its_records_and_marks_its_words() {
        let (head, digest) = ("a".repeat(40), "b".repeat(64));
        for record in [
            "-".to_owned(),
            "already done by o/lib#4".to_owned(),
            format!("merged elsewhere o/lib#4 {head} - not {head} differs"),
            format!(
                "merged unreviewed o/lib#4 {head} of o/lib#2 read - commits - open - accepted q1"
            ),
            "holds: s1,s2".to_owned(),
            "holds: -".to_owned(),
            "repairs C1-R1-F1".to_owned(),
            format!("owner asked: CI {digest}"),
            "split: part 1 of the split posted on o/lib#2; parts s1,s1b; left: parts s1b"
                .to_owned(),
        ] {
            assert_eq!(shown(&record), (record.clone(), record));
        }
        for (note, kept) in [
            ("fix the parser", "*"),
            ("one ; two; three", "* ; *; *"),
            ("left: the docs, in step s2,s3", "left: *, in step s2,s3"),
            ("left: one; and two, in step s2", "left: *; *, in step s2"),
            ("skill: tidy all", "skill: *"),
            ("reformat paths: a.rs, b c.rs ; x", "reformat paths: * ; *"),
            ("reformat failed: it broke", "reformat failed: *"),
            ("approvals bypassed the owners", "approvals bypassed *"),
            ("repairs the parser", "*"),
            ("holds: the door", "*"),
        ] {
            assert_eq!(shown(note), (kept.to_owned(), note.to_owned()));
        }
        let text = marks().note("reformat paths: a.rs, b c.rs");
        assert!(
            text.starts_with("reformat paths: [2 paths withheld "),
            "{text}"
        );
        let text = marks().note("Its commits kept, check After the merge");
        assert!(text.ends_with(": commits kept, after the merge]"), "{text}");
        assert!(marks_in("[words withheld it] [2 paths withheld]").is_empty());
    }

    #[test]
    fn a_published_state_goes_on_naming_shared_notes_and_reads_back_whole() {
        let step = |name: &str| Step::new(name, StepKind::Issue, Some("o/lib#2"));
        let mut table = StateTable::new(vec![step("s1"), step("s2"), step("s3")]);
        table.protocol = 2;
        define(&mut table, "both", "secret plan").expect("shared");
        define(&mut table, "open", "open plan").expect("shared");
        let shared = table.shared.clone();
        for (step, cell) in table.steps.iter_mut().zip([
            "own secret ; |both|",
            "left: |both|, in step s1",
            "|open| ; open words",
        ]) {
            shared.open(step, cell.to_owned());
        }
        table.steps[1].state = StepState::Todo;
        let row = |reference: &str, holds: &[&str], why: &str| WaitingRow {
            kind: WaitingKind::Question,
            reference: reference.to_owned(),
            holds: holds.iter().map(|&step| step.to_owned()).collect(),
            since: "2026-12-14T10:00:00Z".to_owned(),
            why: why.to_owned(),
        };
        let closed = sync::closed_early_question("o/lib#2", "s1", StepState::Todo);
        let state = DurableState {
            table,
            waiting: vec![
                row("q1", &["s1"], "secret?"),
                row("q2", &[], "secret too?"),
                row("q3", &["s3"], "open?"),
                row("q4", &["s1"], &closed),
                row("q5", &["s1"], "settle-merged s1: its secret"),
            ],
            ..DurableState::default()
        };
        let hidden = Hidden::of([("s1", Some(false)), ("s2", None), ("s3", Some(true))]);
        let marks = marks();
        let public = published(&state, &hidden, &marks);
        let text = render_state_for(&public, 2);
        assert!(!text.contains("secret"), "{text}");
        for kept in [
            "|both|",
            "open plan",
            "open words",
            "open?",
            &closed,
            "settle-merged s1: [",
        ] {
            assert!(text.contains(kept), "{kept}: {text}");
        }
        assert!(
            public
                .table
                .steps
                .iter()
                .all(|step| step.note_fault.is_none())
        );
        let words = marks.into_words();
        let back = rewritten(&text, |line| restored(line, &words));
        assert_eq!(back, render_state_for(&state, 2));
        assert_eq!(published(&state, &Hidden::default(), &self::marks()), state);
    }

    #[test]
    fn a_private_log_keeps_its_forms() {
        let (sha, time) = ("c".repeat(40), "- 2026-12-14T10:00:00Z");
        let kept = [
            "start: s1 own 2".to_owned(),
            format!("wait: o/lib#4 {sha}"),
            "triage: 1 accepted 2 contested 0".to_owned(),
            format!("merged: o/lib#4 {sha}"),
            "end: agreed".to_owned(),
        ];
        let changed = [
            ("risk: hard secret", "risk: hard words withheld".to_owned()),
            (
                "decided: 3 1 secret",
                "decided: 3 1 words withheld".to_owned(),
            ),
            (
                "ask: q1 holds s1: secret?",
                "ask: q1 holds s1: words withheld".to_owned(),
            ),
            (
                "answer: q1 holds s1: secret",
                "answer: q1 holds s1: words withheld".to_owned(),
            ),
            (
                "note: ran secret: secret",
                "note: ran words withheld: words withheld".to_owned(),
            ),
            (
                "note: own 2: stuck secret",
                "note: own 2: stuck words withheld".to_owned(),
            ),
            (
                "note: findings 1: secret",
                "note: words withheld".to_owned(),
            ),
            ("handback: secret", "handback: words withheld".to_owned()),
            (
                "end: escalate secret",
                "end: escalate words withheld".to_owned(),
            ),
            (
                "escalate: held for q1: secret",
                "escalate: held for q1: words withheld".to_owned(),
            ),
            (
                "escalate: held for the secret: x",
                "escalate: words withheld".to_owned(),
            ),
        ];
        let lines = |texts: &mut dyn Iterator<Item = &str>| -> String {
            texts.map(|text| format!("{time} {text}\n")).collect()
        };
        let own = lines(
            &mut kept
                .iter()
                .map(String::as_str)
                .chain(changed.iter().map(|(own, _)| *own)),
        );
        let public = log(&format!("{own}secret\n- secret: x\n"));
        let expected = lines(
            &mut kept
                .iter()
                .map(String::as_str)
                .chain(changed.iter().map(|(_, public)| public.as_str())),
        );
        assert_eq!(public, expected);
        let (entries, bad) = parse_timeline_for(&format!("### s1\n{public}"), 2);
        assert!(bad.is_empty() && entries.iter().all(|entry| entry.form().is_ok()));
    }

    #[test]
    fn the_session_comments_keep_figures_and_references() {
        assert_eq!(
            anomalies(
                "secret\nA1. secret\nWhere: secret\nInstead: secret\nFiled as: o/lib#9 secret\nA2. x\nFiled as: - secret\n"
            ),
            "words withheld\nA1. words withheld\nWhere: words withheld\nInstead: words withheld\nFiled as: o/lib#9\n\
             A2. words withheld\nWhere: words withheld\nInstead: words withheld\nFiled as: - words withheld\n"
        );
        let width = AGENTS_HEADER.split('\t').count();
        let place = AGENTS_HEADER
            .split('\t')
            .position(|name| name == "description");
        let row = |description: &str| {
            let mut cells = vec!["1"; width];
            cells[place.expect("column")] = description;
            cells.join("\t")
        };
        let text = |agent: &str, note: &str| {
            let session = vec!["2"; SESSION_HEADER.split('\t').count() - 1].join("\t");
            format!(
                "table agents\n{AGENTS_HEADER}\n{}\n{}\n\ntable session\n{SESSION_HEADER}\n{session}\t{note}\n\ncontext 1 ok\n",
                row("s1 own"),
                row(agent),
            )
        };
        assert_eq!(
            costs(&text("look at secret", "secret")),
            text(WITHHELD, WITHHELD)
        );
        let mut steps = SkillSteps::default();
        for step in ["s1", "s2"] {
            let mut row = vec!["-".to_owned(); HANDBACK_COLUMNS.len()];
            step.clone_into(&mut row[0]);
            "secret".clone_into(&mut row[3]);
            "o/lib#4,o/lib#5".clone_into(&mut row[4]);
            steps.handbacks.push(row);
        }
        let hidden = Hidden::of([("s1", Some(false)), ("s2", Some(true))]);
        let public = tables(&steps, &hidden).handbacks;
        assert_eq!(public[0][3..5], ["withheld", "o/lib#4,o/lib#5"]);
        assert_eq!(public[1], steps.handbacks[1]);
    }
}
