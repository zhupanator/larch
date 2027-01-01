//! What the session command asks an agent of a step to do (#9739): one record
//! for each request, how it stands by the evidence of its own agent, and what a
//! model was woken for.
//!
//! A step has at most one open request. The step's owner isn't stored a second
//! time: it is the agent of its newest acknowledged start.

use super::advance::of_version;
use super::utc_seconds;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt::Write as _};

const VERSION: u32 = 1;

/// How a request reaches its agent.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Channel {
    /// The host starts a new agent.
    Start,
    /// The host wakes the step's agent in its conversation.
    Wake,
    /// The agent waits in its turn, and its own wait hands the request over.
    Serve,
}

/// What is due.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Cause {
    /// The step's first agent.
    Begin,
    Position,
    Repair,
    Red,
    Conflict,
    Unblocked,
    More,
    Stale,
    Stuck,
    Answered,
    Other,
}

impl Cause {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Begin => "begin",
            Self::Position => "position",
            Self::Repair => "repair",
            Self::Red => "red",
            Self::Conflict => "conflict",
            Self::Unblocked => "unblocked",
            Self::More => "more",
            Self::Stale => "stale",
            Self::Stuck => "stuck",
            Self::Answered => "answered",
            Self::Other => "other",
        }
    }

    const fn reason(self) -> Reason {
        match self {
            Self::Repair | Self::Red | Self::Conflict => Reason::Repair,
            Self::Position => Reason::Position,
            _ => Reason::Judgment,
        }
    }
}

/// What a model is woken for, the strongest first where a request has several.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Reason {
    Repair,
    Position,
    /// Another judgment.
    Judgment,
    /// An action that the host alone can do.
    Host,
    Record,
    Wait,
}

impl Reason {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Repair => "repair",
            Self::Position => "position",
            Self::Judgment => "judgment",
            Self::Host => "host",
            Self::Record => "record",
            Self::Wait => "wait",
        }
    }
}

/// One thing that is due, with references to its evidence.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Due {
    pub cause: Cause,
    pub evidence: Vec<String>,
    /// Of a red, the head that failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
}

impl Due {
    #[must_use]
    pub const fn new(cause: Cause, evidence: Vec<String>) -> Self {
        Self {
            cause,
            evidence,
            head: None,
        }
    }

    /// `due <cause>[ at <head>][ <evidence>, …]`.
    #[must_use]
    pub fn line(&self) -> String {
        let mut line = format!("due {}", self.cause.as_str());
        if let Some(head) = &self.head {
            let _ = write!(line, " at {head}");
        }
        if !self.evidence.is_empty() {
            let _ = write!(line, " {}", self.evidence.join(", "));
        }
        line
    }
}

/// The resolved arguments of the call that starts an agent, and its brief. The
/// repair of a red default branch has neither a model of its own nor a brief.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    pub brief: String,
    pub description: String,
    pub agent_type: Option<String>,
    pub model: String,
    pub effort: Option<String>,
    pub prompt: String,
}

impl Launch {
    /// The arguments as `brief` printed them; `None` when one is missing.
    #[must_use]
    pub fn of(lines: &[String]) -> Option<Self> {
        let value = |key: &str| {
            lines
                .iter()
                .find_map(|line| Some(line.strip_prefix(key)?.strip_prefix(' ')?.to_owned()))
        };
        Some(Self {
            brief: value("brief")?,
            description: value("description")?,
            agent_type: value("agent-type"),
            model: value("model")?,
            effort: value("effort"),
            prompt: value("prompt")?,
        })
    }
}

/// The host's word, or its records', that the agent runs.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Acknowledged {
    pub at: i64,
    pub agent: String,
}

/// How a request ended.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum How {
    Result,
    NoResult,
    /// The host made no agent.
    Failed,
    /// Given up before the host got it.
    Withdrawn,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Ended {
    pub at: i64,
    pub how: How,
    pub why: String,
}

/// One request to an agent of a step. Each time is in seconds, and is written
/// before the next outside step.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    version: u32,
    pub run: String,
    pub session: u32,
    /// The session's id.
    pub key: String,
    pub step: String,
    pub number: u32,
    pub attempt: u32,
    pub role: String,
    pub channel: Channel,
    pub due: Vec<Due>,
    /// Of a start, once it is prepared.
    pub launch: Option<Launch>,
    /// Of a wake, or of a request that the agent's own wait hands over.
    pub agent: Option<String>,
    /// The file that answers it.
    pub expects: String,
    pub made: i64,
    pub given: Option<i64>,
    pub acknowledged: Option<Acknowledged>,
    /// When the agent was asked to end its turn. Of the repair of a default branch, which
    /// has no time of its own: since when its agent is silent.
    pub asked: Option<i64>,
    /// What may still act, once the agent has no more time.
    pub over: Option<String>,
    /// Whether the session was asked for the last reply of its ended agent.
    #[serde(default)]
    pub reply_asked: bool,
    pub ended: Option<Ended>,
}

