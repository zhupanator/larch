//! Each reviewer's evidence under its own id (#9550): the names of its files,
//! what it found, and how a finding is referred to.
//!
//! Nothing here goes by a CLI. A name holds the reviewer's id and, where one
//! reviewer works on several parts of a round at once, its assignment. No id
//! and no assignment has a dot, and a reviewer's id is one of [`ROLES`], so a
//! reader never guesses where an id with hyphens ends. No file of protocol 2
//! has such a name.

use super::{
    call::{CallId, Duty},
    checked::Checked,
    examined::{self, Looked},
    panel::{ROLES, Setup},
    record::Record,
    subject::{Assignment, FindingRef, Party, Place, Revision, Unit, WHOLE, distinct, filled},
};
use crate::{
    implement_epic::{is_token, panel_answer::key_mark},
    private_key_line,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt};

/// What a stand-in's file name puts before the reviewer it stands for.
const FOR: &str = "for";

/// The duties, each with the word that begins its answer's name.
const KINDS: [(Duty, &str); 7] = [
    (Duty::Search, "findings"),
    (Duty::Sort, "sort"),
    (Duty::Join, "join"),
    (Duty::Position, "position"),
    (Duty::Discuss, "discuss"),
    (Duty::Check, "check"),
    (Duty::Confirm, "confirm"),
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
pub(super) fn worker(id: &str) -> Option<Party> {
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

/// What one answered search found. A check's is [`Checked`].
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
    /// The files it says it read completely.
    pub read: Vec<String>,
    pub findings: Vec<Finding>,
    /// What it says of each thing that it was assigned, for a finder of an epic.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub examined: Vec<Looked>,
}

impl AsRef<CallId> for Findings {
    fn as_ref(&self) -> &CallId {
        &self.call
    }
}

/// One finding in its finder's words.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    /// Its number in the assignment, over all rounds of the review.
    pub number: u32,
    pub title: String,
    /// `file:line`, or the unmet requirement.
    pub at: String,
    /// How its finder knows that the defect is older than the change.
    pub older: Option<String>,
    pub text: String,
}

impl Findings {
    /// The full reference of its finding `number`.
    ///
    /// # Errors
    /// What [`Record::check`] refuses: such an answer is not referred to.
    pub fn reference(&self, number: u32) -> Result<FindingRef, String> {
        self.call.raised(number, self)
    }

    /// Refuse the BEGIN mark of a private key in any finding, naming where it is
    /// and quoting nothing.
    fn no_key_mark(&self) -> Result<(), String> {
        for one in &self.findings {
            for (part, text) in [
                ("title", &one.title),
                ("place", &one.at),
                ("evidence of its age", one.older.as_ref().unwrap_or(&one.at)),
                ("text", &one.text),
            ] {
                if let Some(line) = private_key_line(text) {
                    let number = one.number;
                    return Err(format!("finding {number}: its {part}'s {}", key_mark(line)));
                }
            }
        }
        Ok(())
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
            filled(&what, "place", &one.at)?;
            filled(&what, "text", &one.text)?;
            if let Some(older) = &one.older {
                filled(&what, "evidence of its age", older)?;
            }
        }
        examined::check(&self.examined)?;
        self.no_key_mark()?;
        distinct("a finding", self.findings.iter().map(|one| one.number))
    }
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
