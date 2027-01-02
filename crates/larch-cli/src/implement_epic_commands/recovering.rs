//! Protocol 2 (#9777): the steps a broken session left with work that may
//! still act on them, held until that work has ended.
//!
//! Nothing is remembered but what was settled: each reading derives the holds
//! again from the loop's ledger, the broken sessions' runs, the transcripts,
//! and the job registry, so a second break forgets no earlier agent.

use super::{
    Outcome, RecoverArgs, Run, Verb,
    allowance::issued_runs,
    binding::{Pace, with_forge},
    bindings,
    carrying::{
        CONTINUED, EPIC_CONTINUATION, carry_step, has_files, is_past, left_handback, own_waits,
        was_read,
    },
    cleaning, epic_driver,
    late_costs::{self, carry_ended},
    ledger::{RUN_TSV, ledger, read_pairs, session_runs},
    locks::{Processes as _, SystemProcesses},
    one_owner,
    operator_answers::pending,
    replying::{jobs_of_drivers, modified, stop_step_jobs, swept},
    round_files::CARRIED,
    session_requests::{
        ANY_PROJECT, dir_of, last_request, never_given, project_repaired, requests_of,
    },
    waitlist::ask_once,
    watching::{
        AgentEnd, QUIET_SECONDS, SessionAgent, agent_by_id, agents_of_session, run_transcript,
        session_dir_of,
    },
    write_atomic,
};
use crate::{
    bgjob_commands::jobs_left_under, issue_places::is_idle,
    red_main_commands::replace_agent_for_epic,
};
use larch_core::implement_epic::{
    brief::{Role, description},
    cost::owner_step,
    deciding,
    evidence::Evidence,
    forge::RunForge,
    grand_driver, holder,
    ledger::{BROKEN, LedgerRow},
    operator_answers::{Answered, Occurrence},
    protocol,
    requests::{Channel, Ended, How},
    table::{StateTable, StepKind, WaitingKind, WaitingRow, one_line},
    utc_now, waiting, withheld_words,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

/// The loop file of what was settled: `<session id>\t<what>\t<why>`, `<what>`
/// an agent the operator said has stopped, the `<run dir>/<step>/files` that
/// the run `<why>` names after [`INTO`] took over, [`COSTS`], or `-` for a
/// session with nothing left.
pub(super) const RECOVERED: &str = "recovered.tsv";

/// The `<what>` of a session whose costs are recorded, or that had none.
pub(super) const COSTS: &str = "costs";

/// The loop's file of the agents whose end nobody can tell: `<session id>\t<agent>\t` and
/// the second since which they are known to be silent.
const SILENT: &str = "silent.tsv";

/// How the line begins that says why a silent agent keeps its repair of a red default branch.
pub(super) const KEPT_REPAIR: &str = "kept the repair of ";

/// How the line begins that says why a silent agent keeps its clones, and its steps.
pub(super) const KEPT_CLONES: &str = "kept the clones of ";

/// The step's folder of the clones of such agents.
pub(super) const CLONES_LEFT: &str = "clones-left";

/// What git knows of such a clone, in place of its `.git`.
pub(super) const GIT_LEFT: &str = "git-left";

/// How long such an agent is waited for, where the run decides alone, on top of
/// [`QUIET_SECONDS`]: an owner's longest job in the background is no longer without a
/// turn of its own.
pub(super) const SILENT_SECONDS: i64 = 3600;

/// The start of the `<why>` of files taken over, before the run's directory.
const INTO: &str = "carried into ";

/// Why `recover` stops a job a broken session's ended agents left.
const STOP_REASON: &str = "its session broke off and its agents have ended";

#[derive(Clone, Copy, Eq, PartialEq)]
enum Kind {
    /// The agent's files still change.
    Running,
    /// Whether an agent or a job has ended can't be told: only the operator can.
    Unsure,
    /// Jobs whose list or start can't be read: silence says nothing of them.
    UnreadJob,
    /// A job not proven gone.
    Job,
    /// A hand-back no session recorded; `true` until this run holds it.
    Handback(bool),
    /// The files of an unfinished step, until this run holds them.
    Files,
}

impl Kind {
    /// An agent that may still act.
    const fn agent(self) -> bool {
        matches!(self, Self::Running | Self::Unsure | Self::UnreadJob)
    }

    /// What nothing acts through: only this run has still to take it.
    const fn left_behind(self) -> bool {
        matches!(self, Self::Handback(_) | Self::Files)
    }
}

/// One agent or job of a broken session that may still act, or a result of
/// it still to be recorded.
struct Hold {
    session: u32,
    id: String,
    kind: Kind,
    /// The steps of this run it holds, unfinished.
    steps: Vec<String>,
    /// The finished ones, held against `clean` alone.
    finished: Vec<String>,
    /// The step, by its name in the broken session's runs, that an agent or a job
    /// shows at work. `steps` has every step that it holds back.
    of: Option<String>,
    /// The project, or [`ANY_PROJECT`], whose red default branch it may repair.
    repairs: Option<String>,
    /// The agent's file stem, or the job's name.
    who: String,
    what: String,
    /// The broken session's run that has a hand-back or files.
    old: Option<PathBuf>,
}

impl Hold {
    fn all_steps(&self) -> Vec<String> {
        [self.steps.as_slice(), self.finished.as_slice()].concat()
    }

    fn line(&self) -> String {
        let kind = match self.kind {
            Kind::Running => "running",
            Kind::Unsure | Kind::UnreadJob => "unsure",
            Kind::Job => "job",
            Kind::Handback(_) => "unrecorded",
            Kind::Files => "files",
        };
        let steps = super::steps::dashed(&self.all_steps());
        format!(
            "recovering {steps} session {} {kind} {}: {}",
            self.session, self.who, self.what
        )
    }
}

/// The loop directory of `run`, when it is a loop's.
pub(super) fn loop_of(run: &Run) -> Option<PathBuf> {
    read_pairs(&run.dir.join(RUN_TSV))
        .get("loop")
        .map(PathBuf::from)
}

/// The sessions before this run's own that broke off or never ended, and
/// are not settled.
fn broken_before(run: &Run, dir: &Path) -> Result<Vec<LedgerRow>, String> {
    let (_, key) = run.session();
    let settled = settled(dir)?;
    Ok(ledger(dir)?
        .into_iter()
        .take_while(|row| row.id != key)
        .filter(broke_off)
        .filter(|row| !settled.contains(&(row.id.clone(), "-".to_owned())))
        .collect())
}

/// The last of `rows`, the ledger of the loop in `dir`, and each before it that broke
/// off or never ended and is not settled.
///
/// # Errors
/// Names a loop file that can't be read.
pub(super) fn unsettled<'a>(
    dir: &Path,
    rows: &'a [LedgerRow],
) -> Result<Vec<&'a LedgerRow>, String> {
    let settled = settled(dir)?;
    let is_open =
        |row: &LedgerRow| broke_off(row) && !settled.contains(&(row.id.clone(), "-".to_owned()));
    let last = rows.len().saturating_sub(1);
    let kept = rows.iter().enumerate();
    let kept = kept.filter(|(at, row)| *at == last || is_open(row));
    Ok(kept.map(|(_, row)| row).collect())
}

/// What of the session `row` may still act, as `run`, the loop's newest, knows it: each
/// of its agents and jobs that is not proven to have ended.
///
/// # Errors
/// Names a run file that can't be read.
pub(super) fn at_work(run: &Run, dir: &Path, row: &LedgerRow) -> Result<Vec<String>, String> {
    let broken = Broken::read(run, dir, row)?;
    let mut holds = broken.agent_holds(true)?;
    for old in &broken.runs {
        for (step, dir) in swept(old, None)? {
            holds.extend(broken.job_holds(&step, &dir));
        }
    }
    holds.extend(broken.driver_job_holds()?);
    broken.unconfirmed(&mut holds)?;
    Ok(holds
        .iter()
        .map(|hold| format!("{}: {}", hold.who, hold.what))
        .collect())
}

/// The sessions before this run's own that broke off and whose costs are not
/// known to be recorded whole.
///
/// # Errors
/// Names a loop file that can't be read.
pub(super) fn uncounted(run: &Run, dir: &Path) -> Result<Vec<LedgerRow>, String> {
    let (_, key) = run.session();
    let settled = settled(dir)?;
    Ok(ledger(dir)?
        .into_iter()
        .take_while(|row| row.id != key)
        .filter(broke_off)
        .filter(|row| !settled.contains(&(row.id.clone(), COSTS.to_owned())))
        .collect())
}

/// Whether the broken session `row` began no run and its transcript shows no
/// agent of it.
///
/// # Errors
/// Names a loop or run file that can't be read.
pub(super) fn started_nothing(run: &Run, dir: &Path, row: &LedgerRow) -> Result<bool, String> {
    let broken = Broken::read(run, dir, row)?;
    let gone = run_gone(dir, row.session, &[])?;
    Ok(!gone && broken.runs.is_empty() && broken.agents().is_ok_and(|agents| agents.is_empty()))
}

