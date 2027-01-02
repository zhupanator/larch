//! `session` (#9739): the session of a protocol-3 epic, driven by one command.
//!
//! Each call reconciles what runs with the host's records, prepares the starts
//! that the scheduler allows, starts the steps' own jobs, and returns one
//! action: what the host alone can do, a result to record, a judgment, a wait
//! or the session's end. It waits itself, once for everything under way, and
//! only while nothing else is ready.
//!
//! What it knows is on disk before the host gets an action, so a call that was
//! cut off is made again: see [`super::session_requests`].

use super::{
    COUNTED_FILE, HostMode, ImplementEpicCommand, LIMIT_FILE, Outcome, Run, SessionArgs, Verb,
    advancing::{left_by, live_jobs, long_check},
    argument,
    binding::Pace,
    carrying::{CONTINUATION_READ, EPIC_CONTINUATION},
    cleaning, debugging, deciding_alone, declined, dispatch, handles, landing_left,
    ledger::{APPROVALS_LEFT, ledger},
    named_step,
    one_owner::{self, OWNER},
    outcomes, outside, owed_checks, own_merge, progress, read_optional_file,
    recording::{RecordLock, StateLock},
    recovering::{self, KEPT_CLONES, KEPT_REPAIR, loop_of, may_act},
    red_main::{PAUSED, forget_try, loop_file, next_waits, note_try},
    repair_children,
    replying::{jobs_stopped, modified, stop_for_successor},
    review_first::{
        dispatch::{job_files, start_step_job},
        older_waiting,
    },
    revision::SUPERSEDED,
    session_requests::{
        ANY_PROJECT, Evidence, FAILED_STARTS, RED, RED_AT_START, SKILL, UNPREPARED, back, count,
        dir_of, of_any, operation_of, red_project, repaired, requests_of, save, save_operation,
        unused_briefs,
    },
    steps::{self, CALLED},
    telling,
    watching::{self, AgentEnd, mtime, price_now},
    write_atomic,
};
use crate::red_main_commands::{
    give_to_agent, give_up_for_epic, replace_agent_for_epic, take_from_agent,
};
use clap::Parser;
use larch_core::{
    ENV_LARCH_CLAUDE_PID,
    implement_epic::{
        brief::{NextPhase, Phase, Role},
        grand_driver::cycle_of,
        handback::{Verdict, recording::last_record, v2::parse_owner_v2},
        is_token,
        one_owner::{Mode, Owner, owner, still_counts, unanswered},
        protocol,
        requests::{
            ACTION, Acknowledged, Back, Cause, Channel, Due, How, Launch, OPERATION_FILE,
            Operation, Reason, Request, Seen, Stands, failed_starts,
        },
        scheduler,
        settings::Settings,
        table::{self, StateTable, Step, StepKind, StepState, WaitingRow, one_line},
        timeline, utc_now,
        waiting::person_holds,
        watch::{Event, look},
        withheld_words,
    },
    issue_places::Asker,
    review_engine::subject::Digest,
    shell_quote,
};
use std::{
    cell::{OnceCell, RefCell},
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

/// The run's lock: one call of the command at a time.
const LOCK: &str = ".session.lock";
/// The key of the action that asks for an ended agent's reply.
const REPLY: &str = "reply";
/// What the name of the action begins with that hands a bug of larch to the
/// debugger, before the bug's entry.
const NOTICE: &str = "notice:";
/// The action that tells the loop's driver of new questions.
const QUESTIONS: &str = "notice:questions";
/// The action that has the session settle its inbox, and the one for answers that no
/// question is known for.
const INBOX: &str = "inbox";
const UNMATCHED: &str = "unmatched";
/// How the key of [`INBOX`] goes on where it can't be read: it has no lines then.
const UNREAD: &str = "unread: ";
/// The action that ends a session whose epic `finish` has to close first, and the one for
/// an end that something keeps from being complete.
const PHASE_DONE: &str = "phase-done";
const ENDS: &str = "ending";
/// How the action ends that asks about the older defects of a step's review.
const OLDER: &str = ":older";
/// What the name of the action begins with that has the session decide a question.
pub(super) const QUESTION: &str = "question:";
pub(super) mod ending;
mod grand;
pub(super) mod phases;
mod places;
pub(super) mod results;
use declined::{Declined, Of as DeclinedOf};
use ending::Ending;
use places::Asked;
use results::Of;

/// The keys of the actions given and still open, a line each, so that one that
/// can't be settled doesn't keep the others back.
const TOLD: &str = "session-told";
/// The key of the last action given, whichever way it came.
const GIVEN: &str = "session-given";
/// What stands before the key of one that a look made.
const LOOKED: &str = "\t";
/// How long a call waits while only pauses are left: a host ends one after 600 seconds.
const REST_SECONDS: u64 = 540;
/// Says that the run's start tried the steps that were given up before once more.
const AGAIN: &str = "tried-again";
/// The steps whose agent fell silent in this session.
const RETIRED: &str = "retired";

type StartJob<'a> = &'a dyn Fn(&Path, &str, &[String], u32) -> Result<String, String>;

/// What the command does outside the run's files, as a test replaces it.
pub(super) struct Ports<'a> {
    pub verb: &'a dyn Fn(ImplementEpicCommand) -> Verb,
    /// Starts a job of the step's directory, by its name and its command's
    /// words, for so many seconds.
    pub start: StartJob<'a>,
    /// The plugin's root.
    pub root: &'a str,
}

#[derive(Parser)]
struct Line {
    #[command(subcommand)]
    verb: ImplementEpicCommand,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Confirm,
    Start,
    Wake,
    Stop,
    /// A message to an agent that nothing waits for.
    Send,
    Record,
    Judge,
    Wait,
    End,
}

impl Kind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Confirm => "confirm",
            Self::Start => "start",
            Self::Wake => "wake",
            Self::Stop => "stop",
            Self::Send => "send",
            Self::Record => "record",
            Self::Judge => "judge",
            Self::Wait => "wait",
            Self::End => "end",
        }
    }

    /// Whether it sets an agent to work.
    const fn begins(self) -> bool {
        matches!(self, Self::Start | Self::Wake)
    }

    /// What the session's own model is woken for by it.
    const fn reason(self) -> Reason {
        match self {
            Self::Confirm | Self::Start | Self::Wake | Self::Stop | Self::Send => Reason::Host,
            Self::Record => Reason::Record,
            Self::Judge | Self::End => Reason::Judgment,
            Self::Wait => Reason::Wait,
        }
    }
}

/// One action that could be given now.
struct Act {
    kind: Kind,
    name: String,
    /// What makes it the same action at the next call.
    key: String,
    lines: Vec<String>,
    /// Made by a look at the run, which every call has: not by the pass after it, which
    /// stops at the barrier.
    looked: bool,
}

impl Act {
    fn new(kind: Kind, name: &str, key: &str, lines: Vec<String>) -> Self {
        Self {
            kind,
            name: name.to_owned(),
            key: one_line(&format!("{} {name} {key}", kind.as_str())),
            lines,
            looked: false,
        }
    }

    fn judge(name: &str, why: &str) -> Self {
        Self::new(
            Kind::Judge,
            name,
            why,
            vec![format!("why {}", one_line(why))],
        )
    }
}

/// What one look at every step found.
#[derive(Default)]
struct View {
    acts: Vec<Act>,
    /// The steps under way, each with what it is held for.
    holds: BTreeMap<String, String>,
    /// Whether one of them goes on without the session's next answer.
    moving: bool,
    /// What only pauses, whichever question or job it is of now.
    paused: BTreeSet<String>,
    /// The steps, cycles and other parts whose look ended early: what else they have is
    /// unknown.
    cut: BTreeSet<String>,
    /// What an earlier session left, as `next` tells it.
    recovering: Vec<String>,
    /// The steps whose starts the host failed too often, and why.
    broken: BTreeMap<String, String>,
    /// The projects, or [`ANY_PROJECT`], that an agent of no request of this run repairs,
    /// or may.
    red: Vec<String>,
    /// The steps whose next request can't be prepared or given.
    failed: Vec<String>,
    /// Something is settled before anything else, so nothing is recorded yet:
    /// what an earlier session left may still be carried in over it.
    barred: bool,
    /// The steps that an earlier session's agent or job may still work on.
    left_at_work: BTreeMap<String, bool>,
    /// A result was recorded, or refused: the look is made again.
    taken: bool,
    /// The steps with a result recorded since the last checkpoint.
    unsaved: Vec<String>,
}

impl View {
    /// What a wait watches: any change of it ends the wait.
    fn mark(&self) -> String {
        let keys: Vec<&str> = self.acts.iter().map(|act| act.key.as_str()).collect();
        format!("{keys:?} {:?} {:?}", self.holds, self.recovering)
    }

    /// What isn't settled: the actions given before, the steps that no agent
    /// could be started for, and the waiting list.
    fn left(&self, pass: &Pass) -> Vec<String> {
        let open = self.acts.iter().map(|act| {
            let why = act.lines.iter().find_map(|line| line.strip_prefix("why "));
            let why = why.filter(|why| !act.key.contains(why));
            let why = why.map_or_else(String::new, |why| format!(": {why}"));
            format!("open {}{why}", act.key)
        });
        let broken = self.broken.iter();
        open.chain(self.recovering.iter().cloned())
            .chain(broken.map(|(step, why)| format!("unstartable {step} {why}")))
            .chain(pass.rows.iter().cloned())
            .collect()
    }

    /// Hold `step` for what goes on by itself, or may.
    fn hold(&mut self, step: &str, why: &str) {
        self.moving = true;
        self.stop(step, why);
    }

    /// Hold `step`, which is tried again after a pause: `of` names it in each of them.
    fn pause(&mut self, step: &str, of: &str, why: &str) {
        self.paused.insert(of.to_owned());
        self.stop(step, why);
    }

    /// Hold `step`, whose next request `why` keeps back, and tell of it.
    fn fail(&mut self, step: &str, why: &str) {
        self.stop(step, &format!("uncertain: {why}"));
        let why = format!("no request of {step} could be prepared: {why}");
        self.acts.push(Act::judge(step, &why));
        self.failed.push(step.to_owned());
    }

    /// Hold `step` until the session answers.
    fn stop(&mut self, step: &str, why: &str) {
        self.holds.insert(step.to_owned(), one_line(why));
    }
}

struct Driver<'a> {
    run: &'a Run,
    ports: &'a Ports<'a>,
    pace: &'a Pace,
    settings: &'a Settings,
    began: i64,
    /// For how many seconds at most it waits.
    most: u64,
    /// What this call has recorded, or tried to.
    tried: RefCell<BTreeSet<String>>,
    /// What the last pass asked of the machine's places.
    asked: RefCell<Asked>,
    /// Who asks for them, looked up once.
    asker: OnceCell<Asker>,
}

/// `session`: the session's next action.
///
/// # Errors
/// Refuses a run whose protocol has no session command, an answer that
/// contradicts the records, and a file that can't be read.
pub fn session(args: &SessionArgs) -> Verb {
    let run = driven(args)?;
    let root = std::env::var("CLAUDE_PLUGIN_ROOT").map_err(|_| "CLAUDE_PLUGIN_ROOT is unset")?;
    let ports = Ports {
        verb: &dispatch,
        start: &start_step_job,
        root: &root,
    };
    session_at(&run, args, &ports, &Pace::real(), &Run::settings()?)
}

/// The run of `args`, whose protocol has a session command.
fn driven(args: &SessionArgs) -> Result<Run, String> {
    let run = Run::open(&args.run)?;
    let own = run.protocol()?;
    if protocol::drives_session(own) {
        Ok(run)
    } else {
        Err(format!(
            "an epic of protocol {own} has no `session` command: its session follows its brief"
        ))
    }
}

/// [`session`] on `run`, with what it reaches outside the run's files.
///
/// # Errors
/// As [`session`].
pub(super) fn session_at(
    run: &Run,
    args: &SessionArgs,
    ports: &Ports<'_>,
    pace: &Pace,
    settings: &Settings,
) -> Verb {
    let _lock = RecordLock::take(run.dir.join(LOCK), "session", "command")?;
    let driver = Driver {
        run,
        ports,
        pace,
        settings,
        began: pace.now(),
        most: if args.rest {
            REST_SECONDS
        } else {
            settings.await_seconds
        },
        tried: RefCell::default(),
        asked: RefCell::default(),
        asker: OnceCell::new(),
    };
    driver.is_the_newest()?;
    declined::begin(run)?;
    driver.answered(args)?;
    driver.go_on()
}

/// Whether `run` has a session command and may begin no repair of a red default
/// branch any more.
///
/// # Errors
/// Names a run whose protocol can't be read.
pub(super) fn repairs_nothing(run: &Run) -> Result<bool, String> {
    Ok(protocol::drives_session(run.protocol()?) && halted(run))
}

/// Whether nothing may land in `run`: the tripwire, or an approval rule that a
/// landing lifted and no restore has put back.
fn halted(run: &Run) -> bool {
    run.exists("tripped") || !approvals_left(run).is_empty()
}

/// What the last restore of the approvals left, or why it can't be read.
fn approvals_left(run: &Run) -> String {
    let left = run.read_kept(APPROVALS_LEFT);
    left.unwrap_or_else(|why| why).trim().to_owned()
}

