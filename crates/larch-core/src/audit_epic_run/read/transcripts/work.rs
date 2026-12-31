//! What a session's owners and fixers did (#9827).
//!
//! Their requests by operation, their context at each push and repair
//! decision, what they read again, and the type, model and effort asked for
//! them and observed. The tables hold counts, times, ids and fixed words, and
//! the names a launch gave or the host wrote of a type, a model and an effort.
//! What isn't known is `-`, never 0, and so is each figure that a gap in a
//! transcript's usage touches.

use super::{
    Found, agent_and_line,
    agents::{Counted, FIXER, OWNER, rows_of},
    dash, dashes,
    lines::{Call, Line, Transcript},
    utc,
};
use crate::{
    audit_epic_run::read::{
        Session,
        costs::cell,
        shell::{Program, programs_of},
    },
    implement_epic::cost::{
        Pricing, dollars4, driver::millis, prices::PriceTable, read_transcript,
    },
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub const WORK_COLUMNS: [&str; 17] = [
    "session",
    "agent",
    "item",
    "role",
    "description",
    "transcript",
    "work",
    "opening",
    "requests",
    "calls",
    "commands",
    "asked_type",
    "type",
    "asked_model",
    "model",
    "asked_effort",
    "effort",
];
pub const OPERATION_COLUMNS: [&str; 13] = [
    "session",
    "agent",
    "item",
    "role",
    "description",
    "operation",
    "requests",
    "calls",
    "commands",
    "output",
    "read",
    "written",
    "cost",
];
pub const MOMENT_COLUMNS: [&str; 8] = [
    "session",
    "agent",
    "item",
    "role",
    "description",
    "time",
    "moment",
    "context",
];
pub const READ_COLUMNS: [&str; 12] = [
    "session",
    "agent",
    "item",
    "role",
    "description",
    "source",
    "reads",
    "lines",
    "characters",
    "whole",
    "part",
    "again",
];

/// What stands for an operation, a moment and a source in the row of an agent
/// whose transcript may leave one out.
pub const UNREAD: &str = "unread";

/// What a request did; the first that applies names it.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Operation {
    Wait,
    Agent,
    Push,
    Check,
    Edit,
    Forge,
    Larch,
    Read,
    Other,
    /// No tool call.
    Text,
}

impl Operation {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Wait => "wait",
            Self::Agent => "agent",
            Self::Push => "push",
            Self::Check => "check",
            Self::Edit => "edit",
            Self::Forge => "forge",
            Self::Larch => "larch",
            Self::Read => "read",
            Self::Other => "other",
            Self::Text => "text",
        }
    }
}

/// What a file that was printed is; the order of `agent-reads.tsv`'s rows.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Printed {
    Rules,
    Brief,
    Contract,
    Help,
    Source,
    /// One call that printed several of these.
    Mixed,
}

impl Printed {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Rules => "rules",
            Self::Brief => "brief",
            Self::Contract => "contract",
            Self::Help => "help",
            Self::Source => "source",
            Self::Mixed => "mixed",
        }
    }

    fn of_path(path: &str) -> Self {
        // `git show <revision>:<path>` names a file too.
        let name = path.rsplit(['/', ':']).next().unwrap_or(path);
        match name {
            "AGENTS.md"
            | "CLAUDE.md"
            | "KARPATHY_CLAUDE.md"
            | "BASH_AUTHORING.md"
            | "CONTRIBUTING.md"
            | "ARCHITECTURAL_INVARIANTS.md"
            | "ARCHITECTURAL_GUIDELINES.md"
            | "AGENTIC_GUARDRAILS.toml" => Self::Rules,
            _ if name.starts_with("brief-")
                && std::path::Path::new(name)
                    .extension()
                    .is_some_and(|kind| kind == "md") =>
            {
                Self::Brief
            }
            _ if path.ends_with("docs/implement-epic.md")
                || path.ends_with("docs/implement-epic-protocol-2.md") =>
            {
                Self::Contract
            }
            _ => Self::Source,
        }
    }
}

/// The verbs of `larch implement-epic` that wait.
const WAITS: [&str; 3] = ["wait", "await-file", "ci-wait"];

fn has(program: &Program, words: &[&str]) -> bool {
    program
        .arguments
        .iter()
        .map(String::as_str)
        .take(words.len())
        .eq(words.iter().copied())
}

