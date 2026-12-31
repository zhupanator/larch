//! What the host's own agents of protocol 3 are launched with, and what they
//! were seen to run on (#9558).
//!
//! `panel.tsv` assigns each role. A host may run another version than it was
//! asked for, and the loop driver runs before larch does. So the model that the
//! host records for each is compared with the assigned one, once a call of the
//! session command, and a difference is told.

use super::{
    Run,
    session_requests::requests_of,
    watching::{SessionAgent, agent_by_id, agents_of_session, session_dir_of},
};
use larch_core::{
    implement_epic::{brief, protocol},
    review_engine::panel::{HostRole, Panel},
};
use serde_json::Value;
use std::{
    fmt::Write as _,
    fs::File,
    io::{Read as _, Seek as _, SeekFrom},
    path::Path,
};

/// The run's file: `role`, agent, assigned model and the one seen, one
/// tab-separated line for each that was seen.
pub(super) const OBSERVED: &str = "observed-models.tsv";

/// How much of a transcript's end is read: its last answers are there.
const TAIL: u64 = 256 * 1024;

/// The arguments of the launch of `role` under `own` protocol, as lines;
/// `None` where the role has no assignment of its own.
///
/// # Errors
/// Names the fault of the shipped table.
fn launch_lines(own: u8, role: brief::Role) -> Result<Option<Vec<String>>, String> {
    let role = match role {
        brief::Role::Session => HostRole::Session,
        brief::Role::Owner => HostRole::Owner,
        brief::Role::Skill => HostRole::Skill,
        _ => return Ok(None),
    };
    if !protocol::names_reviewers(own) {
        return Ok(None);
    }
    Ok(Some(Panel::shipped()?.hosted(role)?.launch_lines()))
}

/// Add the arguments of the launch of `role` to `lines`, which `brief` prints.
///
/// # Errors
/// As [`launch_lines`].
pub(super) fn add_launch(
    own: u8,
    role: brief::Role,
    lines: &mut Vec<String>,
) -> Result<(), String> {
    if let Some(assigned) = launch_lines(own, role)? {
        lines.retain(|line| !line.starts_with("model "));
        lines.extend(assigned);
    } else {
        lines.extend(super::steps::launch_lines(role));
    }
    Ok(())
}

/// The description of the session `number` and what it is launched with, in the form
/// of `loop-start`: the description alone under protocol 2.
///
/// # Errors
/// As [`launch_lines`].
pub(super) fn session_lines(own: u8, number: u32) -> Result<Vec<String>, String> {
    let mut lines = vec![format!("description\tsession {number}")];
    let launch = launch_lines(own, brief::Role::Session)?.unwrap_or_default();
    lines.extend(launch.iter().map(|line| line.replacen(' ', "\t", 1)));
    Ok(lines)
}

/// The model of the last answer that the transcript at `path` ends with; `None`
/// where its end has none.
fn last_model(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(size.saturating_sub(TAIL))).ok()?;
    let mut bytes = Vec::new();
    file.take(TAIL).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    text.lines().rev().find_map(|line| {
        let entry: Value = serde_json::from_str(line).ok()?;
        let model = (entry["type"] == "assistant")
            .then(|| entry["message"]["model"].as_str())
            .flatten()?;
        // The host's own words for an answer that no model gave.
        (!model.starts_with('<')).then(|| model.to_owned())
    })
}

/// Keep what each agent of `run` runs on, and give a line for each that is
/// newly seen on another model than its role's.
///
/// What can't be read is no difference: it is looked for again at the next call.
///
/// # Errors
/// Names the shipped table's fault, or the run's file.
pub(super) fn observe(run: &Run) -> Result<Vec<String>, String> {
    let Ok(transcript) = super::watching::run_transcript(run) else {
        return Ok(Vec::new());
    };
    let panel = Panel::shipped()?;
    let dir = session_dir_of(&transcript);
    let of = |agent: &SessionAgent| {
        last_model(&dir.join("subagents").join(format!("{}.jsonl", agent.stem)))
    };
    let mut seen = vec![(
        HostRole::LoopDriver,
        "-".to_owned(),
        last_model(&transcript),
    )];
    let (session, _) = run.session();
    let own = format!("session {session}");
    let agents = agents_of_session(&dir, session).unwrap_or_default();
    let agents = agents
        .iter()
        .filter(|agent| agent.chain.first() == Some(&own));
    seen.extend(agents.map(|agent| (HostRole::Session, agent.id().to_owned(), of(agent))));
    for step in &run.table()?.steps {
        let asked = requests_of(&run.dir.join("steps").join(&step.name)).unwrap_or_default();
        let last = asked.last().and_then(|request| {
            let id = request.agent_id()?.to_owned();
            let skill = request.role == super::session_requests::SKILL;
            let role = if skill {
                HostRole::Skill
            } else {
                HostRole::Owner
            };
            Some((role, id))
        });
        if let Some((role, id)) = last
            && let Ok(Some(agent)) = agent_by_id(&dir, &id)
        {
            seen.push((role, id, of(&agent)));
        }
    }
    let mut kept = run.read_kept(OBSERVED)?;
    let mut told = Vec::new();
    for (role, agent, model) in seen {
        let Some(model) = model.filter(|model| !model.contains(['\t', '\n'])) else {
            continue;
        };
        let hosted = panel.hosted(role)?;
        let line = format!("{}\t{agent}\t{}\t{model}", role.id(), hosted.setup.model);
        if kept.lines().any(|had| had == line) {
            continue;
        }
        let _ = writeln!(kept, "{line}");
        if !hosted.runs_on(&model) {
            told.push(difference(&line));
        }
    }
    if !kept.is_empty() {
        run.write(OBSERVED, &kept)?;
    }
    Ok(told)
}

/// Every difference that `run` has on record, for its hand-back.
///
/// # Errors
/// Names the run's file, or the shipped table's fault.
pub(super) fn differences(run: &Run) -> Result<Vec<String>, String> {
    let panel = Panel::shipped()?;
    let kept = run.read_kept(OBSERVED)?;
    let other = kept.lines().filter(|line| {
        let cells: Vec<&str> = line.split('\t').collect();
        let role = HostRole::ALL.iter().find(|role| role.id() == cells[0]);
        let hosted = role.and_then(|role| panel.hosted(*role).ok());
        hosted
            .zip(cells.get(3))
            .is_some_and(|(hosted, seen)| !hosted.runs_on(seen))
    });
    Ok(other.map(difference).collect())
}

fn difference(line: &str) -> String {
    let cells: Vec<&str> = line.split('\t').collect();
    let cell = |at: usize| cells.get(at).copied().unwrap_or("-");
    let agent = match cell(1) {
        "-" => String::new(),
        agent => format!(" {agent}"),
    };
    format!(
        "model {}{agent} runs on {}, not on {}, which it is assigned",
        cell(0),
        cell(3),
        cell(2)
    )
}
