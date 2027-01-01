//! What the reviewers' calls cost, each launch once (#9551).
//!
//! A launch is on record in its conversation before it is made, with the price
//! that it goes by. Its row in the costs is read from there alone, under a key
//! that no clock and no end changes, so one that is read twice counts once.

use super::{
    call::{CallId, Duty},
    conversation::{Call, Charge, Conversation, End, Execution, State},
    evidence::{AnswerFile, parse_unit, unit_name},
    panel::{ROLES, Right, Role},
    record::take,
    subject::Unit,
};
use crate::{
    implement_epic::{
        cost::{
            AgentRow, Amount,
            cli::{self, CallKey, KEY_PREFIX},
            prices::Billing,
        },
        cost_table::dollars,
        is_token, panel_pins,
        records::CostRow,
    },
    reviewer_panel::PanelUsage,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

/// What the description of a launch ends with whose usage isn't all known.
const INCOMPLETE: &str = ", usage incomplete";
/// What the description of a launch has that was made again for the form of the
/// answer before it.
const FOR_FORM: &str = ", again for the form,";
/// How a launch is described that brought no answer, and whose attempt goes on.
const STOPPED: &str = "stopped";
/// How a launch is described whose end nobody recorded yet.
const OUTSTANDING: &str = "outstanding";

/// The identity of one launch:
/// `cli:<review>:<answer>:<attempt>.<launch>:<run>`, `<answer>` being the
/// name of its [`AnswerFile`] without the ending, and `<run>` that of the run
/// directory it was launched in.
///
/// In the epic's review `<n>`, from the second on, `<run>` ends with `.r<n>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionKey {
    pub unit: Unit,
    pub of: AnswerFile,
    pub attempt: u32,
    pub launch: u32,
    pub run: String,
}

impl ExecutionKey {
    /// Read a key back; `None` for a text of any other form.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let words: Vec<&str> = text.strip_prefix(KEY_PREFIX)?.split(':').collect();
        let [unit, of, which, run] = words[..] else {
            return None;
        };
        let (attempt, launch) = which.split_once('.')?;
        let key = Self {
            unit: parse_unit(unit)?,
            of: AnswerFile::parse(&format!("{of}.md"))?,
            attempt: attempt.parse().ok()?,
            launch: launch.parse().ok()?,
            run: run.to_owned(),
        };
        (is_token(run) && key.to_string() == text).then_some(key)
    }

    /// What the reviewer was called for, in one word.
    fn duty(&self) -> String {
        word(self.of.duty)
    }
}

fn word(duty: Duty) -> String {
    format!("{duty:?}").to_lowercase()
}

impl fmt::Display for ExecutionKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = self.of.to_string();
        write!(
            f,
            "{KEY_PREFIX}{}:{}:{}.{}:{}",
            unit_name(&self.unit),
            name.strip_suffix(".md").unwrap_or(&name),
            self.attempt,
            self.launch,
            self.run
        )
    }
}

/// Whether a cost row's `item` is a review that is no step's: of the whole
/// epic, of its repairs or of one check.
#[must_use]
pub fn is_apart(item: &str) -> bool {
    parse_unit(item).is_some_and(|unit| !matches!(unit, Unit::Child { .. }))
}

/// The conversation that `text`, the content of `name`, holds.
///
/// # Errors
/// It can't be read, or is no conversation.
pub fn conversation(name: &str, text: &str) -> Result<Conversation, String> {
    take(name, text).map_err(|fault| fault.to_string())
}

