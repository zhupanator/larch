//! The driver of an epic's final review (#9563): the names it goes by.
//!
//! It is one agent for a cycle. It judges, and the command does the rest.

use super::{
    advance::of_version,
    epic_snapshot::renamed,
    grand_result::{Count, GrandResult},
    grand_review::{Findings, Reference},
    requests::{Cause, Due},
};
use crate::review_engine::{
    conversation::Launched,
    evidence::{parse_unit, unit_name},
    subject::{Digest, ItemId, Severity, Unit},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::{BTreeMap, BTreeSet};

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
    /// The run that it holds for alone, by its name. Another run of the loop may
    /// have another table: it goes on itself. `None` holds for all of them.
    pub run: Option<String>,
    /// What the session is to be told of, all of it since the work began.
    pub lines: Vec<String>,
    /// Whether `held` is an outage of its reviewers alone, for the job that waits
    /// for them. Nobody else has to act.
    #[serde(skip)]
    pub outage: bool,
    /// The question for the operator, where only they can have it go on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<String>,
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

    /// It for the run `name` alone.
    #[must_use]
    pub fn within(self, name: &str) -> Self {
        Self {
            run: Some(name.to_owned()),
            ..self
        }
    }

    /// It with `lines` for the session.
    #[must_use]
    pub fn telling(self, lines: Vec<String>) -> Self {
        Self { lines, ..self }
    }
}

fn named(all: &[Reference]) -> String {
    if all.is_empty() {
        return "none".to_owned();
    }
    let all: Vec<String> = all.iter().map(ToString::to_string).collect();
    all.join(", ")
}

/// A record of this module, as its file holds it.
pub trait Kept: Serialize + DeserializeOwned {
    /// The form that it was written in.
    fn version(&self) -> u32;

    /// # Errors
    /// Says what of the record is damaged.
    fn parse(text: &str) -> Result<Self, String> {
        of_version(text, Self::version, VERSION)
    }

    /// # Errors
    /// As the serializer.
    fn render(&self) -> Result<String, String> {
        let text = serde_json::to_string_pretty(self);
        text.map(|text| text + "\n")
            .map_err(|error| error.to_string())
    }
}

impl Kept for Standing {
    fn version(&self) -> u32 {
        self.version
    }
}

impl Kept for Handback {
    fn version(&self) -> u32 {
        self.version
    }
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
    /// All the defects that the round confirms, none twice: those of the result, and
    /// those of earlier rounds that it found again.
    pub confirmed: Count,
    /// Those that it found again and the result lacks.
    pub again: Count,
    /// Their names among the findings of this round.
    pub found_again: Vec<Reference>,
    pub driver: Vec<Assignment>,
}

impl Handback {
    /// Of a round's `result` and `all` findings of the review so far. Either may name
    /// projects as they were before `moves`.
    ///
    /// # Errors
    /// Names that can't be brought up to date.
    pub fn new(
        result: GrandResult,
        all: &[Findings],
        driver: Vec<Assignment>,
        moves: &[(String, String)],
    ) -> Result<Self, String> {
        let (place, new) = renamed(&(result.place.clone(), result.findings.clone()), moves)?;
        let all = renamed(&all.to_vec(), moves)?;
        let mut found_again = Vec::new();
        let mut worst: BTreeMap<&ItemId, bool> = BTreeMap::new();
        let mut confirmed = BTreeSet::new();
        for record in all.iter().filter(|it| it.place == place) {
            for one in &record.findings {
                let name = record.reference(one.number);
                if new.contains(&name) {
                    confirmed.insert(one.known_as());
                } else {
                    found_again.push(name);
                    let critical = one.severity == Severity::Critical;
                    *worst.entry(one.known_as()).or_default() |= critical;
                }
            }
        }
        // One project may have confirmed what is found again in another.
        worst.retain(|defect, _| !confirmed.contains(defect));
        let count = |critical| {
            let all = worst.values().filter(|it| **it == critical);
            u32::try_from(all.count()).unwrap_or(u32::MAX)
        };
        let again = Count {
            critical: count(true),
            blocking: count(false),
        };
        Ok(Self {
            version: VERSION,
            confirmed: Count {
                critical: result.confirmed.critical + again.critical,
                blocking: result.confirmed.blocking + again.blocking,
            },
            again,
            result,
            found_again,
            driver,
        })
    }

    /// It with what the records show `now`: a driver's later turns may have run on
    /// another model. The records of the agents in `gone` lack a run, whose models they
    /// don't show any more. Its names may be older than `moves`.
    ///
    /// # Errors
    /// Says what `now` has otherwise.
    pub fn with(
        &self,
        now: &Self,
        gone: &BTreeSet<String>,
        moves: &[(String, String)],
    ) -> Result<Self, String> {
        let mut made = now.clone();
        for before in &self.driver {
            let same = made.driver.iter_mut().find(|it| it.agent == before.agent);
            let same = same.filter(|it| it.requested == before.requested);
            let one = same.ok_or_else(|| {
                let Assignment { agent, .. } = before;
                format!("the requests show the driver {agent} otherwise")
            })?;
            if !gone.contains(&one.agent)
                && !before.observed.iter().all(|it| one.observed.contains(it))
            {
                return Err(format!("the costs show the driver {} otherwise", one.agent));
            }
            one.observed.extend(before.observed.iter().cloned());
            one.observed.sort();
            one.observed.dedup();
        }
        let result = |it: &Self| -> Result<_, String> {
            let again = renamed(&it.found_again, moves)?;
            Ok((it.result.clone(), (it.confirmed, it.again), again))
        };
        if result(self)? == result(&made)? {
            Ok(made)
        } else {
            Err("it is not what the round's records give".to_owned())
        }
    }

