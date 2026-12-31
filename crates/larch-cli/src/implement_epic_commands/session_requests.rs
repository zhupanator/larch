//! The files of the session command (#9739): each step's requests and its one
//! operation, what the host's records say of a request's agent, and the count
//! of what each model was woken for.

use super::{
    Run,
    binding::Pace,
    ledger::{RUN_TSV, read_pairs},
    recovering,
    watching::{AgentEnd, SessionAgent, mtime},
    write_atomic,
};
use larch_core::{
    implement_epic::{
        protocol,
        requests::{Back, OPERATION_FILE, Operation, Request, Seen, Turn, counts},
        table::one_line,
    },
    read_optional_text,
};
use std::{
    collections::BTreeSet,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
};

/// What each model was woken for, a line each: in the loop's directory, so that
/// it covers every session, or in the run's own when it has no loop.
const TURNS: &str = "turns.tsv";

fn unread(path: &Path, why: &dyn std::fmt::Display) -> String {
    format!("{}: {why}", path.display())
}

/// The requests of the step directory `dir`, in the order they were made.
///
/// # Errors
/// Names a directory or a request that can't be read.
pub(super) fn requests_of(dir: &Path) -> Result<Vec<Request>, String> {
    let names = match super::all_file_names(dir) {
        Ok(names) => names,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(unread(dir, &error)),
    };
    let mut numbers: Vec<u32> = names
        .iter()
        .filter_map(|name| Request::number_of(name))
        .collect();
    numbers.sort_unstable();
    numbers
        .into_iter()
        .map(|number| {
            let path = dir.join(Request::file(number));
            let text = read_optional_text(&path)?.ok_or_else(|| unread(&path, &"it is gone"))?;
            Request::parse(&text).map_err(|why| unread(&path, &why))
        })
        .collect()
}

pub(super) fn save(dir: &Path, request: &Request) -> Result<(), String> {
    write_atomic(&dir.join(Request::file(request.number)), &request.render()?)
}

/// The operation of the step directory `dir` whose result isn't recorded yet.
///
/// # Errors
/// Names one that can't be read.
pub(super) fn operation_of(dir: &Path) -> Result<Option<Operation>, String> {
    let path = dir.join(OPERATION_FILE);
    read_optional_text(&path)?
        .map(|text| Operation::parse(&text).map_err(|why| unread(&path, &why)))
        .transpose()
}

pub(super) fn save_operation(dir: &Path, operation: &Operation) -> Result<(), String> {
    write_atomic(&dir.join(OPERATION_FILE), &operation.render()?)
}

/// What the host's records say, read once for one look at every step.
pub(super) struct Evidence {
    key: String,
    own: Result<Vec<SessionAgent>, String>,
    /// The steps on which something of an earlier session may still act.
    held: BTreeSet<String>,
}

impl Evidence {
    /// # Errors
    /// Names a file of an earlier session that can't be read.
    pub(super) fn read(run: &Run) -> Result<Self, String> {
        Ok(Self {
            key: run.session().1,
            own: recovering::own_agents(run),
            held: recovering::held(run)?.0,
        })
    }

    /// Whether this session made `request`.
    pub(super) fn is_own(&self, request: &Request) -> bool {
        request.key == self.key
    }

    pub(super) fn holds(&self, step: &str) -> bool {
        self.held.contains(step)
    }

    /// What is known of the agent of `request`: by its id, or without one by
    /// its description and a start since the request was given. An agent of an
    /// earlier session has ended once nothing of that session holds the step.
    pub(super) fn seen(&self, request: &Request) -> Seen {
        if !self.is_own(request) {
            return if self.holds(&request.step) {
                Seen::Unread("its session broke off, and it may still act".to_owned())
            } else {
                Seen::Ended(request.agent_id().unwrap_or("-").to_owned())
            };
        }
        let agents = match &self.own {
            Ok(agents) => agents,
            Err(why) => return Seen::Unread(one_line(why)),
        };
        let found = agents.iter().find(|agent| {
            let id = agent.stem.strip_prefix("agent-").unwrap_or(&agent.stem);
            request.agent_id().map_or_else(
                || {
                    let named = request.launch.as_ref().map(|launch| &launch.description);
                    let since = agent.started.zip(request.given);
                    named == agent.chain.first()
                        && since.is_some_and(|(started, given)| started.as_second() >= given)
                },
                |known| known == id,
            )
        });
        let Some(agent) = found else {
            return Seen::Nothing;
        };
        let id = agent.stem.strip_prefix("agent-").unwrap_or(&agent.stem);
        match &agent.end {
            AgentEnd::Ended => Seen::Ended(id.to_owned()),
            AgentEnd::Running => Seen::Running(id.to_owned()),
            AgentEnd::Unread(why) => Seen::Unread(why.clone()),
        }
    }
}

/// What became of the answer to `request`: a file written before the request
/// was given is another's.
///
/// # Errors
/// Names a hand-back that can't be read.
pub(super) fn back(run: &Run, dir: &Path, request: &Request) -> Result<Back, String> {
    let written = mtime(&dir.join(&request.expects));
    let own = written
        .zip(request.given)
        .is_some_and(|(written, given)| written >= given);
    if !own {
        return Ok(Back::Nothing);
    }
    Ok(if super::carrying::was_read(run, &request.step)? {
        Back::Read
    } else {
        Back::Unrecorded
    })
}

fn turns_file(run: &Run) -> PathBuf {
    read_pairs(&run.dir.join(RUN_TSV))
        .get("loop")
        .map_or_else(|| run.dir.clone(), PathBuf::from)
        .join(TURNS)
}

/// Count one turn: an action given to the host, or a request of a model.
///
/// # Errors
/// Names a file that can't be written.
pub(super) fn count(
    run: &Run,
    pace: &Pace,
    (of, what, name): (&str, &str, &str),
) -> Result<(), String> {
    let path = turns_file(run);
    let turn = Turn {
        at: pace.now(),
        of: of.to_owned(),
        what: what.to_owned(),
        name: name.to_owned(),
    };
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut file| file.write_all(turn.line().as_bytes()))
        .map_err(|error| unread(&path, &error))
}

/// `summary` with the counts by role after it, under a protocol whose
/// session command keeps them.
///
/// # Errors
/// Names a count that can't be read.
pub(super) fn reported(run: &Run, summary: String) -> Result<String, String> {
    if !protocol::drives_session(run.protocol()?) {
        return Ok(summary);
    }
    let path = turns_file(run);
    let Some(text) = read_optional_text(&path)? else {
        return Ok(summary);
    };
    let lines = counts(&text).map_err(|why| unread(&path, &why))?;
    Ok(format!("{}\n\n{}", summary.trim_end(), lines.join("\n")))
}
