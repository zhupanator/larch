//! What the epic shows of a step whose project its readers may not all read.
//!
//! Larch's fixed words, counts, step names and references stay. Each other
//! text, which a person or an agent wrote or which came from the project,
//! gives way to a mark: `[words withheld <id>]`. The words themselves stay in
//! the run's own files. The id is keyed by the run, so it tells nothing of the
//! words, and the same words keep their mark from checkpoint to checkpoint.
//!
//! The published copy of a state, a log and each comment are all made here.

use super::{
    authority,
    blocks::DurableState,
    capped, closing,
    cost::{AGENTS_HEADER, SESSION_HEADER, cli::gap_with, missing_line, parse_missing_line},
    deciding, elsewhere, ended_by_word, is_token,
    landed::{Landed, Landing},
    note_entries, owed_check, parse_utc,
    phases::tells_of_loss,
    records::parse_anomalies,
    reports::SkillSteps,
    shared_notes, sync,
    table::{WaitingKind, WaitingRow, is_issue_ref, reference_parts},
    timeline::{Form as _, PHASES_2, Start, Text, parse},
    unreviewed,
    waiting::question_number,
    withheld_paths,
};
use crate::{review_engine::costs::ExecutionKey, text::hex_lower};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fmt::Write as _};

/// What each mark and each stand-in for a branch has in it.
pub const HELD: &str = "withheld";
/// What stands for free words where no session reads them back.
pub const WITHHELD: &str = "words withheld";
/// The plan's What of a step in a project that they can't all read.
pub const WHAT: &str = "withheld: not everyone who reads this epic can read the step's project";
/// That of a step in a project they can all read. It claims nothing, since the words are
/// withheld too where nobody can tell whether the subject is private.
pub const WHAT_PRIVATE: &str = "withheld: what this step is about is, or may be, private";
/// What the issue of an anomaly says in place of its words.
pub const ANOMALY: &str = "Not everyone who reads this repository can read each project of the run. The words are in the run's own `anomalies.md`.";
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

/// The branches whose names tell nothing, so they are never withheld.
pub const PLAIN_BRANCHES: [&str; 2] = ["main", "master"];

/// Whose words the epic doesn't show: none's, or everyone's but the steps
/// whose projects all its readers can read.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Hidden {
    any: bool,
    shown: BTreeSet<String>,
    /// The projects, issues and PRs that they can't all read.
    closed: BTreeSet<String>,
    /// The steps whose landings are told as those in a closed project are.
    private: BTreeSet<String>,
    /// The steps in a project that the epic's readers can't all read.
    elsewhere: BTreeSet<String>,
}

impl Hidden {
    /// By whether the epic's readers can read each step's projects; `None` for
    /// a step that names no project, which is as hidden as any other is.
    /// `closed` are the projects and items that they can't read.
    #[must_use]
    pub fn of<'a>(
        steps: impl IntoIterator<Item = (&'a str, Option<bool>)>,
        closed: BTreeSet<String>,
    ) -> Self {
        let mut hidden = Self {
            any: !closed.is_empty(),
            closed,
            ..Self::default()
        };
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

    /// The same where each of `steps` repairs a finding that is kept private.
    #[must_use]
    pub fn with_private(mut self, steps: BTreeSet<String>) -> Self {
        self.any |= !steps.is_empty();
        self.shown.retain(|step| !steps.contains(step));
        self.private = steps;
        self
    }

    /// The same where the projects of `steps` aren't ones that the epic's readers can all
    /// read.
    #[must_use]
    pub fn with_closed(mut self, steps: BTreeSet<String>) -> Self {
        self.elsewhere = steps;
        self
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

    /// Whether those of the log `label` are: a step's, or the session's own, `run`, also
    /// where an older state has a step of that name.
    #[must_use]
    pub fn hides_log(&self, label: &str) -> bool {
        self.any && label == "run" || self.is(label)
    }

    /// What the plan says in place of the words of `step`, and why.
    #[must_use]
    pub fn why(&self, step: &str) -> &'static str {
        if self.elsewhere.contains(step) {
            WHAT
        } else {
            WHAT_PRIVATE
        }
    }

    /// Whether what a waiting row or a line holding `holds` says of `reference`
    /// is withheld: one that holds no step is of the session.
    #[must_use]
    pub fn asks(&self, reference: &str, holds: &[String]) -> bool {
        self.any
            && (holds.is_empty()
                || holds.iter().any(|step| self.is(step))
                || self.closed.contains(reference)
                || is_token(reference)
                    && question_number(reference).is_none()
                    && self.is(reference))
    }
}

/// The marks of one run.
#[derive(Debug)]
pub struct Marks {
    key: String,
}

impl Marks {
    /// Those made with the run's `key`.
    #[must_use]
    pub const fn new(key: String) -> Self {
        Self { key }
    }

