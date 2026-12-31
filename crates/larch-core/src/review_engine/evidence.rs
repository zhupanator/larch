//! Each reviewer's evidence under its own id (#9550): the names of its files
//! and comments, what it found, and how a finding is referred to.
//!
//! Nothing here goes by a CLI. A name holds the reviewer's id and, where one
//! reviewer works on several parts of a round at once, its assignment. No id
//! and no assignment has a dot, and a reviewer's id is one of [`ROLES`], so a
//! reader never guesses where an id with hyphens ends. No file of protocol 2
//! has such a name.

use super::{
    call::{CallId, Duty},
    checked::Checked,
    panel::{ROLES, Setup},
    record::{Record, read, write},
    subject::{Assignment, Digest, FindingRef, Party, Place, Revision, Unit, distinct, filled},
};
use crate::{
    implement_epic::{
        is_token,
        panel_answer::key_mark,
        rounds::{IdComment, frame, order_key, unframe},
    },
    private_key_line, redact_issue_text_outbound,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt};

/// The assignment of a reviewer that has the whole of its round's work. Names
/// leave it out.
pub const WHOLE: &str = "whole";
/// What a stand-in's file name puts before the reviewer it stands for.
const FOR: &str = "for";

/// The duties, each with the word that begins its answer's name.
const KINDS: [(Duty, &str); 6] = [
    (Duty::Search, "findings"),
    (Duty::Sort, "sort"),
    (Duty::Join, "join"),
    (Duty::Position, "position"),
    (Duty::Discuss, "discuss"),
    (Duty::Check, "check"),
];

/// The one answer that decides a duty of an assignment in a round, whichever
/// attempt gave it.
///
/// Its name is `<kind>-<round>[-<part>]-<reviewer>[.<assignment>][.for.<role>].md`.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct AnswerFile {
    pub duty: Duty,
    pub round: u8,
    pub part: u32,
    pub reviewer: Party,
    pub assignment: Assignment,
    pub stands_for: Option<Party>,
}

impl AnswerFile {
    /// The file of the answer to `call`.
    #[must_use]
    pub fn of(call: &CallId) -> Self {
        Self {
            duty: call.duty,
            round: call.place.round,
            part: call.part,
            reviewer: call.reviewer.clone(),
            assignment: call.assignment.clone(),
            stands_for: call.stands_for.clone(),
        }
    }

    /// Read a name back; `None` for a name of any other form.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        let stem = name.strip_suffix(".md")?;
        let (kind, rest) = stem.split_once('-')?;
        let duty = KINDS.iter().find(|(_, word)| *word == kind)?.0;
        let (round, rest) = rest.split_once('-')?;
        // An id begins with a letter, so a number here is a part.
        let numbered = (rest.split_once('-'))
            .and_then(|(part, rest)| Some((counted(part).filter(|part| *part > 1)?, rest)));
        let (part, whose) = numbered.unwrap_or((1, rest));
        let words: Vec<&str> = whose.split('.').collect();
        let (reviewer, assignment, role) = match words[..] {
            [reviewer] => (reviewer, WHOLE, None),
            [reviewer, assignment] => (reviewer, assignment, None),
            [reviewer, FOR, role] => (reviewer, WHOLE, Some(role)),
            [reviewer, assignment, FOR, role] => (reviewer, assignment, Some(role)),
            _ => return None,
        };
        let file = Self {
            duty,
            round: u8::try_from(counted(round)?).ok()?,
            part,
            reviewer: worker(reviewer)?,
            assignment: Assignment::new(assignment).ok()?,
            stands_for: match role {
                Some(role) => Some(worker(role)?),
                None => None,
            },
        };
        // One file has one name: `whole` is never written out.
        (file.to_string() == name).then_some(file)
    }
}

impl fmt::Display for AnswerFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = KINDS.iter().find(|(duty, _)| *duty == self.duty);
        write!(f, "{}-{}-", kind.map_or("", |kind| kind.1), self.round)?;
        if self.part > 1 {
            write!(f, "{}-", self.part)?;
        }
        write!(f, "{}", self.reviewer)?;
        if self.assignment.as_str() != WHOLE {
            write!(f, ".{}", self.assignment)?;
        }
        if let Some(role) = &self.stands_for {
            write!(f, ".{FOR}.{role}")?;
        }
        f.write_str(".md")
    }
}

