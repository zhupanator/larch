//! The files of the session command (#9739): each step's requests and its one
//! operation, what the host's records say of a request's agent, and the count
//! of what each model was woken for.

use super::{
    Run,
    answering::{Answers, answers, is_of_another},
    binding::Pace,
    epic_driver,
    ledger::{RUN_TSV, read_pairs},
    read_optional_file, recovering,
    red_main::loop_file,
    watching::{AgentEnd, SessionAgent, mtime},
    write_atomic,
};
use larch_core::{
    implement_epic::{
        brief::Role,
        grand_driver::{self, cycle_of},
        protocol,
        requests::{
            Back, Channel, How, OPERATION_FILE, Operation, Request, Seen, Turn, counts,
            failed_starts,
        },
        table::{StateTable, Step, StepState, one_line, project_of},
    },
    read_optional_text,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write as _,
    path::{Path, PathBuf},
};

/// What each model was woken for, a line each: in the loop's directory, so that
/// it covers every session, or in the run's own when it has no loop.
const TURNS: &str = "turns.tsv";

/// [`Request::role`] of a skill step's agent. An issue step's is its `owner`.
pub(super) const SKILL: &str = "skill";

/// What stands for a step in the requests that repair a red default branch. No
/// step has such a name.
pub(super) const RED: &str = "@red-main";

/// The run's directory of what repairs a red default branch.
pub(super) const RED_MAIN: &str = "red-main";

/// The directory of the requests that repair a red default branch.
pub(super) fn red_dir(run: &Run) -> PathBuf {
    run.dir.join(RED_MAIN)
}

/// The directory of the requests of `step`, which may be [`RED`] or the key of an
/// epic's driver.
pub(super) fn dir_of(run: &Run, step: &str) -> PathBuf {
    if step == RED {
        red_dir(run)
    } else if let Some(cycle) = cycle_of(step) {
        epic_driver::dir(run, cycle)
    } else {
        run.dir.join("steps").join(step)
    }
}

/// The project whose default branch `request` repairs, in small letters.
pub(super) fn red_project(request: &Request) -> String {
    let evidence = request.due.first().and_then(|due| due.evidence.first());
    evidence.map_or_else(String::new, |project| project.to_ascii_lowercase())
}

/// Stands for every project, where nobody knows which an agent repairs.
pub(super) const ANY_PROJECT: &str = "*";

/// The project, in small letters, whose red default branch `agent` repairs, by its
/// description. That of a step's agent may begin alike, but names no project.
pub(super) fn project_repaired(agent: &SessionAgent) -> Option<String> {
    let named = agent.chain.first()?.strip_prefix("red-main ")?;
    let project = named.split(' ').next()?;
    project.contains('/').then(|| project.to_ascii_lowercase())
}

/// The loop's file with the projects whose default branch was red at the first look of a
/// session that a person started, in small letters and one a line, until each is repaired.
pub(super) const RED_AT_START: &str = "red-main-at-start";

/// The steps of `table` whose project was red at the start of the run and is
/// repaired by an agent of this loop.
///
/// # Errors
/// A record of the repairs can't be read: nobody knows then what has to wait.
pub(super) fn repaired(run: &Run, table: &StateTable) -> Result<Vec<String>, String> {
    let requests = requests_of(&red_dir(run))?;
    let open = requests
        .iter()
        .filter(|request| request.is_open() && request.given.is_some());
    let first = read_optional_file(&loop_file(run, RED_AT_START))?;
    let projects = open.map(red_project);
    let projects = projects.chain(recovering::of_earlier(run)?.repairs.into_keys());
    let projects: Vec<String> = projects
        .filter(|project| first.lines().any(|own| own == project))
        .collect();
    let steps = table.steps.iter().filter(|step| of_any(step, &projects));
    Ok(steps.map(|step| step.name.clone()).collect())
}

/// Whether `step` is of one of `projects`, named in small letters.
pub(super) fn of_any(step: &Step, projects: &[String]) -> bool {
    let mut references = step.issue.iter().chain(&step.mr);
    references.any(|reference| {
        let project = project_of(reference).map(str::to_ascii_lowercase);
        project.is_some_and(|project| projects.contains(&project))
    })
}

fn unread(path: &Path, why: &dyn std::fmt::Display) -> String {
    format!("{}: {why}", path.display())
}

/// The requests of the step directory `dir`, in the order they were made.
///
/// # Errors
/// Names a directory or a request that can't be read.
pub(super) fn requests_of(dir: &Path) -> Result<Vec<Request>, String> {
    let numbers = numbers_of(dir)?;
    numbers
        .into_iter()
        .map(|at| read_request(dir, at))
        .collect()
}