/// Whether a run that the loop in `dir` noted for the session `session` is none
/// of `runs`, those still there: what it had is not known.
///
/// # Errors
/// Names the loop's record of the session when it can't be read.
pub(super) fn run_gone(dir: &Path, session: u32, runs: &[PathBuf]) -> Result<bool, String> {
    let names: BTreeSet<String> = runs.iter().map(|run| run_name(run)).collect();
    let noted = issued_runs(dir, session)?;
    Ok(noted.iter().any(|run| !names.contains(&run_name(run))))
}

/// The runs that may have acted on the continuation this run reads: those of
/// the broken sessions right before it, and its own session's earlier ones.
#[derive(Default)]
pub(super) struct Readers {
    /// Those still there.
    pub runs: Vec<PathBuf>,
    /// The names of all, those that are gone too.
    pub names: BTreeSet<String>,
    /// The names of the runs of the session before them, which ended in order
    /// and wrote what they read; `None` when they can't be told.
    pub writers: Option<BTreeSet<String>>,
    /// Whether one of them is gone.
    pub gone: bool,
    /// Whether the continuation the newest broken session started from is, or
    /// can't be told.
    pub lost: bool,
}

/// # Errors
/// Names a loop or run file that can't be read.
pub(super) fn readers(run: &Run) -> Result<Readers, String> {
    let Some(dir) = loop_of(run) else {
        return Ok(Readers::default());
    };
    let (session, key) = run.session();
    let mut readers = Readers {
        lost: stale_continuation(run).map_or(true, |stale| {
            stale.is_some_and(|stale| matches!(stale.started_from, StartedFrom::Lost(_)))
        }),
        writers: Some(BTreeSet::new()),
        ..Readers::default()
    };
    let noted = |session| -> Result<Vec<String>, String> {
        let runs = issued_runs(&dir, session)?;
        Ok(runs.iter().map(|run| run_name(run)).collect())
    };
    let broken = just_broken(run)?;
    let rows = ledger(&dir)?;
    let before = rows.iter().take_while(|row| row.id != key).count();
    if let Some(row) = before
        .checked_sub(broken.len() + 1)
        .and_then(|at| rows.get(at))
    {
        let runs = session_runs(&dir, &run.epic(), row.session, &row.id);
        readers.writers = runs.ok().zip(noted(row.session).ok()).map(|(runs, noted)| {
            let runs = runs.iter().map(|run| run_name(run));
            runs.chain(noted).collect()
        });
    }
    for (row, runs) in broken {
        readers.gone = readers.gone || run_gone(&dir, row.session, &runs)?;
        readers.names.extend(noted(row.session)?);
        readers.runs.extend(runs);
    }
    let own = run_name(&run.dir);
    readers.runs.extend(
        session_runs(&dir, &run.epic(), session, &key)?
            .into_iter()
            .take_while(|dir| run_name(dir) != own),
    );
    let names = readers.runs.iter().map(|run| run_name(run));
    readers.names.extend(names.chain([own]));
    Ok(readers)
}

/// The sessions right before this run's own that broke off, with none that
/// ended in order since, the newest first, each with its runs.
///
/// # Errors
/// Names a loop or run file that can't be read.
pub(super) fn just_broken(run: &Run) -> Result<Vec<(LedgerRow, Vec<PathBuf>)>, String> {
    let Some(dir) = loop_of(run) else {
        return Ok(Vec::new());
    };
    let (_, key) = run.session();
    let mut rows = ledger(&dir)?;
    rows.truncate(rows.iter().take_while(|row| row.id != key).count());
    rows.into_iter()
        .rev()
        .take_while(broke_off)
        .map(|row| {
            let runs = session_runs(&dir, &run.epic(), row.session, &row.id)?;
            Ok((row, runs))
        })
        .collect()
}

/// Whether the session of `row`, no longer under way, broke off or never ended.
fn broke_off(row: &LedgerRow) -> bool {
    row.verdict == BROKEN || row.verdict == "-"
}

/// What a broken session started from.
#[derive(Eq, PartialEq)]
enum StartedFrom {
    /// The epic's own, or none.
    Epic,
    File(PathBuf),
    /// The file its ledger row names, which is gone.
    Lost(PathBuf),
}

impl StartedFrom {
    /// What the session of the ledger row's `given`, with the runs `runs`,
    /// started from: what its newest run read, else the file it was given.
    ///
    /// # Errors
    /// Names a file that is there, or may be, and can't be read.
    fn of(runs: &[PathBuf], given: &str) -> Result<Self, String> {
        for file in runs.iter().rev().map(|run| run.join(CONTINUED)) {
            if is_there(&file)? {
                return Ok(Self::File(file));
            }
        }
        if matches!(given, "epic" | "-") {
            return Ok(Self::Epic);
        }
        let given = PathBuf::from(given);
        Ok(if is_there(&given)? {
            Self::File(given)
        } else {
            Self::Lost(given)
        })
    }
}

/// Whether `file` is there.
///
/// # Errors
/// Names one whose metadata can't be read.
fn is_there(file: &Path) -> Result<bool, String> {
    file.try_exists()
        .map_err(|error| format!("{}: {error}", file.display()))
}

/// What stands in for an epic's continuation that is older than the newest
/// broken session (#10076).
pub(super) struct Stale {
    session: u32,
    /// That session's newest run; `None` when it left none.
    run: Option<PathBuf>,
    started_from: StartedFrom,
}

impl Stale {
    /// The continuation to read in place of the epic's.
    pub(super) fn file(&self) -> Option<&Path> {
        match &self.started_from {
            StartedFrom::File(file) => Some(file),
            StartedFrom::Epic | StartedFrom::Lost(_) => None,
        }
    }

    pub(super) fn line(&self) -> String {
        let run = self
            .run
            .as_ref()
            .map_or_else(|| "none".to_owned(), |run| run.display().to_string());
        let from = match &self.started_from {
            StartedFrom::Epic => "epic".to_owned(),
            StartedFrom::File(file) => file.display().to_string(),
            StartedFrom::Lost(file) => format!("lost {}", file.display()),
        };
        format!(
            "stale session {} run {run} continuation {from}",
            self.session
        )
    }
}

/// Whether the epic's continuation, as `run` read it, is older than the newest
/// session that broke off, with none that ended in order since: a run of that
/// session read the same one at its start. A session that had neither a run nor
/// a file of its own did nothing with it and is passed over. Nothing stands in
/// for a file of its own that is gone.
///
/// # Errors
/// Names a loop, run or continuation file that can't be read.
pub(super) fn stale_continuation(run: &Run) -> Result<Option<Stale>, String> {
    let now = run.read_kept(EPIC_CONTINUATION)?;
    let mut stale: Option<Stale> = None;
    for (row, runs) in just_broken(run)? {
        if let Some(first) = runs.first() {
            let first = Run { dir: first.clone() };
            if first.read_kept(EPIC_CONTINUATION)? != now {
                break; // The epic's was written since.
            }
        }
        let started_from = StartedFrom::of(&runs, &row.continuation)?;
        if runs.is_empty() && started_from == StartedFrom::Epic {
            continue;
        }
        let stale = stale.get_or_insert_with(|| Stale {
            session: row.session,
            run: runs.last().cloned(),
            started_from: StartedFrom::Epic,
        });
        if started_from != StartedFrom::Epic {
            stale.started_from = started_from;
            break;
        }
    }
    Ok(stale.filter(|stale| stale.started_from != StartedFrom::Epic || !now.is_empty()))
}

fn settled(dir: &Path) -> Result<BTreeSet<(String, String)>, String> {
    Ok(super::granting::read_ledger(&dir.join(RECOVERED))?
        .lines()
        .filter_map(|line| {
            let mut cells = line.split('\t');
            Some((cells.next()?.to_owned(), cells.next()?.to_owned()))
        })
        .collect())
}

pub(super) fn settle(dir: &Path, id: &str, who: &str, why: &str) -> Result<(), String> {
    let path = dir.join(RECOVERED);
    let mut text = super::granting::read_ledger(&path)?;
    let line = format!("{id}\t{who}\t{}", one_line(why));
    if text.lines().any(|had| had == line) {
        return Ok(());
    }
    let _ = writeln!(text, "{line}");
    write_atomic(&path, &text)
}

/// The files of a step that a run took over, as [`RECOVERED`] has them.
struct Taken {
    /// As [`files_of`] names them.
    files: String,
    /// The name of that run's directory.
    by: String,
}

fn taken(dir: &Path) -> Result<Vec<Taken>, String> {
    Ok(super::granting::read_ledger(&dir.join(RECOVERED))?
        .lines()
        .filter_map(|line| {
            let mut cells = line.split('\t').skip(1);
            let files = cells.next()?.to_owned();
            let by = run_name(Path::new(cells.next()?.strip_prefix(INTO)?));
            Some(Taken { files, by })
        })
        .collect())
}

