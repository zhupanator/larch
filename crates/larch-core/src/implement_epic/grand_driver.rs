//! The driver of an epic's final review (#9563): the names it goes by.
//!
//! It is one agent for a cycle. It judges, and the command does the rest.

use super::{
    advance::of_version,
    grand_result::GrandResult,
    requests::{Cause, Due},
};
use crate::review_engine::{
    conversation::Launched,
    evidence::{parse_unit, unit_name},
    subject::{Digest, Unit},
};
use serde::{Deserialize, Serialize};

const VERSION: u32 = 1;

/// Its role in requests and costs.
pub const ROLE: &str = "driver";
/// The agent type, the model and the effort that it is asked for with.
pub const ASSIGNED: [&str; 3] = ["larch:epic-driver", "opus", "medium"];

/// The first word of its description.
const NAME: &str = "grand";

/// What stands for a step in the requests of the driver of `cycle`, and the item
/// of its costs: that of the cycle's reviewers. No step has such a name.
#[must_use]
pub fn key(cycle: u8) -> String {
    unit_name(&Unit::Epic { cycle })
}

/// The cycle whose driver `key` names.
#[must_use]
pub fn cycle_of(key: &str) -> Option<u8> {
    match parse_unit(key)? {
        Unit::Epic { cycle } => Some(cycle),
        _ => None,
    }
}

/// The description of the cycle's agent `number`, from 1: `grand <cycle>`, and
/// its number after the first.
#[must_use]
pub fn description(cycle: u8, number: u32) -> String {
    if number > 1 {
        format!("{NAME} {cycle} {number}")
    } else {
        format!("{NAME} {cycle}")
    }
}

/// The [`key`] of the driver that has this [`description`].
#[must_use]
pub fn key_in(text: &str) -> Option<String> {
    let mut words = text.split(' ').skip(1);
    let cycle = words.next()?.parse().ok()?;
    let number = words.next().map_or(Some(1), |word| word.parse().ok())?;
    (description(cycle, number) == text).then(|| key(cycle))
}

/// A judgment that the driver owes.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Asked {
    /// What the answer goes by, unique in its [`Standing`].
    pub name: String,
    /// The file to read.
    pub file: String,
    /// Of that file: another text under the same name is another question.
    pub text: Digest,
}

/// The line that keeps that the question `asked` of the work `of` is answered.
#[must_use]
pub fn answered_line(of: &str, asked: &Asked) -> String {
    format!("{of}\t{}\t{}", asked.name, asked.text)
}

/// Where a work stands that asks the driver for judgments, such as a round of the
/// review. Only the work writes it.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Standing {
    version: u32,
    pub questions: Vec<Asked>,
    /// Why it can't go on before somebody else acts.
    pub held: Option<String>,
    /// The launches that hold it, whose end nobody knows.
    pub uncertain: Vec<Launched>,
    pub done: bool,
    /// What the session is to be told of, all of it since the work began.
    pub lines: Vec<String>,
}

impl Standing {
    /// It asks `questions`.
    #[must_use]
    pub fn asking(questions: Vec<Asked>) -> Self {
        Self {
            version: VERSION,
            questions,
            ..Self::default()
        }
    }

    /// `why` keeps it, with the launches that are `uncertain`.
    #[must_use]
    pub fn held(why: &str, uncertain: Vec<Launched>) -> Self {
        Self {
            held: Some(why.to_owned()),
            uncertain,
            ..Self::asking(Vec::new())
        }
    }

    #[must_use]
    pub fn over() -> Self {
        Self {
            done: true,
            ..Self::asking(Vec::new())
        }
    }

    /// It with `lines` for the session.
    #[must_use]
    pub fn telling(self, lines: Vec<String>) -> Self {
        Self { lines, ..self }
    }

    /// # Errors
    /// Says what of the record is damaged.
    pub fn parse(text: &str) -> Result<Self, String> {
        of_version(text, |read: &Self| read.version, VERSION)
    }

