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
use std::path::Path;

/// The step's file with the request recorded last: its name, the digest of its
/// hand-back, when, and the run that recorded it, in tab-separated cells.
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
/// None when another run recorded it and ended before a checkpoint kept that:
/// the epic's state doesn't have it, and it has to be recorded again.
fn settled(run: &Run, dir: &Path) -> Result<Option<(String, String)>, String> {
    let text = read_optional_text(&dir.join(SETTLED))?.unwrap_or_default();
    let cells: Vec<&str> = text.trim_end().split('\t').collect();
    let [request, digest, when, by] = cells[..] else {
        return Ok(None);
    };
    let kept = Path::new(by) == run.dir
        || when
            .parse::<jiff::Timestamp>()
            .ok()
            .zip(super::recording::modified(&Path::new(by).join("checkpointed")).ok())
            .is_some_and(|(recorded, saved)| saved >= recorded);
    Ok(kept.then(|| (request.to_owned(), digest.to_owned())))
}

/// The request whose result is the last one that this run's state has.
///
/// # Errors
/// Names the file when it can't be read.
pub(super) fn settled_request(run: &Run, dir: &Path) -> Result<Option<String>, String> {
    Ok(settled(run, dir)?.map(|(request, _)| request))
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
    if let Some((_, kept)) = settled(run, dir)?.filter(|(recorded, _)| *recorded == request) {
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

/// Keep that the hand-back `text` in `dir` was recorded whole.
///
/// # Errors
/// Names a file that can't be read or written.
pub(super) fn settle(run: &Run, dir: &Path, text: &str) -> Result<(), String> {
    if !protocol::names_requests(run.protocol()?) {
        return Ok(());
    }
    let (request, _) = short::body(text)?;
    let line = format!(
        "{request}\t{}\t{}\t{}\n",
        digest(text.as_bytes()),
        jiff::Timestamp::now(),
        run.dir.display()
    );
    write_atomic(&dir.join(SETTLED), &line)
}