/// What a run is called: its directory's name.
pub(super) fn run_name(run: &Path) -> String {
    let name = run.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// Why the step directory `dir` of an earlier run holds its step until its
/// files are carried; `None` with no file to carry.
fn not_carried(dir: &Path) -> Option<String> {
    match has_files(dir) {
        Ok(false) => None,
        Ok(true) => Some(format!("{} is not carried", dir.display())),
        Err(why) => Some(format!("it can't be read, so is not carried: {why}")),
    }
}

/// This run's unfinished and finished steps that the step `name` of the broken
/// session's runs is: the same name, or the same issue. `None` is every step.
fn steps_now(
    now: &StateTable,
    then: &[StateTable],
    name: Option<&str>,
) -> (Vec<String>, Vec<String>) {
    if let Some(key) = name.filter(|name| grand_driver::cycle_of(name).is_some()) {
        // The driver of the epic's review works on no step.
        return (vec![key.to_owned()], Vec::new());
    }
    let issues: Vec<&String> = name.map_or_default(|name| {
        then.iter()
            .filter_map(|table| table.get(name)?.issue.as_ref())
            .collect()
    });
    let (finished, open): (Vec<_>, Vec<_>) = now
        .steps
        .iter()
        .filter(|step| {
            name.is_none_or(|name| step.name == name)
                || step
                    .issue
                    .as_ref()
                    .is_some_and(|issue| issues.contains(&issue))
        })
        .partition(|step| step.state.is_finished());
    let names = |steps: Vec<&larch_core::implement_epic::table::Step>| {
        steps.into_iter().map(|step| step.name.clone()).collect()
    };
    (names(open), names(finished))
}

/// The broken session `row` as this run's holds read it.
struct Broken<'a> {
    run: &'a Run,
    dir: &'a Path,
    row: &'a LedgerRow,
    now: StateTable,
    /// Its run directories: a `start-run` run again makes a further one.
    runs: Vec<Run>,
    then: Vec<StateTable>,
}

impl<'a> Broken<'a> {
    fn read(run: &'a Run, dir: &'a Path, row: &'a LedgerRow) -> Result<Self, String> {
        let runs: Vec<Run> = session_runs(dir, &run.epic(), row.session, &row.id)?
            .into_iter()
            .map(|dir| Run { dir })
            .collect();
        Ok(Self {
            run,
            dir,
            row,
            now: run.table()?,
            then: runs.iter().filter_map(|old| old.table().ok()).collect(),
            runs,
        })
    }

    fn hold(&self, kind: Kind, name: Option<&str>, who: &str, what: &str) -> Hold {
        let (steps, finished) = steps_now(&self.now, &self.then, name);
        Hold {
            session: self.row.session,
            id: self.row.id.clone(),
            kind,
            steps,
            finished,
            of: name.map(str::to_owned),
            repairs: None,
            who: who.to_owned(),
            what: one_line(what),
            old: None,
        }
    }

    /// The step of the agent whose descriptions, its own first, are `chain`:
    /// that of the nearest that has one. An agent with none may act on every
    /// step.
    fn step_of(&self, chain: &[String]) -> Option<String> {
        let known = |word: &str| {
            self.then.iter().any(|table| table.get(word).is_some())
                || self
                    .runs
                    .iter()
                    .any(|old| old.dir.join("steps").join(word).is_dir())
        };
        chain.iter().find_map(|description| {
            grand_driver::key_in(description).or_else(|| {
                let step = owner_step(description);
                let word = || description.split(' ').next().filter(|word| known(word));
                step.or_else(word).map(str::to_owned)
            })
        })
    }

    /// The directory of the host's records that hold the session.
    fn session_dir(&self) -> Result<PathBuf, String> {
        // The binding of the issued id names the transcript even with no run.
        let transcript = match (
            self.runs.last(),
            bindings::read_binding(&self.row.id, &self.run.epic()),
        ) {
            (_, Ok(Some(binding))) => {
                super::watching::check_transcript(Path::new(&binding.transcript))
            }
            (Some(old), _) => run_transcript(old),
            (None, Ok(None)) => Err("no binding names its transcript".to_owned()),
            (None, Err(why)) => Err(why),
        }?;
        Ok(session_dir_of(&transcript))
    }

    /// Its agents, and those of an earlier session that it went on with.
    fn agents(&self) -> Result<Vec<SessionAgent>, String> {
        let dir = self.session_dir()?;
        let mut agents = agents_of_session(&dir, self.row.session)?;
        if agents.is_empty() && !self.runs.is_empty() {
            return Err("its transcript shows no agent of it, yet it has a run".to_owned());
        }
        for id in gone_on_with(&self.runs, &self.row.id)? {
            if !agents.iter().any(|agent| agent.is(&id)) {
                agents.extend(agent_by_id(&dir, &id)?);
            }
        }
        Ok(agents)
    }

    /// The agents that may still act. `each_brief` takes no hand-back file for
    /// the end of a brief's agent.
    fn agent_holds(&self, each_brief: bool) -> Result<Vec<Hold>, String> {
        let agents = match self.agents() {
            Ok(agents) => agents,
            Err(why) => {
                let who = format!("session-{}", self.row.session);
                let what = format!("it and every agent it started: {why}");
                return Ok(vec![Hold {
                    repairs: Some(ANY_PROJECT.to_owned()),
                    ..self.hold(Kind::Unsure, None, &who, &what)
                }]);
            }
        };
        let (_, own) = self.run.session();
        // An agent that this run's own session went on with is its own now.
        let taken_over = if self.row.id == own {
            Vec::new()
        } else {
            gone_on_with(std::slice::from_ref(self.run), &own)?
        };
        let mut holds = Vec::new();
        for agent in &agents {
            if taken_over.iter().any(|id| agent.is(id)) {
                continue;
            }
            let (kind, why) = match &agent.end {
                AgentEnd::Ended => continue,
                AgentEnd::Running => (Kind::Running, "still at work"),
                AgentEnd::Unread(why) => (Kind::Unsure, why.as_str()),
            };
            let what = format!("`{}` {why}", agent.chain[0]);
            // The repair of a default branch is no step's work, whatever a step is called.
            if let Some(project) = project_repaired(agent) {
                holds.push(Hold {
                    repairs: Some(project),
                    steps: Vec::new(),
                    finished: Vec::new(),
                    ..self.hold(kind, None, &agent.stem, &what)
                });
                continue;
            }
            let step = self.step_of(&agent.chain);
            holds.push(self.hold(kind, step.as_deref(), &agent.stem, &what));
        }
        holds.extend(self.lost_starts(&agents, each_brief)?);
        Ok(holds)
    }

    /// The agents the session's runs show were started, or about to be, that
    /// are none of those read: by a brief with no hand-back since, else by the
    /// running list.
    fn lost_starts(&self, agents: &[SessionAgent], each_brief: bool) -> Result<Vec<Hold>, String> {
        let mut holds = self.lost_briefs(agents, each_brief)?;
        holds.extend(self.lost_drivers(agents)?);
        for old in &self.runs {
            let table = old.table()?;
            for step in old.lists()?.running {
                let has_agent = table
                    .get(&step)
                    .is_some_and(|row| matches!(row.kind, StepKind::Issue | StepKind::Skill));
                let read = agents
                    .iter()
                    .any(|agent| self.step_of(&agent.chain).as_ref() == Some(&step));
                let read = read || never_given(&old.dir.join("steps").join(&step)).is_some();
                let brief = format!("{step}/");
                if has_agent && !read && !holds.iter().any(|hold| hold.who.starts_with(&brief)) {
                    holds.push(self.hold(
                        Kind::Unsure,
                        Some(&step),
                        &format!("{step}/running"),
                        &format!("the agent of {step}, which the session had running, is not read"),
                    ));
                }
            }
        }
        Ok(holds)
    }

    /// The drivers of the epic's review that the session gave to the host, and that
    /// are none of the agents read.
    fn lost_drivers(&self, agents: &[SessionAgent]) -> Result<Vec<Hold>, String> {
        let mut holds = Vec::new();
        for (key, dir) in epic_driver::dirs(self.run) {
            for request in requests_of(&dir)? {
                let Some(given) = request.given.filter(|_| request.key == self.row.id) else {
                    continue;
                };
                let failed = |end: &Ended| matches!(end.how, How::Failed | How::Withdrawn);
                if request.channel != Channel::Start || request.ended.as_ref().is_some_and(failed) {
                    continue;
                }
                let named = request.launch.as_ref().map(|launch| &launch.description);
                let own = |agent: &SessionAgent| {
                    let since = (agent.started).is_some_and(|time| time.as_second() >= given);
                    let by_id = request.agent_id().is_some_and(|id| agent.is(id));
                    by_id || since && agent.chain.first() == named
                };
                if !agents.iter().any(own) {
                    let name = request.name();
                    let what = format!("the driver that {name} started is not read");
                    holds.push(self.hold(Kind::Unsure, Some(&key), &name, &what));
                }
            }
        }
        Ok(holds)
    }