/// The cost rows of the launches in `conversation` that `session` made. Another
/// session's are in its own costs.
///
/// `review` is the number of the epic's review that the conversation is of: a later one
/// begins with the units of the first, so its number is in the keys.
#[must_use]
pub fn rows(conversation: &Conversation, session: &str, review: u32) -> Vec<AgentRow> {
    let launches = (conversation.calls.iter())
        .flat_map(|call| (1..).zip(&call.executions).map(move |it| (call, it)));
    launches
        .filter(|(_, (_, one))| one.session == session)
        .filter_map(|(call, (launch, one))| {
            let on = &conversation.generations.get(one.generation)?.runs_on;
            let (model, billing) = (&on.setup.model, on.billing);
            let run = match review {
                0 | 1 => one.run.clone(),
                review => format!("{}.r{review}", one.run),
            };
            let key = key(&call.id, launch, &run);
            let (usage, whole) = match one.charge {
                Charge::Known(usage) => (usage, true),
                Charge::AtLeast(usage) => (usage, false),
                Charge::Unknown => (PanelUsage::default(), false),
            };
            let last = one.ended.as_ref().unwrap_or(&one.began);
            let ended = ended(call, launch, one);
            // A launch that was stopped or refused is made again, as the same attempt.
            let for_form = ended != STOPPED && conversation.repeats_for_form(&call.id);
            Some(AgentRow {
                description: described(&key, for_form, ended, whole),
                item: unit_name(&key.unit),
                role: format!("{}-{}", key.duty(), key.of.reviewer),
                cli_key: Some(key.to_string()),
                ..cli::call_row(
                    &usage,
                    whole,
                    (one.rate, billing),
                    model,
                    (&one.began, last),
                )
            })
        })
        .collect()
}

/// Whether `row` is of a launch that no reply has settled.
#[must_use]
pub fn is_outstanding(row: &AgentRow) -> bool {
    let told = row.description.strip_suffix(INCOMPLETE);
    told.is_some_and(|told| told.ends_with(OUTSTANDING))
}

/// Whether `row` tells no less of a launch than `other`, another row of it. Their
/// tokens are compared and not their costs, which a comment rounds.
#[must_use]
pub fn tells_as_much(row: &AgentRow, other: &AgentRow) -> bool {
    let told = |row: &AgentRow| {
        let told = row.description.strip_suffix(INCOMPLETE);
        let written = row.write_5m + row.write_1h;
        let tokens = row.input + row.output + row.cache_read + written;
        (
            told.is_none(),
            tokens,
            row.last.clone(),
            !is_outstanding(row),
        )
    };
    told(row) >= told(other)
}

fn key(call: &CallId, launch: u32, run: &str) -> ExecutionKey {
    ExecutionKey {
        unit: call.place.unit.clone(),
        of: AnswerFile::of(call),
        attempt: call.attempt,
        launch,
        run: run.to_owned(),
    }
}

/// What the reviewer of `row` was called for; `None` when it is no launch of one. Work
/// outside steps has its calls under keys of the earlier form.
#[must_use]
pub fn right(row: &CostRow) -> Option<Right> {
    let named = ExecutionKey::parse(&row.key).map(|key| key.of.duty.right());
    named.or_else(|| {
        Some(match CallKey::parse(&row.key)?.role {
            panel_pins::Role::Review => Right::Propose,
            panel_pins::Role::Sort => Right::Sort,
            panel_pins::Role::Discuss => Right::Negotiate,
            panel_pins::Role::Check => Right::Check,
        })
    })
}

/// The answer that each later attempt in `rows` was for, as its key has it.
#[must_use]
pub fn retried<'a>(rows: impl IntoIterator<Item = &'a CostRow>) -> Vec<String> {
    let keys = rows
        .into_iter()
        .filter_map(|row| ExecutionKey::parse(&row.key));
    let again = keys.filter(|key| key.attempt > 1);
    let named = again.map(|key| answer(&key.unit, &key.of));
    named.collect::<BTreeSet<_>>().into_iter().collect()
}

/// What a step's log says of `call`, which ended without an answer that could be taken,
/// named as [`retried`] names it.
#[must_use]
pub fn untaken(call: &CallId, why: &str) -> String {
    let answer = answer(&call.place.unit, &AnswerFile::of(call));
    format!("review: {answer}, attempt {}: {why}", call.attempt)
}

/// The review, and its answer by the name of its file without the ending.
fn answer(unit: &Unit, of: &AnswerFile) -> String {
    let name = of.to_string();
    let name = name.strip_suffix(".md").unwrap_or(&name);
    format!("{} {name}", unit_name(unit))
}

