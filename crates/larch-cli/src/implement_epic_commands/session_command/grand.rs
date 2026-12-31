//! The session's side of an epic's final review (#9563): it asks the review's one
//! driver for each judgment that is open, runs the round's job while none is, and
//! makes the hand-back of a round that is done.
//!
//! The driver works on no step and has no slot. What it is asked, and where the
//! round stands, is in [`super::super::epic_driver`].

use super::{Act, Driver, Kind, Pass, View, Way, job_file, job_state, next_job};
use crate::implement_epic_commands::{
    epic_driver::{self, ANSWERED, standing},
    epic_snapshot,
    handles::{self, Holder},
    read_file, read_optional_file, recovering,
    session_requests::{operation_of, requests_of, save},
    watching::{self, mtime},
    write_atomic,
};
use larch_adapters::remove_file_if_present;
use larch_core::implement_epic::{
    brief::prompt_line,
    grand_driver::{ASSIGNED, ROLE, Standing, description},
    phases::{Phase, Position},
    requests::{Back, Cause, Channel, Due, How, Launch, OPERATION_FILE, Operation, Request},
    table::one_line,
    watch::{Deadline, Event, LateStep, Owner, deadline_minutes, look},
};
use std::{fs, path::Path};

const VERB: &str = "grand-review";
/// The job's longest time. A wait for a place has no limit of its own, and a job
/// that this ends is made again.
const BUDGET_SECONDS: u32 = 24 * 3600;