/// A number from 1, written plainly.
fn counted(text: &str) -> Option<u32> {
    let number: u32 = text.parse().ok()?;
    (number > 0 && number.to_string() == text).then_some(number)
}

/// Who answers under protocol 3: a reviewer of the panel, or one of the two
/// negotiators that are none.
fn worker(id: &str) -> Option<Party> {
    let known = ROLES.iter().any(|role| role.id == id) || matches!(id, "owner" | "driver");
    Party::new(id).ok().filter(|_| known)
}

/// The name of a review in a marker.
///
/// A child's is its step. Those of an epic begin with `@`, which no step's
/// name does.
#[must_use]
pub fn unit_name(unit: &Unit) -> String {
    match unit {
        Unit::Child { step } => step.clone(),
        Unit::Epic { cycle } => format!("@cycle-{cycle}"),
        Unit::Repairs { cycle, check } => format!("@repairs-{cycle}.{check}"),
        Unit::Resolution { check } => format!("@resolution.{check}"),
        Unit::Closing { check } => format!("@closing.{check}"),
    }
}

/// Read a [`unit_name`] back.
#[must_use]
pub fn parse_unit(name: &str) -> Option<Unit> {
    let Some(own) = name.strip_prefix('@') else {
        return is_token(name).then(|| Unit::Child {
            step: name.to_owned(),
        });
    };
    let cycle = |text: &str| counted(text).and_then(|cycle| u8::try_from(cycle).ok());
    if let Some(number) = own.strip_prefix("cycle-") {
        return Some(Unit::Epic {
            cycle: cycle(number)?,
        });
    }
    let (kind, check) = own.split_once('.')?;
    let check = is_token(check).then(|| check.to_owned())?;
    match kind {
        "resolution" => Some(Unit::Resolution { check }),
        "closing" => Some(Unit::Closing { check }),
        _ => Some(Unit::Repairs {
            cycle: cycle(kind.strip_prefix("repairs-")?)?,
            check,
        }),
    }
}

/// The marker line of the comment that holds `file` of the review `unit`.
#[must_use]
pub fn marker(unit: &Unit, file: &AnswerFile) -> String {
    format!("<!-- implement-epic:{}:{file} -->", unit_name(unit))
}

/// Read a [`marker`] back.
#[must_use]
pub fn parse_marker(line: &str) -> Option<(Unit, AnswerFile)> {
    let (unit, file) = line
        .strip_prefix("<!-- implement-epic:")?
        .strip_suffix(" -->")?
        .split_once(':')?;
    Some((parse_unit(unit)?, AnswerFile::parse(file)?))
}

/// What one answered search found. A check's is
/// [`Checked`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Findings {
    /// The attempt that answered. It names the reviewer and whom it stands for.
    pub call: CallId,
    pub setup: Setup,
    /// The version of the brief it was given.
    pub brief: String,
    /// What it read, one for each PR or project.
    pub revisions: Vec<Revision>,
    pub findings: Vec<Finding>,
}

/// One finding in its finder's words.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    /// Its number in the assignment, over all rounds of the review.
    pub number: u32,
    pub title: String,
    pub text: String,
}

impl Findings {
    /// The full reference of its finding `number`.
    ///
    /// # Errors
    /// What [`Record::check`] refuses: such an answer is not referred to.
    pub fn reference(&self, number: u32) -> Result<FindingRef, String> {
        Ok(FindingRef {
            place: self.call.place.clone(),
            finder: self.call.reviewer.clone(),
            assignment: self.call.assignment.clone(),
            number,
            record: Digest::of(&write(self)?),
        })
    }

    /// It with each text in its public form.
    ///
    /// This is taken once, before the answer is kept: the file and the comment
    /// then hold the same text, and a reference resolves alike in both.
    ///
    /// # Errors
    /// A text whose secrets can't be taken out, such as one with the BEGIN mark
    /// of a private key: redacting would cut the finding there.
    pub fn public(mut self) -> Result<Self, String> {
        self.no_key_mark()?;
        let public =
            |text: &str| redact_issue_text_outbound(text).map_err(|error| error.to_string());
        for one in &mut self.findings {
            one.title = public(&one.title)?;
            one.text = public(&one.text)?;
        }
        Ok(self)
    }