    /// The briefs with no hand-back since and no agent read of their own. An
    /// agent stands for one brief alone, no newer than its start: the two
    /// fixers of a round have one description. `each_brief` holds one with a
    /// hand-back since too: the file doesn't show that its agent ended.
    fn lost_briefs(&self, agents: &[SessionAgent], each_brief: bool) -> Result<Vec<Hold>, String> {
        let mut briefs = Vec::new();
        for old in &self.runs {
            for (step, dir) in swept(old, None)? {
                let carried = fs::read_to_string(dir.join(CARRIED)).unwrap_or_default();
                let ungiven = never_given(&dir).unwrap_or_default();
                for name in super::file_names(&dir) {
                    if ungiven.contains(&name) {
                        continue;
                    }
                    let Some((role, number)) = started_by(&name) else {
                        continue;
                    };
                    if carried.lines().any(|line| line == name) {
                        continue;
                    }
                    let handback = match role {
                        Role::Fixer => dir.join(format!("fixer-{number}.md")),
                        _ => dir.join("handback.md"),
                    };
                    let written = modified(&dir.join(&name));
                    let done = modified(&handback) >= written;
                    let who = description(&step, role, number);
                    briefs.push((written, done, step.clone(), name, who));
                }
            }
        }
        // The newest brief has the fewest agents that can be its own.
        briefs.sort_by(|a, b| b.cmp(a));
        let mut taken = BTreeSet::new();
        let mut holds = Vec::new();
        for (written, done, step, name, who) in briefs {
            let written = written.and_then(|time| jiff::Timestamp::try_from(time).ok());
            let own = agents.iter().find(|agent| {
                // One with no end holds the step itself.
                let since = agent.started.map_or_else(
                    || !matches!(agent.end, AgentEnd::Ended),
                    |started| written.is_some_and(|written| started >= written),
                );
                since && agent.chain[0] == who && !taken.contains(&agent.stem)
            });
            if let Some(agent) = own {
                taken.insert(&agent.stem);
            } else if each_brief || !done {
                let but = if done { "" } else { " and no hand-back" };
                holds.push(self.hold(
                    Kind::Unsure,
                    Some(&step),
                    &format!("{step}/{name}"),
                    &format!("`{who}` has a brief{but}, and no agent of it is read"),
                ));
            }
        }
        Ok(holds)
    }

    /// The jobs and the scripted command of the step directory `dir` that are
    /// not proven gone.
    fn job_holds(&self, step: &str, dir: &Path) -> Vec<Hold> {
        let hold = |kind, who: &str, what: &str| self.hold(kind, Some(step), who, what);
        let (jobs, unread) = jobs_left_under(dir, &bindings::bgjob_registry_root());
        let mut holds: Vec<Hold> = jobs
            .iter()
            .map(|(job, pid)| {
                hold(
                    Kind::Job,
                    job,
                    &format!("process {pid} of {}", dir.display()),
                )
            })
            .collect();
        if let Some(why) = unread {
            let what = format!("the jobs of {}: {why}", dir.display());
            holds.push(Hold {
                of: None,
                ..hold(Kind::UnreadJob, &format!("{step}/jobs"), &what)
            });
        }
        let lock = dir.join(super::scripted::SCRIPT_LOCK);
        let text = fs::read_to_string(&lock).unwrap_or_default();
        if let Some(pid) = larch_core::implement_epic::landing::lock_pid(&text)
            .filter(|_| super::locks::held(&text))
        {
            let what = format!("process {pid} of {}", dir.display());
            let proven = holder::split_start(&text).1.is_some()
                && larch_adapters::process_start(pid).is_some();
            match if proven { Some(true) } else { took(pid, &lock) } {
                Some(true) => holds.push(hold(Kind::Job, "script", &what)),
                Some(false) => {}
                None => holds.push(hold(
                    Kind::UnreadJob,
                    &format!("{step}/script"),
                    &format!("the scripted command, if it is {what}, whose start is unread"),
                )),
            }
        }
        holds
    }

    /// What of the session may still act, or is still to be recorded.
    fn left(&self) -> Result<Vec<Hold>, String> {
        let taken = taken(self.dir)?;
        // Another run of the session itself, which broke off too, is no end.
        let taken_over = |files: &str| {
            taken.iter().any(|taken| {
                taken.files == files && !self.runs.iter().any(|run| run_name(&run.dir) == taken.by)
            })
        };
        let mut holds = self.agent_holds(false)?;
        for (at, old) in self.runs.iter().enumerate() {
            let mut between: Vec<Run> = self.runs[at + 1..]
                .iter()
                .map(|run| Run {
                    dir: run.dir.clone(),
                })
                .collect();
            between.extend(self.later()?);
            for (step, dir) in swept(old, None)? {
                holds.extend(self.job_holds(&step, &dir));
                let hold = |kind, who: &str, what: &str| Hold {
                    steps: vec![step.clone()],
                    finished: Vec::new(),
                    old: Some(old.dir.clone()),
                    ..self.hold(kind, None, who, what)
                };
                if let Some((line, to_carry)) = left_handback(self.run, old, &between, &step)? {
                    holds.push(hold(Kind::Handback(to_carry), "handback.md", &line));
                }
                let files = files_of(&old.dir, &step);
                if self.now.get(&step).is_some_and(|now| !is_past(now.state))
                    && !taken_over(&files)
                    && let Some(what) = not_carried(&dir)
                {
                    holds.push(hold(Kind::Files, &files, &what));
                }
            }
        }
        holds.extend(self.driver_job_holds()?);
        self.unconfirmed(&mut holds)?;
        Ok(holds)
    }

    /// The jobs of the epic's review that the session started and that are not proven
    /// gone.
    fn driver_job_holds(&self) -> Result<Vec<Hold>, String> {
        let dirs = jobs_of_drivers(self.run, &self.row.id)?;
        Ok(dirs
            .iter()
            .flat_map(|(key, dir)| self.job_holds(key, dir))
            .collect())
    }

    /// Leave out the agents of which the operator said that they have stopped.
    fn unconfirmed(&self, holds: &mut Vec<Hold>) -> Result<(), String> {
        let confirmed = settled(self.dir)?;
        holds.retain(|hold| {
            !hold.kind.agent() || !confirmed.contains(&(hold.id.clone(), hold.who.clone()))
        });
        Ok(())
    }

    /// The runs of the sessions between this one and the run's own.
    fn later(&self) -> Result<Vec<Run>, String> {
        let (_, key) = self.run.session();
        let mut runs = Vec::new();
        for row in ledger(self.dir)?
            .iter()
            .skip_while(|row| row.id != self.row.id)
            .skip(1)
            .take_while(|row| row.id != key)
        {
            let dirs = session_runs(self.dir, &self.run.epic(), row.session, &row.id)?;
            runs.extend(dirs.into_iter().map(|dir| Run { dir }));
        }
        Ok(runs)
    }
}

/// The agents that the session with the id `key` was given to go on with, by
/// the newest request of each step of its `runs`. A step whose requests can't be
/// read is held for that itself, and holds no other.
///
/// # Errors
/// Names a run whose steps can't be listed.
fn gone_on_with(runs: &[Run], key: &str) -> Result<Vec<String>, String> {
    let mut found = Vec::new();
    for run in runs {
        let steps = swept(run, None)?.into_iter().chain(epic_driver::dirs(run));
        for (_, dir) in steps {
            let last = last_request(&dir).ok().flatten();
            let last = last.filter(|last| last.key == key && last.given.is_some());
            found.extend(last.and_then(|last| last.agent));
        }
    }
    Ok(found)
}

/// The name [`RECOVERED`] has for the files of `step` in the run `old`.
fn files_of(old: &Path, step: &str) -> String {
    format!("{}/{step}/files", run_name(old))
}

/// The agent whose brief the step file `name` is: an owner's, a skill agent's
/// or a fixer's, and its number, a fixer's being its round, the same for the
/// `brief-fix-<n>-<k>.md` of the one that replaces it.
fn started_by(name: &str) -> Option<(Role, u32)> {
    let rest = name.strip_prefix("brief-")?.strip_suffix(".md")?;
    [Role::Owner, Role::Skill, Role::Fixer]
        .into_iter()
        .find_map(|role| {
            let number = match rest.strip_prefix(role.word())? {
                "" => 1,
                number => {
                    let number = number.strip_prefix('-')?;
                    let round = number
                        .split_once('-')
                        .filter(|(_, attempt)| {
                            role == Role::Fixer && attempt.parse::<u32>().is_ok()
                        })
                        .map_or(number, |(round, _)| round);
                    round.parse().ok()?
                }
            };
            Some((role, number))
        })
}