    /// It in one line.
    #[must_use]
    pub fn line(&self) -> String {
        let it = &self.result;
        let findings = named(&it.findings);
        let again = named(&self.found_again);
        let unseen = match it.unseen.len() {
            0 => String::new(),
            count => format!(", examined by nobody {count}"),
        };
        format!(
            "{}: snapshot {}, examined {}{unseen}, on no list {}, gaps {}, confirmed {}, new {}, findings {findings}, found again {} {again}",
            it.place,
            it.snapshot,
            it.examined,
            it.unlisted.len(),
            it.gaps,
            self.confirmed,
            it.new,
            self.again
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::implement_epic::grand_review::Finding;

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

    fn result(findings: Vec<Reference>) -> GrandResult {
        let digest = Digest::of("a record");
        let record = crate::review_engine::record::RecordRef {
            record: "x".to_owned(),
            place: place(2),
            digest: digest.clone(),
        };
        GrandResult {
            place: place(2),
            snapshot: digest.clone(),
            map: digest,
            claims: record.clone(),
            settlement: record,
            examined: 1,
            unseen: Vec::new(),
            unlisted: Vec::new(),
            gaps: 0,
            confirmed: Count {
                critical: 0,
                blocking: 1,
            },
            new: Count::default(),
            findings,
        }
    }

    fn place(round: u8) -> crate::review_engine::subject::Place {
        crate::review_engine::subject::Place {
            subject: "a/app#1".to_owned(),
            unit: Unit::Epic { cycle: 1 },
            round,
        }
    }

    fn found(number: u32, round: u8, first: Option<u32>, severity: Severity) -> Finding {
        let item = |round: u8, number: u32| {
            ItemId::new(&format!("C1-R{round}-B{number:03}")).expect("an item")
        };
        Finding {
            number,
            defect: item(round, number),
            first: first.map(|number| item(1, number)),
            severity,
            private: false,
            told: None,
        }
    }

    #[test]
    fn a_hand_back_names_what_was_found_again() {
        let of = |project: &str, findings| Findings {
            review: None,
            place: place(2),
            project: project.to_owned(),
            revisions: Vec::new(),
            findings,
        };
        let own = of(
            "a/app",
            vec![
                found(1, 2, None, Severity::Blocking),
                found(2, 2, Some(1), Severity::Blocking),
            ],
        );
        let other = of("a/lib", vec![found(1, 2, Some(1), Severity::Critical)]);
        let confirmed = own.reference(1);
        let again = vec![own.reference(2), other.reference(1)];
        let agent = |id: &str, observed: &[&str]| Assignment {
            agent: id.to_owned(),
            requested: "t m e".to_owned(),
            observed: observed.iter().map(|&it| it.to_owned()).collect(),
        };
        let all = [own, other];
        let made = |driver| {
            Handback::new(result(vec![confirmed.clone()]), &all, driver, &[]).expect("made")
        };
        let gone =
            |all: &[&str]| -> BTreeSet<String> { all.iter().map(|&it| it.to_owned()).collect() };
        let first = made(vec![agent("d", &["one"])]);
        assert_eq!(first.found_again, again);
        assert_eq!(first.again.to_string(), "critical=1 blocking=0");
        assert_eq!(first.confirmed.to_string(), "critical=1 blocking=1");
        assert_eq!(first.result.new, Count::default());
        let text = first.render().expect("text");
        assert_eq!(Handback::parse(&text), Ok(first.clone()));

        let later = made(vec![agent("d", &["two"]), agent("e", &[])]);
        assert!(first.with(&later, &gone(&["e"]), &[]).is_err());
        let later = first.with(&later, &gone(&["d"]), &[]);
        let driver = later.expect("the same round").driver;
        assert_eq!(driver, [agent("d", &["one", "two"]), agent("e", &[])]);
        assert!(first.with(&made(Vec::new()), &gone(&["d"]), &[]).is_err());
        let mut less = made(vec![agent("d", &[])]);
        less.found_again.pop();
        assert!(first.with(&less, &gone(&["d"]), &[]).is_err());

        // A project got another name since, and the result keeps the old one.
        let moves = [("a/app".to_owned(), "b/app".to_owned())];
        let now = renamed(&all.to_vec(), &moves[..]).expect("renamed");
        let driver = first.driver.clone();
        let now = Handback::new(first.result.clone(), &now, driver, &moves).expect("made");
        assert_eq!((now.confirmed, now.again), (first.confirmed, first.again));
        assert_eq!(first.with(&now, &gone(&[]), &moves), Ok(now.clone()));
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
