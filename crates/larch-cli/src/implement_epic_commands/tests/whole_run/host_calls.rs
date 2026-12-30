//! What a scripted owner and session ask of their host (#9797): each larch
//! command in the foreground, each launch of a job or an agent, each message
//! to an agent, each bounded wait, each read of a job's output and each round
//! file written by hand, by who made it and what it was for. One invocation
//! counts once, however much the command behind it does. Reviewer CLI calls,
//! git and the owner's judgments are no host calls and are not in the list.
use std::{
    collections::BTreeMap,
    fmt::{self, Write as _},
};

/// Who made a call.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Caller {
    Driver,
    Session,
    Owner,
}

/// What a call was for.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Operation {
    Preparation,
    Dispatch,
    Collection,
    Recording,
    /// Any call made only because something was cut off.
    Recovery,
}

/// The form a call took at the host.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Form {
    Command,
    Launch,
    /// A message to an agent under way.
    Message,
    Wait,
    /// The read of an ended job's output, in a call of its own.
    Read,
    /// A round file or hand-back the caller writes itself.
    File,
}

/// One kind of call; the same one made twice counts twice.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct HostCall {
    pub caller: Caller,
    pub operation: Operation,
    pub form: Form,
    pub what: String,
}

impl fmt::Display for HostCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let words = format!("{:?} {:?} {:?}", self.caller, self.operation, self.form);
        write!(f, "{} {}", words.to_lowercase(), self.what)
    }
}

/// The wait schedule: each command the briefs run as a job, and the bounded
/// waits of 150 s it is given in every scripted run. The numbers are fixed,
/// not measured, so two sides of a comparison wait alike.
const JOBS: [(&str, usize); 14] = [
    // The waits of its `ci-wait` and its `review-first`, each one `watch`.
    ("advance", 18),
    ("clone", 2),
    ("ci-wait", 10),
    ("review-panel", 4),
    // Its own job makes two reviewers' clones, then runs the panel.
    ("review-first", 8),
    ("review-cli", 4),
    ("land", 3),
    ("clean", 1),
    ("checkpoint", 1),
    ("record", 1),
    ("land-record", 1),
    ("post-merge", 10),
    ("reformat-do", 1),
    ("reformat-check", 1),
];

/// Whether the briefs run `verb` as a job.
pub fn is_job(verb: &str) -> bool {
    JOBS.iter().any(|(job, _)| *job == verb)
}

/// What `verb` is for. A verb the comparison's cases do not call has no row
/// yet: a case that starts to call one gives it its operation here.
fn operation(verb: &str) -> Operation {
    match verb {
        "loop-start" | "start-run" | "next" | "step" | "deadline" | "brief" | "clone" | "panel"
        | "round-review" | "round" | "view" | "context" | "checks plan" | "waiting-check" => {
            Operation::Preparation
        }
        "checks run" | "shell check" | "ci-wait" | "review-first" | "review-panel"
        | "review-cli" | "land" | "advance" => Operation::Dispatch,
        "checks show" | "watch" | "wait" | "settle" | "check-worker" | "checks merge"
        | "post-merge" => Operation::Collection,
        "checkpoint" | "record" | "log" | "round-post" | "round-count" | "clean" | "transfer"
        | "land-record" | "settle-merged" | "loop-answer" => Operation::Recording,
        _ => panic!("`{verb}` has no operation in host_calls.rs"),
    }
}

/// The host calls one use of `verb` takes `caller`.
pub fn of_verb(caller: Caller, verb: &str) -> Vec<HostCall> {
    let call = |operation, form| HostCall {
        caller,
        operation,
        form,
        what: verb.to_owned(),
    };
    if matches!(verb, "watch" | "wait") {
        return vec![call(Operation::Collection, Form::Wait)];
    }
    // It starts its job itself, whose waits [`waits_of`] gives.
    if verb == "review-first" {
        return vec![call(operation(verb), Form::Command)];
    }
    let Some((_, waits)) = JOBS.iter().find(|(job, _)| *job == verb) else {
        return vec![call(operation(verb), Form::Command)];
    };
    let mut calls = vec![call(operation(verb), Form::Launch)];
    calls.extend(vec![call(Operation::Collection, Form::Wait); *waits]);
    // `watch` says how an `advance` ended.
    if verb != "advance" {
        calls.push(call(Operation::Collection, Form::Read));
    }
    calls
}

/// The host calls of a job of `verb` that was cut off after `waits` waits:
/// its output is never read.
pub fn cut_off(caller: Caller, verb: &str, waits: usize) -> Vec<HostCall> {
    let mut calls = of_verb(caller, verb);
    calls.truncate(1 + waits);
    calls
}

/// The waits of the job that `verb` started itself: all that its schedule
/// has, or the first `most` of a job that was cut off.
pub fn waits_of(caller: Caller, verb: &str, most: usize) -> Vec<HostCall> {
    let (_, waits) = JOBS.iter().find(|(job, _)| *job == verb).expect("a job");
    let wait = HostCall {
        caller,
        operation: Operation::Collection,
        form: Form::Wait,
        what: verb.to_owned(),
    };
    vec![wait; most.min(*waits)]
}

/// How often each call was made.
pub type Tally = BTreeMap<HostCall, usize>;

pub fn tally(calls: &[HostCall]) -> Tally {
    let mut tally = Tally::new();
    for call in calls {
        *tally.entry(call.clone()).or_default() += 1;
    }
    tally
}

/// One `<times> <caller> <operation> <form> <what>` line for each call.
pub fn table(tally: &Tally) -> String {
    tally
        .iter()
        .fold(String::new(), |mut table, (call, times)| {
            let _ = writeln!(table, "{times} {call}");
            table
        })
}

/// The calls `after` adds to `before` and those it saves, `+` and `-`.
pub fn difference(before: &Tally, after: &Tally) -> Vec<String> {
    let mut all = before.clone();
    all.extend(after.clone());
    all.keys()
        .filter_map(|call| {
            let count = |tally: &Tally| tally.get(call).copied().unwrap_or_default();
            let (old, new) = (count(before), count(after));
            match new.cmp(&old) {
                std::cmp::Ordering::Less => Some(format!("-{} {call}", old - new)),
                std::cmp::Ordering::Equal => None,
                std::cmp::Ordering::Greater => Some(format!("+{} {call}", new - old)),
            }
        })
        .collect()
}
