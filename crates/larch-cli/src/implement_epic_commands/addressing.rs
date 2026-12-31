//! `agent-id`: the id by which `SendMessage` reaches an agent at work, read
//! from the host's own records (#10081). It takes no description, and the id
//! that the Agent call returned may be gone from its starter's context.

use super::{
    AgentIdArgs, Outcome, Run, Verb,
    bindings::read_binding,
    ledger::ledger,
    origins::need_two,
    watching::{
        AgentEnd, SessionAgent, agents_of_session, check_transcript, driver_transcript,
        find_transcripts, session_dir_of,
    },
};
use larch_core::implement_epic::cost::{agent_id, owner_step};
use std::path::Path;

pub fn agent_id_of(args: &AgentIdArgs) -> Verb {
    let line = match (&args.run, &args.step, &args.dir) {
        (Some(run), Some(step), None) => {
            let run = Run::open(run)?;
            run.protocol()?;
            let wanted = format!("{step} own");
            let dir = find_transcripts(&run, args.transcripts.as_deref())?;
            let agents = agents_of_session(&dir, run.session().0)?;
            at_work(&agents, &wanted, |description| {
                owner_step(description) == Some(step.as_str())
            })?
        }
        (None, None, Some(dir)) => {
            need_two("agent-id", dir)?;
            let session = ledger(dir)?
                .last()
                .filter(|last| last.verdict == "-")
                .map(|last| last.session)
                .ok_or("no session is under way: send nothing")?;
            let host = match &args.transcripts {
                Some(dir) => dir.clone(),
                None => session_dir_of(&driver_transcript(None)?),
            };
            let wanted = format!("session {session}");
            let agents = agents_of_session(&host, session)?;
            at_work(&agents, &wanted, |description| description == wanted)?
        }
        _ => return Err("give --run and --step, or --loop alone".to_owned()),
    };
    Ok(Outcome::ok(vec![line]))
}

/// The newest agent whose description `is` takes and which the session agent
/// started, or is.
fn newest(agents: &[SessionAgent], is: impl Fn(&str) -> bool) -> Option<&SessionAgent> {
    agents
        .iter()
        .filter(|agent| agent.chain.len() == 1 && is(&agent.chain[0]))
        .max_by_key(|agent| agent.started)
}

/// Why the agent of session `session`, whose key is `key`, may still work
/// (#10624), by the records of the conversation that started it: they show it
/// at work, or can't tell. None when they show its end.
pub(super) fn may_work(session: u32, key: &str, epic: &str) -> Option<String> {
    let unread = |why: &str| Some(format!("whether its agent has ended can't be told: {why}"));
    let agents = read_binding(key, epic)
        .and_then(|binding| binding.ok_or_else(|| "no binding names its transcript".to_owned()))
        .and_then(|binding| check_transcript(Path::new(&binding.transcript)))
        .and_then(|transcript| agents_of_session(&session_dir_of(&transcript), session));
    let agents = match agents {
        Ok(agents) => agents,
        Err(why) => return unread(&why),
    };
    let wanted = format!("session {session}");
    let Some(agent) = newest(&agents, |description| description == wanted) else {
        return unread("its conversation shows no such agent");
    };
    match &agent.end {
        AgentEnd::Running => Some(format!("its agent {} has not ended", agent.id())),
        AgentEnd::Ended => None,
        AgentEnd::Unread(why) => unread(why),
    }
}

/// `agent <id> <description>` of the newest agent whose description `is`
/// takes and which the session agent started, or is. One whose end can't be
/// told is given too: a late owner is often a quiet one.
fn at_work(
    agents: &[SessionAgent],
    wanted: &str,
    is: impl Fn(&str) -> bool,
) -> Result<String, String> {
    let newest = newest(agents, is)
        .ok_or_else(|| format!("no agent described `{wanted}` in this session"))?;
    let description = &newest.chain[0];
    match newest.end {
        AgentEnd::Ended => Err(format!(
            "`{description}` has ended: send it nothing, since a message would resume it"
        )),
        AgentEnd::Running | AgentEnd::Unread(_) => {
            Ok(format!("agent {} {description}", agent_id(&newest.stem)))
        }
    }
}