    /// Refuse the BEGIN mark of a private key in any finding, naming where it is
    /// and quoting nothing.
    fn no_key_mark(&self) -> Result<(), String> {
        for one in &self.findings {
            for (part, text) in [("title", &one.title), ("text", &one.text)] {
                if let Some(line) = private_key_line(text) {
                    let number = one.number;
                    return Err(format!("finding {number}: its {part}'s {}", key_mark(line)));
                }
            }
        }
        Ok(())
    }

    /// The comment that holds it.
    ///
    /// # Errors
    /// What [`Record::check`] refuses, and an answer not in its
    /// [`public`](Self::public) form, which would come back as another.
    pub fn comment(&self) -> Result<String, String> {
        let file = AnswerFile::of(&self.call);
        let by = &self.call.reviewer;
        let whose = (self.call.stands_for.as_ref())
            .map_or_else(|| by.to_string(), |role| format!("{by} for {role}"));
        let body = frame(
            &marker(&self.call.place.unit, &file),
            &format!(
                "Findings of {whose} in round {}, by {}",
                self.call.place.round, self.setup
            ),
            &write(self)?,
            "\n",
        );
        if redact_issue_text_outbound(&body).is_ok_and(|public| public == body) {
            Ok(body)
        } else {
            Err(format!(
                "{file} is not in its public form: it was not posted"
            ))
        }
    }
}

impl Record for Findings {
    const KIND: &'static str = "review-findings";
    const VERSION: u32 = 1;
    type Id = CallId;

    fn id(&self) -> CallId {
        self.call.clone()
    }

    fn check(&self) -> Result<(), String> {
        self.call.check()?;
        if self.call.duty != Duty::Search {
            return Err(format!("{} is no search", self.call));
        }
        filled("the findings", "model", &self.setup.model)?;
        filled("the findings", "brief's version", &self.brief)?;
        for one in &self.findings {
            let what = format!("finding {}", one.number);
            if one.number == 0 {
                return Err("a finding's number counts from 1".to_owned());
            }
            filled(&what, "title", &one.title)?;
            filled(&what, "text", &one.text)?;
        }
        self.no_key_mark()?;
        distinct("a finding", self.findings.iter().map(|one| one.number))
    }
}

/// The answers that a review's comments hold.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Restored {
    /// Each with its record, the one of the first comment that counts.
    pub answers: BTreeMap<AnswerFile, Findings>,
    /// Why each other comment of the review doesn't count, in posting order.
    pub skipped: Vec<String>,
}

/// Read the findings of the review `unit` of `subject` back from `comments`,
/// those of its pull request or issue in posting order.
///
/// As under protocol 2, only what the run's own `accounts` wrote counts, and
/// the first readable comment of a file does. A comment that is there and can't be read
/// is told, so that a missing answer never passes for one that found nothing.
#[must_use]
pub fn restore(subject: &str, unit: &Unit, comments: &[IdComment], accounts: &[&str]) -> Restored {
    let mut restored = Restored::default();
    let mut ordered: Vec<(usize, &IdComment)> = comments.iter().enumerate().collect();
    ordered.sort_by_key(|(index, comment)| order_key(*index, &comment.id));
    for (_, comment) in ordered {
        let first = comment.body.lines().next().unwrap_or_default().trim_end();
        let Some((of, file)) = parse_marker(first) else {
            continue;
        };
        if of != *unit || file.duty != Duty::Search {
            continue;
        }
        let taken = if !accounts.contains(&comment.author.as_str()) {
            Err(format!(
                "by {}, not the run's own account {}",
                comment.author,
                accounts.join(" or ")
            ))
        } else if restored.answers.contains_key(&file) {
            Err("an earlier comment of the name counts".to_owned())
        } else {
            unframe(&comment.body)
                .ok_or_else(|| "its text is cut".to_owned())
                .and_then(|text| answer(subject, unit, &file, &text))
        };
        match taken {
            Ok(answer) => {
                restored.answers.insert(file, answer);
            }
            Err(why) => {
                let id = &comment.id;
                (restored.skipped).push(format!("skipped {file} comment {id}: {why}"));
            }
        }
    }
    restored
}