/// The names in `dir`, none where it doesn't exist.
///
/// # Errors
/// Names a directory that can't be read.
pub(super) fn names_in(dir: &Path) -> Result<Vec<String>, String> {
    match super::all_file_names(dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        names => names.map_err(|error| unread(dir, &error)),
    }
}

/// The numbers of the requests of the step directory `dir`, in order.
fn numbers_of(dir: &Path) -> Result<Vec<u32>, String> {
    let names = names_in(dir)?;
    let mut numbers: Vec<u32> = names
        .iter()
        .filter_map(|name| Request::number_of(name))
        .collect();
    numbers.sort_unstable();
    Ok(numbers)
}

fn read_request(dir: &Path, number: u32) -> Result<Request, String> {
    let path = dir.join(Request::file(number));
    let text = read_optional_text(&path)?.ok_or_else(|| unread(&path, &"it is gone"))?;
    Request::parse(&text).map_err(|why| unread(&path, &why))
}

/// The newest request of the step directory `dir`.
///
/// # Errors
/// As [`requests_of`].
pub(super) fn last_request(dir: &Path) -> Result<Option<Request>, String> {
    let numbers = numbers_of(dir)?;
    let last = numbers.last();
    last.map(|last| read_request(dir, *last)).transpose()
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
    /// Those of them that count as ended.
    ended: BTreeSet<String>,
    earlier: recovering::Earlier,
}

impl Evidence {
    /// # Errors
    /// Names a file of an earlier session that can't be read.
    pub(super) fn read(run: &Run) -> Result<Self, String> {
        Ok(Self {
            key: run.session().1,
            own: recovering::own_agents(run),
            ended: recovering::counted_ended(run)?,
            earlier: recovering::of_earlier(run)?,
        })
    }

    /// Whether this session made `request`.
    pub(super) fn is_own(&self, request: &Request) -> bool {
        request.key == self.key
    }

    pub(super) fn holds(&self, step: &str) -> bool {
        self.earlier.steps.contains(step)
    }

    /// The steps that an agent or a job of an earlier session may still work on.
    pub(super) const fn left_at_work(&self) -> &BTreeMap<String, bool> {
        &self.earlier.at_work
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
        let agent = match self.agent(request) {
            Ok(Some(agent)) => agent,
            // After an hour of this it counts as ended, as one that fell silent does.
            Ok(None) => {
                return Seen::Unread("the host's records don't show its agent".to_owned());
            }
            Err(why) => return Seen::Unread(one_line(why)),
        };
        let id = agent.id();
        match &agent.end {
            AgentEnd::Ended => Seen::Ended(id.to_owned()),
            AgentEnd::Running => Seen::Running(id.to_owned()),
            AgentEnd::Unread(why) => Seen::Unread(why.clone()),
        }
    }

    /// The id of the agent that `request` of this session started, by the
    /// host's records, also when its end can't be told.
    pub(super) fn launched(&self, request: &Request) -> Option<String> {
        let agent = self.agent(request).ok()??;
        self.is_own(request).then(|| agent.id().to_owned())
    }

    /// The agents of this session that repair a red default branch and may
    /// still act: each project, in small letters, with the agent's id.
    pub(super) fn red_agents(&self) -> Vec<(String, String)> {
        let agents = self.own.iter().flatten();
        let live = agents.filter(|agent| {
            let is_counted = self.ended.contains(&format!("agent-{}", agent.id()));
            !matches!(agent.end, AgentEnd::Ended) && !is_counted
        });
        live.filter_map(|agent| Some((project_repaired(agent)?, agent.id().to_owned())))
            .collect()
    }

    /// The projects, or [`ANY_PROJECT`], that an agent of an earlier session may still
    /// repair, each with whether it is surely at work.
    pub(super) const fn repaired_before(&self) -> &BTreeMap<String, bool> {
        &self.earlier.repairs
    }

    fn agent(&self, request: &Request) -> Result<Option<&SessionAgent>, &String> {
        let agents = self.own.as_ref()?;
        Ok(agents.iter().find(|agent| {
            request.agent_id().map_or_else(
                || {
                    let named = request.launch.as_ref().map(|launch| &launch.description);
                    let since = agent.started.zip(request.given);
                    named == agent.chain.first()
                        && since.is_some_and(|(started, given)| started.as_second() >= given)
                },
                |known| agent.is(known) && has_begun(request, agent),
            )
        }))
    }
}