/// Whether the process `pid` can have taken `lock`, by its start: one that
/// started later has only the number of the one that did. `None` when a time
/// can't be read.
fn took(pid: u32, lock: &Path) -> Option<bool> {
    // The probe makes a runtime, and the caller may be on one.
    let started = std::thread::scope(|scope| {
        let probe = scope.spawn(|| SystemProcesses::new().start_time(pid));
        probe.join().ok().flatten()
    })?;
    let started = jiff::fmt::strtime::parse("%a %b %d %H:%M:%S %Y", started)
        .and_then(|time| time.to_datetime())
        .and_then(|time| jiff::tz::TimeZone::system().to_timestamp(time))
        .ok()?;
    let taken = jiff::Timestamp::try_from(modified(lock)?).ok()?;
    Some(started <= taken)
}

/// What of the broken session `row` may still act.
fn left_by(run: &Run, dir: &Path, row: &LedgerRow) -> Result<Vec<Hold>, String> {
    Broken::read(run, dir, row)?.left()
}

/// The files that an earlier run directory of this run's own session took from
/// a broken one: a `start-run` run again makes a further directory, which has
/// none of them.
fn taken_before(run: &Run, dir: &Path) -> Result<Vec<Hold>, String> {
    let taken = taken(dir)?;
    if taken.is_empty() {
        return Ok(Vec::new());
    }
    let (session, id) = run.session();
    let own = run_name(&run.dir);
    let now = run.table()?;
    let mut holds = Vec::new();
    for old in session_runs(dir, &run.epic(), session, &id)?
        .into_iter()
        .take_while(|old| run_name(old) != own)
    {
        let by = run_name(&old);
        let steps: BTreeSet<&str> = taken
            .iter()
            .filter(|taken| taken.by == by)
            .filter_map(|taken| taken.files.split('/').nth(1))
            .collect();
        for step in steps {
            let files = files_of(&old, step);
            let here = |taken: &Taken| taken.files == files && taken.by == own;
            if now.get(step).is_none_or(|now| is_past(now.state)) || taken.iter().any(here) {
                continue;
            }
            if let Some(what) = not_carried(&old.join("steps").join(step)) {
                holds.push(Hold {
                    session,
                    id: id.clone(),
                    kind: Kind::Files,
                    of: None,
                    steps: vec![step.to_owned()],
                    finished: Vec::new(),
                    repairs: None,
                    who: files,
                    what: one_line(&what),
                    old: Some(old.clone()),
                });
            }
        }
    }
    Ok(holds)
}

/// The agents and jobs of the sessions `rows` that may still act, whatever
/// their verdicts, but for those settled. `run` is the last one's.
///
/// # Errors
/// As [`left_by`].
pub(super) fn still_acting(
    run: &Run,
    dir: &Path,
    rows: &[LedgerRow],
) -> Result<Vec<String>, String> {
    let settled = settled(dir)?;
    let mut acting = Vec::new();
    for row in rows {
        if settled.contains(&(row.id.clone(), "-".to_owned())) {
            continue;
        }
        let holds = left_by(run, dir, row)?;
        acting.extend(
            holds
                .iter()
                .filter(|hold| !hold.kind.left_behind())
                .map(Hold::line),
        );
    }
    Ok(acting)
}

fn all_holds(run: &Run) -> Result<Vec<Hold>, String> {
    let Some(dir) = loop_of(run) else {
        return Ok(Vec::new());
    };
    let mut holds = Vec::new();
    for row in broken_before(run, &dir)? {
        holds.extend(left_by(run, &dir, &row)?);
    }
    holds.extend(taken_before(run, &dir)?);
    holds.retain(|hold| {
        !hold.steps.is_empty() || !hold.finished.is_empty() || hold.repairs.is_some()
    });
    Ok(holds)
}

/// The lines of the loop's ledger in `dir` up to that of this run's session,
/// the last.
///
/// # Errors
/// Names a ledger that can't be read, or that has no line of the session: which
/// sessions are earlier ones is then not known.
fn rows_to_own(run: &Run, dir: &Path) -> Result<Vec<LedgerRow>, String> {
    let (_, key) = run.session();
    let mut rows = ledger(dir)?;
    let own = rows
        .iter()
        .position(|row| row.id == key)
        .ok_or("the loop's ledger has no line of this session")?;
    rows.truncate(own + 1);
    Ok(rows)
}

/// What may still act on `step`, of this run's own session and of each
/// earlier one that worked on it: every agent not read as ended, and every
/// brief whose agent is not read. None is the proof that all have ended; a
/// quiet agent is none. The session agent itself, which asks, is left out.
///
/// # Errors
/// Names a run of no loop, or a loop or run file that can't be read.
pub fn may_act(run: &Run, step: &str) -> Result<Vec<String>, String> {
    // An owner that waits in its turn acts on nothing until it is asked.
    let waits = one_owner::waiting(run, &dir_of(run, step));
    left_but(run, step, waits.map(|id| format!("agent-{id}")).as_deref())
}

/// What of `step` isn't proven to have ended, as [`may_act`], with an owner
/// that waits in its turn: it takes the next request, also a successor's.
///
/// # Errors
/// As [`may_act`].
pub(super) fn not_ended(run: &Run, step: &str) -> Result<Vec<String>, String> {
    left_but(run, step, None)
}

fn left_but(run: &Run, step: &str, waits: Option<&str>) -> Result<Vec<String>, String> {
    let dir = loop_of(run).ok_or("the run is no loop's")?;
    let rows = rows_to_own(run, &dir)?;
    let own = rows.len() - 1;
    let confirmed = settled(&dir)?;
    let mut left = Vec::new();
    for (at, row) in rows.iter().enumerate() {
        let session = Broken::read(run, &dir, row)?;
        let worked = |old: &Run| {
            grand_driver::cycle_of(step).is_some() || old.dir.join("steps").join(step).is_dir()
        };
        if at != own && !session.runs.iter().any(worked) {
            continue;
        }
        let asking = format!("`session {}` ", row.session);
        left.extend(
            session
                .agent_holds(true)?
                .into_iter()
                .filter(|hold| hold.all_steps().iter().any(|name| name == step))
                .filter(|hold| at != own || !hold.what.starts_with(&asking))
                .filter(|hold| hold.kind != Kind::Running || waits != Some(hold.who.as_str()))
                .filter(|hold| !confirmed.contains(&(hold.id.clone(), hold.who.clone())))
                .map(|hold| format!("{} {}", hold.who, hold.what)),
        );
    }
    Ok(left)
}

/// The agent `id`, whichever session of this host started it; `None` when the
/// records of the run's own session have no conversation of it.
///
/// # Errors
/// As [`own_agents`].
pub(super) fn agent_known(run: &Run, id: &str) -> Result<Option<SessionAgent>, String> {
    let dir = loop_of(run).ok_or("the run is no loop's")?;
    let rows = rows_to_own(run, &dir)?;
    let own = rows.last().ok_or("the loop's ledger is empty")?;
    agent_by_id(&Broken::read(run, &dir, own)?.session_dir()?, id)
}

/// The agents of this run's own session, as the host's records have them.
///
/// # Errors
/// Names a run of no loop, or a file that can't be read.
pub(super) fn own_agents(run: &Run) -> Result<Vec<SessionAgent>, String> {
    let dir = loop_of(run).ok_or("the run is no loop's")?;
    let rows = rows_to_own(run, &dir)?;
    let own = rows.last().ok_or("the loop's ledger is empty")?;
    Broken::read(run, &dir, own)?.agents()
}

/// The runs that this run's own session made before it; none for a run of no loop.
///
/// # Errors
/// As [`earlier_dirs`].
pub(super) fn own_runs_before(run: &Run) -> Result<Vec<PathBuf>, String> {
    let Some(dir) = loop_of(run) else {
        return Ok(Vec::new());
    };
    let own =
        fs::canonicalize(&run.dir).map_err(|error| format!("{}: {error}", run.dir.display()))?;
    let (session, id) = run.session();
    let mut runs = session_runs(&dir, &run.epic(), session, &id)?;
    let at = runs
        .iter()
        .position(|old| fs::canonicalize(old).is_ok_and(|old| old == own));
    runs.truncate(at.unwrap_or(runs.len()));
    Ok(runs)
}

