//! The reviewers' records in comments, and their way back (#9550).
//!
//! A comment holds one record whole, under a marker that names the review and
//! the file. What a session on another machine needs of a review comes back
//! from the comments alone: every answer, and every conversation with its
//! sessions, attempts and usage. The replies as the programs gave them, the
//! files staged for a call and the programs' own sessions stay on the machine.

use super::{
    call::{CallId, Duty},
    checked::Checked,
    conversation::{Conversation, ConversationId, review_of},
    evidence::{AnswerFile, Findings, parse_unit, unit_name, worker},
    position::Positions,
    record::{Record, read, take, write},
    subject::{Assignment, Party, Place, Revision, Unit, WHOLE},
};
use crate::{
    implement_epic::{
        panel_answer::{Fault, no_key_mark},
        rounds::{IdComment, frame, order_key, unframe},
    },
    redact_issue_text_outbound,
};
use serde_json::Value;
use std::{collections::BTreeMap, fmt};

/// What the file name of a conversation begins with.
const CONVERSATION: &str = "conversation-";

/// `record` with every text in it in its public form.
///
/// This is taken once, when an answer is read and before anything is kept or
/// refers to it: the file and the comment then hold the same text, and a
/// reference resolves alike in both.
///
/// # Errors
/// A text whose secrets can't be taken out, such as one with the BEGIN mark of
/// a private key: redacting would cut it there. And what [`Record::check`]
/// refuses.
pub fn public<T: Record>(record: &T) -> Result<T, Fault> {
    record.check().map_err(Fault::new)?;
    let failed = |error: serde_json::Error| Fault::new(error.to_string());
    let mut value = serde_json::to_value(record).map_err(failed)?;
    scrub(&mut value)?;
    serde_json::from_value(value).map_err(failed)
}

fn scrub(value: &mut Value) -> Result<(), Fault> {
    match value {
        Value::String(text) => {
            no_key_mark(text)?;
            *text = redact_issue_text_outbound(text)
                .map_err(|_| Fault::new("a secret in it can't be taken out".to_owned()))?;
            Ok(())
        }
        Value::Array(items) => items.iter_mut().try_for_each(scrub),
        Value::Object(fields) => fields.values_mut().try_for_each(scrub),
        Value::Null | Value::Bool(_) | Value::Number(_) => Ok(()),
    }
}

/// A record that is the answer of a reviewer or negotiator.
pub trait Answer: Record + Clone + PartialEq + Send + Sync {
    /// The one file that holds it.
    fn file(&self) -> AnswerFile;

    /// The attempt that gave it, where the record tells.
    fn call(&self) -> Option<&CallId>;

    /// What it was given about, where the record tells.
    fn revisions(&self) -> &[Revision];

    /// Those of its kind in `restored`.
    fn among(restored: &Restored) -> &BTreeMap<AnswerFile, Self>;
}

impl Answer for Findings {
    fn file(&self) -> AnswerFile {
        AnswerFile::of(&self.call)
    }

    fn call(&self) -> Option<&CallId> {
        Some(&self.call)
    }

    fn revisions(&self) -> &[Revision] {
        &self.revisions
    }

    fn among(restored: &Restored) -> &BTreeMap<AnswerFile, Self> {
        &restored.findings
    }
}

impl Answer for Checked {
    fn file(&self) -> AnswerFile {
        AnswerFile::of(&self.call)
    }

    fn call(&self) -> Option<&CallId> {
        Some(&self.call)
    }

    fn revisions(&self) -> &[Revision] {
        &self.revisions
    }

    fn among(restored: &Restored) -> &BTreeMap<AnswerFile, Self> {
        &restored.checks
    }
}

impl Answer for Positions {
    fn file(&self) -> AnswerFile {
        AnswerFile {
            duty: if self.exchange == 1 {
                Duty::Position
            } else {
                Duty::Discuss
            },
            round: self.place.round,
            part: 1,
            reviewer: self.by.clone(),
            assignment: Assignment::whole(),
            stands_for: self.stands_for.as_ref().map(|it| it.role.clone()),
        }
    }

    fn call(&self) -> Option<&CallId> {
        None
    }

    fn revisions(&self) -> &[Revision] {
        &[]
    }

    fn among(restored: &Restored) -> &BTreeMap<AnswerFile, Self> {
        &restored.positions
    }
}

/// The file of a role's conversation on one assignment:
/// `conversation-<role>[.<assignment>].md`.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ConversationFile {
    pub role: Party,
    pub assignment: Assignment,
}

impl ConversationFile {
    /// Read a name back; `None` for a name of any other form.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        let whose = name.strip_prefix(CONVERSATION)?.strip_suffix(".md")?;
        let (role, assignment) = whose.split_once('.').unwrap_or((whose, WHOLE));
        let file = Self {
            role: worker(role)?,
            assignment: Assignment::new(assignment).ok()?,
        };
        (file.to_string() == name).then_some(file)
    }
}