/// The verb `program` gives git, past the options before it.
fn git_verb(program: &Program) -> &str {
    let mut words = program.arguments.iter().map(String::as_str);
    while let Some(word) = words.next() {
        match word {
            "-C" | "-c" => {
                words.next();
            }
            _ if word.starts_with('-') => {}
            _ => return word,
        }
    }
    ""
}

fn operation_of(program: &Program) -> Operation {
    if program.is_larch() {
        let verb = program.arguments.get(1).map_or("", String::as_str);
        return if (has(program, &["implement-epic"]) && WAITS.contains(&verb))
            || has(program, &["bgjob", "wait"])
        {
            Operation::Wait
        } else if has(program, &["pr", "create"]) {
            Operation::Push
        } else if has(program, &["checks", "run"]) || has(program, &["checks", "find"]) {
            Operation::Check
        } else {
            Operation::Larch
        };
    }
    let edits_in_place = || {
        program
            .arguments
            .iter()
            .any(|word| word.starts_with("-i") || word.starts_with("-pi"))
    };
    match program.name() {
        "sleep" => Operation::Wait,
        "gh" | "glab" => Operation::Forge,
        "cargo" | "make" | "agent-lint" | "pre-commit" | "rustfmt" => Operation::Check,
        "patch" => Operation::Edit,
        "sed" | "perl" if edits_in_place() => Operation::Edit,
        "git" => match git_verb(program) {
            "push" => Operation::Push,
            "commit" | "apply" | "merge" | "cherry-pick" | "revert" => Operation::Edit,
            _ => Operation::Read,
        },
        "cat" | "sed" | "head" | "tail" | "nl" | "awk" | "rg" | "grep" | "ls" | "find" | "wc"
        | "diff" => Operation::Read,
        _ => Operation::Other,
    }
}

/// The files and the help `program` prints.
fn printed_by(program: &Program) -> Vec<Printed> {
    if program.arguments.iter().any(|word| word == "--help") {
        return vec![Printed::Help];
    }
    // The words that may name a file: no option, no count and no range.
    let mut words = program.arguments.iter().filter(|word| {
        !word.starts_with('-')
            && !word
                .chars()
                .all(|character| character.is_ascii_digit() || "+,".contains(character))
    });
    match program.name() {
        "cat" | "head" | "tail" | "nl" => {}
        "sed" | "awk" if operation_of(program) == Operation::Read => {
            // The first is the script.
            words.next();
        }
        "git" if matches!(git_verb(program), "show" | "diff") => {
            return vec![
                words
                    .next_back()
                    .map_or(Printed::Source, |word| Printed::of_path(word)),
            ];
        }
        _ => return Vec::new(),
    }
    words.map(|word| Printed::of_path(word)).collect()
}

/// One tool call, as it is counted.
struct Did {
    operation: Operation,
    /// How many programs it ran.
    commands: usize,
    /// What it printed, when it printed a file or a help.
    printed: Option<Printed>,
    /// The moment it is, when it is one.
    moment: Option<&'static str>,
}

impl Did {
    fn of(call: &Call) -> Self {
        let mut did = Self {
            operation: Operation::Other,
            commands: 0,
            printed: None,
            moment: None,
        };
        match call.name.as_str() {
            "Bash" => {
                let programs = programs_of(call.input("command"));
                did.commands = programs.len();
                did.operation = programs
                    .iter()
                    .map(operation_of)
                    .min()
                    .unwrap_or(Operation::Other);
                let printed: BTreeSet<Printed> = programs.iter().flat_map(printed_by).collect();
                did.printed = match printed.len() {
                    0 | 1 => printed.first().copied(),
                    _ => Some(Printed::Mixed),
                };
                let larch = |words: &[&str]| {
                    programs
                        .iter()
                        .any(|program| program.is_larch() && has(program, words))
                };
                did.moment = if did.operation == Operation::Push {
                    Some("push")
                } else if larch(&["implement-epic", "settle"]) {
                    Some("triage")
                } else if larch(&["implement-epic", "checks", "red"]) {
                    Some("red")
                } else {
                    None
                };
            }
            "Read" => {
                did.operation = Operation::Read;
                did.printed = Some(Printed::of_path(call.input("file_path")));
            }
            "Grep" | "Glob" => did.operation = Operation::Read,
            "Edit" | "Write" | "NotebookEdit" => did.operation = Operation::Edit,
            _ if call.is_agent() => {
                did.operation = Operation::Agent;
                let fixes = call
                    .input("description")
                    .split(' ')
                    .any(|word| word == FIXER);
                did.moment = fixes.then_some("fixer");
            }
            _ => {}
        }
        did
    }
}