/// The directory of `step` in each run of the loop made before this one, of an
/// earlier session or of its own; none for a run of no loop. A later run may
/// have a newer owner of the step at work.
///
/// # Errors
/// Names a loop file or run root that can't be read, or a loop that does not
/// show which of its runs are earlier.
pub fn earlier_dirs(run: &Run, step: &str) -> Result<Vec<PathBuf>, String> {
    let Some(dir) = loop_of(run) else {
        return Ok(Vec::new());
    };
    let own =
        fs::canonicalize(&run.dir).map_err(|error| format!("{}: {error}", run.dir.display()))?;
    let mut dirs = Vec::new();
    for row in rows_to_own(run, &dir)? {
        for old in session_runs(&dir, &run.epic(), row.session, &row.id)? {
            if fs::canonicalize(&old).is_ok_and(|old| old == own) {
                return Ok(dirs);
            }
            let of_step = old.join("steps").join(step);
            if of_step.is_dir() {
                dirs.push(of_step);
            }
        }
    }
    Err(format!(
        "{} is not among the runs of its loop's session",
        run.dir.display()
    ))
}

/// Whether an owner of `step` was started, or about to be, in the run `of`
/// itself: it has an owner's or a skill agent's brief that was not carried in.
fn began(of: &Run, step: &str) -> bool {
    let dir = of.dir.join("steps").join(step);
    let carried = fs::read_to_string(dir.join(CARRIED)).unwrap_or_default();
    super::file_names(&dir).iter().any(|name| {
        started_by(name).is_some_and(|(role, _)| role != Role::Fixer)
            && !carried.lines().any(|line| line == name)
    })
}

/// The hand-back that the last owner of `step`, one of an earlier session,
/// wrote after the sessions since read it: carried into `run` and still to be
/// recorded. Gives the lines of that carry; `None` with none left.
///
/// # Errors
/// Names a file that can't be read or carried.
pub fn late_handback(run: &Run, step: &str) -> Result<Option<Vec<String>>, String> {
    let dir = loop_of(run).ok_or("the run is no loop's")?;
    let (_, key) = run.session();
    if began(run, step) {
        return Ok(None);
    }
    let mut between = Vec::new();
    for row in ledger(&dir)?
        .iter()
        .take_while(|row| row.id != key)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        for old in session_runs(&dir, &run.epic(), row.session, &row.id)?
            .into_iter()
            .rev()
            .map(|dir| Run { dir })
        {
            if let Some((_, to_carry)) = left_handback(run, &old, &between, step)? {
                if !to_carry || own_waits(run, step)? {
                    return Ok((!was_read(run, step)?).then(Vec::new));
                }
                return carry_step(run, &old, step, true).map(Some);
            }
            // Its successor started only once an earlier owner was done with.
            if began(&old, step) {
                return Ok(None);
            }
            between.push(old);
        }
    }
    Ok(None)
}

/// The steps held for a broken session's work, and their `recovering` lines.
///
/// # Errors
/// Names a loop or run file that can't be read: no step is then known free.
pub fn held(run: &Run) -> Result<(BTreeSet<String>, Vec<String>), String> {
    let holds = all_holds(run)?;
    let steps = holds
        .iter()
        .flat_map(|hold| hold.steps.iter().cloned())
        .collect();
    Ok((steps, holds.iter().map(Hold::line).collect()))
}

/// What of earlier sessions may still act.
pub(super) struct Earlier {
    /// The steps, as [`held`] gives them.
    pub steps: BTreeSet<String>,
    /// Those of them that an agent or a job may still work on, each with whether one
    /// is known to be of this step.
    pub at_work: BTreeMap<String, bool>,
    /// The projects, or [`ANY_PROJECT`], whose red default branch an agent may still
    /// repair, each with whether it is surely at work.
    pub repairs: BTreeMap<String, bool>,
}

/// # Errors
/// As [`held`].
pub(super) fn of_earlier(run: &Run) -> Result<Earlier, String> {
    let holds = all_holds(run)?;
    let mut repairs = BTreeMap::new();
    for hold in &holds {
        if let Some(project) = &hold.repairs {
            *repairs.entry(project.clone()).or_default() |= hold.kind == Kind::Running;
        }
    }
    let works = |hold: &&Hold| match hold.kind {
        Kind::Job => !is_idle(&hold.who),
        kind => !kind.left_behind(),
    };
    let mut at_work = BTreeMap::new();
    for hold in holds.iter().filter(works) {
        for step in &hold.steps {
            // Another step of the same issue is held back, and not worked on.
            let of = hold.of.as_ref();
            if of.is_none_or(|of| of == step || !hold.all_steps().contains(of)) {
                *at_work.entry(step.clone()).or_default() |= of.is_some();
            }
        }
    }
    let steps = holds.into_iter().flat_map(|hold| hold.steps).collect();
    Ok(Earlier {
        steps,
        at_work,
        repairs,
    })
}

/// The `recovering` lines `start-run` prints, or why they can't be read.
pub fn start_lines(run: &Run) -> Vec<String> {
    held(run).map_or_else(
        |why| vec![format!("recovering unread {}", one_line(&why))],
        |(_, lines)| lines,
    )
}

/// Refuse to clean a held step, finished or not.
///
/// # Errors
/// That refusal, or [`held`]'s.
pub fn refuse(run: &Run, step: &str) -> Result<(), String> {
    all_holds(run)?
        .iter()
        .find(|hold| hold.all_steps().iter().any(|name| name == step))
        .map_or(Ok(()), |hold| Err(refusal(step, hold)))
}

fn refusal(step: &str, hold: &Hold) -> String {
    format!("step {step} is held for a broken session: {}", hold.line())
}

/// Refuse to record the hand-back `bytes`, which would end the work on `step`,
/// while a broken session left another of the step still to be recorded: the
/// step's new state would hide that one.
///
/// # Errors
/// That refusal, naming the other, or [`held`]'s.
pub fn refuse_hiding(run: &Run, step: &str, bytes: &[u8]) -> Result<(), String> {
    for hold in all_holds(run)? {
        let (Kind::Handback(true), Some(old)) = (hold.kind, &hold.old) else {
            continue;
        };
        let other = old.join("steps").join(step).join("handback.md");
        if hold.steps.iter().any(|name| name == step)
            && fs::read(&other).ok().as_deref() != Some(bytes)
        {
            return Err(format!(
                "this hand-back would end {step} and hide another of it that is not recorded, {}: move the superseded one of the two aside in its own directory, then record the one that stands",
                other.display()
            ));
        }
    }
    Ok(())
}

/// The run and the step of a command that would assign, land, close or clean
/// a step.
pub(super) fn acting(command: &super::ImplementEpicCommand) -> Option<(&PathBuf, &String)> {
    use super::ImplementEpicCommand as C;
    match command {
        C::Step(args) if args.operation != "give-up" => Some((&args.run, &args.step)),
        C::Brief(args) if args.work.is_none() => Some((&args.run, &args.step)),
        C::Land(args) if !args.check => Some((&args.run, &args.step)),
        C::Clean(args) => Some((&args.run, &args.step)),
        C::Advance(args) => Some((&args.run, &args.step)),
        C::Chore(args) | C::ReformatDo(args) | C::SkillRecord(args) => {
            Some((&args.run, &args.step))
        }
        _ => None,
    }
}

/// Refuse a command that would assign, record, land, close or clean a held
/// step.
///
/// # Errors
/// As [`refuse`].
pub fn admit(command: &super::ImplementEpicCommand) -> Result<(), String> {
    use super::ImplementEpicCommand as C;
    let (run, step) = match command {
        C::Record(args) if !args.check => (&args.run, &args.step),
        _ => match acting(command) {
            Some(named) => named,
            None => return Ok(()),
        },
    };
    let clean = matches!(command, C::Clean(_));
    let record = matches!(command, C::Record(_) | C::SkillRecord(_));
    // `record` may need the step back in review before it takes a hand-back.
    let review = matches!(command, C::Step(args) if args.operation == "review");
    // A path that is no run directory is left to the verb to refuse.
    Run::open(run).map_or(Ok(()), |run| {
        if clean {
            return refuse(&run, step);
        }
        let mut holds = all_holds(&run)?;
        holds.retain(|hold| hold.steps.iter().any(|name| name == step));
        let carried = holds.iter().any(|hold| hold.kind == Kind::Handback(false));
        let free = record || review && carried;
        holds
            .iter()
            .find(|hold| !(free && hold.kind.left_behind()))
            .map_or(Ok(()), |hold| Err(refusal(step, hold)))
    })
}

/// What the question about `holds` of one session says; each agent's
/// `(<stem>)` binds the answer to it.
fn question(holds: &[&Hold], steps: &str) -> String {
    let who: Vec<String> = holds
        .iter()
        .map(|hold| format!("{} ({})", hold.what, hold.who))
        .collect();
    format!(
        "Session {} ({}) broke off, and larch can't tell whether these, which may act on {steps}, have stopped: {}. Stop each one, then say when each has stopped.",
        holds[0].session,
        holds[0].id,
        who.join("; ")
    )
}

fn names(why: &str, hold: &Hold) -> bool {
    deciding::words(why).starts_with(&format!("Session {} ({}) broke off", hold.session, hold.id))
        && why.contains(&format!("({})", hold.who))
}

