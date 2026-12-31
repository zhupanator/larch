//! The outstanding action that a hand-back answers (#9740). Under protocol 3 a
//! hand-back names its request: only the newest request of a step takes a
//! result, and only one. A late attempt's file settles nothing of its
//! replacement's work; its spending counts by its transcript all the same.

use super::{Run, session_requests::requests_of, write_atomic};
use larch_core::{
    implement_epic::{
        handback::{recording::digest, short},
        protocol,
        requests::Request,
    },
    read_optional_text,
};
use std::path::Path;

/// The step's file with the request recorded last, and the digest of its
/// hand-back.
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

/// The request that was recorded last in `dir`, and the digest of its hand-back.
fn settled(dir: &Path) -> Result<Option<(String, String)>, String> {
    let text = read_optional_text(&dir.join(SETTLED))?.unwrap_or_default();
    Ok(text
        .trim_end()
        .split_once('\t')
        .map(|(request, digest)| (request.to_owned(), digest.to_owned())))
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
    if let Some((_, kept)) = settled(dir)?.filter(|(recorded, _)| *recorded == request) {
        return Ok(if kept == digest(text.as_bytes()) {
            Answers::Again
        } else {
            Answers::Changed(format!(
                "request {request} has its result already, and this is another: nothing changed"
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

/// Keep that the hand-back `text` in `dir` was recorded whole.
///
/// # Errors
/// Names a file that can't be read or written.
pub(super) fn settle(run: &Run, dir: &Path, text: &str) -> Result<(), String> {
    if !protocol::names_requests(run.protocol()?) {
        return Ok(());
    }
    let (request, _) = short::body(text)?;
    let line = format!("{request}\t{}\n", digest(text.as_bytes()));
    write_atomic(&dir.join(SETTLED), &line)
}