/// What a transcript doesn't tell of its requests, by the reader the costs are
/// priced with.
struct Gaps {
    /// The ids of the counted requests whose usage is incomplete.
    incomplete: HashSet<String>,
    /// Whether a request may be left out: one with no usage or no id, or a
    /// malformed line.
    leaves_out: bool,
    /// Whether one may be left out before the first that is counted.
    opens: bool,
    /// Whether a line is malformed: it may be of anything.
    malformed: bool,
    /// A tier or a speed that the prices aren't for.
    fault: Option<String>,
}

impl Gaps {
    fn of(text: &str) -> Self {
        let read = read_transcript(text, 2);
        let first = read.requests.first().and_then(|sent| millis(&sent.time));
        let left_out = || read.gaps.iter().filter(|gap| gap.request.is_none());
        Self {
            leaves_out: left_out().next().is_some(),
            opens: left_out().any(|gap| {
                first.is_none_or(|first| gap.between.1.is_some_and(|until| until <= first))
            }),
            malformed: read.gaps.iter().any(|gap| gap.what.is_none()),
            fault: read.fault,
            incomplete: read
                .gaps
                .into_iter()
                .filter_map(|gap| gap.request)
                .collect(),
        }
    }
}

/// What the requests of one operation took.
#[derive(Default)]
struct Taken {
    requests: usize,
    calls: usize,
    commands: usize,
    output: u64,
    read: u64,
    written: u64,
    /// Whether a request's usage is incomplete.
    is_incomplete: bool,
    /// In picodollars; `None` once a request has no price.
    cost: Option<u128>,
}

/// What was read of one source.
#[derive(Default)]
struct Printing {
    reads: usize,
    lines: usize,
    characters: usize,
    whole: usize,
    part: usize,
    again: usize,
}

/// A line counts as read again only within a run of this many.
const RUN: usize = 5;

/// `line` past the number a printer put before it.
fn unnumbered(line: &str) -> &str {
    let rest = line.trim_start_matches(' ');
    let past = rest.trim_start_matches(|character: char| character.is_ascii_digit());
    if past.len() == rest.len() {
        return line;
    }
    past.strip_prefix(['\t', ':', '-', '\u{2192}'])
        .unwrap_or(line)
}

/// The rows of `agent-reads.tsv`. Text is read again when a run of [`RUN`]
/// lines was printed before, by any command, since the last compaction: a
/// line that changed breaks the run, so no revision needs to be known. A
/// malformed line may be a read, or hold what a later one read again, so it
/// leaves every count unknown.
fn read_rows(transcript: &Transcript, gaps: &Gaps) -> Vec<Vec<String>> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut sources: BTreeMap<Printed, Printing> = BTreeMap::new();
    for line in &transcript.lines {
        if line.is_compaction() {
            seen.clear();
        }
        for (id, text) in line.results() {
            let Some(printed) = transcript
                .calls
                .get(id)
                .and_then(|call| Did::of(call).printed)
            else {
                continue;
            };
            let lines: Vec<&str> = text.lines().map(unnumbered).collect();
            let runs: Vec<String> = lines.windows(RUN).map(|run| run.join("\n")).collect();
            let mut again = vec![false; lines.len()];
            for (at, run) in runs.iter().enumerate() {
                if !run.trim().is_empty() && seen.contains(run) {
                    again[at..at + RUN].fill(true);
                }
            }
            seen.extend(runs);
            let printing = sources.entry(printed).or_default();
            let repeated = again.iter().filter(|again| **again).count();
            printing.reads += 1;
            printing.lines += lines.len();
            printing.whole += usize::from(repeated > 0 && repeated == lines.len());
            printing.part += usize::from(repeated > 0 && repeated < lines.len());
            for (line, again) in lines.iter().zip(&again) {
                let characters = line.chars().count();
                printing.characters += characters;
                printing.again += if *again { characters } else { 0 };
            }
        }
    }
    sources
        .into_iter()
        .map(|(printed, printing)| {
            let mut row = vec![printed.as_str().to_owned()];
            row.extend(
                [
                    printing.reads,
                    printing.lines,
                    printing.characters,
                    printing.whole,
                    printing.part,
                    printing.again,
                ]
                .map(|count| {
                    if gaps.malformed {
                        dash()
                    } else {
                        count.to_string()
                    }
                }),
            );
            row
        })
        .chain(gaps.malformed.then(|| unread_row(6)))
        .collect()
}