impl Request {
    /// A start of the `role` of `step` made at `now` by `session`, its run, its
    /// number and its id, for `cause`.
    #[must_use]
    pub fn start(
        (run, session, key): (&str, u32, &str),
        (step, number, role): (&str, u32, &str),
        cause: Cause,
        now: i64,
    ) -> Self {
        Self {
            version: VERSION,
            run: run.to_owned(),
            session,
            key: key.to_owned(),
            step: step.to_owned(),
            number,
            attempt: 0,
            role: role.to_owned(),
            channel: Channel::Start,
            due: vec![Due::new(cause, Vec::new())],
            launch: None,
            agent: None,
            expects: "handback.md".to_owned(),
            made: now,
            given: None,
            acknowledged: None,
            asked: None,
            over: None,
            reply_asked: false,
            ended: None,
        }
    }

    /// It as a request to the agent `agent`, which already works on the step,
    /// for all that is `due`.
    #[must_use]
    pub fn to(self, channel: Channel, agent: &str, attempt: u32, due: Vec<Due>) -> Self {
        Self {
            channel,
            agent: Some(agent.to_owned()),
            attempt,
            due,
            ..self
        }
    }

    /// The file of request `number` in the step's directory.
    #[must_use]
    pub fn file(number: u32) -> String {
        format!("request-{number}.json")
    }

    /// The number of the request that the file `name` holds.
    #[must_use]
    pub fn number_of(name: &str) -> Option<u32> {
        let number = name.strip_prefix("request-")?.strip_suffix(".json")?;
        number.parse().ok()
    }

    /// Its name, `<step>.<number>`.
    #[must_use]
    pub fn name(&self) -> String {
        format!("{}.{}", self.step, self.number)
    }

    /// The step and the number of the request called `name`.
    #[must_use]
    pub fn named(name: &str) -> Option<(&str, u32)> {
        let (step, number) = name.rsplit_once('.')?;
        Some((step, number.parse().ok()?))
    }

    /// # Errors
    /// Says what of the record is damaged.
    pub fn parse(text: &str) -> Result<Self, String> {
        let read = of_version(text, |read: &Self| read.version, VERSION)?;
        if read.due.is_empty() {
            return Err("it says nothing that is due".to_owned());
        }
        if (read.channel == Channel::Start) == read.agent.is_some() {
            return Err("a start names no agent, and any other request names one".to_owned());
        }
        Ok(read)
    }

    /// # Errors
    /// As the serializer.
    pub fn render(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self)
            .map(|text| text + "\n")
            .map_err(|error| error.to_string())
    }

    /// What it wakes its agent for: the strongest of what is due.
    #[must_use]
    pub fn reason(&self) -> Reason {
        let reasons = self.due.iter().map(|due| due.cause.reason());
        reasons.min().unwrap_or(Reason::Judgment)
    }

    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.ended.is_none()
    }

    pub fn end(&mut self, at: i64, how: How, why: &str) {
        self.ended = Some(Ended {
            at,
            how,
            why: why.to_owned(),
        });
    }

    /// The agent the request is judged by, once one is known.
    #[must_use]
    pub fn agent_id(&self) -> Option<&str> {
        let known = self.acknowledged.as_ref().map(|known| known.agent.as_str());
        known.or(self.agent.as_deref())
    }

    /// Whether the host was asked to make its call, and never said that it did.
    #[must_use]
    pub fn is_unconfirmed(&self) -> bool {
        let asks_host = self.channel != Channel::Serve;
        asks_host && self.given.is_some() && self.acknowledged.is_none()
    }

    /// How the open request stands, its agent `seen` so and its answer `back`.
    #[must_use]
    pub fn stands(&self, seen: &Seen, back: Back) -> Stands {
        if self.launch.is_none() && self.channel == Channel::Start {
            return Stands::Unprepared;
        }
        if self.given.is_none() {
            return Stands::Ready;
        }
        match (back, seen) {
            (Back::Unrecorded, _) => Stands::Returned,
            // The host knows whether it made the call, whatever its records say.
            (_, Seen::Nothing | Seen::Unread(_)) if self.is_unconfirmed() => Stands::Unconfirmed,
            (_, Seen::Nothing) => {
                Stands::Uncertain("the host's records don't show its agent".to_owned())
            }
            (_, Seen::Unread(why)) => Stands::Uncertain(why.clone()),
            (Back::Read | Back::Refused, Seen::Running(_)) => Stands::Leaving,
            (Back::Nothing, Seen::Running(_)) => Stands::Live,
            (Back::Read, Seen::Ended(_)) => Stands::Done,
            (Back::Nothing | Back::Refused, Seen::Ended(_)) => Stands::NoResult,
        }
    }
}