    fn id(&self, text: &str) -> String {
        let mut id = hex_lower(&Sha256::digest(format!("{}\n{text}", self.key).as_bytes()));
        id.truncate(ID);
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
        if let Some((head, why)) = owed_check::unknown_why(part) {
            return format!("{head}{}", self.words(why));
        }
        if part == "-" || note_entries::is_entry(part) {
            return part.to_owned();
        }
        if let Some(head) = deciding::entry_head(part) {
            return format!("{}{}", &part[..head], self.words(&part[head..]));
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

    /// A note that is shown, without the words of a question that was also of a hidden
    /// step (#10679).
    fn shared(&self, note: &str, hidden: &Hidden) -> String {
        let parts = note.split("; ").map(|part| {
            if deciding::steps_of(part.trim()).any(|step| hidden.is(step)) {
                self.note(part)
            } else {
                part.to_owned()
            }
        });
        parts.collect::<Vec<_>>().join("; ")
    }

    /// Why a waiting row waits. A question that larch words from references
    /// alone stays, so a session finds that it was asked.
    #[must_use]
    pub fn why(&self, why: &str) -> String {
        if why == "-"
            || elsewhere::is_question(why)
            || sync::is_any_closed_early_question(why)
            || ended_by_word::asks_of(why).is_some()
        {
            return why.to_owned();
        }
        // A read that is made again by itself stays one, whatever its words say.
        if authority::passes(why) {
            return deciding::passing(&self.words(why));
        }
        let head = if unreviewed::asks_of(why).is_some() || why.starts_with(LIFT_WITHDRAWN) {
            why.find(": ").map_or(0, |at| at + 2)
        } else {
            broken_session(why).map_or_else(|| deciding::head(why), str::len)
        };
        format!("{}{}", &why[..head], self.words(&why[head..]))
    }
}

/// How the why of a withdrawn lift begins.
pub const LIFT_WITHDRAWN: &str = "lift withdrawn:";

/// The head of the question about a session that broke off:
/// `Session <n> (<id>) broke off, `.
#[must_use]
pub fn broken_session(why: &str) -> Option<&str> {
    const END: &str = ") broke off, ";
    let head = &why[..why.find(END)? + END.len()];
    let (number, id) = head
        .strip_prefix("Session ")?
        .strip_suffix(END)?
        .split_once(" (")?;
    (number.parse::<u32>().is_ok() && is_token(id)).then_some(head)
}

fn are_steps(text: &str) -> bool {
    text.split(',').all(|step| is_token(step.trim()))
}

/// Whether `text` is a number from 1 on, as it is written.
fn is_count(text: &str) -> bool {
    (text.parse::<usize>()).is_ok_and(|count| count > 0 && count.to_string() == text)
}

/// The length and the id of the mark that `text` begins with.
fn mark_at(text: &str) -> Option<(usize, &str)> {
    let inner = &text[..text.find(']')?];
    let (what, rest) = inner.strip_prefix('[')?.split_once(" withheld ")?;
    let counted = |what: &str| what.strip_suffix(" paths").is_some_and(is_count);
    let (id, acted) = rest
        .split_once(": ")
        .map_or((rest, None), |(id, acted)| (id, Some(acted)));
    // Nobody but larch writes a mark, so one that says anything else is words like others.
    let is_ours = acted.map_or_else(
        || what == "words" || counted(what),
        |acted| {
            let named = |it: &&str| acted.split(", ").any(|one| one == *it);
            let as_written: Vec<&str> = ACTED_ON.into_iter().filter(named).collect();
            what == "words" && !acted.is_empty() && acted == as_written.join(", ")
        },
    );
    (is_ours && is_id(id)).then_some((inner.len() + 1, id))
}

fn is_id(text: &str) -> bool {
    text.len() == ID
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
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

/// `text` for somebody who is to act on it (#10678): instead of each mark it says that
/// only `whose` has its words, with what of them larch acts on. A mark alone would ask
/// for what nobody there can read.
#[must_use]
pub fn told(text: &str, whose: &str) -> String {
    let mut told = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('[') {
        let (before, from) = rest.split_at(at);
        told.push_str(before);
        let length = if let Some((length, _)) = mark_at(from) {
            let inner = &from[1..length - 1];
            let (what, _) = inner.split_once(" withheld ").unwrap_or_default();
            // Of free words larch names what it acts on.
            let acted = inner.split_once(": ").map_or("", |(_, acted)| acted);
            let stop = if acted.is_empty() { "" } else { ": " };
            let _ = write!(
                told,
                "(withheld: only {whose} has these {what}{stop}{acted})"
            );
            length
        } else {
            told.push('[');
            1
        };
        rest = &from[length..];
    }
    told + rest
}

/// [`told`] for a note, which doesn't say who wrote it.
#[must_use]
pub fn told_note(note: &str) -> String {
    told(
        note,
        "the machine of the run that wrote them, which the epic doesn't name,",
    )
}

/// Why `row` waits, as [`told`] says it. What a person has to do is in the issue of their
/// step, which the row is named after, and for a step without one in the epic's own text.
#[must_use]
pub fn told_why(row: &WaitingRow) -> String {
    let whose = format!("the machine of the run that asked at {}", row.since);
    let why = told(&row.why, &whose);
    if row.kind == WaitingKind::Person && !marks_in(&row.why).is_empty() {
        let step = &row.reference;
        return format!("do what step {step} is for, as its issue says, or else the epic {why}");
    }
    why
}

/// Whether `row` is a question that nobody here can read: it can't be put to the operator.
#[must_use]
pub fn is_unreadable(row: &WaitingRow) -> bool {
    row.kind == WaitingKind::Question && !marks_in(&row.why).is_empty()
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
    shown.table = shared_notes::reworded(
        &shown.table,
        |step| !hidden.is(step),
        |text| marks.shared(text, hidden),
    );
    for row in &mut shown.waiting {
        if hidden.asks(&row.reference, &row.holds)
            || deciding::steps_of(&row.why).any(|step| hidden.is(step))
        {
            row.why = marks.why(&row.why);
        }
    }
    if let Some(landed) = &mut shown.landed {
        withhold_landed(landed, hidden, marks);
    }
    shown
}

/// What `landed` says of a closed project or of a private step, without the names of
/// the branches and the digests of the texts. One branch has one name in all of the tables.
fn withhold_landed(landed: &mut Landed, hidden: &Hidden, marks: &Marks) {
    let private = |it: &&Landing| hidden.private.contains(&it.step);
    let private = landed.landings.iter().filter(private);
    let private: BTreeSet<(String, String)> = private
        .map(|it| (it.project().to_owned(), it.branch.clone()))
        .collect();
    let withhold = |project: &str, branch: &mut String| {
        let of = (project.to_owned(), branch.clone());
        let plain = PLAIN_BRANCHES.contains(&branch.as_str())
            || matches!(branch.as_str(), "" | "-")
            || is_branch(branch);
        if (hidden.closed.contains(project) || private.contains(&of)) && !plain {
            *branch = format!("{BRANCH}{}", marks.id(branch));
        }
    };
    for target in &mut landed.targets {
        withhold(&target.project, &mut target.branch);
    }
    for landing in &mut landed.landings {
        let project = landing.project().to_owned();
        withhold(&project, &mut landing.branch);
        if hidden.closed.contains(&project) || hidden.private.contains(&landing.step) {
            landing.text = None;
            landing.paths.names = None;
            "-".clone_into(&mut landing.paths.digest);
        }
    }
    for later in &mut landed.later {
        withhold(&later.project, &mut later.branch);
    }
}

/// How the name begins that stands for a withheld branch.
const BRANCH: &str = "withheld-";

/// Whether `name` stands for a withheld branch.
#[must_use]
pub fn is_branch(name: &str) -> bool {
    name.strip_prefix(BRANCH).is_some_and(is_id)
}

/// The project and the name of each branch whose own name `landed` lacks.
#[must_use]
pub fn branches(landed: &Landed) -> BTreeSet<(String, String)> {
    let targets = landed.targets.iter().map(|it| (&*it.project, &it.branch));
    let landings = landed.landings.iter().map(|it| (it.project(), &it.branch));
    let later = landed.later.iter().map(|it| (&*it.project, &it.branch));
    targets
        .chain(landings)
        .chain(later)
        .filter(|(_, branch)| is_branch(branch))
        .map(|(project, branch)| (project.to_owned(), branch.clone()))
        .collect()
}

/// The steps, issues and PRs that the `held for <ref>` lines of `log` name.
#[must_use]
pub fn held_refs(log: &str) -> BTreeSet<String> {
    log.lines()
        .filter_map(|line| line.split_once(" escalate: held for ")?.1.split_once(": "))
        .map(|(reference, _)| reference.to_owned())
        .collect()
}

/// The log of a step whose words are shown. What it tells of a question or a
/// hold that is also of a hidden step, or of one of `held`, is withheld, and
/// so is why such a question was taken back.
#[must_use]
pub fn shown_log(own: &str, hidden: &Hidden, held: &BTreeSet<String>) -> String {
    let mut asked = BTreeSet::new();
    let mut withheld = |line: &str| {
        let rest = line.strip_prefix("- ")?.split_once(' ')?.1;
        let (phase, said) = rest.split_once(": ")?;
        Some(match phase {
            "ask" | "answer" => {
                let Some((reference, rest)) = said.split_once(" holds ") else {
                    return Some(hidden.any());
                };
                let steps = rest.split([':', ';']).next()?;
                let steps: Vec<String> = steps
                    .split(',')
                    .map(|step| step.trim().to_owned())
                    .collect();
                let is_hidden = hidden.asks(reference, &steps) || held.contains(reference);
                if is_hidden {
                    asked.insert(reference.to_owned());
                }
                is_hidden
            }
            "note" if deciding::entry_head(said).is_some() => {
                deciding::steps_of(said).any(|step| hidden.is(step))
            }
            "note" => {
                let reference = super::waiting::withdrawn_in(said)?;
                asked.contains(reference) || held.contains(reference)
            }
            "escalate" => {
                let (reference, why) = said.strip_prefix("held for ")?.split_once(": ")?;
                held.contains(reference) || deciding::steps_of(why).any(|step| hidden.is(step))
            }
            _ => false,
        })
    };
    own.split_inclusive('\n')
        .map(|line| {
            if withheld(line).unwrap_or(false) {
                log(line)
            } else {
                line.to_owned()
            }
        })
        .collect()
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
        Text::Pipeline(mut it) => {
            if let Some(ci) = it.ci.as_mut().filter(|ci| ci.url != "-") {
                "withheld".clone_into(&mut ci.url);
            }
            it.to_string()
        }
        Text::Rows(_)
        | Text::Conflict(_)
        | Text::Start(_)
        | Text::Wait(_)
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
    let is_capped = |said| {
        capped::noted(said).is_some_and(|(project, steps)| {
            project.contains('/') && !project.contains(char::is_whitespace) && are_steps(steps)
        })
    };
    if phase == "note" && (closing::told(said).is_some() || is_capped(said)) {
        return said.to_owned();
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
        // That the review's records are lost is for everyone: the words are larch's own.
        let what = if tells_of_loss(&entry.what) {
            &entry.what
        } else {
            WITHHELD
        };
        let _ = writeln!(
            shown,
            "{}. {what}\nWhere: {WITHHELD}\nInstead: {WITHHELD}",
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

/// The costs' comment: an agent's description stays where it is larch's own, as that of a
/// reviewer's launch is. The session's note goes, and what a figure lacks but for its item
/// and its kind.
#[must_use]
pub fn costs(text: &str) -> String {
    let mut free: Option<usize> = None;
    let mut is_note = false;
    let mut shown = String::with_capacity(text.len());
    for line in text.lines() {
        let column = [(AGENTS_HEADER, "description"), (SESSION_HEADER, "note")]
            .into_iter()
            .find(|(header, _)| line == *header)
            .and_then(|(header, name)| header.split('\t').position(|cell| cell == name));
        if column.is_some() || line.is_empty() {
            free = column;
            is_note = line == SESSION_HEADER;
        } else if let Some((item, gap)) = parse_missing_line(line) {
            shown.push_str(&missing_line(&item, &gap_with(&gap, WITHHELD)));
            shown.push('\n');
            continue;
        } else if let Some((head, _)) = line
            .split_once(" can't tell: ")
            .filter(|(head, _)| head.starts_with("tripwire "))
        {
            let _ = writeln!(shown, "{head} can't tell: {WITHHELD}");
            continue;
        } else if let Some(cell) = free {
            let mut cells: Vec<&str> = line.split('\t').collect();
            let is_launch = !is_note && ExecutionKey::parse(cells[0]).is_some();
            if let Some(cell) = cells.get_mut(cell)
                && *cell != "-"
                && !is_launch
                && (is_note || *cell != "loop driver" && !is_own_description(cell))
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
        cost::cli::{calls_gap, review_gap},
        landed::{How, Paths, Sure, Target},
        reports::HANDBACK_COLUMNS,
        shared_notes::define,
        table::{StateTable, Step, StepKind, StepState, WaitingKind, WaitingRow},
        timeline::parse_timeline_for,
    };

    fn marks() -> Marks {
        Marks::new("0123".to_owned())
    }

    /// The first step's project is closed, and the third's is not.
    fn hidden() -> Hidden {
        Hidden::of(
            [("s1", Some(false)), ("s2", None), ("s3", Some(true))],
            ["o/lib", "o/lib#9"].map(str::to_owned).into(),
        )
    }

    fn landed() -> Landed {
        let target = |project: &str, branch: &str| Target {
            project: project.to_owned(),
            branch: branch.to_owned(),
            start: "a".repeat(40),
            by: "step s1".to_owned(),
            seen: "a".repeat(40),
        };
        Landed {
            targets: vec![
                target("o/lib", "secret-branch"),
                target("o/lib", "main"),
                target("o/app", "open-branch"),
            ],
            landings: vec![Landing {
                pr: "o/lib!4".to_owned(),
                step: "s1".to_owned(),
                branch: "secret-branch".to_owned(),
                how: How::Unseen,
                reviewed: None,
                head: None,
                before: None,
                last: None,
                sure: Sure::Unknown("unread".to_owned()),
                within: None,
                identity: None,
                undo: None,
                paths: Paths {
                    count: 1,
                    digest: "secret0digest".to_owned(),
                    names: None,
                },
                text: Some("secret1digest".to_owned()),
                left: Vec::new(),
            }],
            later: Vec::new(),
        }
    }

    /// What was decided on a question of several steps stands with each of them, and none
    /// shows it where one of them is hidden (#10679). What becomes of a row is shown.
    #[test]
    fn a_decision_on_a_hidden_step_is_withheld_with_every_step() {
        let of = |steps: &[&str]| {
            let holds: Vec<String> = steps.iter().map(|&step| step.to_owned()).collect();
            deciding::of_question("q4", &holds)
        };
        let entry = |of: &str| {
            let said = ("secret?", "secret", "secret");
            deciding::entry(std::iter::empty(), of, said).expect("an entry")
        };
        let (both, own) = (entry(&of(&["s1", "s3"])), entry(&of(&["s3"])));
        let row = |step: &str, kind, why: String| WaitingRow {
            reference: step.to_owned(),
            kind,
            holds: vec![step.to_owned()],
            since: "2026-12-14T10:00:00Z".to_owned(),
            why,
        };
        let mut steps: Vec<Step> = ["s1", "s3"]
            .map(|name| Step::new(name, StepKind::Issue, None))
            .into();
        steps[0].note = entry(&of(&["s1"]));
        steps[1].note = format!("open; {both}; {own}");
        let given_up = deciding::given_up_for(&format!("{} secret", of(&["s1", "s3"])));
        let wall = deciding::at_wall("login", "secret").expect("a wall");
        let question = WaitingKind::Question;
        let lacking = ["secret: access to o/secret could not be read (x)".to_owned()];
        let unread = authority::question("o/app#2", &["o/secret".to_owned()], &lacking);
        let state = DurableState {
            table: StateTable {
                steps,
                ..StateTable::default()
            },
            waiting: vec![
                row("s3", WaitingKind::Decision, given_up.clone()),
                row("s1", question, wall),
                row("s1", question, deciding::passing("secret")),
                row("s1", question, unread),
            ],
            ..DurableState::default()
        };
        let shown = published(&state, &hidden(), &marks());
        let notes = [0, 1].map(|at| shown.table.steps[at].note.clone());
        assert!(!notes[0].contains("secret"), "{}", notes[0]);
        assert!(deciding::entries(&notes[0]).count() == 1, "{}", notes[0]);
        // Its own decision stays, and the words of the shared one don't.
        assert!(notes[1].starts_with("open; decided alone 1 (q4 of s1,s3): ["));
        assert!(notes[1].ends_with(&format!("; {own}")), "{}", notes[1]);
        let whys: Vec<&str> = shown.waiting.iter().map(|row| row.why.as_str()).collect();
        assert!(whys.iter().all(|why| !why.contains("secret")), "{whys:?}");
        assert!(whys[0].starts_with("given up: "), "{whys:?}");
        assert!(deciding::is_at_wall(whys[1]), "{whys:?}");
        assert!(deciding::is_passing(whys[2]), "{whys:?}");
        assert!(deciding::is_passing(whys[3]), "{whys:?}");
        let log = format!(
            "- 2026-12-14T10:00:00Z note: {both}\n- 2026-12-14T10:00:00Z note: {own}\n- 2026-12-14T10:00:00Z escalate: held for s3: {given_up}\n"
        );
        let log = shown_log(&log, &hidden(), &BTreeSet::new());
        let lines: Vec<&str> = log.lines().collect();
        assert!(
            !lines[0].contains("secret") && !lines[2].contains("secret"),
            "{log}"
        );
        assert!(lines[1].ends_with(&own), "{log}");
    }

    /// In a project that all can read, what a private step landed is told as in a closed
    /// one, and another step's landing whole.
    #[test]
    fn the_landing_of_a_private_step_names_no_path() {
        let mut whole = landed();
        let mut other = whole.landings[0].clone();
        (other.pr, other.step) = ("o/lib!5".to_owned(), "s2".to_owned());
        other.branch = "main".to_owned();
        whole.landings.push(other);
        for landing in &mut whole.landings {
            landing.paths.names = Some(vec!["src/door.rs".to_owned()]);
        }
        let state = DurableState {
            landed: Some(whole.clone()),
            ..DurableState::default()
        };
        let steps = [("s1", Some(false)), ("s2", Some(true))];
        let hidden = Hidden::of(steps, BTreeSet::new());
        let hidden = hidden.with_private(["s1".to_owned()].into());
        let shown = published(&state, &hidden, &marks()).landed.expect("landed");
        let [one, two] = shown.landings.as_slice() else {
            panic!("{:?}", shown.landings);
        };
        assert_eq!((&one.paths.names, &one.text), (&None, &None));
        assert!(one.paths.digest == "-" && is_branch(&one.branch), "{one:?}");
        assert_eq!(shown.targets[0].branch, one.branch);
        assert_eq!(two, &whole.landings[1]);
        assert_eq!(shown.targets[1..], whole.targets[1..]);
    }

    /// `note` with each mark as `*`.
    fn shown(note: &str) -> String {
        let marks = marks();
        let text = marks.note(note);
        assert_eq!(marks.note(&text), text, "made again");
        let (mut stars, mut rest) = (String::new(), text.as_str());
        while let Some(at) = rest.find('[') {
            let (length, _) = mark_at(&rest[at..]).expect("a mark");
            stars = stars + &rest[..at] + "*";
            rest = &rest[at + length..];
        }
        stars + rest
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
            "counts unknown: rounds".to_owned(),
            format!("owner asked: CI {digest}"),
            "split: part 1 of the split posted on o/lib#2; parts s1,s1b; left: parts s1b"
                .to_owned(),
        ] {
            assert_eq!(shown(&record), record);
        }
        for (note, kept) in [
            ("fix the parser", "*"),
            ("one ; two; three", "* ; *; *"),
            ("left: the docs, in step s2,s3", "left: *, in step s2,s3"),
            ("left: one; and two, in step s2", "left: *; *, in step s2"),
            ("skill: tidy all", "skill: *"),
            ("reformat paths: a.rs, b c.rs ; x", "reformat paths: * ; *"),
            ("decided alone 1 a client: x", "*"),
            ("reformat failed: it broke", "reformat failed: *"),
            ("approvals bypassed the owners", "approvals bypassed *"),
            ("repairs the parser", "*"),
            ("holds: the door", "*"),
        ] {
            assert_eq!(shown(note), kept);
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

    /// The log named `run` is the session's, whatever step has the name.
    #[test]
    fn a_step_named_as_the_session_shows_no_log_of_it() {
        let of = |s1| Hidden::of([("run", Some(true)), ("s1", Some(s1))], BTreeSet::new());
        let (some, none) = (of(false), of(true));
        assert!(some.hides_log("run") && some.hides_log("s1"));
        assert!(!some.is("run") && !none.hides_log("run"));
    }

    /// Words in the shape of a mark are words like others.
    #[test]
    fn only_what_larch_writes_is_a_mark() {
        let id = "0123456789abcdef";
        for mark in [
            format!("[words withheld {id}]"),
            format!("[2 paths withheld {id}]"),
            format!("[words withheld {id}: commits kept, after the merge]"),
        ] {
            assert!(is_mark(&mark) && marks().note(&mark) == mark, "{mark}");
        }
        for words in [
            format!("[words withheld {id}: secret plan]"),
            format!("[words withheld {id}: commits kept, secret plan]"),
            format!("[words withheld {id}: commits kept: secret plan]"),
            format!("[words withheld {id}: after the merge, commits kept]"),
            format!("[words withheld {id}: ]"),
            format!("[02 paths withheld {id}]"),
            format!("[2 paths withheld {id}: commits kept]"),
        ] {
            assert!(marks_in(&words).is_empty(), "{words}");
            assert_eq!(told(&words, "a run"), words);
            for kept in [marks().note(&words), marks().paths(&words)] {
                assert!(!kept.contains("secret"), "{kept}");
            }
        }
    }

    /// A mark says nothing to who reads it, so it is told whose the words are.
    #[test]
    fn whose_the_words_are_is_told_in_place_of_a_mark() {
        let note = marks().note("holds: s1 ; secret, commits kept");
        assert_eq!(
            told(&note, "a run"),
            "holds: s1 ; (withheld: only a run has these words: commits kept)"
        );
        let note = marks().note("reformat paths: a.rs, b.rs");
        assert_eq!(
            told(&note, "a run"),
            "reformat paths: (withheld: only a run has these 2 paths)"
        );
        for text in ["", "[x] of [words withheld it]", "é [ü"] {
            assert_eq!(told(text, "a run"), text);
        }
    }

    #[test]
    fn a_published_state_goes_on_naming_shared_notes() {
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
                row("q6", &["s1"], "Session 2 (a-1) broke off, and secret"),
                row("o/lib#9", &["s3"], "secret decision"),
                row("s1", &["s3"], "secret call"),
                row("o/lib!4", &["s1"], "lift withdrawn: secret"),
            ],
            landed: Some(landed()),
            ..DurableState::default()
        };
        let hidden = hidden();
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
            "Session 2 (a-1) broke off, [",
            "lift withdrawn: [",
            "\tmain\t",
            "\topen-branch\t",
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
        // One branch has one name, which stands again as it is.
        let branches = |state: &DurableState| -> Vec<String> {
            let landed = state.landed.as_ref().expect("landed");
            let targets = landed.targets.iter().map(|it| it.branch.clone());
            targets
                .chain(landed.landings.iter().map(|it| it.branch.clone()))
                .collect()
        };
        let names = branches(&public);
        assert!(
            names[0].starts_with(BRANCH) && names[0] == names[3],
            "{names:?}"
        );
        assert_eq!(published(&public, &hidden, &marks), public);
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
            "note: the epic is now at grand-review C1-R1".to_owned(),
            "note: parallel o/lib holds s1,s2".to_owned(),
            format!("pipeline: none - - - {sha}"),
        ];
        let pipeline = format!("pipeline: green success https://x.test/secret/9 61 {sha}");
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
                "note: parallel secret holds s1",
                "note: words withheld".to_owned(),
            ),
            (
                &pipeline,
                format!("pipeline: green success withheld 61 {sha}"),
            ),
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
        let lines = |texts: &mut dyn Iterator<Item = &str>| {
            texts.fold(String::new(), |all, text| format!("{all}{time} {text}\n"))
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
    fn a_shown_log_withholds_what_is_of_a_hidden_step_too() {
        let time = "- 2026-12-14T10:00:00Z";
        let held = held_refs(&format!(
            "{time} escalate: held for o/lib#9: secret\n{time} note: held for o/lib#8: x\n"
        ));
        assert_eq!(held, ["o/lib#9".to_owned()].into());
        for (own, public) in [
            ("note: open", "note: open"),
            ("ask: q1 holds s3: open?", "ask: q1 holds s3: open?"),
            (
                "ask: q2 holds s3,s1: secret?",
                "ask: q2 holds s3,s1: words withheld",
            ),
            (
                "answer: q2 holds s3,s1: secret",
                "answer: q2 holds s3,s1: words withheld",
            ),
            (
                "escalate: held for o/lib#9: secret",
                "escalate: held for o/lib#9: words withheld",
            ),
            ("note: q3 withdrawn: open", "note: q3 withdrawn: open"),
            (
                "escalate: held for o/app#9: open",
                "escalate: held for o/app#9: open",
            ),
        ] {
            assert_eq!(
                shown_log(&format!("{time} {own}\n"), &hidden(), &held),
                format!("{time} {public}\n")
            );
        }
        let ended =
            |said: &str| format!("{time} answer: q2 holds s3,s1: {said}\n{time} note: {said}\n");
        let own = ended("secret").replace("note: ", "note: q2 withdrawn: ");
        assert_eq!(shown_log(&own, &hidden(), &held), ended(WITHHELD));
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
        let lost = crate::implement_epic::phases::lost(1);
        assert!(
            anomalies(&format!("A1. {lost}\nWhere: secret\n"))
                .starts_with(&format!("A1. {lost}\nWhere: words withheld\n"))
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
        let text = |agent: &str, note: &str, lack: &str| {
            let session = vec!["2"; SESSION_HEADER.split('\t').count() - 1].join("\t");
            format!(
                "table agents\n{AGENTS_HEADER}\n{}\n{}\n\ntable session\n{SESSION_HEADER}\n{session}\t{note}\n\ncontext 1 ok\nmissing s1 {lack}\ntripwire $5 can't tell: {lack}\n",
                row("s1 own"),
                row(agent),
            )
        };
        let withheld = text(WITHHELD, WITHHELD, WITHHELD);
        assert_eq!(
            costs(&text("look at secret", "secret own", "secret")),
            withheld
        );
        // A gap of the panel's calls stays one, and so does a launch that isn't settled.
        for (gap, kept) in [
            (calls_gap("secret"), calls_gap(WITHHELD)),
            (review_gap("secret"), review_gap(WITHHELD)),
        ] {
            let line = missing_line("-", &kept) + "\n";
            assert_eq!(costs(&missing_line("-", &gap)), line);
            assert_eq!(costs(&line), line);
        }
        let launch = |key: &str| {
            let cells = row("s1 check 1 astra outstanding, usage incomplete");
            let (_, rest) = cells.split_once('\t').expect("cells");
            format!("table agents\n{AGENTS_HEADER}\n{key}\t{rest}\n")
        };
        let own = launch("cli:s1:findings-1-child-generic:1.1:run-1");
        assert_eq!(costs(&own), own);
        assert!(costs(&launch("cli:secret")).contains(WITHHELD));
        let mut steps = SkillSteps::default();
        for step in ["s1", "s2"] {
            let mut row = vec!["-".to_owned(); HANDBACK_COLUMNS.len()];
            step.clone_into(&mut row[0]);
            "secret".clone_into(&mut row[3]);
            "o/lib#4,o/lib#5".clone_into(&mut row[4]);
            steps.handbacks.push(row);
        }
        let hidden = Hidden::of([("s1", Some(false)), ("s2", Some(true))], BTreeSet::new());
        let public = tables(&steps, &hidden).handbacks;
        assert_eq!(public[0][3..5], ["withheld", "o/lib#4,o/lib#5"]);
        assert_eq!(public[1], steps.handbacks[1]);
    }
}