/// The end of a row for what may be left out, with `count` unknown cells.
fn unread_row(count: usize) -> Vec<String> {
    [vec![UNREAD.to_owned()], dashes(count)].concat()
}

/// What the requests of a transcript tell.
struct Work {
    operations: BTreeMap<Operation, Taken>,
    /// Whether a request may be left out, of any operation.
    leaves_out: bool,
    /// `time moment context` of each push and repair decision.
    moments: Vec<Vec<String>>,
}

impl Work {
    fn of(transcript: &Transcript, gaps: &Gaps, pricing: Option<&Pricing>) -> Self {
        let pricing = pricing.filter(|_| gaps.fault.is_none());
        let mut work = Self {
            operations: BTreeMap::new(),
            leaves_out: gaps.leaves_out,
            moments: Vec::new(),
        };
        for (at, sent) in transcript.requests.iter().enumerate() {
            let calls: Vec<Did> = transcript.lines[sent.first..=sent.last]
                .iter()
                .filter(|line| line.request == Some(at))
                .flat_map(Line::calls)
                .filter_map(|id| transcript.calls.get(id))
                .map(Did::of)
                .collect();
            let operation = calls
                .iter()
                .map(|did| did.operation)
                .min()
                .unwrap_or(Operation::Text);
            let is_incomplete = gaps.incomplete.contains(&sent.usage.id);
            let cost = pricing
                .filter(|_| !is_incomplete)
                .and_then(|pricing| sent.usage.priced(pricing).ok());
            let taken = work.operations.entry(operation).or_insert_with(|| Taken {
                cost: Some(0),
                ..Taken::default()
            });
            taken.requests += 1;
            taken.calls += calls.len();
            taken.commands += calls.iter().map(|did| did.commands).sum::<usize>();
            taken.output += sent.usage.output;
            taken.read += sent.usage.cache_read;
            taken.written += sent.usage.written();
            taken.is_incomplete |= is_incomplete;
            taken.cost = taken.cost.zip(cost).map(|(sum, cost)| sum + cost);
            work.moments
                .extend(calls.iter().filter_map(|did| did.moment).map(|moment| {
                    vec![
                        utc(transcript.lines[sent.first].time),
                        moment.to_owned(),
                        if is_incomplete {
                            dash()
                        } else {
                            sent.usage.context().to_string()
                        },
                    ]
                }));
        }
        if gaps.leaves_out {
            work.moments.push(vec![dash(), UNREAD.to_owned(), dash()]);
        }
        work
    }

    /// Whether the agent changed code: an owner that only reviewed, waited and
    /// landed did not. One whose transcript leaves a request out may have.
    fn kind(&self) -> &'static str {
        if [Operation::Edit, Operation::Push]
            .iter()
            .any(|operation| self.operations.contains_key(operation))
        {
            "engineering"
        } else if self.operations.is_empty() || self.leaves_out {
            "-"
        } else {
            "procedural"
        }
    }

    fn sum(&self, of: impl Fn(&Taken) -> usize) -> String {
        self.told(&self.operations.values().map(of).sum::<usize>())
    }

    /// `count`, unless a request may be left out of it.
    fn told(&self, count: &impl ToString) -> String {
        if self.leaves_out {
            dash()
        } else {
            count.to_string()
        }
    }

    fn operation_rows(&self) -> impl Iterator<Item = Vec<String>> {
        self.operations
            .iter()
            .map(|(operation, taken)| {
                let tokens = |count: u64| {
                    if taken.is_incomplete {
                        dash()
                    } else {
                        self.told(&count)
                    }
                };
                vec![
                    operation.as_str().to_owned(),
                    self.told(&taken.requests),
                    self.told(&taken.calls),
                    self.told(&taken.commands),
                    tokens(taken.output),
                    tokens(taken.read),
                    tokens(taken.written),
                    self.told(&taken.cost.map_or_else(dash, dollars4)),
                ]
            })
            .chain(self.leaves_out.then(|| unread_row(7)))
    }
}

/// `name`, when it could be a type's, a model's or an effort's: a plugin's
/// type has a colon, and a model's context size stands in brackets.
fn name_cell(name: &str) -> String {
    let named = |byte: u8| byte.is_ascii_alphanumeric() || b"._-:[]".contains(&byte);
    if !name.is_empty() && name.bytes().all(named) {
        name.to_owned()
    } else {
        dash()
    }
}

