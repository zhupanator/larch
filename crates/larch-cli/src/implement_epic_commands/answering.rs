//! The outstanding action that a hand-back answers (#9740). Under protocol 3 a
//! hand-back names its request: only the newest request of a step takes a
//! result, and only one. A late attempt's file settles nothing of its
//! replacement's work; its spending counts by its transcript all the same.

use super::{Run, advancing, session_requests::requests_of, write_atomic};
use larch_core::{
    implement_epic::{
        handback::{recording::digest, short},
        protocol,
        requests::Request,
    },
    read_optional_text,
};
use std::{fmt::Write as _, path::Path};

/// The step's file with a line for each request or operation recorded: its name,
/// the digest of its hand-back, when, and the run that recorded it, in
/// tab-separated cells. The last line is the newest.
const SETTLED: &str = "settled-request";

/// How the hand-back in a step's directory stands to the step's requests.
pub(super) enum Answers {
    /// The outstanding request.
    Open,
    /// A request that is recorded, with this very hand-back.
    Again,
    /// A request that is recorded with another result: why it changes nothing.
    Changed(String),
    /// Another request than the outstanding one: why it changes nothing.
    Late(String),
}

/// The requests recorded in `dir`, each with the digest of its hand-back.
/// Without those that another run recorded which ended before a checkpoint kept
/// that: the epic's state doesn't have them, and they have to be recorded again.
fn settled(run: &Run, dir: &Path) -> Result<Vec<(String, String)>, String> {
    let text = read_optional_text(&dir.join(SETTLED))?.unwrap_or_default();
    let kept = |line: &str| {
        let cells: Vec<&str> = line.split('\t').collect();
        let [request, digest, when, by] = cells[..] else {
            return None;
        };
        let saved = Path::new(by) == run.dir
            || when
                .parse::<jiff::Timestamp>()
                .ok()
                .zip(super::recording::modified(&Path::new(by).join("checkpointed")).ok())
                .is_some_and(|(recorded, saved)| saved >= recorded);
        saved.then(|| (request.to_owned(), digest.to_owned()))
    };
    Ok(text.lines().filter_map(kept).collect())
}

/// The request whose result is the last one that this run's state has.
///
/// # Errors
/// Names the file when it can't be read.
pub(super) fn settled_request(run: &Run, dir: &Path) -> Result<Option<String>, String> {
    Ok(settled(run, dir)?.pop().map(|(request, _)| request))
}

/// How the hand-back `text` of the step directory `dir` stands. Under an earlier
/// protocol, which names no request, it answers the open one.
///
/// # Errors
/// A hand-back out of form, or a file that can't be read.
pub(super) fn answers(run: &Run, dir: &Path, text: &str) -> Result<Answers, String> {
    if !protocol::names_requests(run.protocol()?) {
        return Ok(Answers::Open);
    }
    let (request, _) = short::body(text)?;
    let known = settled(run, dir)?;
    if let Some((_, kept)) = known
        .into_iter()
        .rfind(|(recorded, _)| *recorded == request)
    {
        return Ok(if kept == digest(text.as_bytes()) {
            Answers::Again
        } else {
            Answers::Changed(format!(
                "request {request} has its result already, and this is another: nothing changed"
            ))
        });
    }
    if request.contains(':') {
        return Ok(if advancing::wrote(dir, text)? {
            Answers::Open
        } else {
            Answers::Late(format!(
                "it answers the operation {request}, and the step's last one didn't write it: nothing changed"
            ))
        });
    }
    let requests = requests_of(dir)?;
    Ok(match requests.last().map(Request::name) {
        Some(name) if name == request => Answers::Open,
        Some(name) => Answers::Late(format!(
            "it answers request {request}, and {name} is outstanding: nothing changed"
        )),
        None => Answers::Late(format!(
            "it answers request {request}, and the step has none: nothing changed"
        )),
    })
}

/// The request that was asked after the one which the recorded hand-back `text` in
/// `dir` answers. `None` while that is the newest.
///
/// # Errors
/// A hand-back out of form, or requests that can't be read.
pub(super) fn followed_by(dir: &Path, text: &str) -> Result<Option<String>, String> {
    let (request, _) = short::body(text)?;
    let last = requests_of(dir)?.last().map(Request::name);
    Ok(last.filter(|last| *last != request))
}

/// Whether the hand-back `bytes` in `dir` answers a request that has its result,
/// or that another followed: nothing is left to record of it.
///
/// # Errors
/// Names a file of the step that can't be read.
pub(super) fn is_spent(run: &Run, dir: &Path, bytes: &[u8]) -> Result<bool, String> {
    if !protocol::names_requests(run.protocol()?) {
        return Ok(false);
    }
    // One out of form is refused by its record.
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Ok(false);
    };
    if short::body(text).is_err() {
        return Ok(false);
    }
    Ok(!matches!(answers(run, dir, text)?, Answers::Open))
}

/// Whether the hand-back `text` names another request than `request`: it is a
/// late one, and says nothing of that.
///
/// # Errors
/// Names the run's protocol when it can't be read.
pub(super) fn is_of_another(run: &Run, request: &Request, text: &str) -> Result<bool, String> {
    Ok(protocol::names_requests(run.protocol()?)
        && short::body(text).is_ok_and(|(name, _)| name != request.name()))
}

/// Check the frame of the short hand-back `text`.
///
/// # Errors
/// As [`short::body`].
pub(super) fn in_form(text: &str) -> Result<(), String> {
    short::body(text).map(drop)
}

/// Keep that the hand-back `text` in `dir` was recorded whole.
///
/// # Errors
/// Names a file that can't be read or written.
pub(super) fn settle(run: &Run, dir: &Path, text: &str) -> Result<(), String> {
    if !protocol::names_requests(run.protocol()?) {
        return Ok(());
    }
    let (request, _) = short::body(text)?;
    let path = dir.join(SETTLED);
    // One recorded again is the newest once more.
    let mut kept = String::new();
    for line in read_optional_text(&path)?.unwrap_or_default().lines() {
        if line.split('\t').next() != Some(&request) {
            let _ = writeln!(kept, "{line}");
        }
    }
    let _ = writeln!(
        kept,
        "{request}\t{}\t{}\t{}",
        digest(text.as_bytes()),
        jiff::Timestamp::now(),
        run.dir.display()
    );
    write_atomic(&path, &kept)
}
