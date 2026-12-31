//! One owner of a step from start to merge (#9829): what the step's requests
//! say of it, when it is lost, what is due to it, and how this host reaches it.

use super::requests::{Cause, Channel, Due, How, Request};

/// How the host reaches an owner that has nothing left to do.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    /// Its turn ends, and the host wakes it in its conversation.
    Wakes,
    /// The host can't: the owner stays in its turn and waits there.
    Waits,
}

impl Mode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wakes => "wakes",
            Self::Waits => "waits",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [Self::Wakes, Self::Waits]
            .into_iter()
            .find(|mode| mode.as_str() == text)
    }
}

/// What a step's requests say of its owner.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Owner<'a> {
    /// No start of one is acknowledged.
    None,
    /// The agent with this id has the step.
    Known(&'a str),
    /// Its conversation can't be gone on with, and why.
    Lost(String),
}

/// The owner of the step with `requests`, in the order they were made.
///
/// It is lost when the host couldn't wake it, when it ended without a result
/// twice in a row, and once a successor was asked for. Silence is no loss.
#[must_use]
pub fn owner(requests: &[Request]) -> Owner<'_> {
    let is_start = |request: &&Request| request.channel == Channel::Start;
    let acknowledged = |request: &Request| request.acknowledged.is_some();
    let Some(at) = requests
        .iter()
        .rposition(|request| is_start(&request) && acknowledged(request))
    else {
        return Owner::None;
    };
    let own = &requests[at..];
    if own.iter().skip(1).any(|request| is_start(&request)) {
        return Owner::Lost("a successor was asked for".to_owned());
    }
    let ends = || own.iter().filter_map(|request| request.ended.as_ref());
    if let Some(end) = ends().find(|end| end.how == How::Failed) {
        return Owner::Lost(format!("the host could not wake it: {}", end.why));
    }
    let newest = ends().rev().filter(|end| end.how != How::Withdrawn);
    let empty = newest.take(2).filter(|end| end.how == How::NoResult);
    if empty.count() == 2 {
        return Owner::Lost("it ended without a result twice".to_owned());
    }
    own[0].agent_id().map_or(Owner::None, Owner::Known)
}

/// What the last request left undone, for the next one to ask again.
#[must_use]
pub fn unanswered(requests: &[Request]) -> Vec<Due> {
    let last = requests.last().filter(|last| {
        let end = last.ended.as_ref();
        end.is_some_and(|end| end.how != How::Result)
    });
    last.map_or_else(Vec::new, |last| {
        let due = last.due.iter();
        // Why a successor started is no part of its work.
        due.filter(|due| due.cause != Cause::Stale)
            .cloned()
            .collect()
    })
}

/// `more` after what `due` has, each thing once.
pub fn join(due: &mut Vec<Due>, more: Vec<Due>) {
    for one in more {
        if !due.contains(&one) {
            due.push(one);
        }
    }
}

/// Whether `due` still counts for a step whose PRs are at `heads`: a red of
/// another head is history, and the run of the new head tells what is left.
#[must_use]
pub fn still_counts(due: &Due, heads: &[String]) -> bool {
    let head = due.head.as_ref().filter(|_| due.cause == Cause::Red);
    head.is_none_or(|head| heads.is_empty() || heads.contains(head))
}

/// The name of the file that holds something due, `number` its own: free, or
/// taken by a request.
#[must_use]
pub fn owed_file(number: u32, taken_by: Option<u32>) -> String {
    taken_by.map_or_else(
        || format!("owed-{number}.json"),
        |request| format!("owed-{number}.{request}.json"),
    )
}

/// The number and the request, if one took it, of the file `name`.
#[must_use]
pub fn owed_of(name: &str) -> Option<(u32, Option<u32>)> {
    let name = name.strip_prefix("owed-")?.strip_suffix(".json")?;
    match name.split_once('.') {
        None => Some((name.parse().ok()?, None)),
        Some((number, request)) => Some((number.parse().ok()?, Some(request.parse().ok()?))),
    }
}

#[cfg(test)]
mod tests;