/// The type, model and effort each agent was asked for, by its id, from the
/// calls of `starters` that started it.
fn asked(starters: &[&Transcript]) -> BTreeMap<String, [String; 3]> {
    let mut asked = BTreeMap::new();
    for transcript in starters {
        for line in &transcript.lines {
            let started = line.started_agent();
            let calls = line
                .results()
                .filter_map(|(id, _)| transcript.calls.get(id))
                .filter(|call| call.is_agent() && !started.is_empty());
            for call in calls {
                asked.insert(
                    started.to_owned(),
                    ["subagent_type", "model", "effort"].map(|name| name_cell(call.input(name))),
                );
            }
        }
    }
    asked
}

/// The different names the agent's own lines give at `pointer`, joined.
fn observed(transcript: &Transcript, pointer: &str) -> String {
    let names: BTreeSet<String> = transcript
        .lines
        .iter()
        .filter(|line| line.entry.get("type").and_then(Value::as_str) == Some("assistant"))
        .filter_map(|line| line.entry.pointer(pointer).and_then(Value::as_str))
        .map(name_cell)
        .filter(|name| name != "-")
        .collect();
    if names.is_empty() {
        dash()
    } else {
        names.into_iter().collect::<Vec<_>>().join(",")
    }
}

/// One session's rows of its owners' and fixers' work, without its key.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WorkTables {
    pub work: Vec<Vec<String>>,
    pub operations: Vec<Vec<String>>,
    pub moments: Vec<Vec<String>>,
    pub reads: Vec<Vec<String>>,
    pub fixers: Counted,
}

impl WorkTables {
    /// `session`'s rows, from what was `found` of its transcripts.
    #[must_use]
    pub fn read(session: &Session, found: &Found) -> Self {
        let mut tables = Self::default();
        let pricing = PriceTable::shipped().ok().map(Pricing::Table);
        let transcripts: BTreeMap<&str, (Transcript, Gaps)> = found
            .agents
            .iter()
            .filter_map(|(id, text)| Some((id.as_str(), (Transcript::read(text)?, Gaps::of(text)))))
            .collect();
        let session_agent = found.session_agent.as_deref().and_then(Transcript::read);
        let starters: Vec<&Transcript> = session_agent
            .iter()
            .chain(transcripts.values().map(|(transcript, _)| transcript))
            .collect();
        let asked = asked(&starters);
        for role in [OWNER, FIXER] {
            for row in rows_of(session, role) {
                let id = cell(row, "agent");
                let lead: Vec<String> = ["agent", "item", "role", "description"]
                    .iter()
                    .map(|column| cell(row, column).to_owned())
                    .collect();
                let after_lead = |rest: Vec<String>| [lead.clone(), rest].concat();
                let transcript = transcripts.get(id);
                if role == FIXER {
                    tables.fixers.all += 1;
                    tables.fixers.read += usize::from(transcript.is_some());
                }
                let [asked_type, asked_model, asked_effort] = asked
                    .get(agent_and_line(id).0)
                    .cloned()
                    .unwrap_or_else(|| [dash(), dash(), dash()]);
                let Some((transcript, gaps)) = transcript else {
                    let mut rest = vec!["no".to_owned()];
                    rest.extend(dashes(5));
                    rest.extend([
                        asked_type,
                        dash(),
                        asked_model,
                        dash(),
                        asked_effort,
                        dash(),
                    ]);
                    tables.work.push(after_lead(rest));
                    continue;
                };
                let work = Work::of(transcript, gaps, pricing.as_ref());
                tables.work.push(after_lead(vec![
                    "yes".to_owned(),
                    work.kind().to_owned(),
                    transcript
                        .requests
                        .first()
                        .filter(|sent| !gaps.opens && !gaps.incomplete.contains(&sent.usage.id))
                        .map_or_else(dash, |sent| sent.usage.context().to_string()),
                    work.told(&transcript.requests.len()),
                    work.sum(|taken| taken.calls),
                    work.sum(|taken| taken.commands),
                    asked_type,
                    observed(transcript, "/attributionAgent"),
                    asked_model,
                    observed(transcript, "/message/model"),
                    asked_effort,
                    observed(transcript, "/effort"),
                ]));
                tables
                    .operations
                    .extend(work.operation_rows().map(after_lead));
                tables
                    .moments
                    .extend(work.moments.iter().cloned().map(after_lead));
                tables
                    .reads
                    .extend(read_rows(transcript, gaps).into_iter().map(after_lead));
            }
        }
        tables
    }
}