/// How the launch ended, as far as anybody knows.
fn ended(call: &Call, launch: u32, one: &Execution) -> &'static str {
    let is_last = usize::try_from(launch) == Ok(call.executions.len());
    match &call.state {
        State::Ended { end } if is_last => match end {
            End::Answered => "answered",
            End::Failed { .. } => "failed",
            End::Refused { .. } => "refused",
            End::SessionLost { .. } => "session lost",
            End::Superseded if one.is_open() => "lost",
            End::Superseded => "late",
        },
        State::Started if is_last => OUTSTANDING,
        State::Ended { .. } | State::Started | State::Planned => STOPPED,
    }
}

fn described(key: &ExecutionKey, for_form: bool, ended: &str, whole: bool) -> String {
    let of = &key.of;
    let stands_for =
        (of.stands_for.as_ref()).map_or_else(String::new, |role| format!(" for {role}"));
    format!(
        "{} {} {} {}{stands_for}{} {ended}{}",
        unit_name(&key.unit),
        key.duty(),
        of.round,
        of.reviewer,
        if for_form { FOR_FORM } else { "" },
        if whole { "" } else { INCOMPLETE }
    )
}

/// The columns of [`table`].
const COLUMNS: [&str; 11] = [
    "Reviewer",
    "Looks for",
    "Duty",
    "Launches",
    "Retries",
    "For the form",
    "Usage incomplete",
    "k in/cached/out",
    "Dollars",
    "On subscription",
    "k there in/cached/out",
];

/// What one reviewer's launches at one duty come to.
#[derive(Default)]
struct Figures {
    launches: usize,
    retries: usize,
    /// Attempts after an answer that was refused for its form.
    misformed: usize,
    incomplete: usize,
    metered: [u64; 3],
    dollars: Amount,
    subscribed: usize,
    subscription: [u64; 3],
}

/// Each reviewer's launches in `rows` by duty, a substitute's and a judge's
/// apart. What a subscription pays has no dollars, and is in none. Empty
/// without a launch under protocol 3.
#[must_use]
pub fn table<'a>(rows: impl IntoIterator<Item = &'a CostRow>) -> Vec<Vec<String>> {
    let mut by: BTreeMap<(usize, Duty), Figures> = BTreeMap::new();
    for row in rows {
        let Some(key) = ExecutionKey::parse(&row.key) else {
            continue;
        };
        let Some(role) = ROLES
            .iter()
            .position(|role| role.id == key.of.reviewer.as_str())
        else {
            continue;
        };
        let figures = by.entry((role, key.of.duty)).or_default();
        figures.launches += 1;
        figures.retries += usize::from(key.attempt > 1);
        figures.misformed += usize::from(row.description.contains(FOR_FORM));
        figures.incomplete += usize::from(row.description.ends_with(INCOMPLETE));
        let tokens = if row.column("billing") == Billing::Subscription.as_str() {
            figures.subscribed += 1;
            &mut figures.subscription
        } else {
            figures.dollars = figures.dollars.plus(row.cost);
            &mut figures.metered
        };
        for (sum, name) in tokens.iter_mut().zip(["input", "cache_read", "output"]) {
            *sum += row.column(name).parse::<u64>().unwrap_or(0);
        }
    }
    let mut table: Vec<Vec<String>> = (by.into_iter())
        .map(|((role, duty), figures)| cells(&ROLES[role], duty, &figures))
        .collect();
    if !table.is_empty() {
        table.insert(0, COLUMNS.map(str::to_owned).to_vec());
    }
    table
}

fn cells(role: &Role, duty: Duty, figures: &Figures) -> Vec<String> {
    let tokens = |counts: [u64; 3]| {
        let shown = counts.map(|count| (count.saturating_add(500) / 1000).to_string());
        shown.join("/")
    };
    let looks_for = role.specialty.map_or("-", super::panel::Specialty::as_str);
    vec![
        role.id.to_owned(),
        looks_for.to_owned(),
        word(duty),
        figures.launches.to_string(),
        figures.retries.to_string(),
        figures.misformed.to_string(),
        figures.incomplete.to_string(),
        tokens(figures.metered),
        figures.dollars.show(dollars),
        figures.subscribed.to_string(),
        tokens(figures.subscription),
    ]
}
