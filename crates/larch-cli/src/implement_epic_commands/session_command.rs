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
    COUNTED_FILE, ImplementEpicCommand, LIMIT_FILE, Outcome, Run, SessionArgs, Verb,
    advancing::{left_by, live_jobs},
    binding::Pace,
    carrying::{CONTINUATION_READ, EPIC_CONTINUATION},
    dispatch,
    ledger::{APPROVALS_LEFT, ledger},
    progress,
    recording::{RecordLock, StateLock},
    recovering::{self, loop_of, may_act},
    replying::{jobs_stopped, modified},
    review_first::dispatch::{job_files, start_step_job},
    session_requests::{
        Evidence, FAILED_STARTS, RED, SKILL, back, count, of_any, operation_of, red_dir,
        red_project, repaired, requests_of, save, save_operation, unused_briefs,
    },
    watching::{self, mtime, price_now},
};
use clap::Parser;
use larch_core::implement_epic::{
    brief::Role,
    handback::{Verdict, recording::last_record},
    is_token, protocol,
    requests::{
        ACTION, Acknowledged, Back, Cause, Channel, Due, How, Launch, OPERATION_FILE, Operation,
        Reason, Request, Stands, failed_starts,
    },
    scheduler,
    settings::Settings,
    table::{Step, StepState, one_line},
    watch::{Event, look},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

/// The run's lock: one call of the command at a time.
const LOCK: &str = ".session.lock";
/// The key of the action that asks for an ended agent's reply.
const REPLY: &str = "reply";
/// The keys of the actions given and still open, a line each, so that one that
/// can't be settled doesn't keep the others back.
const TOLD: &str = "session-told";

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
    Stop,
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
            Self::Stop => "stop",
            Self::Record => "record",
            Self::Judge => "judge",
            Self::Wait => "wait",
            Self::End => "end",
        }
    }

    /// What the session's own model is woken for by it.
    const fn reason(self) -> Reason {
        match self {
            Self::Confirm | Self::Start | Self::Stop => Reason::Host,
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
}

impl Act {
    fn new(kind: Kind, name: &str, key: &str, lines: Vec<String>) -> Self {
        Self {
            kind,
            name: name.to_owned(),
            key: one_line(&format!("{} {name} {key}", kind.as_str())),
            lines,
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
    /// What an earlier session left, as `next` tells it.
    recovering: Vec<String>,
    /// The steps whose starts the host failed too often, and why.
    broken: BTreeMap<String, String>,
    /// The projects that an agent of no request of this run repairs.
    red: Vec<String>,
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
        let open = self.acts.iter().map(|act| format!("open {}", act.key));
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
    };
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

    fn dir(&self, step: &str) -> PathBuf {
        if step == RED {
            return red_dir(self.run);
        }
        self.run.dir.join("steps").join(step)
    }

    /// Whether nothing new may begin: the tripwire, or a session winding down.
    fn stopping(&self) -> bool {
        halted(self.run) || self.run.exists("draining")
    }

    /// Take the host's answer to the last action.
    fn answered(&self, args: &SessionArgs) -> Result<(), String> {
        if let Some(name) = &args.done {
            return self.recorded(name);
        }
        let Some(name) = args.started.as_ref().or(args.failed.as_ref()) else {
            return Ok(());
        };
        let missing = || format!("no request `{name}` was made: nothing was changed");
        let (step, number) = Request::named(name)
            .filter(|(step, _)| is_token(step) || *step == RED)
            .ok_or_else(missing)?;
        let dir = self.dir(step);
        let mut request = requests_of(&dir)?
            .into_iter()
            .find(|request| request.number == number)
            .ok_or_else(missing)?;
        if let Some(agent) = &args.agent {
            let agent = agent.strip_prefix("agent-").unwrap_or(agent);
            return self.started(&dir, request, agent);
        }
        let why = args.why.as_deref().unwrap_or("-");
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
        let known = request.agent_id().map(str::to_owned).or(launched);
        if let Some(agent) = known {
            self.started(&dir, request, &agent)?;
            return Err(format!(
                "{name} did start agent {agent}: it is taken for started"
            ));
        }
        self.unlaunch(&dir, &mut request, How::Failed, why)
    }

    fn started(&self, dir: &Path, mut request: Request, agent: &str) -> Result<(), String> {
        let name = request.name();
        if !is_token(agent) {
            return Err(format!("`{agent}` is no agent's id: nothing was changed"));
        }
        match request.agent_id() {
            Some(known) if known == agent => return Ok(()),
            Some(known) => {
                return Err(format!(
                    "{name} is agent {known}'s, not {agent}'s: nothing was changed"
                ));
            }
            None => {}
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
        let step = name
            .split_once(':')
            .map(|(step, _)| step)
            .filter(|step| is_token(step))
            .ok_or_else(|| format!("`{name}` is no operation, `<step>:<job>`"))?;
        let dir = self.dir(step);
        let Some(operation) = operation_of(&dir)?.filter(|kept| kept.name() == name) else {
            // Answered before.
            return Ok(());
        };
        if job_state(&dir, &operation.job).is_some() {
            return Err(format!("{name} still runs: nothing was changed"));
        }
        if operation.verb == "chore" && chore_done(&dir, &operation)? {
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
        larch_adapters::remove_file_if_present(&dir.join("deadline"))?;
        self.off_the_list(&request.step)?;
        request.end(self.pace.now(), how, &one_line(why));
        save(dir, request)
    }

    /// Take the step off the running list, its state kept.
    fn off_the_list(&self, step: &str) -> Result<(), String> {
        if !self.run.lists()?.running.iter().any(|name| name == step) {
            return Ok(());
        }
        let lock = StateLock::take(self.run, "session")?;
        if super::named_step(&self.run.table()?, step)?.state == StepState::Todo {
            // Its brief alone put it there: `give-up` is for a step under way.
            let mut lists = self.run.lists()?;
            lists.running.retain(|name| name != step);
            return self.run.save_lists(&lists);
        }
        drop(lock);
        self.move_step("give-up", step).map(drop)
    }

    fn go_on(&self) -> Verb {
        price_now(self.run, self.settings, self.pace)?;
        let mut notes = Vec::new();
        // The forge may have settled what a step waits for.
        if let Err(why) = self.verb(&["waiting-check", "--run", &self.run_dir()]) {
            notes.push(format!("note waiting-check failed: {}", one_line(&why)));
        }
        loop {
            // What an earlier session left is carried in before a step is judged.
            if !recovering::held(self.run)?.1.is_empty() {
                let done = self.verb(&["recover", "--run", &self.run_dir()])?;
                let told = |line: &String| {
                    line.starts_with("unanswered ") || line.starts_with("uncarried ")
                };
                notes = done.lines.into_iter().filter(told).collect();
            }
            let mut view = self.look()?;
            let mark = view.mark();
            let verdict = self.pass(&mut view)?;
            if let Some(act) = self.choose(&mut view)? {
                return self.give(&act, &notes);
            }
            let under_way = view.moving || verdict.waits;
            if !under_way {
                // Each was given before, and nothing moves before it is settled:
                // the session may end over a judgment alone.
                let ends = !verdict.barred
                    && (verdict.verdict != "go" || self.stopping() || !view.broken.is_empty());
                let kept = |act: &Act| act.kind != Kind::Judge || !ends;
                let act = match view.acts.iter().position(kept) {
                    Some(at) => view.acts.remove(at),
                    None => self.end(&verdict, &view)?,
                };
                return self.give(&act, &notes);
            }
            // A step that began since the look changes what a wait watches.
            let mark = if verdict.began {
                self.look()?.mark()
            } else {
                mark
            };
            if !self.wait(&mark)? {
                return self.give(&wait_act(&view, &verdict), &notes);
            }
        }
    }

    /// Wait for a change of what `mark` says, no longer than the rest of this
    /// call's time: whether there was one.
    fn wait(&self, mark: &str) -> Result<bool, String> {
        let most = i64::try_from(self.settings.await_seconds).unwrap_or(150);
        let every = i64::try_from(self.settings.watch_seconds).unwrap_or(60);
        let stopping = self.stopping();
        let mut priced = self.began;
        while self.pace.now() - self.began < most {
            self.sleep()?;
            if self.look()?.mark() != mark {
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
        view.acts.extend(self.inbox());
        if let Err(why) = self.repairs(&evidence, &mut view) {
            view.acts.push(Act::judge("red-main", &why));
        }
        for step in &table.steps {
            let dir = self.dir(&step.name);
            if !dir.is_dir() {
                continue;
            }
            let looked = self
                .request(step, &dir, &evidence, &mut view)
                .and_then(|()| self.operation(step, &dir, &evidence, &mut view));
            if let Err(why) = looked {
                view.stop(&step.name, &format!("uncertain: {why}"));
                view.acts.push(Act::judge(&step.name, &why));
            }
        }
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
        if request.given.is_some()
            && request.agent_id().is_none()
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
        let dir = self.dir(RED);
        for mut request in requests_of(&dir)? {
            if !request.is_open() || request.given.is_none() {
                continue;
            }
            self.acknowledge(&dir, &mut request, evidence)?;
            let name = format!("red-main:{}", red_project(&request));
            match request.stands(&evidence.seen(&request), Back::Read) {
                Stands::Done => {
                    request.end(self.pace.now(), How::Result, "-");
                    save(&dir, &request)?;
                }
                Stands::Unconfirmed => {
                    view.stop(&name, "its repair may have started");
                    view.acts.push(self.confirm_act(&request));
                }
                _ => view.hold(&name, "its repair is at work"),
            }
        }
        // `start-run` may have made another run of this session since.
        let requests = requests_of(&dir)?;
        for (project, agent) in evidence.red_agents() {
            if requests.iter().all(|own| own.agent_id() != Some(&agent)) {
                view.hold(&format!("red-main:{project}"), "its repair is at work");
                view.red.push(project);
            }
        }
        Ok(())
    }

    fn request(
        &self,
        step: &Step,
        dir: &Path,
        evidence: &Evidence,
        view: &mut View,
    ) -> Result<(), String> {
        let mut requests = requests_of(dir)?;
        let session = self.run.session().0;
        if failed_starts(&requests, session) >= FAILED_STARTS
            && let Some(end) = requests.last().and_then(|last| last.ended.as_ref())
        {
            view.broken.insert(step.name.clone(), end.why.clone());
        }
        let Some(request) = requests.iter_mut().rev().find(|request| request.is_open()) else {
            return Ok(());
        };
        let seen = evidence.seen(request);
        self.acknowledge(dir, request, evidence)?;
        let name = request.name();
        let back = back(self.run, dir, request)?;
        let stands = request.stands(&seen, back);
        match &stands {
            Stands::Unprepared | Stands::Ready if !evidence.is_own(request) || self.stopping() => {
                let why = "it was never given to the host";
                return self.unlaunch(dir, request, How::Withdrawn, why);
            }
            // The pass goes on with the preparation.
            Stands::Unprepared => return Ok(()),
            Stands::Ready => view.acts.push(self.start_act(request)),
            Stands::Unconfirmed => view.acts.push(self.confirm_act(request)),
            Stands::Returned => view.acts.push(self.record_act(request, dir)),
            Stands::Live | Stands::Uncertain(_) | Stands::Leaving => {
                self.overtime(request, dir, stands == Stands::Leaving)?;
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
                        view.stop(&step.name, &why);
                    } else {
                        view.hold(&step.name, &why);
                    }
                    view.acts.extend(act);
                }
                return Ok(());
            }
        }
        match stands {
            Stands::Ready => view.stop(&step.name, &format!("{name} ready")),
            Stands::Unconfirmed => view.stop(&step.name, &format!("{name} unconfirmed")),
            Stands::Returned => view.stop(&step.name, &format!("{name} handed back")),
            Stands::Leaving => {
                view.hold(&step.name, &format!("{name} handed back, and not ended"));
            }
            Stands::Uncertain(why) => view.hold(&step.name, &format!("{name} uncertain: {why}")),
            _ => view.hold(&step.name, &format!("{name} running")),
        }
        Ok(())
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
        if evidence.is_own(request) && back == Back::Nothing && !request.reply_asked {
            // Its reply may be the hand-back.
            let reply = self.run.dir.join(format!("reply-{step}.md"));
            let run = self.run_dir();
            let reply = reply.display();
            let act = Act::new(
                Kind::Record,
                &request.name(),
                REPLY,
                vec![
                    format!("why its agent ended with no {}", request.expects),
                    format!("write its reply unchanged to {reply}"),
                    format!("command record --run {run} --step {step} --reply {reply}"),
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
            let why = "its end is on record, and no hand-back that was taken";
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
        let then = format!("then session --run {run} --done {name}");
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
        let command = format!("{verb} --run {run} --step {} --file {output}", step.name);
        view.acts.push(Act::new(
            Kind::Record,
            &name,
            "-",
            vec![
                format!("command {command}"),
                format!("result {}", file("result.env")),
                format!("output {output}"),
                format!("errors {}", file("stderr.log")),
                then,
            ],
        ));
        Ok(())
    }

    /// What the session decides once the chore `operation` has ended.
    fn chore_act(&self, operation: &Operation, dir: &Path, then: String) -> Result<Act, String> {
        let (run, step) = (self.run_dir(), &operation.step);
        let mut lines = if chore_done(dir, operation)? {
            vec![
                format!("why the actions of {step} are done: does its issue's Done-when hold?"),
                format!("yes step --run {run} close {step}"),
                format!(
                    "no waiting-add --run {run} --kind question --reference - --holds {step} --why <what is missing>"
                ),
            ]
        } else {
            vec![format!(
                "why the actions of {step} aren't all done: its output says why, and a question it asked holds the step. It goes on where it stopped once that is settled"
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
            format!("stop: past your deadline, your log's last line {last}: hand back more now")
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

    fn start_act(&self, request: &Request) -> Act {
        let causes: Vec<&str> = request.due.iter().map(|due| due.cause.as_str()).collect();
        let mut lines = vec![format!("why {}", causes.join(","))];
        lines.extend(self.whose(request));
        lines.extend(launched(request));
        if request.step != RED {
            let expects = self.dir(&request.step).join(&request.expects);
            lines.push(format!("expects {}", expects.display()));
        }
        lines.extend(self.answers(request));
        Act::new(Kind::Start, &request.name(), "-", lines)
    }

    fn answers(&self, request: &Request) -> [String; 2] {
        let (run, name) = (self.run_dir(), request.name());
        [
            format!("then session --run {run} --started {name} --agent <its id>"),
            format!("or session --run {run} --failed {name} --why <what the host answered>"),
        ]
    }

    fn confirm_act(&self, request: &Request) -> Act {
        let mut lines = vec![
            "why nothing says whether this Agent call was made: make no second one".to_owned(),
        ];
        lines.extend(self.whose(request));
        lines.extend(launched(request));
        lines.extend(self.answers(request));
        Act::new(Kind::Confirm, &request.name(), "-", lines)
    }

    fn record_act(&self, request: &Request, dir: &Path) -> Act {
        let file = dir.join(&request.expects);
        let verb = if request.role == SKILL {
            "skill-record"
        } else {
            "record"
        };
        self.record_file(&request.step, verb, &file)
    }

    fn record_file(&self, step: &str, verb: &str, file: &Path) -> Act {
        // Another file, or the same one written again, is another action.
        let written = modified(file)
            .and_then(|time| jiff::Timestamp::try_from(time).ok())
            .map_or_else(|| "-".to_owned(), |time| time.to_string());
        Act::new(
            Kind::Record,
            step,
            &written,
            vec![
                format!("command {verb} --run {} --step {step}", self.run_dir()),
                format!("file {}", file.display()),
            ],
        )
    }

    /// What waits for the session in its inbox.
    fn inbox(&self) -> Option<Act> {
        // A run of no loop has none.
        loop_of(self.run)?;
        let lines = match super::origins::read_inbox(self.run, &[], self.pace) {
            Ok(lines) => lines,
            Err(why) => return Some(Act::judge("inbox", &why)),
        };
        if lines.iter().all(|line| line == "empty") {
            return None;
        }
        let key = lines.join(" ");
        // Only its question's own answer settles an `unmatched`: the others go
        // on meanwhile.
        let open = lines.iter().all(|line| line.starts_with("unmatched\t"));
        let name = if open { "unmatched" } else { "inbox" };
        let lines = lines.iter().map(|line| format!("line {}", one_line(line)));
        Some(Act::new(Kind::Judge, name, &key, lines.collect()))
    }
}

/// What the scheduler's pass came to.
#[derive(Default)]
struct Pass {
    verdict: String,
    /// Its `waiting` rows, as printed.
    rows: Vec<String>,
    /// Work is under way that no request or operation of a step shows.
    waits: bool,
    /// The pass began something.
    began: bool,
    /// Nothing starts, and the session doesn't end, before the act in the view
    /// that says so is settled.
    barred: bool,
}

impl Driver<'_> {
    /// Run the scheduler and act on its lines: prepare the starts, start the
    /// jobs, and leave in `view` what the session must do.
    fn pass(&self, view: &mut View) -> Result<Pass, String> {
        let mut pass = Pass::default();
        if let Some(acts) = self.barrier(view)? {
            view.acts.retain(|act| act.kind != Kind::Start);
            view.acts.extend(acts);
            pass.barred = true;
            return Ok(pass);
        }
        pass.began |= self.unissued(view)?;
        let mut lines = self.verb(&["next", "--run", &self.run_dir()])?.lines;
        pass.verdict = lines.pop().unwrap_or_default();
        let held = self.red_main(&lines, view)?;
        let table = self.run.table()?;
        // A project's repair comes before anything else of it starts or lands.
        let waits = |step: &str| table.get(step).is_some_and(|step| of_any(step, &held));
        view.acts.retain(|act| {
            let step = Request::named(&act.name).map(|(step, _)| step);
            act.kind != Kind::Start || !step.is_some_and(waits)
        });
        for line in &lines {
            let words: Vec<&str> = line.split(' ').collect();
            match words[..] {
                ["start" | "review" | "land" | "chore" | "reformat", step, ..] if waits(step) => {}
                ["red-main", _, "mine", _] => {}
                ["start", step, _] | ["review", step] => {
                    pass.began |= self.prepare(step, words[0] == "review", view)?;
                }
                ["record", step] => {
                    view.acts.push(self.record_file(
                        step,
                        "record",
                        &self.dir(step).join("handback.md"),
                    ));
                }
                ["advance" | "land" | "chore" | "reformat", step] => {
                    pass.began |= self.begin(words[0], step, view)?;
                }
                ["waiting", ..] => pass.rows.push(line.clone()),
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
        if self.owes_checkpoint(view) {
            view.acts.retain(|act| act.kind != Kind::Start);
            view.acts
                .push(self.checkpoint_act("it counts the steps begun before their agents start"));
        }
        pass.waits |= pass.verdict == "wait"
            || pass
                .verdict
                .strip_prefix("drain ")
                .is_some_and(|left| left != "0");
        Ok(pass)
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
        let settled = |act: &Act| !matches!(&*act.name, "inbox" | "red-main");
        Ok((!view.acts.iter().all(settled)).then(Vec::new))
    }

    /// The continuation this session was given and hasn't read.
    fn continuation(&self) -> Result<Option<Act>, String> {
        let (session, key) = self.run.session();
        let issued = match loop_of(self.run) {
            Some(dir) => ledger(&dir)?.into_iter().find(|row| row.id == key),
            None => None,
        };
        let file = issued
            .map(|row| row.continuation)
            .filter(|file| !matches!(file.as_str(), "-" | "epic" | ""));
        let given = session > 1 || file.is_some() || !self.run.read(EPIC_CONTINUATION).is_empty();
        if !given || self.run.exists(CONTINUATION_READ) {
            return Ok(None);
        }
        let run = self.run_dir();
        let command = file.map_or_else(
            || format!("command continuation-read --run {run}"),
            |file| format!("command continuation-read --run {run} --file {file}"),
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
        let repaired = repaired(self.run, &table);
        let mut changed = false;
        for step in &table.steps {
            let dir = self.dir(&step.name);
            // `look` has told of one that can't be read.
            let last = requests_of(&dir).unwrap_or_default().pop();
            let Some(mut request) = last.filter(|last| {
                last.channel == Channel::Start && last.is_open() && last.given.is_none()
            }) else {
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
            } else if request.launch.is_none() {
                changed |= self.prepare(&step.name, step.state == StepState::Review, view)?;
            }
        }
        Ok(changed)
    }

    /// The projects, in small letters, whose starts and landings wait for the
    /// repair of their red default branch. Prepares one that isn't under way,
    /// unless nothing new may begin.
    fn red_main(&self, lines: &[String], view: &mut View) -> Result<Vec<String>, String> {
        let mut red = Vec::new();
        for line in lines {
            if let ["red-main", project, "mine", issues] = line.split(' ').collect::<Vec<_>>()[..] {
                red.push((project.to_ascii_lowercase(), project, issues));
            }
        }
        let dir = self.dir(RED);
        let mut requests = requests_of(&dir)?;
        let mut held = view.red.clone();
        for request in requests.iter_mut().filter(|request| request.is_open()) {
            let key = red_project(request);
            if request.given.is_none() {
                if self.stopping() || red.iter().all(|(project, ..)| *project != key) {
                    let why = "it was never given to the host";
                    self.unlaunch(&dir, request, How::Withdrawn, why)?;
                    continue;
                }
                view.acts.push(self.start_act(request));
            }
            held.push(key);
        }
        for (key, project, issues) in red {
            if held.contains(&key) {
                continue;
            }
            let ended = requests
                .iter()
                .filter(|request| red_project(request) == key);
            let ended = ended.filter_map(|request| request.ended.as_ref());
            let made = ended.filter(|end| end.how != How::Withdrawn).count();
            held.push(key);
            if self.stopping() {
                continue;
            }
            if made >= FAILED_STARTS {
                let mut act = red_given_up((project, issues), made);
                act.lines
                    .push(format!("then session --run {}", self.run_dir()));
                view.acts.push(act);
                continue;
            }
            let (session, own) = self.run.session();
            let number = requests.last().map_or(1, |last| last.number + 1);
            let mut request = Request::start(
                (&self.run_dir(), session, &own),
                (RED, number, "red-main agent"),
                Cause::Red,
                self.pace.now(),
            );
            request.due = vec![Due {
                cause: Cause::Red,
                evidence: vec![project.to_owned(), issues.to_owned()],
            }];
            request.launch = Some(red_launch(self.ports.root, project, made));
            fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
            save(&dir, &request)?;
            view.acts.push(self.start_act(&request));
            requests.push(request);
        }
        Ok(held)
    }

    fn checkpoint_act(&self, why: &str) -> Act {
        // Each count that grew is owed a checkpoint of its own.
        let key = format!("{why} {:?}", modified(&self.run.dir.join(COUNTED_FILE)));
        let command = format!("command checkpoint --run {}", self.run_dir());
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

    /// Prepare the next agent of `step`, once: its brief, the step's move and
    /// the call's arguments. Whether it did.
    fn prepare(&self, step: &str, review: bool, view: &mut View) -> Result<bool, String> {
        if view.holds.contains_key(step) || view.broken.contains_key(step) || self.stopping() {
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
        let mut request = match last.filter(|last| last.is_open()) {
            Some(open) if open.launch.is_some() || open.key != self.run.session().1 => {
                return Ok(false);
            }
            // Its preparation was cut off: made again whole.
            Some(cut) => cut.clone(),
            None => {
                let (session, key) = self.run.session();
                Request::start(
                    (&self.run_dir(), session, &key),
                    (
                        step,
                        last.map_or(1, |last| last.number + 1),
                        if role == Role::Skill { SKILL } else { "owner" },
                    ),
                    cause(&dir, row, last)?,
                    self.pace.now(),
                )
            }
        };
        save(&dir, &request)?;
        for name in unused_briefs(&dir, &request)? {
            larch_adapters::remove_file_if_present(&dir.join(name))?;
        }
        match self.launch(row, role, review, (request.due[0].cause, cut)) {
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
                view.acts.push(self.start_act(&request));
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

    fn launch(
        &self,
        row: &Step,
        role: Role,
        review: bool,
        (cause, cut): (Cause, bool),
    ) -> Result<Launch, String> {
        let step = row.name.as_str();
        if review {
            self.move_step("review", step)?;
            self.of_step("round-fetch", step, &[])?;
        }
        let of = protocol::briefs(self.run.protocol()?);
        let file = if role == Role::Skill {
            "skill-step.md"
        } else {
            "owner.md"
        };
        let root = self.ports.root;
        let template = format!("{root}/skills/implement-epic/references/{of}/{file}");
        let mut more = vec!["--role", role.word(), "--template", &template];
        if cause != Cause::Begin {
            more.extend(["--why", cause.as_str()]);
        } else if cut {
            // The step may be under way since, which asks for a reason.
            more.extend(["--why", Cause::Other.as_str()]);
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
        if held || halted(self.run) {
            return Ok(false);
        }
        if line == "advance"
            && let Some(left) = left_by(&dir, step)?
        {
            let why = format!("{} left work: {}: put it right", left.job, left.why);
            let act = Act::judge(step, &why);
            if !self.told()?.contains(&act.key) {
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
                15_300
            }
            "land" => {
                words.extend(["--prs".to_owned(), row.mr.join(",")]);
                words.extend(["--heads".to_owned(), row.head.join(",")]);
                14_700
            }
            _ => 7500,
        };
        if verb != "advance" {
            if verb == "reformat-do"
                && row.state == StepState::Todo
                && let Err(why) = self.move_step("start", step)
            {
                view.acts.push(Act::judge(step, &why));
                return Ok(false);
            }
            let (_, key) = self.run.session();
            let operation = Operation::new(&key, (step, verb, &job), self.pace.now());
            save_operation(&dir, &operation)?;
        }
        if let Err(why) = (self.ports.start)(&dir, &job, &words, budget)
            && job_state(&dir, &job).is_none()
        {
            if verb != "advance" {
                larch_adapters::remove_file_if_present(&dir.join(OPERATION_FILE))?;
            }
            let why = format!("{job} of {step} could not be started: {why}");
            view.acts.push(Act::judge(step, &why));
            return Ok(false);
        }
        view.hold(step, &format!("{job} running"));
        Ok(true)
    }

    fn told(&self) -> Result<BTreeSet<String>, String> {
        let text = self.run.read_kept(TOLD)?;
        Ok(text.lines().map(str::to_owned).collect())
    }

    /// The first action not given yet, and keep that it is given now. A start
    /// is given until the host has it. `None` when each was given before.
    fn choose(&self, view: &mut View) -> Result<Option<Act>, String> {
        view.acts.sort_by_key(|act| match (act.kind, &*act.name) {
            (Kind::Confirm, _) => 0,
            (_, "state" | "inbox" | "continuation" | "red-main") => 1,
            (Kind::Start, name) if name.starts_with(RED) => 1,
            (Kind::Start, _) => 2,
            (Kind::Stop, _) => 3,
            (Kind::Record, _) => 4,
            _ => 5,
        });
        let mut told = self.told()?;
        let open: BTreeSet<&str> = view.acts.iter().map(|act| act.key.as_str()).collect();
        told.retain(|key| open.contains(key.as_str()));
        let at = view
            .acts
            .iter()
            .position(|act| act.kind == Kind::Start || !told.contains(&act.key));
        let act = at.map(|at| view.acts.remove(at));
        told.extend(act.iter().map(|act| act.key.clone()));
        let mut text = told.into_iter().collect::<Vec<_>>().join("\n");
        text.push('\n');
        self.run.write(TOLD, &text)?;
        Ok(act)
    }

    /// Give the host `act`: what it changes is on record before it is printed.
    fn give(&self, act: &Act, notes: &[String]) -> Verb {
        let reason = act.kind.reason();
        if act.kind == Kind::Start {
            self.given(&act.name)?;
        }
        if act.kind == Kind::Record && act.key.ends_with(&format!(" {REPLY}")) {
            self.reply_asked(&act.name)?;
        }
        if matches!(reason, Reason::Host | Reason::Wait) {
            count(self.run, self.pace, (ACTION, act.kind.as_str(), &act.name))?;
        }
        count(self.run, self.pace, ("session", reason.as_str(), &act.name))?;
        let mut lines = vec![format!("action {} {}", act.kind.as_str(), act.name)];
        lines.extend(act.lines.iter().cloned());
        lines.extend(notes.iter().cloned());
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

    /// The host gets the start `name`: its agent's time begins.
    fn given(&self, name: &str) -> Result<(), String> {
        let (dir, mut request) = self.named(name)?;
        if request.step != RED {
            self.of_step("deadline", &request.step, &["--ci"])?;
        }
        request.given = Some(self.pace.now());
        save(&dir, &request)?;
        count(
            self.run,
            self.pace,
            (&request.role, request.reason().as_str(), name),
        )
    }

    /// Why the session ends: nothing is ready and nothing is under way.
    fn end(&self, pass: &Pass, view: &View) -> Result<Act, String> {
        let trip = self.run.read_kept("tripped")?;
        let (word, rest) = pass.verdict.split_once(' ').unwrap_or((&pass.verdict, ""));
        let approvals = approvals_left(self.run);
        let (cause, why) = if !approvals.is_empty() {
            // A merge gate may still be open: this comes before the tripwire.
            ("blocked", format!("failed: {}", one_line(&approvals)))
        } else if self.run.exists("tripped") {
            ("tripwire", one_line(trip.lines().next().unwrap_or("-")))
        } else if word == "drain" {
            (
                "wind-down",
                "the session winds down, and no step is left at work".to_owned(),
            )
        } else if word == "limit" {
            (
                "limit",
                format!("the run's limit of {rest} steps is reached"),
            )
        } else if word == "done" {
            let progress = progress::of_run(self.run)?;
            let phase = progress.map_or("children", |progress| progress.position.phase.as_str());
            (
                "phase-done",
                format!("every step of the phase {phase} is done"),
            )
        } else if let Some((step, why)) = view.broken.first_key_value() {
            (
                "infrastructure",
                format!("no agent of {step} could be started: {why}"),
            )
        } else {
            (
                "operator",
                "only the operator, or what a row names, can free a step".to_owned(),
            )
        };
        let mut lines = vec![format!("why {why}")];
        lines.extend(view.left(pass));
        Ok(Act::new(Kind::End, cause, "-", lines))
    }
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

/// The call that repairs the red default branch of `project` after `made`
/// others, whose descriptions are never its own.
fn red_launch(root: &str, project: &str, made: usize) -> Launch {
    let again = if made == 0 {
        String::new()
    } else {
        format!(" {}", made + 1)
    };
    Launch {
        description: format!("red-main {project}{again}"),
        agent_type: Some("general-purpose".to_owned()),
        prompt: format!(
            "Repair the red default branch of {project}: follow {root}/skills/shared/red-main.md from its Ask, for /implement-epic, with --repo {project} on each red-main command, and --may-merge on enter and land. Return what it says to tell the person."
        ),
        ..Launch::default()
    }
}

/// What the session does once `made` repairs left `project` red.
fn red_given_up((project, issues): (&str, &str), made: usize) -> Act {
    let lines = vec![
        format!(
            "why the default branch of {project} is red ({issues}), after {made} repairs: repair no more there in this session"
        ),
        format!("command red-main give-up --repo {project}"),
        format!("then write {project} on a line of its own into the run's red-main-left"),
    ];
    Act::new(Kind::Judge, "red-main", &format!("{project} {made}"), lines)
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

/// The one wait for everything under way.
fn wait_act(view: &View, pass: &Pass) -> Act {
    let mut lines = vec!["why agents or jobs are at work, and nothing else is ready".to_owned()];
    let holds = view.holds.iter();
    lines.extend(holds.map(|(step, why)| format!("outstanding {step} {why}")));
    lines.extend(view.left(pass));
    Act::new(Kind::Wait, "-", "-", lines)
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
        None if step.state == StepState::Todo => Cause::Begin,
        _ => Cause::Other,
    })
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