/// The identity of a step's agent: what its newest acknowledged start says.
#[must_use]
pub fn owner_of(requests: &[Request]) -> Option<(&Request, &str)> {
    requests
        .iter()
        .rev()
        .filter(|request| request.channel == Channel::Start)
        .find_map(|request| Some((request, request.acknowledged.as_ref()?.agent.as_str())))
}

/// How many starts of a step failed in `session` since one was acknowledged.
#[must_use]
pub fn failed_starts(requests: &[Request], session: u32) -> usize {
    requests
        .iter()
        .rev()
        .filter(|request| request.session == session && request.channel == Channel::Start)
        .map_while(|request| request.ended.as_ref())
        .take_while(|ended| ended.how == How::Failed)
        .count()
}

/// What the host's records say of a request's own agent, by its id.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Seen {
    Nothing,
    Running(String),
    Ended(String),
    /// They can't tell, and why.
    Unread(String),
}

/// What became of the file that answers a request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Back {
    Nothing,
    Unrecorded,
    /// `record` took it.
    Read,
    /// `record` read it and refused it: it is no result.
    Refused,
}

/// How an open request stands.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Stands {
    /// The preparation was cut off.
    Unprepared,
    /// The host hasn't been given it.
    Ready,
    /// The host was given it and never said what became of it.
    Unconfirmed,
    Live,
    /// Its hand-back waits to be recorded.
    Returned,
    /// Its hand-back was read, and it hasn't ended.
    Leaving,
    /// Its hand-back was read, and it has ended.
    Done,
    /// It has ended with no hand-back, or with a refused one.
    NoResult,
    /// What may still act can't be told.
    Uncertain(String),
}

/// The file of a step's [`Operation`], in the step's directory.
pub const OPERATION_FILE: &str = "operation.json";

/// A command of a step that the session command started as a job, kept until
/// its result is recorded: it holds the step, and no agent's slot.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Operation {
    version: u32,
    /// The id of the session that started it.
    pub key: String,
    pub step: String,
    pub verb: String,
    pub job: String,
    pub started: i64,
}

impl Operation {
    #[must_use]
    pub fn new(key: &str, (step, verb, job): (&str, &str, &str), started: i64) -> Self {
        Self {
            version: VERSION,
            key: key.to_owned(),
            step: step.to_owned(),
            verb: verb.to_owned(),
            job: job.to_owned(),
            started,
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
        serde_json::to_string_pretty(self)
            .map(|text| text + "\n")
            .map_err(|error| error.to_string())
    }

    /// Its name, `<step>:<job>`.
    #[must_use]
    pub fn name(&self) -> String {
        format!("{}:{}", self.step, self.job)
    }
}

/// One line of the count: an action given to the host, or a request that woke
/// a model.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Turn {
    pub at: i64,
    /// `action`, or the role of the model that was woken.
    pub of: String,
    /// The kind of the action, or the reason of the request.
    pub what: String,
    pub name: String,
}

/// [`Turn::of`] for an action given to the host.
pub const ACTION: &str = "action";

impl Turn {
    #[must_use]
    pub fn line(&self) -> String {
        let Self { at, of, what, name } = self;
        format!("{}\t{of}\t{what}\t{name}\n", utc_seconds(*at))
    }
}

/// The counts of the turns in `text`: the actions given to the host by kind,
/// then each model's requests by reason.
///
/// # Errors
/// Names a damaged line: a count that leaves one out would be wrong.
pub fn counts(text: &str) -> Result<Vec<String>, String> {
    let mut found: BTreeMap<&str, BTreeMap<&str, usize>> = BTreeMap::new();
    for (at, line) in text.lines().enumerate() {
        let cells: Vec<&str> = line.split('\t').collect();
        let [_, of, what, _] = cells[..] else {
            return Err(format!("line {} is damaged", at + 1));
        };
        *found.entry(of).or_default().entry(what).or_default() += 1;
    }
    let actions = found.remove(ACTION);
    let models = found
        .into_iter()
        .map(|(role, by)| (format!("Requests of the {role}"), by));
    Ok(actions
        .map(|by| ("Actions given to the host".to_owned(), by))
        .into_iter()
        .chain(models)
        .map(|(title, by)| {
            let mut line = format!("{title}: {}", by.values().sum::<usize>());
            for (at, (what, count)) in by.iter().enumerate() {
                let _ = write!(line, "{}{what} {count}", if at == 0 { " (" } else { ", " });
            }
            line + ")"
        })
        .collect())
}

#[cfg(test)]
mod tests;