    /// # Errors
    /// As the serializer.
    pub fn render(&self) -> Result<String, String> {
        rendered(self)
    }
}

fn rendered(record: &impl Serialize) -> Result<String, String> {
    serde_json::to_string_pretty(record)
        .map(|text| text + "\n")
        .map_err(|error| error.to_string())
}

/// What is due to the driver for the question `asked` of the work `of`.
#[must_use]
pub fn due(of: &str, asked: &Asked) -> Due {
    let cause = if asked.name.starts_with("positions-") {
        Cause::Position
    } else {
        Cause::Other
    };
    let evidence = [of, &asked.name, &asked.file, asked.text.as_str()];
    Due::new(cause, evidence.map(str::to_owned).to_vec())
}

/// The work and the question that [`due`] was made of.
#[must_use]
pub fn asked_in(due: &Due) -> Option<(&str, Asked)> {
    let [of, name, file, text] = &due.evidence[..] else {
        return None;
    };
    let asked = Asked {
        name: name.clone(),
        file: file.clone(),
        text: Digest::new(text).ok()?,
    };
    Some((of, asked))
}

/// One agent of the driver: what the session asked the host for, and the models
/// that its records show.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    pub agent: String,
    pub requested: String,
    pub observed: Vec<String>,
}

/// What a round of the review hands back. The session command makes it of the
/// round's checked records, and nobody writes a count by hand.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Handback {
    version: u32,
    pub result: GrandResult,
    pub driver: Vec<Assignment>,
}

impl Handback {
    #[must_use]
    pub const fn new(result: GrandResult, driver: Vec<Assignment>) -> Self {
        Self {
            version: VERSION,
            result,
            driver,
        }
    }

    /// # Errors
    /// Says what of the record is damaged.
    pub fn parse(text: &str) -> Result<Self, String> {
        of_version(text, |read: &Self| read.version, VERSION)
    }

    /// # Errors
    /// As the serializer.
    pub fn render(&self) -> Result<String, String> {
        rendered(self)
    }

    /// It in one line.
    #[must_use]
    pub fn line(&self) -> String {
        let it = &self.result;
        let findings: Vec<String> = it.findings.iter().map(ToString::to_string).collect();
        let findings = if findings.is_empty() {
            "none".to_owned()
        } else {
            findings.join(", ")
        };
        format!(
            "{}: snapshot {}, examined {} of {}, gaps {}, confirmed {}, new {}, findings {findings}",
            it.place, it.snapshot, it.examined, it.owed, it.gaps, it.confirmed, it.new
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_is_known_by_its_text() {
        let asked = |text: &str| Asked {
            name: "positions-1".to_owned(),
            file: "/r/ask.md".to_owned(),
            text: Digest::of(text),
        };
        let one = due("round-1", &asked("one"));
        assert_eq!(one.cause, Cause::Position);
        assert_eq!(asked_in(&one), Some(("round-1", asked("one"))));
        let other = answered_line("round-1", &asked("two"));
        assert_ne!(answered_line("round-1", &asked("one")), other);
        assert_eq!(asked_in(&Due::new(Cause::Begin, Vec::new())), None);

        let standing = Standing::asking(vec![asked("one")]);
        let text = standing.render().expect("text");
        assert_eq!(Standing::parse(&text), Ok(standing));
        let newer = text.replace("\"version\": 1", "\"version\": 2");
        assert!(Standing::parse(&newer).is_err());
    }

    #[test]
    fn a_description_names_the_cycle() {
        for (cycle, number, text) in [(1, 1, "grand 1"), (2, 3, "grand 2 3")] {
            assert_eq!(description(cycle, number), text);
            assert_eq!(key_in(text), Some(key(cycle)));
            assert_eq!(cycle_of(&key(cycle)), Some(cycle));
        }
        for other in [
            "grand",
            "grand x",
            "grand 1 1",
            "grand 01",
            "grand 1 own",
            "a own",
        ] {
            assert_eq!(key_in(other), None, "{other}");
        }
        assert_eq!(cycle_of("a"), None);
    }
}