impl Driver<'_> {
    /// Judge the requests of each cycle's driver, and the job of its round.
    pub(super) fn review_looked(&self, evidence: &super::Evidence, view: &mut View) {
        for (key, dir) in epic_driver::dirs(self.run) {
            let looked = self
                .driver_late(&key, &dir)
                .and_then(|()| self.request(&key, &dir, evidence, view))
                .and_then(|()| self.round_job(&key, &dir, evidence, view));
            if let Err(why) = looked {
                view.stop(&key, &format!("uncertain: {why}"));
                view.acts.push(Act::judge(&key, &why));
            }
        }
    }

    /// Hold the round while its job runs. How it ended is for the pass.
    fn round_job(
        &self,
        key: &str,
        dir: &Path,
        evidence: &super::Evidence,
        view: &mut View,
    ) -> Result<(), String> {
        let Some(operation) = operation_of(dir)? else {
            return Ok(());
        };
        let own = operation.key == self.run.session().1;
        let state = if own {
            job_state(dir, &operation.job)
        } else {
            let holds = evidence.holds(key);
            holds.then(|| "uncertain: its session broke off".to_owned())
        };
        if let Some(state) = state {
            // A question that it asks meanwhile ends a wait.
            let open = epic_driver::open(dir)?.len();
            view.hold(
                &operation.name(),
                &format!("{state}, {open} question(s) open"),
            );
        } else if !own {
            // The next job goes on from the records.
            return remove_file_if_present(&dir.join(OPERATION_FILE));
        }
        Ok(())
    }

    /// Ask a late driver to stop once, and give it up after its last time.
    fn driver_late(&self, key: &str, dir: &Path) -> Result<(), String> {
        let file = dir.join("deadline");
        let last = requests_of(dir)?.pop();
        let last = last.filter(|last| last.is_open() && last.given.is_some());
        let Some(mut request) = last else {
            return Ok(());
        };
        let text = read_optional_file(&file)?;
        let Some(deadline) = mtime(&file).and_then(|at| Deadline::parse(&text, at)) else {
            return Ok(());
        };
        if epic_driver::back(dir, &request)? != Back::Nothing {
            return Ok(());
        }
        let worked = || {
            let session = watching::find_transcripts(self.run, None).ok()?;
            let own = format!("subagents/agent-{}.jsonl", request.agent_id()?);
            mtime(&session.join(own))
        };
        let owner = Owner {
            step: key.to_owned(),
            deadline,
            handback: None,
            newest: worked().max(mtime(&dir.join(ANSWERED))),
            last_log: "-".to_owned(),
        };
        let now = self.pace.now();
        let wake = i64::try_from(self.settings.wake_seconds).unwrap_or(600);
        let (event, renewals) = look(&[owner], now, None, wake);
        for (_, renewed) in renewals {
            write_atomic(&file, &renewed.text())?;
        }
        if !matches!(event, Event::Late(_)) || request.over.is_some() {
            return Ok(());
        }
        match deadline.late(now, false) {
            LateStep::Stop(next) | LateStep::Fixer(next) => {
                write_atomic(&file, &next.text())?;
                request.asked = Some(now);
            }
            LateStep::Over => request.over = Some(format!("{key}: its agent has not ended")),
        }
        save(dir, &request)
    }

    /// Go on with the epic's review where it needs a driver or its round's job.
    pub(super) fn review_pass(&self, pass: &mut Pass, view: &mut View) -> Result<(), String> {
        let Some(at) = epic_driver::position(self.run)? else {
            return Ok(());
        };
        let dir = epic_driver::dir(self.run, at.cycle);
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        let key = larch_core::implement_epic::grand_driver::key(at.cycle);
        match self.ask_driver(at.cycle, (&key, &dir), view) {
            Ok(began) => pass.began |= began,
            Err(why) => view.fail(&key, &why),
        }
        if at.phase != Phase::GrandReview {
            return Ok(());
        }
        let held = match self.round(at, (&key, &dir), pass, view) {
            Ok(held) => held,
            Err(why) => {
                view.acts.push(Act::judge(&key, &why));
                Some(why)
            }
        };
        // The scheduler knows only steps, and those of the cycle can be done.
        if pass.verdict == "done" && pass.handback.is_none() {
            let going = if self.stopping() { "drain" } else { "go" };
            pass.verdict = held.map_or_else(
                || going.to_owned(),
                |why| format!("held the review can't go on: {}", one_line(&why)),
            );
        }
        Ok(())
    }

    /// Ask the cycle's driver what is open, once: one agent at a time. Whether a
    /// request was made.
    fn ask_driver(
        &self,
        cycle: u8,
        (key, dir): (&str, &Path),
        view: &mut View,
    ) -> Result<bool, String> {
        let asked = epic_driver::open(dir)?;
        let barred = view.holds.contains_key(key) || view.broken.contains_key(key);
        if asked.is_empty() || barred || self.stopping() {
            return Ok(false);
        }
        for (other, _) in epic_driver::dirs(self.run) {
            if other != key && view.holds.contains_key(&other) {
                view.hold(key, &format!("the driver {other} has not ended"));
                return Ok(false);
            }
        }
        let requests = requests_of(dir)?;
        let last = requests.last();
        let cut = last.filter(|last| last.is_open());
        let mut first = vec![Due::new(Cause::Begin, Vec::new())];
        if cut.is_none() {
            match self.way_to_owner(key, dir, &requests)? {
                Way::Start(Some(why)) => {
                    first = vec![Due::new(Cause::Stale, vec![one_line(&why)])];
                }
                Way::Start(None) => {}
                Way::Hold(why) => {
                    view.hold(key, &why);
                    return Ok(false);
                }
                Way::To(channel, agent) => {
                    let made = self.of_driver(key, &requests);
                    let attempt = requests.iter().rfind(|it| it.channel == Channel::Start);
                    let attempt = attempt.map_or(1, |start| start.attempt);
                    let request = made.to(channel, &agent, attempt, asked);
                    save(dir, &request)?;
                    self.driver_ready(key, &request, view)?;
                    return Ok(true);
                }
            }
        }
        let mut request = cut.map_or_else(|| self.of_driver(key, &requests), Clone::clone);
        if cut.is_some() {
            // Its preparation was cut off: made again whole.
            let kept = request.due.iter();
            first = kept
                .filter(|due| matches!(due.cause, Cause::Begin | Cause::Stale))
                .cloned()
                .collect();
        }
        request.due = [first, asked].concat();
        let starts = requests
            .iter()
            .filter(|other| other.channel == Channel::Start && other.number != request.number);
        request.attempt = u32::try_from(starts.count()).unwrap_or(u32::MAX - 1) + 1;
        save(dir, &request)?;
        match self.driver_brief(cycle, key, (dir, request.attempt)) {
            Ok(launch) => request.launch = Some(launch),
            Err(why) => {
                self.unlaunch(dir, &mut request, How::Failed, &why)?;
                return Err(why);
            }
        }
        save(dir, &request)?;
        self.driver_ready(key, &request, view)?;
        Ok(true)
    }

    /// The next request of the driver `key`, a start until it is made another.
    fn of_driver(&self, key: &str, requests: &[Request]) -> Request {
        let (session, id) = self.run.session();
        let number = requests.last().map_or(1, |last| last.number + 1);
        let mut request = Request::start(
            (&self.run_dir(), session, &id),
            (key, number, ROLE),
            Cause::Other,
            self.pace.now(),
        );
        ANSWERED.clone_into(&mut request.expects);
        request
    }

    /// The host is to make the call of `request`, or the driver's own wait has it.
    fn driver_ready(&self, key: &str, request: &Request, view: &mut View) -> Result<(), String> {
        let name = request.name();
        if request.channel == Channel::Serve {
            self.given(&name)?;
            view.hold(key, &format!("{name} running"));
        } else {
            view.stop(key, &format!("{name} ready"));
            view.acts.push(self.begin_act(request));
        }
        Ok(())
    }

    /// The one command of the driver's agent `number`.
    pub(super) fn driver_turn(&self, key: &str, number: u32) -> Result<String, String> {
        let handle = handles::make(self.run, Some(key), Holder::Driver(number))?;
        Ok(format!(
            "\"{}/scripts/larch.sh\" implement-epic grand-turn --handle {handle}",
            self.ports.root
        ))
    }

    /// Write the brief of the driver's agent `number`: the resolved arguments of
    /// its call.
    fn driver_brief(
        &self,
        cycle: u8,
        key: &str,
        (dir, number): (&Path, u32),
    ) -> Result<Launch, String> {
        let references = format!("{}/skills/implement-epic/references/v3", self.ports.root);
        let text = read_file(&Path::new(&references).join("grand-driver.md"))?;
        let body = text
            .split_once("\n## How you work\n")
            .and_then(|(_, rest)| rest.split_once("\n## The findings of several projects\n"))
            .map(|(own, _)| format!("## How you work\n{own}\n"))
            .ok_or("the driver's text lacks its sections")?;
        let body = body
            .replace("{{turn}}", &self.driver_turn(key, number)?)
            .replace("{{dir}}", &dir.display().to_string())
            .replace(
                "{{snapshot}}",
                &epic_snapshot::cycle_dir(self.run, cycle)
                    .display()
                    .to_string(),
            );
        let title = format!(
            "# Driver of the final review of {}, cycle {cycle}\n\n",
            self.run.epic()
        );
        let brief = dir.join(format!("brief-{ROLE}-{number}.md"));
        write_atomic(&brief, &(title + &body))?;
        let brief = brief.display().to_string();
        let [agent, model, effort] = ASSIGNED.map(str::to_owned);
        Ok(Launch {
            description: description(cycle, number),
            agent_type: Some(agent),
            model,
            effort: Some(effort),
            prompt: prompt_line(&brief),
            brief,
        })
    }

    /// Take the present round on: its job while no question is open, and its
    /// hand-back once it is done. Why nothing of it goes on, when that is so.
    fn round(
        &self,
        at: Position,
        (key, dir): (&str, &Path),
        pass: &mut Pass,
        view: &mut View,
    ) -> Result<Option<String>, String> {
        let of = epic_driver::round_work(at.round);
        work_told(key, &standing(dir, &of)?.unwrap_or_default(), view);
        if let Some(handback) = epic_driver::handed_back(self.run, at)? {
            pass.handback = Some(handback.line());
            return Ok(None);
        }
        self.work_job(at.cycle, (key, dir), (VERB, &of), pass, view)
    }

    /// Start `verb` as the one job of the cycle's folder, which takes the work `of`
    /// as far as it goes, unless it runs, a question is open or something holds
    /// it. Why nothing of it goes on, when that is so.
    fn work_job(
        &self,
        cycle: u8,
        (key, dir): (&str, &Path),
        (verb, of): (&str, &str),
        pass: &mut Pass,
        view: &mut View,
    ) -> Result<Option<String>, String> {
        let stand = standing(dir, of)?.unwrap_or_default();
        if let Some(operation) = operation_of(dir)? {
            // What a stop held goes on in the next session.
            if self.stopping() || view.holds.contains_key(&operation.name()) {
                return Ok(None);
            }
            let written = mtime(&dir.join(epic_driver::stand_file(of)));
            let held = stand.held.as_ref();
            let held = held.filter(|_| written >= Some(operation.started));
            let result = read_optional_file(&job_file(dir, &operation, "result.env"))?;
            let ended = result.lines().any(|line| line == "BGJOB_RC=0");
            if held.is_some() || !ended {
                let why = held.map_or("its job broke off", String::as_str);
                view.acts
                    .push(self.held_act(dir, &operation, why, &stand.uncertain));
                return Ok(Some(why.to_owned()));
            }
            remove_file_if_present(&dir.join(OPERATION_FILE))?;
        }
        if !epic_driver::open(dir)?.is_empty() || self.stopping() {
            return Ok(None);
        }
        if epic_snapshot::of_cycle(self.run, cycle)?.is_none() {
            let why = format!("cycle {cycle} of the review has no complete snapshot");
            let run = self.run_dir();
            let command = format!("command epic-snapshot --run {run} --cycle {cycle}");
            let lines = vec![format!("why {why}"), command];
            view.acts
                .push(Act::new(Kind::Judge, key, "snapshot", lines));
            return Ok(Some(why));
        }
        let job = format!("{verb}-{}", next_job(dir, verb)?);
        let words = [
            &format!("{}/scripts/larch.sh", self.ports.root),
            "implement-epic",
            verb,
            "--run",
            &self.run_dir(),
        ]
        .map(str::to_owned);
        if let Some(why) = self.operate((key, dir), (verb, &job), &words, BUDGET_SECONDS)? {
            return Err(format!("{job} could not be started: {why}"));
        }
        view.hold(&format!("{key}:{job}"), "running, 0 question(s) open");
        pass.began = true;
        Ok(None)
    }

    /// Tell the session what keeps the round. Its `--done` has the job made again.
    fn held_act(
        &self,
        dir: &Path,
        operation: &Operation,
        why: &str,
        uncertain: &[larch_core::review_engine::conversation::Launched],
    ) -> Act {
        let (run, name, verb) = (self.run_dir(), operation.name(), &operation.verb);
        let mut lines = vec![format!("why the review is held: {}", one_line(why))];
        lines.extend(uncertain.iter().map(|one| {
            format!(
                "command {verb} --run {run} --lost \"{one}\", once you know that it doesn't run: it then counts as a failed attempt"
            )
        }));
        for end in ["stdout.log", "stderr.log"] {
            lines.push(format!(
                "output {}",
                job_file(dir, operation, end).display()
            ));
        }
        lines.push(format!(
            "then session --run {run} --done {name}, once that is put right: it goes on from the records"
        ));
        Act::new(Kind::Judge, &name, "-", lines)
    }

    /// The end of a driver's agent that left a question open: whether its
    /// conversation goes on, the next request says.
    pub(super) fn driver_lost(
        &self,
        request: &mut Request,
        dir: &Path,
    ) -> Result<Option<(String, Option<Act>)>, String> {
        let left = recovering::may_act(self.run, &request.step)?;
        if !left.is_empty() {
            return Ok(Some((format!("uncertain: {}", left.join("; ")), None)));
        }
        remove_file_if_present(&dir.join("deadline"))?;
        let why = "it ended and left a question open";
        request.end(self.pace.now(), How::NoResult, why);
        save(dir, request)?;
        Ok(None)
    }

    /// The driver's time for `request` begins, and its log says so.
    pub(super) fn driver_given(&self, request: &Request, dir: &Path) -> Result<(), String> {
        let now = self.pace.now();
        let deadline = Deadline::new(now, deadline_minutes(0, true));
        write_atomic(&dir.join("deadline"), &deadline.text())?;
        let causes: Vec<&str> = request.due.iter().map(|due| due.cause.as_str()).collect();
        let text = format!("{} to the driver: {}", request.name(), causes.join(", "));
        epic_driver::log(dir, &text)?;
        self.run.log(
            "-",
            &format!("{} {text}", larch_core::implement_epic::utc_now()),
        )
    }
}

/// Tell the session the lines of a work, each once.
fn work_told(key: &str, stand: &Standing, view: &mut View) {
    for line in &stand.lines {
        let act = Act::new(
            Kind::Judge,
            key,
            line,
            vec![format!("why {}", one_line(line))],
        );
        view.acts.push(act);
    }
}