impl fmt::Display for ConversationFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{CONVERSATION}{}", self.role)?;
        if self.assignment.as_str() != WHOLE {
            write!(f, ".{}", self.assignment)?;
        }
        f.write_str(".md")
    }
}

/// The marker line of the comment that holds the file `name` of the review
/// `unit`.
#[must_use]
pub fn marker(unit: &Unit, name: &str) -> String {
    format!("<!-- implement-epic:{}:{name} -->", unit_name(unit))
}

/// Read a [`marker`] back: the review, and the name of a file.
#[must_use]
pub fn parse_marker(line: &str) -> Option<(Unit, &str)> {
    let (unit, name) = line
        .strip_prefix("<!-- implement-epic:")?
        .strip_suffix(" -->")?
        .split_once(':')?;
    Some((parse_unit(unit)?, name))
}

/// The answer that `text`, the content of `file`, holds: that of `place` alone,
/// whichever attempt gave it.
///
/// # Errors
/// What can't be read, and another record.
pub fn read_answer<T: Answer>(place: &Place, file: &AnswerFile, text: &str) -> Result<T, String> {
    let answer: T = take(&file.to_string(), text).map_err(|fault| fault.to_string())?;
    let id = answer.id();
    if answer.file() == *file && id.as_ref() == place {
        Ok(answer)
    } else {
        Err(format!("{file} is another record, {id}"))
    }
}

/// The comment that holds `answer`.
///
/// # Errors
/// What [`Record::check`] refuses, and an answer not in its [`public`] form,
/// which would come back as another.
pub fn answer_comment<T: Answer>(answer: &T) -> Result<String, String> {
    let file = answer.file();
    if public(answer).map_err(|fault| fault.to_string())? != *answer {
        return Err(format!(
            "{file} is not in its public form: it was not posted"
        ));
    }
    let what = match file.duty {
        Duty::Search => "Findings",
        Duty::Sort | Duty::Join => "Decisions",
        Duty::Position | Duty::Discuss => "Positions",
        Duty::Check => "Check of the repairs by",
    };
    let of = if file.duty == Duty::Check { "" } else { "of " };
    let whose = (file.stands_for.as_ref()).map_or_else(
        || file.reviewer.to_string(),
        |role| format!("{} for {role}", file.reviewer),
    );
    let id = answer.id();
    let place = id.as_ref();
    let what = format!("{what} {of}{whose} in round {}", place.round);
    let name = file.to_string();
    Ok(frame(
        &marker(&place.unit, &name),
        &what,
        &write(answer)?,
        "\n",
    ))
}

/// `conversation` as its comment holds it.
///
/// # Errors
/// As [`public`].
pub fn shown(conversation: &Conversation) -> Result<Conversation, Fault> {
    public(&conversation.without_output())
}

/// The comment that holds `conversation` as [`shown`]. It is posted again as
/// the conversation goes on.
///
/// # Errors
/// As [`public`].
pub fn conversation_comment(conversation: &Conversation) -> Result<String, String> {
    let shown = shown(conversation).map_err(|fault| fault.to_string())?;
    let id = &shown.id;
    let file = ConversationFile {
        role: id.reviewer.clone(),
        assignment: id.assignment.clone(),
    };
    Ok(frame(
        &marker(&id.as_ref().unit, &file.to_string()),
        &format!(
            "The conversation of {}, {} calls",
            id.reviewer,
            shown.calls.len()
        ),
        &write(&shown)?,
        "\n",
    ))
}

/// The file that holds what `call` answered. `None` for a judge's, which is in
/// the round's claims.
#[must_use]
pub fn answer_file(call: &CallId) -> Option<AnswerFile> {
    let file = AnswerFile::of(call);
    match call.duty {
        Duty::Search | Duty::Check => Some(file),
        // Those of all parts are one record.
        Duty::Position | Duty::Discuss => Some(AnswerFile {
            part: 1,
            assignment: Assignment::whole(),
            ..file
        }),
        Duty::Sort | Duty::Join => None,
    }
}

/// What a review's comments hold.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Restored {
    /// Of each file, the record of the first comment that counts.
    pub findings: BTreeMap<AnswerFile, Findings>,
    pub checks: BTreeMap<AnswerFile, Checked>,
    pub positions: BTreeMap<AnswerFile, Positions>,
    /// Of each conversation, the record of the last comment that counts.
    pub conversations: BTreeMap<ConversationFile, Conversation>,
    /// Why each other comment of the review doesn't count.
    pub skipped: Vec<String>,
}