impl Driver<'_> {
    /// One verb of this command's group, with every check it has for anybody.
    fn verb(&self, words: &[&str]) -> Verb {
        let words = std::iter::once("implement-epic").chain(words.iter().copied());
        let line = Line::try_parse_from(words).map_err(|error| error.to_string())?;
        (self.ports.verb)(line.verb)
    }

    fn of_step(&self, verb: &str, step: &str, more: &[&str]) -> Verb {
        let run = self.run_dir();
        let mut words = vec![verb, "--run", &run, "--step", step];
        words.extend(more);
        self.verb(&words)
    }

    /// `step <operation> <step>`.
    fn move_step(&self, operation: &str, step: &str) -> Verb {
        self.verb(&["step", "--run", &self.run_dir(), operation, step])
    }

    fn run_dir(&self) -> String {
        self.run.dir.display().to_string()
    }

    /// The run's directory in a command that is printed.
    fn run_argument(&self) -> String {
        argument(&self.run.dir)
    }

    fn dir(&self, step: &str) -> PathBuf {
        dir_of(self.run, step)
    }

    /// Whether nothing new may begin: the tripwire, or a session winding down.
    fn stopping(&self) -> bool {
        halted(self.run) || self.run.drains()
    }

    /// Take the host's answer to the last action.
    fn answered(&self, args: &SessionArgs) -> Result<(), String> {
        if let Some(host) = args.host {
            let mode = match host {
                HostMode::Wakes => Mode::Wakes,
                HostMode::Waits => Mode::Waits,
            };
            return one_owner::keep_mode(self.run, mode);
        }
        if let Some(name) = &args.done {
            if name == QUESTIONS {
                return Ok(());
            }
            if let Some(entry) = notice_of(name) {
                return debugging::pass_on(self.run, &[entry.to_owned()]).map(drop);
            }
            return self.recorded(name);
        }
        if let Some(name) = &args.declined {
            return self.declined(name, args);
        }
        let failed = args.failed.as_deref();
        if failed == Some(QUESTIONS) || failed.and_then(notice_of).is_some() {
            // It stays unsent, so the hand-back tells of it, and of a question the end
            // asks or the next session tells.
            return Ok(());
        }
        if let Some(name) = args.started.as_ref().or(args.failed.as_ref()) {
            let why = args.why.as_deref().unwrap_or("-");
            return self.answer_of_host(name, args.agent.as_deref(), (How::Failed, why));
        }
        Ok(())
    }

    /// The host's call for the request `name` started `agent`, or none: how that ends the
    /// request, and why.
    fn answer_of_host(
        &self,
        name: &str,
        agent: Option<&str>,
        (how, why): (How, &str),
    ) -> Result<(), String> {
        let missing = || format!("no request `{name}` was made: nothing was changed");
        let (step, number) = Request::named(name)
            .filter(|(step, _)| is_token(step) || *step == RED || cycle_of(step).is_some())
            .ok_or_else(missing)?;
        let dir = self.dir(step);
        let mut request = requests_of(&dir)?
            .into_iter()
            .find(|request| request.number == number)
            .ok_or_else(missing)?;
        if let Some(agent) = agent {
            let agent = agent.strip_prefix("agent-").unwrap_or(agent);
            return self.started(&dir, request, agent);
        }
        if request
            .ended
            .as_ref()
            .is_some_and(|end| end.how == How::Failed)
        {
            return Ok(());
        }
        if request.given.is_none() || !request.is_open() {
            return Err(format!("{name} waits for no answer: nothing was changed"));
        }
        // The records of the host prove an agent, whatever its answer was.
        let launched = Evidence::read(self.run)?.launched(&request);
        let known = request.acknowledged.as_ref();
        let known = known.map(|known| known.agent.clone()).or(launched);
        if let Some(agent) = known {
            self.started(&dir, request, &agent)?;
            return Err(format!(
                "{name} did start agent {agent}: it is taken for started"
            ));
        }
        self.unlaunch(&dir, &mut request, how, why)?;
        if how == How::Failed && request.channel == Channel::Wake {
            // What it said of this host was wrong, or holds no more.
            one_owner::forget_mode(self.run)?;
        }
        Ok(())
    }

    /// A call for the action `name` was declined: nobody makes it again in this session, and
    /// only what needs it waits.
    fn declined(&self, name: &str, args: &SessionArgs) -> Result<(), String> {
        let refused = |why: &str| Err(format!("{why}: nothing was changed"));
        if name == QUESTIONS || notice_of(name).is_some() {
            // Unsent, as one that failed.
            return Ok(());
        }
        let call = args.call.as_deref().unwrap_or_default();
        if !is_token(call) {
            return refused(&format!(
                "`{call}` is no name of a call: give the verb or the tool alone"
            ));
        }
        let table = self.run.table()?;
        let mut holds = args.holds.as_deref().map_or_default(table::list);
        for step in &holds {
            named_step(&table, step)?;
        }
        let Some(key) = self.key_given(name)? else {
            return refused(&format!("no action `{name}` is open"));
        };
        // One that can't be read has no lines to name.
        let is_unread = key.contains(&format!(" {INBOX} {UNREAD}"));
        let inbox = if [INBOX, UNMATCHED].contains(&name) && !is_unread {
            self.inbox_lines()?
        } else {
            Vec::new()
        };
        let line = match &args.word {
            None if !inbox.is_empty() => {
                return refused("name the line of the inbox that it was about with --word");
            }
            None => None,
            Some(word) => {
                let line = inbox.iter().find_map(|line| {
                    let (kind, rest) = line.split_once('\t')?;
                    let (id, rest) = rest.split_once('\t')?;
                    (id == word).then_some((kind, rest))
                });
                let Some((kind, rest)) = line else {
                    return refused(&format!("the action `{name}` has no open line `{word}`"));
                };
                // Of a word the kind stands first. An agent's report binds nobody.
                let words = match kind {
                    "answer" => Some(rest),
                    "word" => rest.split_once('\t').map(|(_, words)| words),
                    _ => None,
                };
                Some((word.as_str(), words))
            }
        };
        let step = subject(&key);
        // No step waits for the filing of what its review found besides.
        if table.get(step).is_some()
            && !name.ends_with(OLDER)
            && !holds.iter().any(|held| held == step)
        {
            holds.push(step.to_owned());
        }
        let why = args.why.as_deref().unwrap_or("-");
        let request = Request::named(name).and_then(|(_, number)| {
            let begins = [Kind::Start, Kind::Wake, Kind::Confirm].map(Kind::as_str);
            let begins = begins.contains(&key.split(' ').next()?);
            begins.then_some(number)
        });
        let request = match request {
            Some(number) => {
                (requests_of(&self.dir(step))?.into_iter()).find(|request| request.number == number)
            }
            None => None,
        };
        let of = request.as_ref().map_or_else(
            || DeclinedOf::act(&key),
            |request| DeclinedOf::agent(&key, &worked_for(request)),
        );
        if request.is_some_and(|request| {
            request.given.is_some() && request.acknowledged.is_none() && request.is_open()
        }) {
            // Its agent is none the worse for it, and the host neither. Why is for the
            // hand-back alone.
            let ended = (How::Withdrawn, "the call was declined");
            self.answer_of_host(name, None, ended)?;
        }
        if line.is_some_and(|(_, words)| words.is_some()) {
            self.take_back_briefs(&table)?;
        }
        let call = declined::Call {
            name: call,
            why,
            holds: &holds,
        };
        declined::keep(self.run, of, line, &call)
    }

    /// The key of the action `name` that the session agent has: the last one given, or one
    /// that is still open.
    fn key_given(&self, name: &str) -> Result<Option<String>, String> {
        let is_it = |key: &String| key.split(' ').nth(1) == Some(name);
        let last = one_line(&self.run.read_kept(GIVEN)?);
        if is_it(&last) {
            return Ok(Some(last));
        }
        Ok(self.told()?.into_keys().find(is_it))
    }

    /// Take back each start that the host hasn't got yet: its brief lacks words that bind
    /// its agent from now on.
    fn take_back_briefs(&self, table: &StateTable) -> Result<(), String> {
        for step in &table.steps {
            let dir = self.dir(&step.name);
            let last = requests_of(&dir)?.pop();
            if let Some(mut last) = last
                && last.is_open()
                && last.given.is_none()
                && last.launch.is_some()
            {
                let why = "its brief lacked the operator's newest words";
                self.unlaunch(&dir, &mut last, How::Withdrawn, why)?;
            }
        }
        Ok(())
    }

    fn started(&self, dir: &Path, mut request: Request, agent: &str) -> Result<(), String> {
        let name = request.name();
        if !is_token(agent) {
            return Err(format!("`{agent}` is no agent's id: nothing was changed"));
        }
        if let Some(known) = request.agent_id().filter(|known| *known != agent) {
            return Err(format!(
                "{name} is agent {known}'s, not {agent}'s: nothing was changed"
            ));
        }
        if request.acknowledged.is_some() {
            return Ok(());
        }
        if request.given.is_none() || !request.is_open() {
            return Err(format!("{name} waits for no answer: nothing was changed"));
        }
        request.acknowledged = Some(Acknowledged {
            at: self.pace.now(),
            agent: agent.to_owned(),
        });
        save(dir, &request)
    }

    /// The result of the operation `name` is recorded: its step is free.
    fn recorded(&self, name: &str) -> Result<(), String> {
        let result = name.strip_suffix(results::REFUSED).unwrap_or(name);
        let step = result
            .split_once(':')
            .map(|(step, _)| step)
            .or_else(|| Request::named(result).map(|(step, _)| step))
            .filter(|step| is_token(step) || cycle_of(step).is_some())
            .ok_or_else(|| {
                format!("`{name}` is no result, `<step>:<job>` or `<step>.<request>`")
            })?;
        let dir = self.dir(step);
        self.job_done(&dir, step, result)?;
        // Last: a session cut short before this acts on the lines again.
        results::acted_on(&dir, name)
    }

    /// The session has judged the ended job `name` of `step`.
    fn job_done(&self, dir: &Path, step: &str, name: &str) -> Result<(), String> {
        let Some(operation) = operation_of(dir)?.filter(|kept| kept.name() == name) else {
            // Answered before.
            return Ok(());
        };
        if job_state(dir, &operation.job).is_some() {
            return Err(format!("{name} still runs: nothing was changed"));
        }
        if self.waits_for_answers(step, dir, &operation)? {
            return Err(format!(
                "{name} waits for its reviewers' answers: nothing was changed"
            ));
        }
        if operation.verb == "chore" && chore_done(dir, &operation)? {
            let table = self.run.table()?;
            let state = super::named_step(&table, step)?.state;
            let waiting = self.run.waiting()?;
            if !state.is_finished() && !scheduler::held(&table, &waiting).contains(step) {
                return Err(format!(
                    "{name}: `{step}` is neither closed nor held by a question: nothing was changed"
                ));
            }
        }
        larch_adapters::remove_file_if_present(&dir.join(OPERATION_FILE))
    }

    /// End a start that made no agent. Its brief is moved aside first, since it
    /// would stand for an agent that nobody can find.
    fn unlaunch(
        &self,
        dir: &Path,
        request: &mut Request,
        how: How,
        why: &str,
    ) -> Result<(), String> {
        for name in unused_briefs(dir, request)? {
            let aside = format!("unlaunched-{}-{name}", request.number);
            fs::rename(dir.join(&name), dir.join(aside))
                .map_err(|error| format!("{}: {error}", dir.join(&name).display()))?;
        }
        self.off_the_list(&request.step)?;
        request.end(self.pace.now(), how, &one_line(why));
        if request.step == RED {
            let project = red_project(request);
            take_from_agent(&project, self.is_gitlab(), &repair_id(request))?;
        }
        if how == How::Withdrawn && request.step == RED {
            // First: a stop in between withdraws it again.
            forget_try(self.run, request.number)?;
        }
        save(dir, request)?;
        larch_adapters::remove_file_if_present(&dir.join("deadline"))
    }

    /// Take the step off the running list, its state kept.
    fn off_the_list(&self, step: &str) -> Result<(), String> {
        if !self.run.lists()?.running.iter().any(|name| name == step) {
            return Ok(());
        }
        if super::named_step(&self.run.table()?, step)?.state == StepState::Todo {
            // Its brief alone put it there: `give-up` is for a step under way.
            return self.unlist(step);
        }
        self.move_step("give-up", step).map(drop)
    }

    /// Take the step off the running list, and do nothing else.
    fn unlist(&self, step: &str) -> Result<(), String> {
        let _lock = StateLock::take(self.run, "session")?;
        let mut lists = self.run.lists()?;
        lists.running.retain(|name| name != step);
        self.run.save_lists(&lists)
    }

    fn go_on(&self) -> Verb {
        // The answer can have waited for a lock.
        self.is_the_newest()?;
        price_now(self.run, self.settings, self.pace)?;
        // One that a pass left, cut off, would keep its steps back for good.
        larch_adapters::remove_file_if_present(&self.run.dir.join(UNPREPARED))?;
        let mut notes = Vec::new();
        if let Some(ending) = Ending::begun(self.run)?
            && !self.run.exists(SUPERSEDED)
        {
            let note = |(step, why): (String, String)| format!("note {step}: {}", one_line(&why));
            notes.extend(self.leave_queues().into_iter().map(note));
            return self.give(&self.conclude(ending)?, &notes);
        }
        // The forge may have settled what a step waits for. A record that can't
        // be kept is told of in the pass.
        self.keep_holds().ok();
        if let Err(why) = self.verb(&["waiting-check", "--run", &self.run_dir()]) {
            notes.push(format!("note waiting-check failed: {}", one_line(&why)));
        }
        if self.is_first()? && !self.held_back()? && self.run.read_kept(AGAIN)?.is_empty() {
            deciding_alone::try_again(self.run, true)?;
            self.run.write(AGAIN, "given-up steps are tried again\n")?;
        }
        loop {
            notes.extend(self.settles()?);
            // What an earlier session left is carried in before a step is judged, and a
            // question about it goes with what it is about.
            let asks = |row: &WaitingRow| recovering::asks(&row.why);
            if !recovering::held(self.run)?.1.is_empty() || self.run.waiting()?.iter().any(asks) {
                let done = self.verb(&["recover", "--run", &self.run_dir()])?;
                let told = |line: &String| {
                    let told = ["unanswered ", "uncarried ", KEPT_REPAIR, KEPT_CLONES];
                    told.iter().any(|word| line.starts_with(word))
                };
                notes.extend(done.lines.into_iter().filter(told));
            }
            if let Some(act) = self.superseded()? {
                return self.give(&act, &notes);
            }
            let declined = declined::open(self.run)?;
            if self.run.exists(SUPERSEDED) {
                // Nothing but a new run may go on, and the call for that was declined.
                let end = self.end(&Pass::default(), &View::default(), &declined)?;
                return self.give(&end, &notes);
            }
            let mut view = self.look()?;
            // The look can have waited for the forge.
            self.is_the_newest()?;
            if view.taken {
                // What was recorded changes what every step is due.
                continue;
            }
            if !view.unsaved.is_empty() {
                notes.extend(self.checkpoint(&view));
                if self.run.exists(SUPERSEDED) {
                    continue;
                }
            }
            let mark = view.mark();
            let verdict = self.pass(&mut view)?;
            if view.taken {
                continue;
            }
            if verdict.verdict == "blocked" && !self.stopping() {
                for step in verdict.rows.iter().filter_map(|row| outside::unread(row)) {
                    view.pause(step, step, "waits until the links of its issue can be read");
                }
            }
            (view.acts).retain(|act| !declined.iter().any(|one| one.bars(&act.key)));
            let chosen = self.choose(&mut view, &verdict)?;
            // The operator can have cancelled since the look. A request that is on
            // record as given goes out.
            if !chosen.as_ref().is_some_and(|act| act.kind.begins()) {
                self.is_the_newest()?;
            }
            if let Some(act) = chosen {
                return self.give(&act, &notes);
            }
            let under_way = view.moving || verdict.waits || self.rests(&view)?;
            if !under_way {
                // Each was given before, and nothing moves before it is settled:
                // the session may end over a judgment alone.
                let ends = !verdict.barred
                    && (verdict.verdict != "go"
                        || self.stopping()
                        || !view.broken.is_empty()
                        || !declined.is_empty());
                // A question that is no wall is the session's to decide before it ends, but
                // for an end that waits for nothing.
                let decides = !self.stops()?;
                let kept = |act: &Act| {
                    act.kind != Kind::Judge || !ends || (decides && act.name.starts_with(QUESTION))
                };
                let act = match view.acts.iter().position(kept) {
                    Some(at) => view.acts.remove(at),
                    None if self.goes_on_alone(&verdict)? => continue,
                    None => self.end(&verdict, &view, &declined)?,
                };
                return self.give(&act, &notes);
            }
            // The session's end would ask them itself.
            let asked = telling::due(self.run, self.pace)?;
            if !asked.is_empty() {
                telling::handed_over(self.run, &asked, self.pace)?;
                return self.give(&self.questions_act(&asked), &notes);
            }
            // A step that began since the look changes what a wait watches.
            let mark = if verdict.began {
                self.look()?.mark()
            } else {
                mark
            };
            if !self.wait(&mark)? {
                let told = declined::told(self.run)?;
                return self.give(&self.wait_act(&view, &verdict, told), &notes);
            }
        }
    }

    /// Before the session ends over steps that wait: try what was given up once more.
    /// Whether anything goes on.
    fn goes_on_alone(&self, pass: &Pass) -> Result<bool, String> {
        if pass.barred || self.stops()? {
            return Ok(false);
        }
        Ok(pass.verdict == "blocked" && deciding_alone::try_again(self.run, false)?)
    }

    /// Whether the session ends as soon as nothing is under way.
    fn stops(&self) -> Result<bool, String> {
        Ok(self.stopping() || self.forced()?.is_some())
    }

    /// Whether nothing is decided now: the session stops, or words of the operator wait, or
    /// the continuation, that may be an answer.
    fn held_back(&self) -> Result<bool, String> {
        // One that can't be read may have such words.
        let none = |act: Option<Act>| act.is_none_or(|act| act.name != INBOX);
        Ok(!self.inbox().is_ok_and(none) || self.continuation()?.is_some() || self.stops()?)
    }

    /// Settle what code can, unless it is [`Self::held_back`].
    fn settles(&self) -> Result<Vec<String>, String> {
        if self.held_back()? {
            return Ok(Vec::new());
        }
        let notes = deciding_alone::settle_rows(self.run, self.pace);
        Ok(notes.unwrap_or_else(|why| vec![format!("note {}", one_line(&why))]))
    }

    /// Whether the session waits for the pauses in `view`: not when it stops, nor when
    /// nothing has got past them for a day.
    fn rests(&self, view: &View) -> Result<bool, String> {
        let long = deciding_alone::paused_for_long(self.run, &view.paused, self.pace.now())?;
        Ok(!view.paused.is_empty() && !long && !self.stops()?)
    }

    /// Refuse a session that has ended, or that another one came after: it writes and
    /// starts nothing more.
    fn is_the_newest(&self) -> Result<(), String> {
        handles::session_goes_on(self.run).map_err(|why| format!("{why}: nothing was started"))
    }

    /// Wait for a change of what `mark` says, no longer than the rest of this
    /// call's time: whether there was one.
    fn wait(&self, mark: &str) -> Result<bool, String> {
        let most = i64::try_from(self.most).unwrap_or(150);
        let every = i64::try_from(self.settings.watch_seconds).unwrap_or(60);
        let stopping = self.stopping();
        let mut priced = self.began;
        while self.pace.now() - self.began < most {
            self.sleep()?;
            // Another one can have taken the epic over since.
            self.is_the_newest()?;
            let view = self.look()?;
            self.is_the_newest()?;
            if view.mark() != mark || self.has_got_a_place(&view)? {
                return Ok(true);
            }
            let now = self.pace.now();
            if now - priced >= every {
                priced = now;
                price_now(self.run, self.settings, self.pace)?;
            }
            if self.stopping() != stopping {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The one wait for everything under way. Where that is pauses alone, the next call
    /// waits for as long as the host lets one run, so that the session costs little.
    fn wait_act(&self, view: &View, pass: &Pass, told: Vec<String>) -> Act {
        let mut lines = if !view.moving && !pass.waits {
            vec![
                "why nothing is left but pauses".to_owned(),
                format!("then session --run {} --rest", self.run_argument()),
                "timeout 600000, for that call".to_owned(),
            ]
        } else {
            let why = if self.asked.borrow().waits() {
                "why the machine has no free place for the steps that are ready: each starts by itself once one is free"
            } else {
                "why agents or jobs are at work, and nothing else is ready"
            };
            vec![why.to_owned()]
        };
        let holds = view.holds.iter();
        lines.extend(holds.map(|(step, why)| format!("outstanding {step} {why}")));
        lines.extend(view.left(pass));
        lines.extend(told);
        Act::new(Kind::Wait, "-", "-", lines)
    }

    fn sleep(&self) -> Result<(), String> {
        larch_adapters::runtime::LarchRuntime::new()
            .map_err(|error| error.to_string())?
            .block_on(async {
                self.pace.sleep(self.settings.await_poll).await;
                Ok(())
            })
    }

    /// Judge every open request and operation by its own evidence.
    fn look(&self) -> Result<View, String> {
        let mut view = View {
            recovering: recovering::held(self.run)?.1,
            ..View::default()
        };
        let table = self.run.table()?;
        self.late(&table.steps, &mut view)?;
        let evidence = Evidence::read(self.run)?;
        view.left_at_work.clone_from(evidence.left_at_work());
        let inbox = self.inbox().unwrap_or_else(|why| {
            view.cut.extend([INBOX, UNMATCHED].map(str::to_owned));
            let lines = vec![format!("why {}", one_line(&why))];
            Some(Act::new(
                Kind::Judge,
                INBOX,
                &format!("{UNREAD}{why}"),
                lines,
            ))
        });
        view.acts.extend(inbox);
        match deciding_alone::left(self.run, self.pace) {
            Ok((paused, judged)) => {
                for one in paused {
                    view.pause(&one.question, &one.of, &one.why);
                }
                for (row, fails) in &judged {
                    view.acts.push(self.question_act(row, fails.as_deref())?);
                }
            }
            Err(why) => {
                view.cut.insert(QUESTION.to_owned());
                view.acts.push(Act::judge("questions", &why));
            }
        }
        view.acts.extend(self.notices());
        if let Err(why) = self.repairs(&evidence, &mut view) {
            view.cut.extend(["red-main", RED].map(str::to_owned));
            view.acts.push(Act::judge("red-main", &why));
        }
        self.review_looked(&evidence, &mut view);
        view.barred = self.barrier(&view)?.is_some();
        for step in &table.steps {
            let dir = self.dir(&step.name);
            if !dir.is_dir() {
                continue;
            }
            let looked = self.older(&step.name, &dir, &mut view);
            if let Err(why) = looked {
                view.cut.insert(step.name.clone());
                view.acts.push(Act::judge(&step.name, &why));
            }
            let looked = self.outcome(step, &dir, &mut view).and_then(|refused| {
                if refused {
                    view.cut.insert(step.name.clone());
                    // Nothing else of the step goes on before the session acted.
                    return Ok(());
                }
                self.request(&step.name, &dir, &evidence, &mut view)?;
                self.operation(step, &dir, &evidence, &mut view)
            });
            if let Err(why) = looked {
                view.cut.insert(step.name.clone());
                view.stop(&step.name, &format!("uncertain: {why}"));
                view.acts.push(Act::judge(&step.name, &why));
            }
        }
        view.acts.iter_mut().for_each(|act| act.looked = true);
        Ok(view)
    }

    /// Take the host's records for an acknowledgement of `request` that was
    /// lost: the host made the call.
    fn acknowledge(
        &self,
        dir: &Path,
        request: &mut Request,
        evidence: &Evidence,
    ) -> Result<(), String> {
        if request.is_unconfirmed()
            && let Some(id) = evidence.launched(request)
        {
            request.acknowledged = Some(Acknowledged {
                at: self.pace.now(),
                agent: id,
            });
            save(dir, request)?;
        }
        Ok(())
    }

    /// Judge the repairs of a red default branch that the host was given: its
    /// agent hands nothing back, so its end is all of its result.
    fn repairs(&self, evidence: &Evidence, view: &mut View) -> Result<(), String> {
        // `start-run` may have made another run of this session since.
        let mut dirs = self.red_dirs_before()?;
        dirs.push(self.dir(RED));
        let mut known = Vec::new();
        for dir in &dirs {
            for mut request in requests_of(dir)? {
                self.repair(dir, &mut request, evidence, view)?;
                known.extend(request.agent_id().map(str::to_owned));
            }
        }
        for (project, agent) in evidence.red_agents() {
            if !known.contains(&agent) {
                view.hold(&format!("red-main:{project}"), "its repair is at work");
                view.red.push(project);
            }
        }
        for project in evidence.repaired_before().keys() {
            let name = format!("red-main:{project}");
            let why = "an agent of an earlier session may still repair it";
            view.hold(&name, why);
            view.red.push(project.clone());
        }
        Ok(())
    }

    fn repair(
        &self,
        dir: &Path,
        request: &mut Request,
        evidence: &Evidence,
        view: &mut View,
    ) -> Result<(), String> {
        if !request.is_open() || request.given.is_none() {
            return Ok(());
        }
        self.acknowledge(dir, request, evidence)?;
        let is_of_run = dir == self.dir(RED);
        let project = red_project(request);
        let name = format!("red-main:{project}");
        let seen = evidence.seen(request);
        match request.stands(&seen, Back::Read) {
            Stands::Done => {
                take_from_agent(&project, self.is_gitlab(), &repair_id(request))?;
                request.end(self.pace.now(), How::Result, "-");
                return save(dir, request);
            }
            Stands::Unconfirmed if is_of_run => {
                view.stop(&name, "its repair may have started");
                view.acts.push(self.confirm_act(request));
                return Ok(());
            }
            // Nobody can confirm a start of a run that is over.
            Stands::Unconfirmed => return Ok(()),
            _ => {}
        }
        match self.replaces(dir, request, &seen) {
            Ok(true) => return Ok(()),
            Ok(false) => view.hold(&name, "its repair is at work"),
            Err(why) => {
                let why = format!("its agent fell silent, and keeps the repair yet: {why}");
                view.hold(&name, &why);
            }
        }
        if !is_of_run {
            view.red.push(project);
        }
        Ok(())
    }

    /// The directories of the repairs in this session's runs before this one.
    fn red_dirs_before(&self) -> Result<Vec<PathBuf>, String> {
        let runs = recovering::own_runs_before(self.run)?.into_iter();
        Ok(runs.map(|dir| dir.join("red-main")).collect())
    }

    /// Hand `request` to the host, whose agent alone has the repair from now on.
    fn begin_repair(&self, request: &Request) -> Act {
        let project = red_project(request);
        match give_to_agent(
            &project,
            self.is_gitlab(),
            &repair_id(request),
            &self.run.dir,
        ) {
            Ok(()) => self.begin_act(request),
            Err(why) => Act::judge("red-main", &why),
        }
    }

    fn is_gitlab(&self) -> bool {
        super::binding::is_gitlab(&self.run.epic())
    }

    /// Whether the agent of the repair `request` has been silent for so long that it
    /// counts as ended. Another one then makes the repair anew, in a worktree and a branch of
    /// its own, and no command of the first is answered as the owner's any more.
    fn replaces(&self, dir: &Path, request: &mut Request, seen: &Seen) -> Result<bool, String> {
        let (Seen::Unread(_), Some(agent)) = (seen, request.agent_id()) else {
            if request.asked.take().is_some() {
                save(dir, request)?;
            }
            return Ok(false);
        };
        let who = format!("agent-{agent}");
        let now = self.pace.now();
        let Some(since) = request.asked else {
            request.asked = Some(now);
            save(dir, request)?;
            return Ok(false);
        };
        if now - since < recovering::SILENT_SECONDS {
            return Ok(false);
        }
        let project = red_project(request);
        if !replace_agent_for_epic(&project, self.is_gitlab())? {
            return Err("the merge that it asked for hasn't ended".to_owned());
        }
        recovering::count_ended(self.run, &who)?;
        let why = "it was silent for an hour, so it counts as ended";
        request.end(now, How::NoResult, why);
        save(dir, request)?;
        Ok(true)
    }

    fn request(
        &self,
        step: &str,
        dir: &Path,
        evidence: &Evidence,
        view: &mut View,
    ) -> Result<(), String> {
        let mut requests = requests_of(dir)?;
        let session = self.run.session().0;
        if (declined::open(self.run)?.iter()).any(|one| one.is_agent_of(step)) {
            view.broken
                .insert(step.to_owned(), "the call was declined".to_owned());
        } else if failed_starts(&requests, session) >= FAILED_STARTS
            && let Some(end) = requests.last().and_then(|last| last.ended.as_ref())
        {
            view.broken.insert(step.to_owned(), end.why.clone());
        }
        let Some(request) = requests.iter_mut().rev().find(|request| request.is_open()) else {
            return Ok(());
        };
        let seen = evidence.seen(request);
        self.acknowledge(dir, request, evidence)?;
        let name = request.name();
        let back = back(self.run, dir, request)?;
        let mut stands = request.stands(&seen, back);
        if stands == Stands::Leaving
            && one_owner::waiting(self.run, dir).as_deref() == request.agent_id()
        {
            // It stays in its turn, and acts on nothing before it is asked.
            stands = if back == Back::Read {
                Stands::Done
            } else {
                Stands::NoResult
            };
        }
        if stands == Stands::Returned && !self.may_record(request, dir, &seen)? {
            stands = Stands::Live;
        }
        match &stands {
            Stands::Unprepared | Stands::Ready if !evidence.is_own(request) || self.stopping() => {
                let why = "it was never given to the host";
                return self.unlaunch(dir, request, How::Withdrawn, why);
            }
            // The pass goes on with the preparation.
            Stands::Unprepared => return Ok(()),
            Stands::Ready if request.channel == Channel::Serve => self.given(&name)?,
            Stands::Ready => view.acts.push(self.begin_act(request)),
            Stands::Unconfirmed => view.acts.push(self.confirm_act(request)),
            Stands::Returned => {
                let run = self.run_dir();
                let verb = results::record_verb(&request.role);
                let words = [verb, "--run", &run, "--step", step];
                return self.record_result((step, &name, Of::Agent), &words, view);
            }
            Stands::Live | Stands::Uncertain(_) | Stands::Leaving => {
                self.overtime(request, dir, stands == Stands::Leaving)?;
                if self.is_silent(request, &seen)? {
                    view.stop(
                        step,
                        &format!("{name} fell silent: the next session goes on"),
                    );
                    return Ok(());
                }
                view.acts.extend(self.overtime_act(request, dir)?);
            }
            Stands::Done => {
                request.end(self.pace.now(), How::Result, "-");
                return save(dir, request);
            }
            Stands::NoResult => {
                if let Some((why, act)) = self.lost(request, dir, evidence, back)? {
                    let why = format!("{name} {why}");
                    if act.is_some() {
                        view.stop(step, &why);
                    } else {
                        view.hold(step, &why);
                    }
                    view.acts.extend(act);
                }
                return Ok(());
            }
        }
        match stands {
            Stands::Ready if request.channel != Channel::Serve => {
                view.stop(step, &format!("{name} ready"));
            }
            Stands::Unconfirmed => view.stop(step, &format!("{name} unconfirmed")),
            Stands::Leaving => {
                view.hold(step, &format!("{name} handed back, and not ended"));
            }
            Stands::Uncertain(why) => view.hold(step, &format!("{name} uncertain: {why}")),
            _ => view.hold(step, &format!("{name} running")),
        }
        Ok(())
    }

    /// Whether the hand-back of `request` may be recorded: an owner writes its
    /// account after it, and a record in between would refuse both. One that is
    /// at it for long has forgotten it.
    fn may_record(&self, request: &Request, dir: &Path, seen: &Seen) -> Result<bool, String> {
        if request.role != OWNER
            || matches!(seen, Seen::Ended(_))
            || !protocol::keeps_owner(self.run.protocol()?)
        {
            return Ok(true);
        }
        let wake = i64::try_from(self.settings.wake_seconds).unwrap_or(600);
        let written = mtime(&dir.join(&request.expects)).unwrap_or(0);
        Ok(self.pace.now() - written >= wake || one_owner::is_over(self.run, dir, request)?)
    }

    /// An agent that ended with no hand-back: why its step is still held, and
    /// what to do about it; `None` once the attempt has failed and the step may
    /// get a successor.
    fn lost(
        &self,
        request: &mut Request,
        dir: &Path,
        evidence: &Evidence,
        back: Back,
    ) -> Result<Option<(String, Option<Act>)>, String> {
        let step = request.step.clone();
        if cycle_of(&step).is_some() {
            return self.driver_lost(request, dir);
        }
        // An owner's reply may be the hand-back. `record --reply` takes no other's.
        if request.role == OWNER
            && evidence.is_own(request)
            && back == Back::Nothing
            && !request.reply_asked
        {
            let reply = self.run.dir.join(format!("reply-{step}.md"));
            let (run, argued) = (self.run_argument(), argument(&reply));
            let reply = reply.display();
            let act = Act::new(
                Kind::Record,
                &request.name(),
                REPLY,
                vec![
                    format!("why its agent ended with no {}", request.expects),
                    format!("write its reply unchanged to {reply}"),
                    format!("command record --run {run} --step {step} --reply {argued}"),
                ],
            );
            return Ok(Some(("ended with no result".to_owned(), Some(act))));
        }
        let left = may_act(self.run, &step)?;
        if !left.is_empty() {
            return Ok(Some((format!("uncertain: {}", left.join("; ")), None)));
        }
        let mut lines = self.verb(&["stop-jobs", "--run", &self.run_dir(), "--step", &step])?;
        if dir.join("deadline").exists() {
            let owner = request
                .launch
                .as_ref()
                .map_or_else(|| request.name(), |launch| launch.description.clone());
            let why = if back == Back::Refused {
                "returned, and its hand-back was refused"
            } else {
                "returned with no hand-back: its end is on record"
            };
            lines.lines = jobs_stopped(self.run, &step, dir, &owner, why, lines.lines)?;
        }
        if let Some(line) = lines
            .lines
            .iter()
            .find(|line| line.starts_with("unanswered "))
        {
            return Ok(Some((format!("uncertain: {line}"), None)));
        }
        self.off_the_list(&step)?;
        let why = if back == Back::Refused {
            "it ended, and its hand-back was refused"
        } else {
            "it ended with no hand-back"
        };
        request.end(self.pace.now(), How::NoResult, why);
        save(dir, request)?;
        Ok(None)
    }

    fn operation(
        &self,
        step: &Step,
        dir: &Path,
        evidence: &Evidence,
        view: &mut View,
    ) -> Result<(), String> {
        // The records of `advance` tell its end: only its job is watched here.
        if let (jobs, _) = live_jobs(dir)
            && let Some(job) = jobs.iter().find(|job| job.starts_with("advance"))
        {
            view.hold(&step.name, &format!("{job} running"));
        }
        let Some(operation) = operation_of(dir)? else {
            return Ok(());
        };
        let name = operation.name();
        let own = operation.key == self.run.session().1;
        let state = if own {
            job_state(dir, &operation.job)
        } else {
            let holds = evidence.holds(&step.name);
            holds.then(|| "uncertain: its session broke off".to_owned())
        };
        if let Some(state) = state {
            view.hold(&step.name, &format!("{name} {state}"));
            return Ok(());
        }
        if !own {
            // Its output stayed with its session. The scheduler has the job
            // made again, which goes on from what the forge shows.
            return larch_adapters::remove_file_if_present(&dir.join(OPERATION_FILE));
        }
        view.stop(&step.name, &format!("{name} ended, not recorded"));
        let file = |end: &str| {
            let path = job_file(dir, &operation, end);
            path.display().to_string()
        };
        let run = self.run_dir();
        let output = file("stdout.log");
        let then = self.done_line(&name);
        if !Path::new(&output).exists() {
            let why = "why its job left no output: once `--done`, it is made again".to_owned();
            view.acts
                .push(Act::new(Kind::Judge, &name, "-", vec![why, then]));
            return Ok(());
        }
        if operation.verb == "chore" {
            view.acts.push(self.chore_act(&operation, dir, then)?);
            return Ok(());
        }
        let verb = if operation.verb == "land" {
            "land-record"
        } else {
            "reformat-record"
        };
        let refused = format!("{name}{}", results::REFUSED);
        let kept = outcomes::read(dir)?.map(|kept| kept.name);
        if kept.as_ref() == Some(&refused) {
            // The session has acted on that: the job is made again.
            return larch_adapters::remove_file_if_present(&dir.join(OPERATION_FILE));
        }
        if kept.as_ref() != Some(&name) {
            let words = [verb, "--run", &run, "--step", &step.name, "--file", &output];
            self.record_result((&step.name, &name, Of::Job), &words, view)?;
        }
        if outcomes::read(dir)?.is_some_and(|kept| kept.name == name) {
            larch_adapters::remove_file_if_present(&dir.join(OPERATION_FILE))?;
        }
        Ok(())
    }

    /// What the session decides once the chore `operation` has ended.
    fn chore_act(&self, operation: &Operation, dir: &Path, then: String) -> Result<Act, String> {
        let (run, step) = (self.run_argument(), &operation.step);
        let mut lines = if chore_done(dir, operation)? {
            vec![
                format!("why the actions of {step} are done: does its issue's Done-when hold?"),
                format!("yes step --run {run} close {step}"),
                format!(
                    "no settle-alone --run {run} --step {step} --asked <what is missing> --give-up --why <why>"
                ),
            ]
        } else {
            vec![format!(
                "why the actions of {step} aren't all done: its output says why, and a row holds the step. It goes on where it stopped once that is settled"
            )]
        };
        for end in ["stdout.log", "stderr.log"] {
            let path = job_file(dir, operation, end);
            lines.push(format!("output {}", path.display()));
        }
        lines.push(then);
        Ok(Act::new(Kind::Judge, &operation.name(), "-", lines))
    }

    /// Ask each late agent to stop, once, by the rules of `deadline --late`,
    /// which also gives it its last hour.
    fn late(&self, steps: &[Step], view: &mut View) -> Result<(), String> {
        let transcripts = watching::find_transcripts(self.run, None).ok();
        let owners: Vec<_> = watching::owners(self.run, transcripts.as_deref())
            .into_iter()
            .filter(|owner| !owner.deadline.handed_back(owner.handback))
            .filter(|owner| steps.iter().any(|step| step.name == owner.step))
            .collect();
        let now = self.pace.now();
        let wake = i64::try_from(self.settings.wake_seconds).unwrap_or(600);
        let last = self.run.read("last-wake").trim().parse().ok();
        let (event, renewals) = look(&owners, now, last, wake);
        watching::renew(self.run, &renewals)?;
        let Event::Late(late) = event else {
            return Ok(());
        };
        self.run.write("last-wake", &format!("{now}\n"))?;
        for (step, _) in late {
            if let Err(why) = self.late_one(&step, now) {
                view.acts.push(Act::judge(&step, &why));
            }
        }
        Ok(())
    }

    fn late_one(&self, step: &str, now: i64) -> Result<(), String> {
        let dir = self.dir(step);
        let requests = requests_of(&dir)?;
        let Some(mut request) = requests
            .into_iter()
            .rev()
            .find(|request| request.is_open() && request.given.is_some())
        else {
            return Ok(());
        };
        let said = self.of_step("deadline", step, &["--late"])?.lines;
        let line = said.last().map_or_default(String::as_str);
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        match word {
            "stop" => request.asked = Some(now),
            "over" => request.over = Some(rest.to_owned()),
            // Its end, its hand-back or its fixer is looked at anyway.
            _ => return Ok(()),
        }
        save(&dir, &request)
    }

    /// An agent that hasn't ended long after its hand-back was read is asked to
    /// end its turn, and later given up as a late one is.
    fn overtime(&self, request: &mut Request, dir: &Path, leaving: bool) -> Result<(), String> {
        let Some(read) = mtime(&dir.join(&request.expects)).filter(|_| leaving) else {
            return Ok(());
        };
        let wake = i64::try_from(self.settings.wake_seconds).unwrap_or(600);
        let now = self.pace.now();
        let asked = request.asked.filter(|asked| *asked >= read);
        if request.over.is_some() || now - asked.unwrap_or(read) < wake {
            return Ok(());
        }
        if asked.is_some() {
            let left = may_act(self.run, &request.step)?;
            request.over = Some(format!("{}: {}", request.step, left.join("; ")));
        } else {
            request.asked = Some(now);
        }
        save(dir, request)
    }

    /// Whether the agent of `request` has no more time and has been silent for long since
    /// it was asked to stop. It counts as ended then, and its step goes on in the next
    /// session: nothing of this one is shared with it.
    fn is_silent(&self, request: &Request, seen: &Seen) -> Result<bool, String> {
        let (Some(_), Some(asked), Some(agent), Seen::Unread(_)) =
            (&request.over, request.asked, request.agent_id(), seen)
        else {
            return Ok(false);
        };
        let step = &request.step;
        let retired = self.run.read_kept(RETIRED)?;
        if retired.lines().any(|own| own == step) {
            return Ok(true);
        }
        if self.pace.now() - asked < recovering::SILENT_SECONDS {
            return Ok(false);
        }
        if let Err(why) = recovering::retire(self.run, &format!("agent-{agent}"), step) {
            let why = format!("its silent agent keeps its clones: {}", one_line(&why));
            steps::note_once(self.run, step, &why)?;
            return Ok(false);
        }
        self.off_the_list(step)?;
        self.run.write(RETIRED, &format!("{retired}{step}\n"))?;
        Ok(true)
    }

    fn overtime_act(&self, request: &Request, dir: &Path) -> Result<Option<Act>, String> {
        if let Some(over) = &request.over {
            let why = format!(
                "{} has no more time, and may still act: {over}",
                request.name()
            );
            return Ok(Some(Act::judge(&request.step, &why)));
        }
        let (Some(asked), Some(agent)) = (request.asked, request.agent_id()) else {
            return Ok(None);
        };
        let read = back(self.run, dir, request)? != Back::Nothing;
        let say = if read {
            "stop: your hand-back is read: end your turn now".to_owned()
        } else {
            let log = super::read_optional_file(&dir.join("log.md"))?;
            let last = log.lines().last().unwrap_or("-");
            let then = if cycle_of(&request.step).is_some() {
                "answer what is asked now, and end your turn"
            } else {
                "hand back more now"
            };
            format!("stop: past your deadline, your log's last line {last}: {then}")
        };
        Ok(Some(Act::new(
            Kind::Stop,
            &request.name(),
            &asked.to_string(),
            [
                self.whose(request),
                vec![format!("agent {agent}"), format!("say {}", one_line(&say))],
            ]
            .concat(),
        )))
    }

    /// Whose request it is.
    fn whose(&self, request: &Request) -> Vec<String> {
        vec![
            format!("run {}", self.run_dir()),
            format!("session {}", request.session),
            format!("step {}", request.step),
            format!("attempt {}", request.attempt),
            format!("role {}", request.role),
        ]
    }

    /// The call that sets the agent of `request` to work.
    fn begin_act(&self, request: &Request) -> Act {
        let kind = match request.channel {
            Channel::Start => Kind::Start,
            Channel::Wake | Channel::Serve => Kind::Wake,
        };
        let causes: Vec<&str> = request.due.iter().map(|due| due.cause.as_str()).collect();
        let mut lines = vec![format!("why {}", causes.join(","))];
        lines.extend(self.whose(request));
        lines.extend(self.asked(request));
        if request.step != RED {
            let expects = self.dir(&request.step).join(&request.expects);
            lines.push(format!("expects {}", expects.display()));
        }
        lines.extend(self.answers(request));
        Act::new(kind, &request.name(), "-", lines)
    }

    /// The arguments of the host's call for `request`.
    fn asked(&self, request: &Request) -> Vec<String> {
        let Some(agent) = &request.agent else {
            return launched(request);
        };
        if cycle_of(&request.step).is_some() {
            // A handle is of one session, and this one may be another.
            let command = self.driver_turn(&request.step, request.attempt);
            let command = command.unwrap_or_else(|why| format!("nothing: {why}"));
            let name = request.name();
            let say = format!("Request {name} is due. From now on your command is: {command}");
            return vec![format!("agent {agent}"), format!("say {say}")];
        }
        let say = format!(
            "Request {} is due. Do what this prints: \"{}/scripts/larch.sh\" implement-epic owner-turn --run {} --step {}",
            request.name(),
            self.ports.root,
            self.run_argument(),
            request.step
        );
        vec![format!("agent {agent}"), format!("say {say}")]
    }

    fn answers(&self, request: &Request) -> [String; 2] {
        let (run, name) = (self.run_argument(), request.name());
        [
            format!("then session --run {run} --started {name} --agent <its id>"),
            self.failed_line(&name),
        ]
    }

    /// What the session answers once it has done what `name` asks for.
    fn done_line(&self, name: &str) -> String {
        format!("then session --run {} --done {name}", self.run_argument())
    }

    /// What it answers when the host's call for `name` failed.
    fn failed_line(&self, name: &str) -> String {
        let run = self.run_argument();
        format!("or session --run {run} --failed {name} --why <what the host answered>")
    }

    fn confirm_act(&self, request: &Request) -> Act {
        let mut lines =
            vec!["why nothing says whether this call was made: make no second one".to_owned()];
        lines.extend(self.whose(request));
        lines.extend(self.asked(request));
        lines.extend(self.answers(request));
        Act::new(Kind::Confirm, &request.name(), "-", lines)
    }

    /// Ask for what the older defects that the review of `step` sends to be filed wait
    /// for. It holds up nothing of the step.
    fn older(&self, step: &str, dir: &Path, view: &mut View) -> Result<(), String> {
        let waits = older_waiting(dir)?;
        if !waits.is_empty() {
            let key = Digest::of(&waits.join("\n"));
            let run = self.run_argument();
            let mut lines = vec![
                "why the review found older defects, and their filing waits for you".to_owned(),
            ];
            lines.extend((waits.iter()).map(|line| format!("line {step} {}", one_line(line))));
            lines.push(format!(
                "command file-older --run {run} --step {step} [--looked <file>]"
            ));
            let name = format!("{step}{OLDER}");
            (view.acts).push(Act::new(Kind::Judge, &name, key.as_str(), lines));
        }
        Ok(())
    }

    /// Have the session decide what the question `row` is about.
    /// `fails` is why the command can't settle it by itself.
    fn question_act(&self, row: &WaitingRow, fails: Option<&str>) -> Result<Act, String> {
        let call = format!(
            "settle-alone --run {} --question {}",
            shell_quote(&self.run_dir()),
            row.reference
        );
        let mut lines = vec![
            format!("why {}", one_line(&withheld_words::told_why(row))),
            format!("holds {}", steps::dashed(&row.holds)),
        ];
        if withheld_words::is_unreadable(row) {
            lines.push(format!("words-lost {}", self.asked_by(row)));
        }
        lines.extend(fails.map(|why| format!("larch tries to settle it, and fails: {why}")));
        lines.extend(self.before(&row.holds, &row.why)?);
        if withheld_words::is_unreadable(row) {
            let run = shell_quote(&self.run_dir());
            lines.extend([
                "find out whether its cause still holds".to_owned(),
                format!(
                    "where that is a wall, ask anew first: waiting-add --run {run} --kind question --wall <wall> --holds {} --why <why>",
                    steps::dashed(&row.holds)
                ),
                format!(
                    "then take it back: waiting-settle --run {run} --reference {} --withdrawn <why>",
                    row.reference
                ),
            ]);
        }
        if !deciding_alone::is_wall(row) {
            lines.extend([
                format!("decide {call} --decision <what> --why <why>"),
                format!("or, where no safe way is left, {call} --give-up --why <why>"),
            ]);
        }
        let name = format!("{QUESTION}{}", row.reference);
        Ok(Act::new(Kind::Judge, &name, &row.since, lines))
    }

    /// Which session asked the question `row`, whose words this machine lacks (#10678).
    fn asked_by(&self, row: &WaitingRow) -> String {
        match super::checkpoint::asker_of(&self.run.epic(), row) {
            Ok(Some((key, true))) => format!("session {key} asked it"),
            Ok(Some((key, false))) => {
                format!("the last session known to have begun by then is {key}")
            }
            _ => "nobody can tell which session asked it".to_owned(),
        }
    }

    /// Tell the loop's driver that the operator is asked `rows`, none of whose words leave
    /// the run's own machine.
    fn questions_act(&self, rows: &[WaitingRow]) -> Act {
        let all: Vec<&str> = rows.iter().map(|row| row.reference.as_str()).collect();
        let all = all.join(",");
        let lines = vec![
            "agent main".to_owned(),
            format!(
                "say larch questions of session {}: {all}",
                self.run.session().0
            ),
            self.done_line(QUESTIONS),
            self.failed_line(QUESTIONS),
        ];
        Act::new(Kind::Send, QUESTIONS, &all, lines)
    }

    /// What was decided before on `asked`, of the steps it `holds`, as an act tells it.
    fn before(&self, holds: &[String], asked: &str) -> Result<Vec<String>, String> {
        let earlier = deciding_alone::earlier(self.run, holds, asked)?;
        let mut lines: Vec<String> = earlier.iter().map(|one| format!("before {one}")).collect();
        if !lines.is_empty() {
            lines.push("it came back: take another way if the last one didn't help".to_owned());
        }
        Ok(lines)
    }

    /// What waits for the session in its inbox.
    fn inbox(&self) -> Result<Option<Act>, String> {
        let lines = self.inbox_lines()?;
        if lines.is_empty() {
            return Ok(None);
        }
        let key = lines.join(" ");
        // Only its question's own answer settles an `unmatched`: the others go
        // on meanwhile.
        let open = lines.iter().all(|line| line.starts_with("unmatched\t"));
        let name = if open { UNMATCHED } else { INBOX };
        let lines = lines.iter().map(|line| format!("line {}", one_line(line)));
        Ok(Some(Act::new(Kind::Judge, name, &key, lines.collect())))
    }

    /// What waits in the inbox, but for the lines whose action was declined.
    fn inbox_lines(&self) -> Result<Vec<String>, String> {
        // A run of no loop has none.
        if loop_of(self.run).is_none() {
            return Ok(Vec::new());
        }
        let mut lines = super::origins::read_inbox(self.run, &[], self.pace)?;
        let declined = declined::open(self.run)?;
        lines.retain(|line| {
            let id = line.split('\t').nth(1);
            line != "empty" && !declined.iter().any(|one| Some(one.word.as_str()) == id)
        });
        Ok(lines)
    }

    /// The bugs of larch that the debugger isn't told of yet. They hold nothing.
    fn notices(&self) -> Vec<Act> {
        let due = match debugging::due(self.run) {
            Ok(due) => due,
            Err(why) => return vec![Act::judge("debugger", &why)],
        };
        let act = |[entry, mark, text]: [String; 3]| {
            let name = format!("{NOTICE}{entry}");
            let lines = vec![
                "agent main".to_owned(),
                format!("say {}", one_line(&text)),
                self.done_line(&name),
                self.failed_line(&name),
            ];
            Act::new(Kind::Send, &name, &mark, lines)
        };
        due.into_iter().map(act).collect()
    }
}

/// What the scheduler's pass came to.
#[derive(Default)]
struct Pass {
    verdict: String,
    /// Its `waiting` rows, those of a red default branch that asks nothing of this
    /// session, and those of the steps that something outside the epic blocks, as
    /// printed.
    rows: Vec<String>,
    /// Work is under way that no request or operation of a step shows.
    waits: bool,
    /// The pass began something.
    began: bool,
    /// Nothing starts, and the session doesn't end, before the act in the view
    /// that says so is settled.
    barred: bool,
    /// The landed commits whose check has no good end yet, as printed.
    owed: Vec<String>,
    /// The projects that a repair of their default branch keeps back.
    held: Vec<String>,
}

impl Driver<'_> {
    /// Run the scheduler and act on its lines: prepare the starts, start the
    /// jobs, and leave in `view` what the session must do.
    fn pass(&self, view: &mut View) -> Result<Pass, String> {
        let mut pass = Pass::default();
        self.asked.take();
        // What fails there is told after the barrier, which it is no part of.
        let unknown = self.leave_queues();
        let tell = |view: &mut View| {
            for (step, why) in &unknown {
                let why = format!("what the merge queue has of it isn't known: {why}");
                view.fail(step, &why);
            }
        };
        if let Some(acts) = self.barrier(view)? {
            view.acts.retain(|act| !act.kind.begins());
            let looked = |act| Act {
                looked: true,
                ..act
            };
            view.acts.extend(acts.into_iter().map(looked));
            tell(view);
            pass.barred = true;
            return Ok(pass);
        }
        tell(view);
        for (step, why) in self.keep_holds()? {
            view.fail(&step, &why);
        }
        pass.began |= self.unissued(view)?;
        let mut lines = self.scheduled()?;
        pass.verdict = lines.pop().unwrap_or_default();
        if pass.verdict == phases::REVIEW {
            // The phase is asked below, once what this pass records is there.
            "done".clone_into(&mut pass.verdict);
        }
        let held = self.red_main(&lines, view)?;
        let table = self.run.table()?;
        // The repair of a project that was red at the run's start comes before
        // anything else of it starts or lands. Any later one runs beside that.
        let waits = |step: &str| table.get(step).is_some_and(|step| of_any(step, &held));
        view.acts.retain(|act| {
            let step = Request::named(&act.name).map(|(step, _)| step);
            !act.kind.begins() || !step.is_some_and(waits)
        });
        let places = self.places_for(&lines, &held, view)?;
        for line in &lines {
            let words: Vec<&str> = line.split(' ').collect();
            match words[..] {
                ["start" | "review" | "land" | "chore" | "reformat", step, ..] if waits(step) => {}
                // It stays ready until the machine has a place for it.
                _ if self.lacks_place(&table, line, &places) => {}
                ["red-main", "unasked", ..] => view.acts.push(self.red_unasked(line)),
                ["red-main", _, "mine" | PAUSED, _] | ["phase", ..] => {}
                ["start", step, _] | ["review", step] => {
                    pass.began |= self.prepare(step, words[0] == "review", view)?;
                }
                // Its last agent ended with work left: another one finishes it.
                ["close", step] => match unfinished_skill(&table, &self.dir(step), step) {
                    Ok(true) => pass.began |= self.prepare(step, false, view)?,
                    Ok(false) => view.acts.push(Act::judge(step, line)),
                    // Nobody can tell whether the skill is done, so nobody closes it. The
                    // other steps go on.
                    Err(why) if !view.holds.contains_key(step) => view.fail(step, &why),
                    Err(_) => {}
                },
                ["record", step] => {
                    let row = super::named_step(&table, step)?;
                    if let Err(why) = self.record_named(row, view) {
                        view.acts.push(Act::judge(step, &why));
                    }
                }
                ["advance" | "land" | "chore" | "reformat", step] => {
                    pass.began |= self.begin(words[0], step, view)?;
                }
                ["post-merge", step, project, commit, state] => {
                    let known = emergency(&lines, project);
                    let waits = self.post_merge(step, (project, commit, known), state, view)?;
                    pass.began |= waits.began;
                    pass.owed.push(line.clone());
                    // Its job runs beside everything else, so only an end that
                    // needs its result waits for it.
                    pass.waits |= waits.runs && pass.verdict == "done";
                }
                // Of `red-main` one that others repair, or that nobody can tell now: it is
                // looked at again.
                ["waiting" | "red-main" | "outside", ..] => pass.rows.push(line.clone()),
                // The verdict says whether one of them is waited for.
                ["recovering", ..] => {
                    if line.contains(" unrecorded ") {
                        view.acts.push(Act::judge("recovering", line));
                    }
                }
                _ => view
                    .acts
                    .push(Act::judge(words.get(1).unwrap_or(&"-"), line)),
            }
        }
        pass.began |= self.instead(&held, view)?;
        self.tidy(&table, view)?;
        pass.held = held;
        // A run that the tripwire stopped waits for no agent of a broken session.
        let waits = !halted(self.run) || !self.run.lists()?.running.is_empty();
        pass.waits |= self.asked.borrow().waits()
            || (pass.verdict == "wait" && waits)
            || pass
                .verdict
                .strip_prefix("drain ")
                .is_some_and(|left| left != "0");
        self.phases_pass(&mut pass, view)?;
        Ok(pass)
    }

    /// The lines of `next`. It asks the forge whether a default branch is red, and claims
    /// the repair of one that is: a session that was taken over does neither, nor
    /// acts on what it was told.
    fn scheduled(&self) -> Result<Vec<String>, String> {
        self.is_the_newest()?;
        let lines = self.verb(&["next", "--run", &self.run_dir()])?.lines;
        self.is_the_newest()?;
        Ok(lines)
    }

    /// Start the job that deletes the clones of each step that is over, once: what
    /// it keeps, the end of the loop looks at again. Nothing waits for it.
    fn tidy(&self, table: &StateTable, view: &View) -> Result<(), String> {
        for step in table.steps.iter().filter(|it| it.state.is_finished()) {
            let dir = self.run.step_dir(&step.name)?;
            if view.holds.contains_key(&step.name)
                || next_job(&dir, "clean")? > 1
                || cleaning::clones_of(self.run, &step.name).0.is_empty()
            {
                continue;
            }
            let words = [
                format!("{}/scripts/larch.sh", self.ports.root),
                "implement-epic".to_owned(),
                "clean".to_owned(),
                "--run".to_owned(),
                self.run_dir(),
                "--step".to_owned(),
                step.name.clone(),
            ];
            if let Err(why) = (self.ports.start)(&dir, "clean-1", &words, 900) {
                self.run
                    .log(&step.name, &format!("its clones not deleted: {why}"))?;
            }
        }
        Ok(())
    }

    /// Prepare others for the slots of the steps whose request can't be prepared.
    /// Whether it did. Nothing starts in a project of `held`, nor before a
    /// checkpoint that is owed.
    fn instead(&self, held: &[String], view: &mut View) -> Result<bool, String> {
        let table = self.run.table()?;
        let waits = |step: &str| table.get(step).is_some_and(|step| of_any(step, held));
        let (mut began, mut had) = (false, 0);
        while view.failed.len() > had {
            had = view.failed.len();
            self.run
                .write(UNPREPARED, &(view.failed.join("\n") + "\n"))?;
            let said = self.scheduled();
            larch_adapters::remove_file_if_present(&self.run.dir.join(UNPREPARED))?;
            let said = said?;
            let places = self.places_for(&said, held, view)?;
            for line in &said {
                let words: Vec<&str> = line.split(' ').collect();
                if let ["start", step, _] | ["review", step] = words[..]
                    && !waits(step)
                    && places.contains(step)
                {
                    began |= self.prepare(step, words[0] == "review", view)?;
                }
            }
        }
        if self.owes_checkpoint(view) {
            view.acts.retain(|act| !act.kind.begins());
            view.acts
                .push(self.checkpoint_act("it counts the steps begun before their agents start"));
        }
        Ok(began)
    }

    /// Keep what holds each step that isn't at work, for the request that its
    /// owner gets afterwards. The steps for which that failed, and why.
    fn keep_holds(&self) -> Result<Vec<(String, String)>, String> {
        let (table, waiting) = (self.run.table()?, self.run.waiting()?);
        let mut failed = Vec::new();
        for step in table.steps.iter().filter(|step| !step.state.is_finished()) {
            let dir = self.dir(&step.name);
            let last = requests_of(&dir).unwrap_or_default().pop();
            if last.is_some_and(|last| !last.is_open())
                && let Err(why) = one_owner::keep_held(&dir, &holds(&table, step, &waiting))
            {
                failed.push((step.name.clone(), why));
            }
        }
        Ok(failed)
    }

    /// Take out of the merge queue what is there of each held step, also while something
    /// keeps the scheduler back: an operator's word that isn't read yet holds too. The
    /// steps of which that isn't known, each with why.
    fn leave_queues(&self) -> Vec<(String, String)> {
        // Without a state the pass asks for it.
        let Ok(table) = self.run.table() else {
            return Vec::new();
        };
        let open = table.steps.iter().filter(|it| !it.state.is_finished());
        open.filter_map(|step| {
            let left = landing_left::leave_held(self.run, &table, step);
            left.err().map(|why| (step.name.clone(), why))
        })
        .collect()
    }

    /// What must be settled before the scheduler may start anything: its acts,
    /// none of them when they are in `view` already, and `None` for nothing.
    fn barrier(&self, view: &View) -> Result<Option<Vec<Act>>, String> {
        if !self.run.exists("state.tsv") {
            let why = "the run has no state.tsv. Where `start-run` said `state none`, draft it. Else it was lost: put it back, and start and checkpoint nothing before";
            return Ok(Some(vec![Act::judge("state", why)]));
        }
        if progress::check_start(self.run).is_err() {
            let act = self.checkpoint_act("the epic must hold its protocol first");
            return Ok(Some(vec![act]));
        }
        if let Some(act) = self.continuation()? {
            return Ok(Some(vec![act]));
        }
        // Of `red-main` there is a repair that can't be read, and may act.
        let settled = |act: &Act| !matches!(&*act.name, INBOX | "red-main");
        if !view.acts.iter().all(settled) {
            return Ok(Some(Vec::new()));
        }
        let asks = one_owner::mode(self.run)?.is_none();
        Ok(asks.then(|| vec![self.host_act()]))
    }

    /// Ask how this host reaches an owner that has nothing left to do.
    fn host_act(&self) -> Act {
        let session = format!("session --run {}", self.run_argument());
        let lines = vec![
            "why a step keeps one owner: can you message an agent whose turn has ended, so that it goes on in its conversation?".to_owned(),
            format!("yes {session} --host wakes"),
            format!("no {session} --host waits"),
        ];
        Act::new(Kind::Confirm, "host", "-", lines)
    }

    /// The act for a run that another session has gone past, unless its call was declined.
    fn superseded(&self) -> Result<Option<Act>, String> {
        let declined = declined::open(self.run)?;
        let act = results::superseded(self.run)?;
        Ok(act.filter(|act| !declined.iter().any(|one| one.bars(&act.key))))
    }

    /// The continuation that this session was given and hasn't read.
    fn unread(&self) -> Result<Option<Unread>, String> {
        let (session, key) = self.run.session();
        let issued = match loop_of(self.run) {
            Some(dir) => ledger(&dir)?.into_iter().find(|row| row.id == key),
            None => None,
        };
        let file = issued
            .map(|row| row.continuation)
            .filter(|file| !matches!(file.as_str(), "-" | "epic" | ""));
        let given = session > 1 || file.is_some() || !self.run.read(EPIC_CONTINUATION).is_empty();
        Ok((given && !self.run.exists(CONTINUATION_READ))
            .then(|| file.map_or(Unread::OfEpic, Unread::File)))
    }

    /// The act that has the session read its continuation.
    fn continuation(&self) -> Result<Option<Act>, String> {
        let Some(unread) = self.unread()? else {
            return Ok(None);
        };
        let run = self.run_argument();
        let command = unread.file().map_or_else(
            || format!("command continuation-read --run {run}"),
            |file| {
                let file = shell_quote(file);
                format!("command continuation-read --run {run} --file {file}")
            },
        );
        let lines = vec![
            "why an earlier session, or the operator, left it: act on each `entry` by its state"
                .to_owned(),
            command,
        ];
        Ok(Some(Act::new(Kind::Judge, "continuation", "-", lines)))
    }

    /// Settle this session's starts that the host was never given: one whose
    /// preparation was cut off is prepared again, and one whose step is held or
    /// blocked by now is withdrawn. Whether it changed any.
    fn unissued(&self, view: &mut View) -> Result<bool, String> {
        let (table, waiting) = (self.run.table()?, self.run.waiting()?);
        let held = scheduler::held(&table, &waiting);
        let repaired = repaired(self.run, &table)?;
        let mut changed = false;
        for step in &table.steps {
            let dir = self.dir(&step.name);
            // `look` has told of one that can't be read.
            let last = requests_of(&dir).unwrap_or_default().pop();
            let Some(mut request) = last.filter(|last| last.is_open() && last.given.is_none())
            else {
                continue;
            };
            let may = matches!(
                step.state,
                StepState::Todo | StepState::Doing | StepState::Review
            ) && !held.contains(step.name.as_str())
                && !repaired.contains(&step.name)
                && scheduler::unfreed_blockers(&table, step).is_empty();
            if !may {
                self.unlaunch(&dir, &mut request, How::Withdrawn, "its step waits now")?;
                view.holds.remove(&step.name);
                let name = request.name();
                view.acts.retain(|act| act.name != name);
                changed = true;
            } else if request.launch.is_none() && request.channel == Channel::Start {
                changed |= self.prepare(&step.name, step.state == StepState::Review, view)?;
            }
        }
        Ok(changed)
    }

    /// The projects, in small letters, whose starts and landings wait for the
    /// repair of their red default branch: those that were red at the first look
    /// of a run that a person started. Prepares each repair that isn't under
    /// way, unless nothing new may begin.
    fn red_main(&self, lines: &[String], view: &mut View) -> Result<Vec<String>, String> {
        let mut red = Vec::new();
        for line in lines {
            if let ["red-main", project, answer @ ("mine" | PAUSED), issues] =
                line.split(' ').collect::<Vec<_>>()[..]
            {
                let is_mine = answer == "mine";
                red.push((project.to_ascii_lowercase(), project, issues, is_mine));
            }
        }
        let dir = self.dir(RED);
        let declined = declined::open(self.run)?;
        let mut requests = requests_of(&dir)?;
        let mut held = view.red.clone();
        let repaired = view.red.clone();
        let may_be_repaired = |project: &String| {
            repaired
                .iter()
                .any(|own| own == project || own == ANY_PROJECT)
        };
        for request in requests.iter_mut().filter(|request| request.is_open()) {
            let key = red_project(request);
            if request.given.is_none() {
                if self.stopping() || red.iter().all(|(project, ..)| *project != key) {
                    let why = "it was never given to the host";
                    self.unlaunch(&dir, request, How::Withdrawn, why)?;
                    continue;
                }
                view.acts.push(self.begin_repair(request));
            }
            held.push(key);
        }
        for (key, project, issues, is_mine) in red {
            if held.contains(&key) {
                continue;
            }
            if may_be_repaired(&key) {
                held.push(key);
                continue;
            }
            if self.stopping() {
                held.push(key);
                continue;
            }
            let whom = red_agent(project);
            if declined.iter().any(|one| one.is_agent_of(&whom)) {
                held.push(key);
                continue;
            }
            // What failed twice is tried again all the same, after longer and longer.
            if let Some(why) = next_waits(self.run, &key, issues, self.pace.now())? {
                let mut why = format!("{why}: the next one begins later");
                // Until then any session may repair it.
                if is_mine && let Err(error) = give_up_for_epic(project, self.is_gitlab()) {
                    why = format!("{why}, and no other session can take it over yet: {error}");
                }
                let name = format!("red-main {project}");
                // No step of the project waits for it any longer.
                view.pause(&name, &name, &why);
                continue;
            }
            // The pause ended since the look. The next one claims it, and the session
            // doesn't end before that.
            if !is_mine {
                let name = format!("red-main {project}");
                view.pause(&name, &name, "its repair begins with the next look");
                continue;
            }
            held.push(key);
            let of = (RED, "red-main agent");
            let mut request = self.next_request(of, &requests, Cause::Red);
            request.due = vec![Due {
                cause: Cause::Red,
                evidence: vec![project.to_owned(), issues.to_owned()],
                head: None,
            }];
            // No two of the session's agents have one description.
            let mut earlier = requests.iter().map(red_project).collect::<Vec<_>>();
            for dir in self.red_dirs_before()? {
                earlier.extend(requests_of(&dir)?.iter().map(red_project));
            }
            earlier.retain(|of| of.eq_ignore_ascii_case(project));
            let earlier = earlier.len();
            let logs = dir.join(request.number.to_string());
            let id = repair_id(&request);
            let launch = red_launch(self.ports.root, project, (&id, &logs), earlier);
            request.launch = Some(launch);
            fs::create_dir_all(&logs).map_err(|error| format!("{}: {error}", logs.display()))?;
            save(&dir, &request)?;
            view.acts.push(self.begin_repair(&request));
            requests.push(request);
        }
        if lines
            .iter()
            .any(|line| line.starts_with("red-main unasked "))
        {
            return Ok(Vec::new());
        }
        self.since_start(held)
    }

    /// Those of the projects `red` that have been red since the first look of the session
    /// that a person started. A later session of the loop goes on with them.
    fn since_start(&self, mut red: Vec<String>) -> Result<Vec<String>, String> {
        let file = loop_file(self.run, RED_AT_START);
        if file.exists() {
            let first = read_optional_file(&file)?;
            red.retain(|project| first.lines().any(|own| own == project));
        } else if !self.is_first()? {
            red.clear();
        }
        write_atomic(&file, &red.join("\n"))?;
        Ok(red)
    }

    /// Whether a person started or resumed the loop with this session.
    fn is_first(&self) -> Result<bool, String> {
        let dir = loop_of(self.run);
        let started = dir.map(|dir| super::ledger::started_by_person(&dir));
        let started = started.transpose()?.flatten();
        Ok(started.is_none_or(|id| id == self.run.session().1))
    }

    /// What the session does when `line` says that its own process isn't known.
    fn red_unasked(&self, line: &str) -> Act {
        let why = line.trim_start_matches("red-main unasked ");
        let lines = vec![
            format!("why nobody looks whether a default branch is red: {why}"),
            format!(
                "then {ENV_LARCH_CLAUDE_PID}=\"$PPID\" session --run {}",
                self.run_argument()
            ),
        ];
        Act::new(Kind::Judge, "red-main", "unasked", lines)
    }

    /// The request after `requests`, those of `key`: a start of its `role`, due
    /// for `cause`.
    fn next_request(
        &self,
        (key, role): (&str, &str),
        requests: &[Request],
        cause: Cause,
    ) -> Request {
        let (session, id) = self.run.session();
        let number = requests.last().map_or(1, |last| last.number + 1);
        Request::start(
            (&self.run_dir(), session, &id),
            (key, number, role),
            cause,
            self.pace.now(),
        )
    }

    fn checkpoint_act(&self, why: &str) -> Act {
        // Each count that grew is owed a checkpoint of its own.
        let of_run = declined::OF_RUN;
        let key = format!(
            "{why}{of_run}{:?}",
            modified(&self.run.dir.join(COUNTED_FILE))
        );
        let command = format!("command checkpoint --run {}", self.run_argument());
        let lines = vec![format!("why {why}"), command];
        Act::new(Kind::Record, "checkpoint", &key, lines)
    }

    /// Whether a limited run counted a step that no checkpoint has yet, and
    /// its agent is to start.
    fn owes_checkpoint(&self, view: &View) -> bool {
        let at = |name: &str| modified(&self.run.dir.join(name));
        self.run.exists(LIMIT_FILE)
            && view.acts.iter().any(|act| act.kind == Kind::Start)
            && at(COUNTED_FILE) > at("checkpointed")
    }

    /// [`Self::prepared`], where what fails stops this step alone.
    fn prepare(&self, step: &str, review: bool, view: &mut View) -> Result<bool, String> {
        self.prepared(step, review, view).or_else(|why| {
            self.unprepared(step, &why, view);
            Ok(false)
        })
    }

    /// Hold `step`, whose next request `why` keeps back, and take back the one
    /// that was made and never given: its slot is for others meanwhile.
    fn unprepared(&self, step: &str, why: &str, view: &mut View) {
        let dir = self.dir(step);
        let last = requests_of(&dir).unwrap_or_default().pop();
        let last = last.filter(|last| step != RED && last.is_open() && last.given.is_none());
        let kept = last.map_or(Ok(()), |mut last| {
            self.unlaunch(&dir, &mut last, How::Withdrawn, why)
        });
        match kept {
            Ok(()) => view.fail(step, why),
            Err(also) => view.fail(step, &format!("{why}; {also}")),
        }
    }

    /// Prepare the next agent of `step`, once: its brief, the step's move and
    /// the call's arguments. Whether it did.
    fn prepared(&self, step: &str, review: bool, view: &mut View) -> Result<bool, String> {
        if view.holds.contains_key(step) || view.broken.contains_key(step) || self.stopping() {
            return Ok(false);
        }
        if own_merge::settled(self.run, step, self.pace)? {
            view.taken = true;
            return Ok(false);
        }
        let table = self.run.table()?;
        let row = super::named_step(&table, step)?;
        let dir = self.run.step_dir(step)?;
        let requests = requests_of(&dir)?;
        let role = if row.kind == larch_core::implement_epic::table::StepKind::Skill {
            Role::Skill
        } else {
            Role::Owner
        };
        let last = requests.last();
        let cut = last.is_some_and(Request::is_open);
        let mut gone = None;
        if role == Role::Owner && !cut {
            match self.way_to_owner(step, &dir, &requests)? {
                Way::Start(why) => gone = why,
                Way::Hold(why) => {
                    view.hold(step, &why);
                    return Ok(false);
                }
                Way::To(channel, agent) => {
                    // Until its check has ended the owner has nothing more to do.
                    if let Some(job) = long_check(&dir)
                        && !one_owner::has_news(&dir)?
                    {
                        view.hold(step, &format!("long check {job}"));
                        return Ok(false);
                    }
                    let to = (channel, agent.as_str());
                    return self.ask_again(row, &dir, &requests, to, review, view);
                }
            }
        }
        let mut request = match last.filter(|last| last.is_open()) {
            Some(open) if open.launch.is_some() || open.key != self.run.session().1 => {
                return Ok(false);
            }
            // Its preparation was cut off: made again whole.
            Some(cut) => cut.clone(),
            None => {
                let role = if role == Role::Skill { SKILL } else { OWNER };
                let mut made = self.anew(row, &dir, last, role)?;
                if let Some(why) = gone {
                    // A successor: why it starts, then what the one before left.
                    made.due = vec![Due::new(Cause::Stale, vec![one_line(&why)])];
                    let left = due(self.run, &dir, row, &requests, made.number)?;
                    one_owner::join(&mut made.due, left);
                }
                made
            }
        };
        if let Some(why) = repair_children::nothing_told(self.run, row)? {
            deciding_alone::give_up_steps(self.run, std::slice::from_ref(&row.name), "", &why)?;
            return Ok(true);
        }
        save(&dir, &request)?;
        for name in unused_briefs(&dir, &request)? {
            larch_adapters::remove_file_if_present(&dir.join(name))?;
        }
        match self.launch(row, role, review, (&request.due[0], cut)) {
            Ok(launch) => {
                request.attempt = launch
                    .description
                    .rsplit(' ')
                    .next()
                    .and_then(|word| word.parse().ok())
                    .unwrap_or(1);
                request.launch = Some(launch);
                save(&dir, &request)?;
                view.stop(step, &format!("{} ready", request.name()));
                view.acts.push(self.begin_act(&request));
                Ok(true)
            }
            Err(why) => {
                self.unlaunch(&dir, &mut request, How::Failed, &why)?;
                let why = format!("no agent of {step} could be prepared: {why}");
                view.acts.push(Act::judge(step, &why));
                Ok(false)
            }
        }
    }

    /// The next request of the step `row`, a start until it is made another.
    fn anew(
        &self,
        row: &Step,
        dir: &Path,
        last: Option<&Request>,
        role: &str,
    ) -> Result<Request, String> {
        let (session, key) = self.run.session();
        let cause = cause(dir, row, last)?;
        let mut made = Request::start(
            (&self.run_dir(), session, &key),
            (&row.name, last.map_or(1, |last| last.number + 1), role),
            cause,
            self.pace.now(),
        );
        if cause == Cause::More {
            let what = one_owner::next_phase(dir)?.map_or_else(
                || dir.join(&made.expects).display().to_string(),
                |next| more(&next),
            );
            made.due = vec![Due::new(cause, vec![what])];
        }
        Ok(made)
    }

    /// How the step's next request reaches its owner.
    fn way_to_owner(&self, step: &str, dir: &Path, requests: &[Request]) -> Result<Way, String> {
        let agent = match owner(requests) {
            Owner::None => return Ok(Way::Start(None)),
            Owner::Lost(why) => return self.succeed(step, why),
            Owner::Known(agent) => agent.to_owned(),
        };
        let mode = one_owner::mode(self.run)?;
        let waits = one_owner::waiting(self.run, dir).as_ref() == Some(&agent);
        let known = recovering::agent_known(self.run, &agent)?.map(|known| known.end);
        if !waits
            && matches!(known, Some(AgentEnd::Running | AgentEnd::Unread(_)))
            && recovering::not_ended(self.run, step)?.is_empty()
        {
            // Its record never says so. Woken, it would pass for stopped.
            let why = "it counts as ended: the operator said so, or it fell silent";
            return self.succeed(step, why.to_owned());
        }
        Ok(match (known, mode) {
            (None, _) => {
                return self.succeed(step, "the host has no conversation of it".to_owned());
            }
            (Some(AgentEnd::Unread(why)), _) => Way::Hold(format!("uncertain: {why}")),
            (Some(AgentEnd::Running), Some(Mode::Waits)) if waits => Way::To(Channel::Serve, agent),
            (Some(AgentEnd::Running), _) => Way::Hold(format!("its owner {agent} has not ended")),
            (Some(AgentEnd::Ended), Some(Mode::Wakes)) => Way::To(Channel::Wake, agent),
            (Some(AgentEnd::Ended), _) => {
                let why = "its turn ended, and this host can't wake it";
                return self.succeed(step, why.to_owned());
            }
        })
    }

    /// A successor for the lost owner of `step`, once nothing of the step may
    /// act any more: a branch has one writer.
    fn succeed(&self, step: &str, why: String) -> Result<Way, String> {
        let left = recovering::not_ended(self.run, step)?;
        if !left.is_empty() {
            return Ok(Way::Hold(format!("uncertain: {}", left.join("; "))));
        }
        if cycle_of(step).is_some() {
            // It starts no job.
            return Ok(Way::Start(Some(why)));
        }
        let stopped = stop_for_successor(self.run, step)?;
        let unanswered = |line: &&String| line.starts_with("unanswered ");
        let left = stopped.iter().find(unanswered);
        Ok(left.map_or(Way::Start(Some(why)), |line| {
            Way::Hold(format!("uncertain: {line}"))
        }))
    }

    /// Prepare a request to the owner that the step has. It is made again whole
    /// when this is cut off.
    fn ask_again(
        &self,
        row: &Step,
        dir: &Path,
        requests: &[Request],
        (channel, agent): (Channel, &str),
        review: bool,
        view: &mut View,
    ) -> Result<bool, String> {
        super::advancing::refuse_owner(self.run, row)?;
        if review {
            self.to_review(&row.name)?;
        }
        let made = self.anew(row, dir, requests.last(), OWNER)?;
        let mut left = due(self.run, dir, row, requests, made.number)?;
        if left.is_empty() {
            left.clone_from(&made.due);
        }
        let attempt = super::handles::newest_owner(dir).unwrap_or(1);
        let request = made.to(channel, agent, attempt, left);
        save(dir, &request)?;
        self.take_slot(&row.name, dir)?;
        if !review && row.state == StepState::Todo {
            self.move_step("start", &row.name)?;
        }
        let name = request.name();
        if channel == Channel::Serve {
            self.given(&name)?;
            view.hold(&row.name, &format!("{name} running"));
        } else {
            view.stop(&row.name, &format!("{name} ready"));
            view.acts.push(self.begin_act(&request));
        }
        Ok(true)
    }

    fn to_review(&self, step: &str) -> Result<(), String> {
        self.move_step("review", step)?;
        self.of_step("round-fetch", step, &[]).map(drop)
    }

    fn launch(
        &self,
        row: &Step,
        role: Role,
        review: bool,
        (due, cut): (&Due, bool),
    ) -> Result<Launch, String> {
        let step = row.name.as_str();
        if review {
            self.to_review(step)?;
        }
        let file = if role == Role::Skill {
            // This command drives protocol 3 alone.
            "v3/skill-step.md".to_owned()
        } else {
            format!("{}/owner.md", protocol::briefs(self.run.protocol()?))
        };
        let root = self.ports.root;
        let template = format!("{root}/skills/implement-epic/references/{file}");
        let mut more = vec!["--role", role.word(), "--template", &template];
        let dir = self.dir(step);
        let another = role == Role::Skill && dir.join("brief-skill.md").exists();
        let number = (steps::skill_brief_number(&dir) + 1).to_string();
        if another {
            more.extend(["--number", &number]);
        }
        // The step's log keeps the whole reason, why an owner was lost too.
        let mut why = due.cause.as_str().to_owned();
        for one in &due.evidence {
            why = format!("{why} {one}");
        }
        if due.cause != Cause::Begin {
            more.extend(["--why", &why]);
        } else if cut {
            // The step may be under way since, which asks for a reason.
            more.extend(["--why", Cause::Other.as_str()]);
        }
        if role == Role::Owner {
            let table = self.run.table()?;
            one_owner::briefed(&dir, &table, named_step(&table, step)?)?;
        }
        let printed = self.of_step("brief", step, &more)?;
        if !review && row.state == StepState::Todo {
            self.move_step("start", step)?;
        }
        Launch::of(&printed.lines)
            .ok_or_else(|| "`brief` printed no arguments of an Agent call".to_owned())
    }

    /// Start the step's own job for a line of the scheduler, once. Whether it
    /// did.
    fn begin(&self, line: &str, step: &str, view: &mut View) -> Result<bool, String> {
        let dir = self.run.step_dir(step)?;
        // `advance` itself waits for its owner's end: only its own job counts.
        let held = view.holds.get(step);
        let held = held.is_some_and(|why| line != "advance" || why.starts_with("advance"));
        if held || halted(self.run) || super::ledger::is_cancelled(self.run)? {
            return Ok(false);
        }
        // What can't be read here, the landing finds out for itself.
        if line == "land" && own_merge::settled(self.run, step, self.pace).unwrap_or(false) {
            view.taken = true;
            return Ok(false);
        }
        let left = if line == "advance" {
            left_by(&dir, step)?
        } else {
            None
        };
        if let Some(left) = left {
            let by_an_end = left.by_an_end(step);
            if by_an_end && self.stopping() {
                return Ok(false);
            }
            let why = format!("{} left work: {}: put it right", left.job, left.why);
            let act = Act::judge(step, &why);
            if !by_an_end && !self.told()?.contains_key(&act.key) {
                view.acts.push(act);
                return Ok(false);
            }
        }
        let table = self.run.table()?;
        let row = super::named_step(&table, step)?;
        let verb = match line {
            // Its PR is on record once `reformat-do` succeeded.
            "reformat" if row.state != StepState::Todo && !row.mr.is_empty() => "reformat-check",
            "reformat" => "reformat-do",
            line => line,
        };
        let job = format!("{verb}-{}", next_job(&dir, verb)?);
        let mut words = vec![
            format!("{}/scripts/larch.sh", self.ports.root),
            "implement-epic".to_owned(),
            verb.to_owned(),
            "--run".to_owned(),
            self.run_dir(),
            "--step".to_owned(),
            step.to_owned(),
        ];
        let budget = match verb {
            "advance" => {
                words.extend(["--job".to_owned(), job.clone()]);
                // Beside the review it waits as long as its job does.
                if protocol::keeps_owner(self.run.protocol()?) {
                    24 * 3600
                } else {
                    15_300
                }
            }
            "land" => {
                words.extend(["--prs".to_owned(), row.mr.join(",")]);
                words.extend(["--heads".to_owned(), row.head.join(",")]);
                14_700
            }
            _ => 7500,
        };
        if verb == "reformat-do"
            && row.state == StepState::Todo
            && let Err(why) = self.move_step("start", step)
        {
            view.acts.push(Act::judge(step, &why));
            return Ok(false);
        }
        let failed = if verb == "advance" {
            self.start_job(&dir, &job, &words, budget)
        } else {
            self.operate((step, &dir), (verb, &job), &words, budget)?
        };
        if let Some(why) = failed {
            let why = format!("{job} of {step} could not be started: {why}");
            view.acts.push(Act::judge(step, &why));
            return Ok(false);
        }
        view.hold(step, &format!("{job} running"));
        Ok(true)
    }

    /// Start `job` of `dir`: why it doesn't run.
    fn start_job(&self, dir: &Path, job: &str, words: &[String], budget: u32) -> Option<String> {
        let started = (self.ports.start)(dir, job, words, budget);
        started.err().filter(|_| job_state(dir, job).is_none())
    }

    /// [`Self::start_job`], as the one operation of `step`, whose directory is
    /// `dir`.
    fn operate(
        &self,
        (step, dir): (&str, &Path),
        (verb, job): (&str, &str),
        words: &[String],
        budget: u32,
    ) -> Result<Option<String>, String> {
        let (_, key) = self.run.session();
        let operation = Operation::new(&key, (step, verb, job), self.pace.now());
        super::outcomes::forget(dir, &operation.name())?;
        save_operation(dir, &operation)?;
        let failed = self.start_job(dir, job, words, budget);
        if failed.is_some() {
            larch_adapters::remove_file_if_present(&dir.join(OPERATION_FILE))?;
        }
        Ok(failed)
    }

    /// Go on with the owed CI check of a landed commit (#9792): start its job
    /// when none runs, and leave to the session what only it can do.
    fn post_merge(
        &self,
        step: &str,
        (project, commit, known): (&str, &str, Option<String>),
        state: &str,
        view: &mut View,
    ) -> Result<Checking, String> {
        let dir = self.run.step_dir(step)?;
        let verb = format!("post-merge-{}", commit.get(..12).unwrap_or(commit));
        let next = next_job(&dir, &verb)?;
        let last = format!("{verb}-{}", next - 1);
        let line = format!("post-merge {step} {project} {commit}");
        let (jobs, unread) = live_jobs(&dir);
        let own = |job: &String| job.strip_prefix(&verb).is_some_and(|k| k.starts_with('-'));
        if state == "running" || unread.is_some() || jobs.iter().any(own) {
            return Ok(Checking {
                began: false,
                runs: true,
            });
        }
        if state == "note" {
            view.acts
                .push(self.checkpoint_act("the bug of a red default branch is to be told"));
            return Ok(Checking::default());
        }
        let (mut failures, mut fails) = (0, false);
        for number in 1..next {
            let result = dir
                .join("bgjob")
                .join(format!("{verb}-{number}.result.env"));
            // At its limit, or cut off, it goes on.
            fails = super::read_optional_file(&result)?.lines().any(|line| {
                let code = line.strip_prefix("BGJOB_RC=");
                code.and_then(|code| code.parse::<i32>().ok())
                    .is_some_and(|code| code != 0 && code != 3)
            });
            failures += usize::from(fails);
        }
        if state == "red" || fails {
            let see = if state == "red" {
                let file = owed_checks::diagnosis(self.run, &dir, (project, commit))?;
                file.display().to_string()
            } else {
                last
            };
            let mut act = Act::judge(step, &format!("{line} {state}: see {see}"));
            if state == "red"
                && let Some(issues) = known
            {
                act.lines.push(format!("emergency {issues}"));
            }
            // Once the session has looked at a failure, the check is made once more.
            let again =
                state != "red" && failures < FAILED_STARTS && self.told()?.contains_key(&act.key);
            // It stays told until the check runs again.
            view.acts.push(act);
            if !again {
                return Ok(Checking::default());
            }
        }
        if halted(self.run) || self.stopping() {
            return Ok(Checking::default());
        }
        let job = format!("{verb}-{next}");
        let words = [
            &format!("{}/scripts/larch.sh", self.ports.root),
            "implement-epic",
            "post-merge",
            "--run",
            &self.run_dir(),
            "--project",
            project,
            "--commit",
            commit,
        ]
        .map(str::to_owned);
        if let Err(why) = (self.ports.start)(&dir, &job, &words, 7500)
            && job_state(&dir, &job).is_none()
        {
            let why = format!("{line} could not be started: {why}");
            view.acts.push(Act::judge(step, &why));
            return Ok(Checking::default());
        }
        if fails {
            view.acts.pop();
        }
        Ok(Checking {
            began: true,
            runs: true,
        })
    }

    /// Each with whether a look made it.
    fn told(&self) -> Result<BTreeMap<String, bool>, String> {
        let text = self.run.read_kept(TOLD)?;
        let own = |line: &str| {
            let key = line.strip_prefix(LOOKED);
            (key.unwrap_or(line).to_owned(), key.is_some())
        };
        Ok(text.lines().map(own).collect())
    }

    /// The first action not given yet, and keep that it is given now. A start
    /// is given until the host has it. `None` when each was given before.
    /// One that this call couldn't see is left as it is.
    fn choose(&self, view: &mut View, pass: &Pass) -> Result<Option<Act>, String> {
        let mut told = self.told()?;
        let act = loop {
            view.acts.sort_by_key(|act| match (act.kind, &*act.name) {
                (Kind::Confirm, _) => 0,
                (_, "state" | INBOX | "continuation" | "red-main") | (Kind::Send, _) => 1,
                (Kind::Start, name) if name.starts_with(RED) => 1,
                (Kind::Start | Kind::Wake, _) => 2,
                (Kind::Stop, _) => 3,
                (Kind::Record, _) => 4,
                _ => 5,
            });
            let mut acts = view.acts.iter();
            let at = acts.position(|act| act.kind.begins() || !told.contains_key(&act.key));
            let Some(act) = at.map(|at| view.acts.remove(at)) else {
                break None;
            };
            if act.kind.begins()
                && let Err(why) = self.given(&act.name)
            {
                self.is_the_newest()?;
                // The others get their turn.
                let (step, _) = Request::named(&act.name).unwrap_or((&act.name, 0));
                self.unprepared(step, &why, view);
                if step != RED {
                    self.instead(&pass.held, view)?;
                }
                continue;
            }
            break Some(act);
        };
        let open = view.acts.iter().chain(&act);
        let open: BTreeSet<&str> = open.map(|act| act.key.as_str()).collect();
        told.retain(|key, looked| {
            // A record that is due again is made again.
            let is_barred = !*looked && pass.barred && key.starts_with(Kind::Judge.as_str());
            let is_unseen = is_barred || view.cut.contains(subject(key));
            is_unseen || open.contains(key.as_str())
        });
        told.extend(act.iter().map(|act| (act.key.clone(), act.looked)));
        let mut text = String::new();
        for (key, looked) in told {
            text.push_str(if looked { LOOKED } else { "" });
            text.push_str(&key);
            text.push('\n');
        }
        self.run.write(TOLD, &text)?;
        Ok(act)
    }

    /// Give the host `act`: what it changes is on record before it is printed.
    fn give(&self, act: &Act, notes: &[String]) -> Verb {
        self.run.write(GIVEN, &format!("{}\n", act.key))?;
        let reason = act.kind.reason();
        if act.kind == Kind::Record && act.key.ends_with(&format!(" {REPLY}")) {
            self.reply_asked(&act.name)?;
        }
        if act.kind == Kind::Send
            && let Some(entry) = notice_of(&act.name)
        {
            debugging::handed_over(self.run, entry)?;
        }
        if matches!(reason, Reason::Host | Reason::Wait) {
            count(self.run, self.pace, (ACTION, act.kind.as_str(), &act.name))?;
        }
        count(self.run, self.pace, ("session", reason.as_str(), &act.name))?;
        let mut lines = vec![format!("action {} {}", act.kind.as_str(), act.name)];
        lines.extend(act.lines.iter().cloned());
        lines.extend(notes.iter().cloned());
        lines.extend(self.places_told()?);
        if act.kind == Kind::End {
            self.gives_places_back();
        }
        // It holds nothing back: what can't be looked at is looked at again.
        let seen = super::assignments::observe(self.run).unwrap_or_else(|why| vec![one_line(&why)]);
        lines.extend(seen.iter().map(|line| format!("note {line}")));
        Ok(Outcome::ok(lines))
    }

    /// The request `name`, with its step's directory.
    fn named(&self, name: &str) -> Result<(PathBuf, Request), String> {
        let (step, number) = Request::named(name).ok_or("a request without a name")?;
        let dir = self.dir(step);
        let mut requests = requests_of(&dir)?.into_iter();
        let request = requests.find(|request| request.number == number);
        Ok((dir, request.ok_or_else(|| format!("{name} is gone"))?))
    }

    fn reply_asked(&self, name: &str) -> Result<(), String> {
        let (dir, mut request) = self.named(name)?;
        request.reply_asked = true;
        save(&dir, &request)
    }

    /// [`steps::take_slot`] under the state lock.
    fn take_slot(&self, step: &str, dir: &Path) -> Result<(), String> {
        let lock = StateLock::take(self.run, step)?;
        steps::take_slot(self.run, &lock, step, dir)
    }

    /// The request `name` goes to its agent, whose time begins.
    fn given(&self, name: &str) -> Result<(), String> {
        let (dir, mut request) = self.named(name)?;
        // An answer to the request before is none to this one.
        let last = mtime(&dir.join(&request.expects)).map_or(0, |last| last + 1);
        if cycle_of(&request.step).is_some() {
            self.driver_given(&request, &dir)?;
        } else if request.channel != Channel::Start {
            // Again: its preparation may have been cut off before.
            self.take_slot(&request.step, &dir)?;
            // The time on record was that of the last request.
            larch_adapters::remove_file_if_present(&dir.join("deadline"))?;
            let causes: Vec<&str> = request.due.iter().map(|due| due.cause.as_str()).collect();
            let note = format!("{name} to the owner: {}", causes.join(", "));
            let note = timeline::line(&utc_now(), "note", &note);
            self.run.log(&request.step, &note)?;
        }
        if request.step != RED && cycle_of(&request.step).is_none() {
            self.of_step("deadline", &request.step, &["--ci"])?;
        }
        // What is on record as given goes out, so it isn't for a cancelled session.
        self.is_the_newest()?;
        if request.step == RED {
            let due = request.due.first();
            if let Some([project, issues]) = due.map(|due| &due.evidence[..]) {
                note_try(self.run, (project, issues), request.number)?;
            }
        }
        request.given = Some(self.pace.now().max(last));
        save(&dir, &request)?;
        count(
            self.run,
            self.pace,
            (&request.role, request.reason().as_str(), name),
        )
    }

    /// Why the session ends: nothing is ready and nothing is under way.
    fn end(&self, pass: &Pass, view: &View, declined: &[Declined]) -> Result<Act, String> {
        let (word, rest) = pass.verdict.split_once(' ').unwrap_or((&pass.verdict, ""));
        let given_up = deciding_alone::given_up(self.run)?;
        let retired = self.run.read_kept(RETIRED)?;
        let retired: Vec<&str> = retired.lines().collect();
        let (cause, why) = match (self.forced()?, word, view.broken.first_key_value()) {
            (Some(forced), ..) => forced,
            (_, "drain", _) => (
                "wind-down",
                "the session winds down, and no step is left at work".to_owned(),
            ),
            (_, "limit", _) => (
                "limit",
                format!("the run's limit of {rest} steps is reached"),
            ),
            (_, "held", _) => ("operator", rest.to_owned()),
            _ if !declined.is_empty() => {
                let all: Vec<String> = declined.iter().map(Declined::public).collect();
                let all = all.join(", ");
                ("declined", format!("the host, or a person, declined {all}"))
            }
            (_, "done", _) => (
                PHASE_DONE,
                "every phase of the epic is done, and each has its records".to_owned(),
            ),
            _ if !view.paused.is_empty() => (
                "infrastructure",
                format!(
                    "for a day nothing got past what should pass by itself: {}",
                    (view.holds.iter())
                        .map(|(step, why)| format!("{step} {why}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ),
            _ if !retired.is_empty() => (
                "host",
                format!("the next session goes on with {}", retired.join(", ")),
            ),
            (_, _, Some((step, why))) => (
                if deciding_alone::host_again(self.run)? {
                    "host"
                } else {
                    "infrastructure"
                },
                format!("no agent of {step} could be started: {why}"),
            ),
            _ => {
                let all = given_up.iter().map(|(step, why)| format!("{step} ({why})"));
                let mut why = if given_up.is_empty() {
                    "only the operator, or what a row names, can free a step".to_owned()
                } else {
                    format!("given up: {}", all.collect::<Vec<_>>().join(", "))
                };
                for told in pass.rows.iter().filter_map(|row| outside::told(row)) {
                    why = format!("{why}; {told}");
                }
                ("operator", why)
            }
        };
        self.conclude(Ending {
            cause: cause.to_owned(),
            why,
            left: view.left(pass),
        })
    }
}

/// The entry of the bug that the action `name` hands over. A step can be called
/// as such an action begins, and its jobs follow in the same way.
fn notice_of(name: &str) -> Option<&str> {
    name.strip_prefix(NOTICE)
        .filter(|entry| debugging::is_entry(entry))
}

/// The step or cycle that the action with the key `key` is about.
fn subject(key: &str) -> &str {
    let name = key.split(' ').nth(1).unwrap_or_default();
    // A step can be called `question` too, and its jobs are no questions.
    let asked = name
        .strip_prefix(QUESTION)
        .and_then(|it| it.strip_prefix('q'));
    if asked.is_some_and(|number| number.parse::<u32>().is_ok()) {
        return QUESTION;
    }
    let of_job = name.split_once(':').map(|(step, _)| step);
    of_job
        .or_else(|| Request::named(name).map(|(step, _)| step))
        .unwrap_or(name)
}

/// A continuation that a session was given.
enum Unread {
    OfEpic,
    /// That of this file.
    File(String),
}

impl Unread {
    fn file(&self) -> Option<&str> {
        match self {
            Self::OfEpic => None,
            Self::File(file) => Some(file),
        }
    }
}

/// Whom the agent of `request` works for, by a name that every session gives it.
fn worked_for(request: &Request) -> String {
    if request.step == RED {
        red_agent(&red_project(request))
    } else {
        request.step.clone()
    }
}

fn red_agent(project: &str) -> String {
    format!("{RED} {}", project.to_ascii_lowercase())
}

/// What became of a landed commit's owed check in one pass.
#[derive(Default)]
struct Checking {
    began: bool,
    runs: bool,
}

/// Why the job `job` of `dir` isn't known to have ended.
fn job_state(dir: &Path, job: &str) -> Option<String> {
    let (jobs, unread) = live_jobs(dir);
    if jobs.iter().any(|live| live == job) {
        return Some("running".to_owned());
    }
    unread.map(|why| format!("uncertain: {why}"))
}

/// The arguments of the Agent call of `request`.
fn launched(request: &Request) -> Vec<String> {
    let Some(launch) = &request.launch else {
        return Vec::new();
    };
    let mut lines = vec![format!("description {}", launch.description)];
    lines.extend(
        launch
            .agent_type
            .iter()
            .map(|kind| format!("agent-type {kind}")),
    );
    if !launch.model.is_empty() {
        lines.push(format!("model {}", launch.model));
    }
    lines.extend(
        launch
            .effort
            .iter()
            .map(|effort| format!("effort {effort}")),
    );
    lines.push(format!("prompt {}", launch.prompt));
    if !launch.brief.is_empty() {
        lines.push(format!("brief {}", launch.brief));
    }
    lines
}

/// What tells the agent of the repair `request` from every other one, also of another run
/// that made one in the same second: the run's name is its own.
pub(super) fn repair_id(request: &Request) -> String {
    let run = recovering::run_name(Path::new(&request.run)).replace(char::is_whitespace, "_");
    format!("{}-{}-{run}", request.number, request.made)
}

/// The call that repairs the red default branch of `project` as `id`, after `made`
/// others, whose descriptions are never its own. What is read of the failed jobs goes
/// into `logs`.
fn red_launch(root: &str, project: &str, (id, logs): (&str, &Path), made: usize) -> Launch {
    let logs = logs.display();
    let again = if made == 0 {
        String::new()
    } else {
        format!(" {}", made + 1)
    };
    Launch {
        description: format!("red-main {project}{again}"),
        agent_type: Some("general-purpose".to_owned()),
        prompt: format!(
            "Repair the red default branch of {project}: follow {root}/skills/shared/red-main.md from its Ask, with \"{root}/scripts/larch.sh\" as the launcher of its commands, with --repo {project} and --repair {id} on each red-main command, --skill implement-epic on enter, --may-merge on enter and land, and --why \"<the reason>\" on give-up, which only the person sees. For the logs of step 2, run \"{root}/scripts/larch.sh\" implement-epic checks red --dir \"{logs}\" --project {project} --branch <the default branch> --head <a red commit>, with a `timeout` of 600000 and again where it begins with `open:`, and read the file that it names: it lists each failure of each failed job. Read a log yourself where it says that it isn't read in full. Return what it says to tell the person."
        ),
        ..Launch::default()
    }
}

/// The file with the ending `end` that the job of `operation` leaves.
fn job_file(dir: &Path, operation: &Operation, end: &str) -> PathBuf {
    dir.join("bgjob").join(format!("{}.{end}", operation.job))
}

/// Whether the job of the chore `operation` did all its actions.
fn chore_done(dir: &Path, operation: &Operation) -> Result<bool, String> {
    let result = super::read_optional_file(&job_file(dir, operation, "result.env"))?;
    Ok(result.lines().any(|line| line == "BGJOB_RC=0"))
}

/// The emergency issues of the red default branch of `project`, by the `lines` of
/// `next`. Which of them is about a commit's own failure is not known here.
fn emergency(lines: &[String], project: &str) -> Option<String> {
    let mut rows = lines
        .iter()
        .filter_map(|line| line.strip_prefix("red-main "));
    let issues = rows.find_map(|row| match row.split(' ').collect::<Vec<_>>()[..] {
        [
            own,
            "mine" | "waiting" | "claimed" | "retrying" | PAUSED,
            issues,
        ] if own.eq_ignore_ascii_case(project) => Some(issues),
        _ => None,
    })?;
    let issues = issues
        .split(',')
        .filter(|issue| issue.parse::<u64>().is_ok());
    let issues: Vec<_> = issues.map(|issue| format!("{project}#{issue}")).collect();
    (!issues.is_empty()).then(|| issues.join(","))
}

/// How a step's next request reaches its owner.
enum Way {
    /// By a new agent: the first, or for the given reason a successor.
    Start(Option<String>),
    To(Channel, String),
    /// Not yet, and why.
    Hold(String),
}

/// What is due to the owner of `row` in its request `number`: what the last one
/// left undone, what came since, and the round that the records name.
fn due(
    run: &Run,
    dir: &Path,
    row: &Step,
    requests: &[Request],
    number: u32,
) -> Result<Vec<Due>, String> {
    // Without the forge nothing says that a red is history.
    let heads = one_owner::current(run, row, dir).map_or_else(|_| Vec::new(), |(_, heads)| heads);
    let here = |due: &Due| one_owner::here(dir, due.clone());
    let mut due: Vec<Due> = unanswered(requests).iter().map(here).collect();
    if let Some(last) = requests.last() {
        let mut since = one_owner::taken(dir, last.number)?;
        if last
            .ended
            .as_ref()
            .is_some_and(|end| end.how == How::Result)
        {
            // Its answer left the rest, and no push has gone past that.
            let receipts = super::read_optional_file(&dir.join("recorded.tsv"))?;
            let more =
                last_record(&receipts).is_some_and(|one| one.verdict == Verdict::More.as_str());
            since.extend(last.due.iter().map(here));
            let is_at = |head: &String| heads.is_empty() || heads.contains(head);
            since.retain(|one| more && one.head.as_ref().is_some_and(is_at));
        }
        one_owner::join(&mut due, since);
    }
    due.retain(|one| still_counts(one, &heads));
    one_owner::join(&mut due, one_owner::take(dir, number, &heads)?);
    due.extend(one_owner::unblocked(dir, number)?);
    let left = one_owner::left_due(dir, &heads)?;
    let left = left.filter(|left| !due.iter().any(|had| had.evidence == left.evidence));
    due.extend(left);
    // Why the last operation ended at the owner is due beside all else, as words that
    // somebody put into the step's note meanwhile. Else it would never hear of them.
    let next = one_owner::next_phase(dir)?;
    let ended = next.filter(|next| next.phase == Phase::FirstReview && next.advice.is_some());
    if let Some(next) = ended {
        one_owner::join(&mut due, vec![Due::new(Cause::More, vec![more(&next)])]);
    }
    Ok(due)
}

/// What holds `step` now, one line each.
fn holds(table: &StateTable, step: &Step, waiting: &[WaitingRow]) -> Vec<String> {
    let rows = waiting.iter().filter(|row| row.holds.contains(&step.name));
    let rows = rows.map(|row| {
        let why = one_line(&withheld_words::told_why(row));
        format!("{} {}: {why}", row.kind.as_str(), row.reference)
    });
    let persons = table.steps.iter().filter(|other| {
        let held = person_holds(&other.note).unwrap_or_default();
        other.kind == StepKind::Person
            && !other.state.is_finished()
            && other.name != step.name
            && held.contains(&step.name.as_str())
    });
    let persons = persons.map(|other| format!("person {}", other.name));
    let blockers = scheduler::unfreed_blockers(table, step).into_iter();
    rows.chain(persons)
        .chain(blockers.map(|item| format!("blocked by {item}")))
        .collect()
}

/// Why the step's next agent starts, `last` its last request.
fn cause(dir: &Path, step: &Step, last: Option<&Request>) -> Result<Cause, String> {
    if let Some(end) = last.and_then(|last| last.ended.as_ref())
        && end.how == How::NoResult
    {
        return Ok(Cause::Stale);
    }
    let receipts = super::read_optional_file(&dir.join("recorded.tsv"))?;
    Ok(match last_record(&receipts) {
        Some(last) if last.verdict == Verdict::More.as_str() => Cause::More,
        // The scheduler gives the step again once nothing holds it any more.
        Some(last) if last.verdict == Verdict::Escalate.as_str() => {
            let text = super::read_optional_file(&dir.join("handback.md"))?;
            let stuck = parse_owner_v2(&text, &step.name).is_ok_and(|owner| {
                owner
                    .owner
                    .escalate
                    .iter()
                    .any(|why| why.starts_with("stuck"))
            });
            if stuck { Cause::Stuck } else { Cause::Answered }
        }
        None if step.state == StepState::Todo => Cause::Begin,
        _ => Cause::Other,
    })
}

/// `next` as the evidence of what is more, with its why.
fn more(next: &NextPhase) -> String {
    let NextPhase { phase, advice } = next;
    (advice.as_ref()).map_or_else(|| phase.to_string(), |why| format!("{phase}: {why}"))
}

/// Whether `step` is a skill's, under way, whose last agent handed back that
/// the skill isn't done, or had begun it and ended with no hand-back that counts.
fn unfinished_skill(table: &StateTable, dir: &Path, step: &str) -> Result<bool, String> {
    let row = super::named_step(table, step)?;
    if row.kind != StepKind::Skill || row.state != StepState::Doing {
        return Ok(false);
    }
    let text = super::read_optional_file(&dir.join("handback.md"))?;
    let says = |line: &str| {
        let pair = line.split_once(':');
        pair.map(|(key, value)| (key.trim(), value.trim())) == Some(("finished", "no"))
    };
    // A start that the host never made tells nothing of the skill.
    let mut ends = (requests_of(dir)?.into_iter().rev()).filter_map(|request| request.ended);
    let last = ends.find(|end| matches!(end.how, How::Result | How::NoResult));
    let is_cut = last.is_some_and(|end| end.how == How::NoResult);
    let called = dir.join(CALLED);
    let has_begun = (called.try_exists()).map_err(|why| format!("{}: {why}", called.display()))?;
    Ok(text.lines().any(says) || is_cut && has_begun)
}

/// The number of the next job of `verb` in the step directory `dir`.
fn next_job(dir: &Path, verb: &str) -> Result<u32, String> {
    let number = |name: &String| -> Option<u32> {
        let rest = name.strip_prefix(verb)?.strip_prefix('-')?;
        rest.split('.').next()?.parse().ok()
    };
    Ok(job_files(dir)?
        .iter()
        .filter_map(number)
        .max()
        .map_or(1, |last| last + 1))
}