/// The listed question `reference`, as it was asked, and the words of the
/// operator's recorded answer to it.
///
/// # Errors
/// Names a ref that is no listed question, or one with no recorded answer.
pub(super) fn answered_question(
    run: &Run,
    reference: &str,
) -> Result<(WaitingRow, Occurrence, String), String> {
    let (row, asked, words) = answer_to(run, reference)?;
    let words =
        words.ok_or_else(|| format!("the operator's answer to {reference} is not recorded"))?;
    Ok((row, asked, words))
}

/// [`answered_question`], with no words where the operator has given none.
///
/// # Errors
/// Names a ref that is no listed question, and a record that can't be read.
fn answer_to(
    run: &Run,
    reference: &str,
) -> Result<(WaitingRow, Occurrence, Option<String>), String> {
    let dir = &loop_of(run).ok_or_else(|| format!("no loop holds an answer to {reference}"))?;
    let row = run
        .waiting()?
        .into_iter()
        .find(|row| row.reference == reference && row.kind == WaitingKind::Question)
        .ok_or_else(|| format!("`{reference}` is no question on the waiting list"))?;
    let answered = Evidence::<Answered>::read(dir)?;
    let asked = super::issuing::occurrence(dir, Some(&run.dir), &row)?;
    let words = match answered.to(&asked) {
        Some(answer) => Some(answer.words()),
        None => pending(dir, &answered, &asked)?,
    };
    Ok((row, asked, words))
}

/// Whether the operator has answered the listed question `reference`.
///
/// # Errors
/// As [`answer_to`]: nobody may act then as if there were none.
pub(super) fn is_answered(run: &Run, reference: &str) -> Result<bool, String> {
    if loop_of(run).is_none() {
        return Ok(false);
    }
    Ok(answer_to(run, reference)?.2.is_some())
}

/// Whether `why` is a [`question`].
pub(super) fn asks(why: &str) -> bool {
    withheld_words::broken_session(deciding::words(why)).is_some()
}

/// Count each agent of `holds` that has been silent for [`SILENT_SECONDS`] as ended, and
/// keep since when the others are. No successor shares a clone with one: see [`leave`].
/// A line for each.
fn count_silent(run: &Run, dir: &Path, holds: &[Hold]) -> Result<Vec<String>, String> {
    let path = dir.join(SILENT);
    let had = super::granting::read_ledger(&path)?;
    let now = jiff::Timestamp::now().as_second();
    let (mut kept, mut lines) = (String::new(), Vec::new());
    for hold in holds.iter().filter(|hold| hold.kind == Kind::Unsure) {
        let key = format!("{}\t{}\t", hold.id, hold.who);
        let since = had
            .lines()
            .find_map(|line| line.strip_prefix(&key)?.parse().ok());
        let since: i64 = since.unwrap_or(now);
        // One that still works with it would lose its clone.
        let beside = |own: &Hold| {
            own.kind == Kind::Running && own.steps.iter().any(|step| hold.steps.contains(step))
        };
        if now - since < SILENT_SECONDS || holds.iter().any(beside) {
            let _ = writeln!(kept, "{key}{since}");
            continue;
        }
        let steps = written_by(run, hold)?;
        // So would a job of it.
        let stopped = stop_jobs_of(run, dir, hold, &steps)?;
        let all_gone = stopped.iter().all(|line| line.starts_with("stopped "));
        lines.extend(stopped);
        if !all_gone {
            let _ = writeln!(kept, "{key}{since}");
            continue;
        }
        // Its successor has a branch of its own, and it can't merge or give up any more.
        if let Some(project) = hold.repairs.as_deref().filter(|own| *own != ANY_PROJECT) {
            let replaced = replace_agent_for_epic(project, super::binding::is_gitlab(&run.epic()));
            if replaced != Ok(true) {
                let why = replaced.err();
                let why = why.unwrap_or_else(|| "the merge it asked for hasn't ended".to_owned());
                let why = one_line(&why);
                lines.push(format!("{KEPT_REPAIR}{project} {}: {why}", hold.who));
                let _ = writeln!(kept, "{key}{since}");
                continue;
            }
        }
        if let Err(why) = leave(run, &steps) {
            let (of, why) = (steps.join(","), one_line(&why));
            lines.push(format!("{KEPT_CLONES}{of} {}: {why}", hold.who));
            let _ = writeln!(kept, "{key}{since}");
            continue;
        }
        let why = format!(
            "silent for {} minutes, so it counts as ended",
            (now - since) / 60
        );
        settle(dir, &hold.id, &hold.who, &why)?;
        lines.push(format!("ended {}: {why}", hold.who));
    }
    if kept != had {
        write_atomic(&path, &kept)?;
    }
    Ok(lines)
}

/// Stop the jobs that the session of `hold` left of `steps`: a line for each.
fn stop_jobs_of(
    run: &Run,
    dir: &Path,
    hold: &Hold,
    steps: &[String],
) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    for dir in session_runs(dir, &run.epic(), hold.session, &hold.id)? {
        let old = Run { dir };
        let mut left = swept(&old, None)?;
        left.retain(|(step, _)| steps.contains(step));
        lines.extend(stop_step_jobs(&old, &left, STOP_REASON)?);
    }
    Ok(lines)
}

/// The steps in whose clones the silent agent `hold` may write: its own, and of one whose
/// step nobody knows, each that this run has given to no agent yet.
fn written_by(run: &Run, hold: &Hold) -> Result<Vec<String>, String> {
    if let Some(step) = &hold.of {
        return Ok(vec![step.clone()]);
    }
    // The repair of a default branch is no step's.
    if (hold.repairs.as_deref()).is_some_and(|project| project != ANY_PROJECT) {
        return Ok(Vec::new());
    }
    let mut steps = Vec::new();
    for step in &hold.steps {
        let given = last_request(&dir_of(run, step))?.is_some_and(|last| last.given.is_some());
        if !given {
            steps.push(step.clone());
        }
    }
    Ok(steps)
}

/// Move the clones of `steps` aside, whose last agent may write in them without anybody
/// knowing, and take their `.git` from them: one agent alone writes to a branch. Each
/// call of an agent goes into its clone by its path, so it finds none, and no git command
/// works in there, whatever remotes it has. The successor makes a clone of its own. What
/// wasn't pushed stays in there.
///
/// # Errors
/// A place that may have such a clone can't be read, or a clone can't be moved: then the
/// agent may still write in it.
pub(super) fn leave(run: &Run, steps: &[String]) -> Result<(), String> {
    for step in steps {
        for clone in cleaning::clones_to_leave(run, step)? {
            let failed = |error: std::io::Error| format!("{}: {error}", clone.display());
            let (Some(dir), Some(name)) =
                (clone.parent().and_then(Path::parent), clone.file_name())
            else {
                continue;
            };
            let (git, left) = (clone.join(".git"), clone.join(GIT_LEFT));
            if git.symlink_metadata().is_ok() && left.symlink_metadata().is_err() {
                fs::rename(&git, &left).map_err(failed)?;
            }
            if left.symlink_metadata().is_ok() {
                // Without it git would look for a repository above.
                write_atomic(&git, "gitdir: /dev/null/the-agent-counts-as-ended\n")?;
            }
            let aside = dir.join(CLONES_LEFT);
            fs::create_dir_all(&aside).map_err(|error| format!("{}: {error}", aside.display()))?;
            let had = super::file_names(&aside).len();
            let to = aside.join(format!("{}-{}", name.to_string_lossy(), had + 1));
            fs::rename(&clone, &to).map_err(failed)?;
            let note = format!(
                "the clone of an agent that fell silent is left at {}, its .git as {GIT_LEFT}",
                to.display()
            );
            run.log(step, &waiting::log_line(&utc_now(), "note", &note))?;
        }
    }
    Ok(())
}

/// Count the agent `who` of this run's own session, silent long after it was told to stop,
/// as ended. The next session goes on with its `step`, in a clone of its own.
///
/// # Errors
/// As [`leave`], and a file that can't be written: it doesn't count as ended then.
pub(super) fn retire(run: &Run, who: &str, step: &str) -> Result<(), String> {
    let dir = loop_of(run).ok_or("the run is no loop's")?;
    leave(run, &[step.to_owned()])?;
    settle(
        &dir,
        &run.session().1,
        who,
        "silent after its time was over, so it counts as ended",
    )
}

/// Count the agent `who` of this run's own session, silent for long, as ended.
///
/// # Errors
/// The record can't be written.
pub(super) fn count_ended(run: &Run, who: &str) -> Result<(), String> {
    let dir = loop_of(run).ok_or("the run is no loop's")?;
    let why = "silent for an hour, so it counts as ended";
    settle(&dir, &run.session().1, who, why)
}