/// Whether `agent` shows that it works on `request`, or did. A woken one still
/// has the end of its turn before on record until the host writes it anew.
fn has_begun(request: &Request, agent: &SessionAgent) -> bool {
    request.channel != Channel::Wake
        || !matches!(agent.end, AgentEnd::Ended)
        || agent.changed > request.given
}

/// What became of the answer to `request`: a file written before the request
/// was given is another's.
///
/// # Errors
/// Names a hand-back that can't be read.
pub(super) fn back(run: &Run, dir: &Path, request: &Request) -> Result<Back, String> {
    if cycle_of(&request.step).is_some() {
        return epic_driver::back(run, dir, request);
    }
    let written = mtime(&dir.join(&request.expects));
    let own = written
        .zip(request.given)
        .is_some_and(|(written, given)| written >= given);
    if !own {
        return Ok(Back::Nothing);
    }
    // Written meanwhile by an agent that this request replaced, or changed
    // after it was recorded.
    let text = read_optional_text(&dir.join(&request.expects))?.unwrap_or_default();
    if is_of_another(run, request, &text)? {
        return Ok(Back::Nothing);
    }
    match answers(run, dir, &text) {
        Ok(Answers::Late(_)) => return Ok(Back::Nothing),
        Ok(Answers::Again | Answers::Changed(_)) => return Ok(Back::Read),
        Ok(Answers::Open) | Err(_) => {}
    }
    // A receipt alone doesn't settle the request: a record made again does, and
    // gives the lines that the session may not have seen.
    let settles = protocol::names_requests(run.protocol()?);
    Ok(if super::carrying::was_refused(run, &request.step)? {
        Back::Refused
    } else if !settles && super::carrying::was_read(run, &request.step)? {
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

/// The briefs written for `request` alone: those of its role since it was made
/// that no agent of another request got.
///
/// # Errors
/// Names a directory or a request that can't be read.
pub(super) fn unused_briefs(dir: &Path, request: &Request) -> Result<Vec<String>, String> {
    let names =
        super::all_file_names(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let others: Vec<String> = requests_of(dir)?
        .into_iter()
        .filter(|other| other.number != request.number)
        .filter(|other| {
            let how = other.ended.as_ref().map(|end| end.how);
            !matches!(how, Some(How::Failed | How::Withdrawn))
        })
        .filter_map(|other| other.launch)
        .filter_map(|launch| Some(Path::new(&launch.brief).file_name()?.to_str()?.to_owned()))
        .collect();
    let role = if cycle_of(&request.step).is_some() {
        grand_driver::ROLE
    } else if request.role == SKILL {
        Role::Skill.word()
    } else {
        Role::Owner.word()
    };
    let start = format!("brief-{role}");
    Ok(names
        .into_iter()
        .filter(|name| name.starts_with(&start) && !others.contains(name))
        .filter(|name| mtime(&dir.join(name)).is_some_and(|time| time >= request.made))
        .collect())
}

/// The briefs of the newest request of the step directory `dir`, when it is a
/// request that was never given: they prove no agent. `None` when it was given,
/// or when the files don't show it.
pub(super) fn never_given(dir: &Path) -> Option<Vec<String>> {
    let last = last_request(dir).ok()??;
    last.given
        .is_none()
        .then(|| unused_briefs(dir, &last).ok())?
}

/// The steps whose next request the session command can't prepare, a line each,
/// while it asks the scheduler what else may take their slots.
pub(super) const UNPREPARED: &str = "unprepared";

/// How many starts of a step the host may fail in one session.
pub(super) const FAILED_STARTS: usize = 2;

/// The steps of `table` whose next agent the host failed to start too often in
/// this session. The session command tells of one whose requests can't be read.
///
/// # Errors
/// Names a run whose protocol can't be read.
pub(super) fn unstartable(run: &Run, table: &StateTable) -> Result<Vec<String>, String> {
    if !protocol::drives_session(run.protocol()?) {
        return Ok(Vec::new());
    }
    let session = run.session().0;
    let unprepared = read_optional_text(&run.dir.join(UNPREPARED))?.unwrap_or_default();
    let failed = |step: &&Step| {
        use StepState::{Doing, Review, Todo};
        unprepared.lines().any(|name| name == step.name)
            || matches!(step.state, Todo | Doing | Review)
                && requests_of(&run.dir.join("steps").join(&step.name))
                    .is_ok_and(|requests| failed_starts(&requests, session) >= FAILED_STARTS)
    };
    let steps = table.steps.iter().filter(failed);
    Ok(steps.map(|step| step.name.clone()).collect())
}