/// The answer that `text`, a comment's content, holds: that of `file` alone.
fn answer(subject: &str, unit: &Unit, file: &AnswerFile, text: &str) -> Result<Findings, String> {
    // Which attempt answered, the record alone says.
    let call = |attempt: u32| CallId {
        place: Place {
            subject: subject.to_owned(),
            unit: unit.clone(),
            round: file.round,
        },
        reviewer: file.reviewer.clone(),
        stands_for: file.stands_for.clone(),
        assignment: file.assignment.clone(),
        duty: file.duty,
        part: file.part,
        attempt,
    };
    let name = file.to_string();
    let first = read::<Findings>(&name, Some(text), &call(1));
    let found = match first {
        Err(_) => read::<Findings>(&name, Some(text), &call(2)).or(first),
        found => found,
    };
    found
        .map_err(|fault| fault.to_string())?
        .ok_or_else(|| format!("{name} is empty"))
}

/// `<reviewer>-<number>`: a finding's name within its assignment.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShortId {
    pub finder: Party,
    pub number: u32,
}

impl ShortId {
    /// Read a short id. The number is what follows the last hyphen. Whether
    /// there is such a finding, [`Texts::select`] says.
    ///
    /// # Errors
    /// Refuses a text of another form.
    pub fn parse(text: &str) -> Result<Self, String> {
        text.rsplit_once('-')
            .and_then(|(finder, number)| {
                Some(Self {
                    finder: Party::new(finder).ok()?,
                    number: counted(number)?,
                })
            })
            .ok_or_else(|| format!("`{text}` is no finding's id, `<reviewer>-<number>`"))
    }
}

impl fmt::Display for ShortId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.finder, self.number)
    }
}

/// A full reference in words, for a message.
fn told(one: &FindingRef) -> String {
    format!(
        "{}-{} of assignment {}, {}, record {:.12}",
        one.finder,
        one.number,
        one.assignment,
        one.place,
        one.record.as_str()
    )
}

/// The findings that are at hand, each under its full reference.
///
/// A later record names a finding by this reference, whatever text it holds
/// itself. A finding that is not here is a fault of its own, never "no
/// finding", also when another answer has taken its place.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Texts<'a> {
    found: BTreeMap<FindingRef, Source<'a>>,
}

/// What a finding's reference leads to, in its finder's words.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Source<'a> {
    pub title: &'a str,
    pub text: &'a str,
    /// What the finder read.
    pub revisions: &'a [Revision],
}

impl<'a> Texts<'a> {
    /// Those of `searches` and those that `checks` of repairs raised.
    ///
    /// # Errors
    /// What [`Record::check`] refuses.
    pub fn of(
        searches: impl IntoIterator<Item = &'a Findings>,
        checks: impl IntoIterator<Item = &'a Checked>,
    ) -> Result<Self, String> {
        let mut found = BTreeMap::new();
        for record in searches {
            record.check()?;
            for one in &record.findings {
                let source = Source {
                    title: &one.title,
                    text: &one.text,
                    revisions: &record.revisions,
                };
                found.insert(record.reference(one.number)?, source);
            }
        }
        for record in checks {
            record.check()?;
            for (number, one) in (1..).zip(&record.raised) {
                let source = Source {
                    title: &one.title,
                    text: &one.text,
                    revisions: &record.revisions,
                };
                found.insert(record.reference(number)?, source);
            }
        }
        Ok(Self { found })
    }

    /// What `name` refers to.
    ///
    /// # Errors
    /// Names a reference whose finding is not here.
    pub fn resolve(&self, name: &FindingRef) -> Result<Source<'a>, String> {
        (self.found.get(name).copied())
            .ok_or_else(|| format!("{} is referred to and missing", told(name)))
    }

    /// The full reference of `short` in the round `place`.
    ///
    /// # Errors
    /// Refuses one that no finding has, and one that several assignments or
    /// answers have,
    /// naming each.
    pub fn select(&self, place: &Place, short: &ShortId) -> Result<&FindingRef, String> {
        let of: Vec<&FindingRef> = self
            .found
            .keys()
            .filter(|one| {
                one.place == *place && one.finder == short.finder && one.number == short.number
            })
            .collect();
        match of[..] {
            [one] => Ok(one),
            [] => Err(format!("{short} is no finding of {place}")),
            _ => Err(format!(
                "{short} may be any of these: {}. Give the assignment too",
                of.iter()
                    .map(|one| told(one))
                    .collect::<Vec<_>>()
                    .join("; ")
            )),
        }
    }
}