/// Who of this run's own session counts as ended.
///
/// # Errors
/// The record can't be read.
pub(super) fn counted_ended(run: &Run) -> Result<BTreeSet<String>, String> {
    let (Some(dir), key) = (loop_of(run), run.session().1) else {
        return Ok(BTreeSet::new());
    };
    let all = settled(&dir)?.into_iter();
    Ok(all
        .filter(|(id, _)| *id == key)
        .map(|(_, who)| who)
        .collect())
}

/// Take the operator's recorded answer to the question `reference` as the end
/// of the agents it names.
fn confirm(run: &Run, dir: &Path, reference: &str) -> Result<(), String> {
    let (row, ..) = answered_question(run, reference)?;
    if !asks(&row.why) {
        return Err(format!("{reference} asks of no broken session's agents"));
    }
    for hold in all_holds(run)?
        .iter()
        .filter(|hold| hold.kind.agent() && names(&row.why, hold))
    {
        settle(
            dir,
            &hold.id,
            &hold.who,
            &format!("the operator's answer to {reference}"),
        )?;
    }
    super::steps::settle_two(run, reference, None, None, &Pace::real()).map(drop)
}

/// Bring each hand-back no session recorded into this run, once nothing that
/// may still act holds its step, for `record` to take: one at a time, the
/// oldest first, so none replaces another still to be recorded. With none of a
/// step left, bring the files of each earlier run of it, the oldest first.
fn carry_left(run: &Run, dir: &Path) -> Result<Vec<String>, String> {
    let holds = all_holds(run)?;
    let busy: BTreeSet<&String> = holds
        .iter()
        .filter(|hold| !hold.kind.left_behind())
        .flat_map(|hold| &hold.steps)
        .collect();
    let mut waiting = Vec::new();
    let mut here = BTreeSet::new();
    for hold in &holds {
        let (Kind::Handback(to_carry), Some(old)) = (hold.kind, &hold.old) else {
            continue;
        };
        for step in &hold.steps {
            if !to_carry || own_waits(run, step)? {
                here.insert(step);
            } else if !busy.contains(step) {
                let file = old.join("steps").join(step).join("handback.md");
                waiting.push((modified(&file), old, step, &hold.id));
            }
        }
    }
    waiting.sort();
    let mut to_bring = Vec::new();
    for (_, old, step, id) in waiting {
        if here.insert(step) {
            to_bring.push((old, step, id, true));
        }
    }
    // The holds are in the order of the sessions and of each one's runs.
    for hold in holds.iter().filter(|hold| hold.kind == Kind::Files) {
        for step in &hold.steps {
            if let Some(old) = &hold.old
                && !here.contains(step)
                && !busy.contains(step)
            {
                to_bring.push((old, step, &hold.id, false));
            }
        }
    }
    let mut lines = Vec::new();
    let mut failed = BTreeSet::new();
    for (old, step, id, handback) in to_bring {
        if failed.contains(step) {
            continue;
        }
        match carry_step(run, &Run { dir: old.clone() }, step, handback) {
            Ok(carried) => {
                lines.extend(carried);
                let why = format!("{INTO}{}", run.dir.display());
                settle(dir, id, &files_of(old, step), &why)?;
            }
            Err(why) => {
                failed.insert(step);
                lines.push(format!("uncarried {step} {}", one_line(&why)));
            }
        }
    }
    Ok(lines)
}

/// Whether an agent that stopped with its session may still read as at work:
/// it is quiet for `QUIET_SECONDS` once this run is as old.
fn may_look_at_work(run: &Run) -> bool {
    read_pairs(&run.dir.join(RUN_TSV))
        .get("started")
        .and_then(|time| time.parse::<jiff::Timestamp>().ok())
        .is_some_and(|started| {
            jiff::Timestamp::now().as_second() - started.as_second() < QUIET_SECONDS
        })
}

/// `recover`: stop the jobs whose agents have ended, carry the hand-backs no
/// session recorded and the files of the steps under way, ask the operator about each agent whose end can't be
/// told, or count it as ended once it was silent for long, settle each session with nothing left, and print what is still held.
///
/// # Errors
/// Refuses protocol 1 and a `--confirmed` with no recorded answer.
pub fn recover(args: &RecoverArgs) -> Verb {
    let run = Run::open(&args.run)?;
    run.protocol()?;
    let Some(dir) = loop_of(&run) else {
        return Ok(Outcome::ok(vec!["recovered".to_owned()]));
    };
    if let Some(reference) = &args.confirmed {
        confirm(&run, &dir, reference)?;
    }
    let alone = protocol::decides_alone(run.protocol()?);
    let mut lines = if alone {
        count_silent(&run, &dir, &all_holds(&run)?)?
    } else {
        Vec::new()
    };
    let rows = broken_before(&run, &dir)?;
    for row in &rows {
        let broken = Broken::read(&run, &dir, row)?;
        let holds = broken.left()?;
        // A job goes once no agent that could still need it is left.
        let busy = |step: &str| {
            let (mut steps, finished) = steps_now(&broken.now, &broken.then, Some(step));
            steps.extend(finished);
            holds.iter().any(|hold| {
                hold.kind.agent()
                    && (steps.is_empty()
                        || hold.all_steps().iter().any(|name| steps.contains(name)))
            })
        };
        for old in &broken.runs {
            let free: Vec<_> = swept(old, None)?
                .into_iter()
                .filter(|(step, _)| !busy(step))
                .collect();
            lines.extend(stop_step_jobs(old, &free, STOP_REASON)?);
        }
        let own = jobs_of_drivers(&run, &row.id)?;
        lines.extend(stop_step_jobs(&run, &own, STOP_REASON)?);
    }
    lines.extend(carry_left(&run, &dir)?);
    for row in &rows {
        if left_by(&run, &dir, row)?.is_empty() {
            settle(&dir, &row.id, "-", "its agents and jobs have ended")?;
            lines.push(format!("recovered session {}", row.session));
        }
    }
    if late_costs::any_ended(&run)? {
        // What of the run itself fails ends the command, and a forge that is away doesn't.
        let carry = async |forge: &dyn RunForge, _: &Pace| Ok(carry_ended(forge, &run).await);
        lines.extend(
            with_forge(&run.epic(), carry)
                .unwrap_or_else(|why| Ok(vec![format!("carried unread {}", one_line(&why))]))?,
        );
    }
    let holds = all_holds(&run)?;
    ask(&run, &holds, alone, &mut lines)?;
    lines.extend(holds.iter().map(Hold::line));
    if holds.is_empty() {
        lines.push("recovered".to_owned());
    }
    Ok(Outcome::ok(lines))
}

/// Ask the operator about each agent of `holds` whose end can't be told, and take back
/// what is no longer asked.
///
/// Where the run decides `alone`, it asks about jobs only: an agent ends by its silence.
fn ask(run: &Run, holds: &[Hold], alone: bool, lines: &mut Vec<String>) -> Result<(), String> {
    let mut asked: Vec<String> = Vec::new();
    for row in run
        .waiting()?
        .into_iter()
        .filter(|row| row.kind == WaitingKind::Question)
    {
        // What another asked alone is settled where it is asked.
        if !asks(&row.why) || (alone && !deciding::is_at_wall(&row.why)) {
            continue;
        }
        let left: BTreeSet<String> = holds
            .iter()
            .filter(|hold| names(&row.why, hold))
            .flat_map(Hold::all_steps)
            .collect();
        let ended = if left.is_empty() {
            "each agent it names has ended"
        } else if row.holds.iter().all(|step| left.contains(step))
            || answered_question(run, &row.reference).is_ok()
        {
            asked.push(row.why);
            continue;
        } else {
            "no agent it names holds some of its steps any longer"
        };
        super::steps::settle_two(run, &row.reference, None, Some(ended), &Pace::real())?;
    }
    let mut groups: BTreeMap<&str, Vec<&Hold>> = BTreeMap::new();
    for hold in holds
        .iter()
        .filter(|hold| hold.kind == Kind::UnreadJob || (hold.kind == Kind::Unsure && !alone))
        .filter(|hold| !asked.iter().any(|why| names(why, hold)))
    {
        groups.entry(&hold.id).or_default().push(hold);
    }
    let order = run.table()?.steps;
    for (id, group) in groups {
        // One question for all that stopped with the session (#10077).
        let at_work = |hold: &Hold| hold.kind == Kind::Running && hold.id == id;
        if may_look_at_work(run) && holds.iter().any(at_work) {
            continue;
        }
        let of_group: BTreeSet<String> = group.iter().flat_map(|hold| hold.all_steps()).collect();
        let steps: Vec<String> = order
            .iter()
            .map(|step| step.name.clone())
            .filter(|name| of_group.contains(name))
            .collect();
        let mut question = question(&group, &steps.join(", "));
        if alone {
            question = deciding::at_wall("person", &question)?;
        }
        let reference = ask_once(run, &steps, &question)?;
        lines.push(format!("asked {reference} {}", steps.join(",")));
    }
    Ok(())
}