/// Read the answers in the review `unit` of `subject`, and the conversations
/// they were given in, back from `comments`, those of its pull request or issue.
///
/// As under protocol 2, only what the run's own `accounts` wrote counts, and
/// the first readable comment of an answer does. The answer of an attempt that
/// another one replaced doesn't. A comment that is there and can't be read is
/// told, so that a missing answer never passes for one that found nothing.
#[must_use]
pub fn restore(subject: &str, unit: &Unit, comments: &[IdComment], accounts: &[&str]) -> Restored {
    let mut restored = Restored::default();
    let place = Place {
        subject: subject.to_owned(),
        unit: unit.clone(),
        round: 1,
    };
    let review = review_of(&place);
    let mut ordered: Vec<(usize, &IdComment)> = comments.iter().enumerate().collect();
    ordered.sort_by_key(|(index, comment)| order_key(*index, &comment.id));
    let marked: Vec<(&IdComment, Unit, &str)> = ordered
        .into_iter()
        .filter_map(|(_, comment)| {
            let first = comment.body.lines().next()?.trim_end();
            let (of, name) = parse_marker(first)?;
            Some((comment, of, name))
        })
        .collect();
    // Which attempts were replaced, the conversations say.
    for (comment, of, name) in marked.iter().filter(|(_, of, _)| *of == review.unit) {
        let Some(file) = ConversationFile::parse(name) else {
            continue;
        };
        let id = ConversationId::new(&place, &file.role, &file.assignment);
        let found = content(comment, accounts).and_then(|text| {
            read::<Conversation>(name, Some(&text), &id)
                .map_err(|fault| fault.to_string())?
                .ok_or_else(|| format!("{name} is empty in {}", unit_name(of)))
        });
        match found {
            Ok(conversation) => {
                restored.conversations.insert(file, conversation);
            }
            Err(why) => restored.skip(comment, name, &why),
        }
    }
    for (comment, _, name) in marked.iter().filter(|(_, of, _)| of == unit) {
        let Some(file) = AnswerFile::parse(name) else {
            continue;
        };
        let place = Place {
            round: file.round,
            ..place.clone()
        };
        let text = content(comment, accounts);
        let taken = match file.duty {
            Duty::Search => text.and_then(|text| {
                let answer = restored.answer(&place, &file, &text)?;
                first(&mut restored.findings, file, answer)
            }),
            Duty::Check => text.and_then(|text| {
                let answer = restored.answer(&place, &file, &text)?;
                first(&mut restored.checks, file, answer)
            }),
            Duty::Position | Duty::Discuss => text.and_then(|text| {
                let answer = restored.answer(&place, &file, &text)?;
                first(&mut restored.positions, file, answer)
            }),
            // The judge's decisions are in the round's claims.
            Duty::Sort | Duty::Join => continue,
        };
        if let Err(why) = taken {
            restored.skip(comment, name, &why);
        }
    }
    restored
}

/// The text that `comment` holds, when it is one of the run's own `accounts`.
fn content(comment: &IdComment, accounts: &[&str]) -> Result<String, String> {
    if accounts.contains(&comment.author.as_str()) {
        unframe(&comment.body).ok_or_else(|| "its text is cut".to_owned())
    } else {
        Err(format!(
            "by {}, not the run's own account {}",
            comment.author,
            accounts.join(" or ")
        ))
    }
}

fn first<T>(kept: &mut BTreeMap<AnswerFile, T>, file: AnswerFile, answer: T) -> Result<(), String> {
    if kept.contains_key(&file) {
        return Err("an earlier comment of the name counts".to_owned());
    }
    kept.insert(file, answer);
    Ok(())
}

impl Restored {
    /// The record that `file` holds, as text.
    #[must_use]
    pub fn text(&self, file: &AnswerFile) -> Option<String> {
        let findings = self.findings.get(file).map(write);
        let checked = || self.checks.get(file).map(write);
        let positions = || self.positions.get(file).map(write);
        findings.or_else(checked).or_else(positions)?.ok()
    }

    fn skip(&mut self, comment: &IdComment, name: &str, why: &str) {
        let id = &comment.id;
        (self.skipped).push(format!("skipped {name} comment {id}: {why}"));
    }

    /// The answer that `text` holds: that of `file` at `place` alone.
    fn answer<T: Answer>(&self, place: &Place, file: &AnswerFile, text: &str) -> Result<T, String> {
        let answer: T = read_answer(place, file, text)?;
        let replaced = answer.call().filter(|call| {
            let mut conversations = self.conversations.values();
            conversations.any(|it| it.is_superseded(call))
        });
        replaced.map_or(Ok(()), |call| {
            Err(format!("{call} was replaced before it answered"))
        })?;
        Ok(answer)
    }
}
