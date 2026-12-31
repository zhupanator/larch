//! Runs steps, each as soon as those it needs have passed.
//!
//! The list goes from cheap to dear, and a failure ends only what comes after
//! the failed step in it. So the first step of the list that fails is always
//! found, whatever ends first, and the same code fails in the same step again.
//!
//! A step can stand for test programs. They run side by side as parts of it: a
//! failed one ends no other, and the step ends with the last of them.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read as _, Seek as _, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::children::{self, Seen};
use crate::host::{Ended, Host, Kind, Process, Running, Step};
use crate::pins::TURN_LIMIT_S;
use crate::suite::{self, Bad, Unlisted};

const LOOK_AT_PROCESSES_S: u64 = 5;
const POLL: Duration = Duration::from_millis(100);
/// What counts at most between two looks at the clock: the Mac can have slept.
const NAP_S: u64 = 5;
/// Begins the line on a test that failed while others go on.
pub const ALREADY: &str = "failed already: ";
/// How many polls a stopped program gets to be gone.
const GONE: u32 = 50;

pub struct Run<'a> {
    pub host: &'a dyn Host,
    /// Where the programs of the run are recorded, for whoever comes after it.
    pub directory: &'a Path,
    pub logs: PathBuf,
    pub memory_limit_kib: u64,
    /// How long it may go on once it has its turn.
    pub limit_s: u64,
    /// Told each start and end.
    pub say: &'a dyn Fn(&str),
    /// The test programs that a step of `Kind::Lists` printed.
    pub programs: &'a dyn Fn(&str) -> Result<Vec<Step>, Unlisted>,
    /// How many places the test programs share, see `Kind::Tests`. `goes_on` can change it.
    pub places: &'a Cell<u32>,
    /// Asked every few seconds whether to go on, with the names of what runs.
    pub goes_on: &'a dyn Fn(&str) -> bool,
    /// Asked again and again until it says yes, if a step needs `TURN`.
    pub has_turn: &'a dyn Fn() -> Result<bool, String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Failure {
    pub step: String,
    /// What a program that a signal ended has not.
    pub code: Option<i32>,
    pub log: PathBuf,
}

/// What ended a run before its time.
#[derive(Debug, PartialEq, Eq)]
pub enum End {
    /// `fseventsd` grew past the limit.
    Memory {
        megabytes: u64,
        during: String,
    },
    Cancelled {
        during: String,
    },
    /// It went on past its `limit_s`. The tests that hung are named too.
    Late {
        during: String,
    },
    /// A program could not be started or looked after.
    Trouble(String),
}

/// What the one thread that writes the output of a worker is given.
enum Said {
    Line(String),
    /// What a program writes to this file, until the flag is set.
    Log(File, Arc<AtomicBool>),
    /// Sets the flag: all before it is written.
    End(Arc<AtomicBool>),
}

/// A reader who takes nothing any more must not hold up a worker that has a turn, so
/// another thread writes. When nobody reads, what is said is lost, and nothing else.
fn say(what: Said) {
    static WRITER: OnceLock<Sender<Said>> = OnceLock::new();
    let writer = WRITER.get_or_init(|| {
        let (writer, said) = channel();
        std::thread::spawn(move || {
            let mut out = std::io::stdout();
            for one in said {
                match one {
                    Said::Line(line) => {
                        let _ = writeln!(out, "{line}");
                    }
                    Said::Log(mut log, ended) => {
                        loop {
                            // Asked first, so that what came before the end is copied.
                            let last = ended.load(Ordering::Acquire);
                            let _ = std::io::copy(&mut log, &mut out);
                            let _ = out.flush();
                            if last {
                                break;
                            }
                            std::thread::sleep(POLL);
                        }
                    }
                    Said::End(written) => written.store(true, Ordering::Release),
                }
            }
        });
        writer
    });
    let _ = writer.send(what);
}

/// Say it to who waits.
pub fn tell(line: &str) {
    say(Said::Line(line.to_owned()));
}

/// Wait until all is written that was said, while anybody is there to read it. The run
/// has given its turn away before.
pub fn all_told(wanted: &dyn Fn() -> bool) {
    let written = Arc::new(AtomicBool::new(false));
    say(Said::End(Arc::clone(&written)));
    while !written.load(Ordering::Acquire) && wanted() {
        std::thread::sleep(POLL);
    }
}

/// Shows what a program writes to a file, until this is dropped.
pub struct Shown(Arc<AtomicBool>);

impl Shown {
    /// The file is made here and opened at once: with the request's result, another may
    /// remove it before it is read.
    pub fn of(log: &Path) -> Result<Self, String> {
        let open = File::create(log).and_then(|_| File::open(log));
        let log = open.map_err(|error| format!("{}: {error}", log.display()))?;
        let ended = Arc::new(AtomicBool::new(false));
        say(Said::Log(log, Arc::clone(&ended)));
        Ok(Self(ended))
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// A step that needs this waits until the run `has_turn`.
pub const TURN: &str = "its turn";

/// How a run went. It is a pass only if all is empty.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Every failure that was found, in the order of the list. They are true
    /// whatever ended the search for more.
    pub failures: Vec<Failure>,
    pub end: Option<End>,
    /// What could not be stopped. It may still run, so nothing may start.
    pub left: Option<String>,
    /// If its last program was stopped, how much of its log is from before. A test whose
    /// programs are stopped under it says that it failed.
    pub before_stop: Option<u64>,
}

/// A step that runs, or a test program of one.
struct Active {
    /// The step's place in the list.
    place: usize,
    name: String,
    kind: Kind,
    log: PathBuf,
    began: u64,
    program: Box<dyn Running>,
    seen: Seen,
    /// Whether a failed test of it was told.
    told: bool,
}

/// A step whose test programs have not all ended.
struct Parts {
    name: String,
    log: PathBuf,
    began: u64,
    waiting: Vec<Step>,
    /// How many have not ended by themselves, those that wait too.
    left: usize,
    passed: String,
    failed: Vec<(Option<i32>, Bad)>,
}

/// What came of the steps so far.
#[derive(Default)]
struct State {
    active: Vec<Active>,
    parts: BTreeMap<usize, Parts>,
    passed: BTreeSet<String>,
    failures: BTreeMap<usize, Failure>,
}

/// A shell gives 126 and 127 for a program that it can't start, and 128 and above
/// for one that a signal ended. Any other code is the program's own.
pub fn is_its_own(code: Option<i32>) -> bool {
    code.is_some_and(|code| code < 126)
}

fn names(active: &[Active]) -> String {
    let names: Vec<&str> = active.iter().map(|one| one.name.as_str()).collect();
    names.join(", ")
}

/// Tells whoever waits for a run that was `Late`.
pub fn late(during: &str) -> String {
    format!(
        "stopped after {} minutes, since it held up everybody else, during {during}",
        TURN_LIMIT_S / 60
    )
}

/// The program with its tests that failed and those that hung, by the end of its log.
fn hung(name: &str, log: &Path) -> String {
    const END: u64 = 1024 * 1024;
    let mut end = Vec::new();
    if let Ok(mut log) = File::open(log) {
        let from = log.metadata().map_or(0, |of| of.len().saturating_sub(END));
        let _ = log.seek(SeekFrom::Start(from));
        let _ = log.take(END).read_to_end(&mut end);
    }
    let log = String::from_utf8_lossy(&end);
    let ended = |test: &str| {
        ["", " - should panic"].iter().any(|kind| {
            let line = format!("test {test}{kind} ... ");
            log.lines()
                .any(|one| one.len() > line.len() && one.starts_with(&line))
        })
    };
    let hang: Vec<&str> = log
        .lines()
        .filter_map(|line| {
            let line = line.strip_prefix("test ")?;
            // With one test at a time the harness writes the name before the test runs.
            line.strip_suffix(" has been running for over 60 seconds")
                .or_else(|| line.strip_suffix(" ... "))
        })
        .filter(|test| !ended(test))
        .collect();
    let failed: Vec<&str> = suite::failed_tests(&log).collect();
    let mut told = name.to_owned();
    for (what, tests) in [("hung", hang), ("failed", failed)] {
        if !tests.is_empty() {
            told = format!("{told}, where {} {what}", tests.join(" and "));
        }
    }
    told
}

pub fn memory_kib(processes: &[Process]) -> u64 {
    processes
        .iter()
        .filter(|process| process.program.rsplit('/').next() == Some("fseventsd"))
        .map(|process| process.rss_kib)
        .sum()
}

impl Run<'_> {
    /// Run the steps to their end. Nothing that they started runs after it.
    pub fn all(&self, steps: &[Step]) -> Report {
        let mut state = State::default();
        let mut ended = self.go(steps, &mut state);
        // What has ended by itself has its own result, whatever ended the run.
        let taken = self.take_ended(&mut state);
        let ran: Vec<_> = state
            .active
            .iter()
            .map(|one| (one.name.clone(), one.log.clone()))
            .collect();
        let before_stop = state.active.last();
        let before_stop = before_stop.map(|one| fs::metadata(&one.log).map_or(0, |log| log.len()));
        // Each is tried, whatever comes of the others.
        let stopped = [
            taken,
            self.stop(std::mem::take(&mut state.active)),
            children::stop(self.host, self.directory),
            {
                let parts = std::mem::take(&mut state.parts);
                self.close(&mut state, parts, true)
            },
        ];
        // Now nothing writes to the logs any more.
        if let Ok(Some(End::Late { during })) = &mut ended {
            let ran: Vec<String> = ran.iter().map(|(name, log)| hung(name, log)).collect();
            *during = if ran.is_empty() {
                "the end of its last program".to_owned()
            } else {
                ran.join("; ")
            };
        }
        let left: Vec<String> = stopped.into_iter().filter_map(Result::err).collect();
        Report {
            failures: state.failures.into_values().collect(),
            end: ended.unwrap_or_else(|why| Some(End::Trouble(why))),
            left: (!left.is_empty()).then(|| left.join("; ")),
            before_stop,
        }
    }

    fn go(&self, steps: &[Step], state: &mut State) -> Result<Option<End>, String> {
        let mut waiting: Vec<usize> = (0..steps.len()).collect();
        let mut waits_for_turn = steps
            .iter()
            .any(|step| step.needs.iter().any(|name| name == TURN));
        let mut looked = 0;
        let (mut spent, mut last_now) = (0, self.host.now());
        loop {
            let now = self.host.now();
            if !waits_for_turn {
                spent += now.saturating_sub(last_now).min(NAP_S);
            }
            last_now = now;
            if spent > self.limit_s {
                let during = String::new();
                return Ok(Some(End::Late { during }));
            }
            if waits_for_turn && (self.has_turn)()? {
                state.passed.insert(TURN.to_owned());
                waits_for_turn = false;
            }
            // What comes after a failure is not started any more.
            let last = state.failures.keys().next().copied();
            let last = last.unwrap_or(steps.len());
            let (ready, rest): (Vec<_>, Vec<_>) = waiting.into_iter().partition(|place| {
                let mut needs = steps[*place].needs.iter();
                *place < last && needs.all(|name| state.passed.contains(name))
            });
            waiting = rest;
            for place in ready {
                let step = &steps[place];
                (self.say)(&format!("{} started", step.name));
                state.active.push(self.start(place, step)?);
                // Each is on record at once, for whoever comes after a dead run.
                looked = self.host.now();
                if let Some(end) = self.look(&mut state.active)? {
                    return Ok(Some(end));
                }
            }
            while let Some((place, program)) = self.next_program(state) {
                state.active.push(self.start(place, &program)?);
                looked = self.host.now();
                if let Some(end) = self.look(&mut state.active)? {
                    return Ok(Some(end));
                }
            }
            if state.active.is_empty() {
                if waits_for_turn && state.failures.is_empty() {
                    self.host.sleep(POLL);
                    continue;
                }
                break;
            }
            // The clock can be set back.
            let now = self.host.now();
            if now < looked || now >= looked + LOOK_AT_PROCESSES_S {
                looked = self.host.now();
                if let Some(end) = self.look(&mut state.active)? {
                    return Ok(Some(end));
                }
            }
            let running = state.active.len();
            self.take_ended(state)?;
            if state.active.len() == running {
                self.host.sleep(POLL);
            }
            if let Some((&first, failure)) = state.failures.first_key_value() {
                let failed = failure.step.clone();
                let active = &mut state.active;
                let after = active.extract_if(.., |one| one.place > first).collect();
                let cut = state.parts.split_off(&(first + 1));
                let stopped = self.stop_after(after, &failed);
                self.close(state, cut, true)?;
                stopped?;
            }
        }
        if let Some(place) = waiting.first()
            && state.failures.is_empty()
        {
            return Err(format!(
                "{} needs {}, which no step before it is",
                steps[*place].name,
                steps[*place].needs.join(", ")
            ));
        }
        Ok(None)
    }

    fn start(&self, place: usize, step: &Step) -> Result<Active, String> {
        let log = self.log_of(&step.name);
        Ok(Active {
            place,
            name: step.name.clone(),
            kind: step.kind.clone(),
            began: self.host.now(),
            program: if step.kind == Kind::Lists {
                self.host.pipe(step)?
            } else {
                self.host.start(step, &log)?
            },
            log,
            seen: Seen::new(),
            told: false,
        })
    }

    fn log_of(&self, name: &str) -> PathBuf {
        self.logs.join(format!("{}.log", name.replace('/', "-")))
    }

    /// Take the test programs that a step has printed. It has not passed yet.
    fn take_list(&self, one: Active, printed: &str, state: &mut State) -> Result<(), String> {
        // What it printed is told to nobody.
        match (self.programs)(printed) {
            Ok(waiting) if waiting.is_empty() => {
                self.fail_list(one, Some(1), "it names no test program", state)
            }
            Ok(waiting) => {
                let parts = Parts {
                    name: one.name,
                    log: one.log,
                    began: one.began,
                    left: waiting.len(),
                    waiting,
                    passed: String::new(),
                    failed: Vec::new(),
                };
                state.parts.insert(one.place, parts);
                Ok(())
            }
            Err(Unlisted::Failed(why)) => self.fail_list(one, Some(1), &why, state),
            Err(Unlisted::Trouble(why)) => Err(why),
        }
    }

    fn fail_list(
        &self,
        one: Active,
        code: Option<i32>,
        why: &str,
        state: &mut State,
    ) -> Result<(), String> {
        let (step, log) = (one.name, one.log);
        let shown = log.display().to_string();
        (self.say)(&format!("{step} failed, see {shown}"));
        let written = fs::write(&log, format!("{why}\n"));
        state
            .failures
            .insert(one.place, Failure { step, code, log });
        written.map_err(|error| format!("{shown}: {error}"))
    }

    /// The next test program that has room among those that run. One always has.
    fn next_program(&self, state: &mut State) -> Option<(usize, Step)> {
        let taken: u32 = state.active.iter().map(|one| one.kind.places()).sum();
        let (place, parts) = state
            .parts
            .iter_mut()
            .find(|(_, parts)| !parts.waiting.is_empty())?;
        let fits = |step: &Step| taken == 0 || taken + step.kind.places() <= self.places.get();
        let at = parts.waiting.iter().position(fits)?;
        Some((*place, parts.waiting.remove(at)))
    }

    /// End these steps. If they were `cut` short, only what failed is known.
    fn close(
        &self,
        state: &mut State,
        parts: BTreeMap<usize, Parts>,
        cut: bool,
    ) -> Result<(), String> {
        let mut wrong = Vec::new();
        for (place, parts) in parts {
            let Parts {
                name, log, failed, ..
            } = parts;
            if cut && failed.is_empty() {
                continue;
            }
            // One that judges the code counts more than one that broke off.
            let codes = || failed.iter().map(|(code, _)| *code);
            let code = codes()
                .find(|code| is_its_own(*code))
                .or_else(|| codes().next());
            let failed: Vec<Bad> = failed.into_iter().map(|(_, bad)| bad).collect();
            let mut text = parts.passed;
            if !failed.is_empty() {
                text.push('\n');
                text.push_str(&suite::told(&failed));
            }
            if let Err(error) = fs::write(&log, text) {
                wrong.push(format!("{}: {error}", log.display()));
            }
            let seconds = self.host.now().saturating_sub(parts.began);
            if let Some(code) = code {
                let shown = log.display();
                (self.say)(&format!("{name} failed after {seconds} s, see {shown}"));
                let step = name;
                state.failures.insert(place, Failure { step, code, log });
            } else {
                (self.say)(&format!("{name} passed in {seconds} s"));
                state.passed.insert(name);
            }
        }
        if wrong.is_empty() {
            Ok(())
        } else {
            Err(wrong.join("; "))
        }
    }

    /// Note how a test program ended. Its own report counts as well: it can end
    /// well before all its tests ran. Gives what to say of it.
    fn take_program(&self, one: &mut Active, ended: Ended, state: &mut State) -> String {
        let seconds = self.host.now().saturating_sub(one.began);
        let output = fs::read(&one.log).map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
        let left_out = match one.kind {
            Kind::Tests { left_out, .. } => left_out,
            _ => None,
        };
        let result = match (ended, &output, left_out) {
            (Ended::Passed, Ok(output), Some(left_out)) => suite::all_tests(output, left_out)
                .map(|tests| match left_out {
                    0 => format!(", {tests} tests"),
                    _ => format!(", {tests} tests, {left_out} left out"),
                })
                .map_err(|why| (Some(1), why)),
            (Ended::Passed, Ok(_), None) => Ok(String::new()),
            // Nobody knows what it says. It is no failure of the code.
            (Ended::Passed, Err(error), _) => {
                Err((None, format!("its log can't be read: {error}")))
            }
            (Ended::Failed(Some(code)), ..) => Err((Some(code), format!("exit {code}"))),
            (Ended::Failed(None), ..) => Err((None, "ended by a signal".to_owned())),
        };
        let mut parts = state.parts.get_mut(&one.place);
        if let Some(parts) = &mut parts {
            parts.left = parts.left.saturating_sub(1);
        }
        match result {
            Ok(tests) => {
                let line = format!("{} passed in {seconds} s{tests}", one.name);
                if let Some(parts) = parts {
                    parts.passed.push_str(&line);
                    parts.passed.push('\n');
                }
                line
            }
            Err((code, why)) => {
                self.tell_failed(one, output.as_deref().unwrap_or_default());
                let why = format!("failed after {seconds} s: {why}, see {}", one.log.display());
                let line = format!("{} {why}", one.name);
                if let Some(parts) = parts {
                    let output = output.unwrap_or_default();
                    let name = one.name.clone();
                    parts.failed.push((code, Bad { name, why, output }));
                }
                line
            }
        }
    }

    /// Say, once for each test program, which test has failed by now. The step
    /// itself fails only with the last of its programs.
    fn tell_failed(&self, one: &mut Active, output: &str) {
        let Some(first) = suite::failed_tests(output).next().filter(|_| !one.told) else {
            return;
        };
        let failed: BTreeSet<&str> = suite::failed_tests(output).collect();
        one.told = true;
        let more = match failed.len() - 1 {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        (self.say)(&format!(
            "{ALREADY}{first}{more} of {}, see {}",
            one.name,
            one.log.display()
        ));
    }

    /// Note what the steps have started, and find a reason to end the run.
    fn look(&self, active: &mut [Active]) -> Result<Option<End>, String> {
        let processes = self.host.processes()?;
        let mut all = Vec::new();
        for one in active.iter_mut() {
            let family = children::family(one.program.pid(), &processes);
            one.seen.extend(
                family
                    .iter()
                    .map(|process| (process.pid, process.started.clone())),
            );
            all.extend(family);
        }
        children::record(self.directory, &all)?;
        for one in active.iter_mut() {
            if matches!(one.kind, Kind::Tests { .. }) && !one.told {
                // This is telling, not checking: its end tells what is wrong.
                let output = fs::read(&one.log).unwrap_or_default();
                self.tell_failed(one, &String::from_utf8_lossy(&output));
            }
        }
        let during = names(active);
        // Nobody waits for a cancelled run, so it waits for no memory.
        if !(self.goes_on)(&during) {
            return Ok(Some(End::Cancelled { during }));
        }
        let memory = memory_kib(&processes);
        if memory > self.memory_limit_kib {
            let megabytes = memory / 1024;
            return Ok(Some(End::Memory { megabytes, during }));
        }
        Ok(None)
    }

    /// Take the steps that have ended out of `active`, to `passed` or to
    /// `failures`. Trouble with one hides no other. Cleaning up after one takes
    /// time, in which others can end: so it looks until none has.
    fn take_ended(&self, state: &mut State) -> Result<(), String> {
        let mut wrong = Vec::new();
        loop {
            let mut ended = Vec::new();
            for mut one in std::mem::take(&mut state.active) {
                match one.program.ended() {
                    Ok(Some(end)) => ended.push((one, end)),
                    Ok(None) => state.active.push(one),
                    Err(why) => {
                        wrong.push(why);
                        state.active.push(one);
                    }
                }
            }
            if ended.is_empty() {
                break;
            }
            for (one, end) in ended {
                wrong.extend(self.take(one, end, state).err());
            }
        }
        let done = state.parts.extract_if(.., |_, parts| parts.left == 0);
        let done = done.collect();
        wrong.extend(self.close(state, done, false).err());
        if wrong.is_empty() {
            Ok(())
        } else {
            Err(wrong.join("; "))
        }
    }

    /// Note how one step or test program ended, and stop what it left running,
    /// which would disturb the others.
    fn take(&self, mut one: Active, ended: Ended, state: &mut State) -> Result<(), String> {
        let seconds = self.host.now().saturating_sub(one.began);
        if matches!(one.kind, Kind::Tests { .. }) {
            let line = self.take_program(&mut one, ended, state);
            (self.say)(&line);
            return self.clean_after(&mut one);
        }
        if one.kind == Kind::Lists {
            // What is left could hold the pipe, and its reader would wait.
            let clean = self.clean_after(&mut one);
            return match ended {
                Ended::Passed => {
                    clean?;
                    let printed = one.program.told()?;
                    self.take_list(one, &printed, state)
                }
                Ended::Failed(code) => {
                    let why = "Cargo did not list the test programs. `cargo test --no-run` may \
                               say why.";
                    self.fail_list(one, code, why, state).and(clean)
                }
            };
        }
        match ended {
            Ended::Passed => {
                let rest = if state.active.is_empty() {
                    String::new()
                } else {
                    format!("; running: {}", names(&state.active))
                };
                (self.say)(&format!("{} passed in {seconds} s{rest}", one.name));
                state.passed.insert(one.name.clone());
            }
            Ended::Failed(code) => {
                let (step, log) = (one.name.clone(), one.log.clone());
                let shown = log.display();
                (self.say)(&format!("{step} failed after {seconds} s, see {shown}"));
                state
                    .failures
                    .insert(one.place, Failure { step, code, log });
            }
        }
        self.clean_after(&mut one)
    }

    fn clean_after(&self, one: &mut Active) -> Result<(), String> {
        let root = (one.program.pid(), true);
        let seen = std::mem::take(&mut one.seen);
        match children::stop_seen(self.host, self.directory, &[root], seen) {
            Ok(true) => Ok(()),
            Ok(false) => Err(format!("programs that {} left still run", one.name)),
            Err(why) => Err(why),
        }
    }

    fn stop_after(&self, after: Vec<Active>, failed: &str) -> Result<(), String> {
        if after.is_empty() {
            return Ok(());
        }
        let stopped = names(&after);
        self.stop(after)?;
        (self.say)(&format!("stopped {stopped}, since {failed} failed"));
        Ok(())
    }

    /// Stop steps with all they started, and take their ends. Each is tried,
    /// whatever goes wrong with another.
    fn stop(&self, steps: Vec<Active>) -> Result<(), String> {
        if steps.is_empty() {
            return Ok(());
        }
        let stopped = names(&steps);
        let roots: Vec<(u32, bool)> = steps.iter().map(|one| (one.program.pid(), false)).collect();
        let seen = steps.iter().flat_map(|one| one.seen.clone()).collect();
        let mut wrong = Vec::new();
        match children::stop_seen(self.host, self.directory, &roots, seen) {
            Ok(true) => {}
            Ok(false) => wrong.push(format!("programs of {stopped} still run")),
            Err(why) => wrong.push(why),
        }
        for one in steps {
            wrong.extend(self.end(one).err());
        }
        if wrong.is_empty() {
            Ok(())
        } else {
            Err(wrong.join("; "))
        }
    }

    /// Take the end of a stopped step.
    fn end(&self, mut one: Active) -> Result<(), String> {
        for _ in 0..GONE {
            if one.program.ended()?.is_some() {
                return Ok(());
            }
            // Without a look at the processes it is all that is known.
            self.host.signal("-KILL", &[one.program.pid()].into());
            self.host.sleep(POLL);
        }
        Err(format!("{} does not end", one.name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{FakeHost, starts};
    use crate::host::Machine;
    use std::cell::{Cell, RefCell};

    /// A step of the fake host, whose line is its name.
    fn step(name: &str, needs: &[&str]) -> Step {
        Step::new(name, Path::new("/"), &[name]).after(needs)
    }

    /// The outcome, and what was said with the second in which it was.
    fn run(
        host: &FakeHost,
        steps: &[Step],
        goes_on: &dyn Fn(&str) -> bool,
    ) -> (Report, Vec<String>) {
        let home = tempfile::tempdir().expect("home");
        let said = RefCell::new(Vec::new());
        let run = Run {
            host,
            directory: home.path(),
            logs: home.path().to_owned(),
            memory_limit_kib: 9,
            limit_s: u64::MAX,
            programs: &|_| Err(Unlisted::Trouble("no list".to_owned())),
            places: &Cell::new(16),
            say: &|line| {
                let line = line.split(", see").next().unwrap_or(line);
                said.borrow_mut()
                    .push(format!("{} {line}", host.clock.get()));
            },
            goes_on,
            has_turn: &|| Ok(true),
        };
        let outcome = run.all(steps);
        // What may still run stays on record.
        let kept = home.path().join("children").exists();
        assert_eq!(kept, host.blind.get(), "{outcome:?}");
        (outcome, said.into_inner())
    }

    fn failed(report: &Report) -> Vec<&str> {
        let failures = report.failures.iter();
        failures.map(|one| one.step.as_str()).collect()
    }

    #[test]
    fn a_step_starts_as_soon_as_what_it_needs_has_passed() {
        let host = FakeHost::default();
        host.lasting.replace(vec![("slow", 4), ("quick", 2)]);
        let steps = [
            step("slow", &[]),
            step("quick", &[]),
            step("after", &["quick"]),
            step("last", &["slow", "after"]),
        ];
        let (outcome, said) = run(&host, &steps, &|_| true);
        assert_eq!(outcome, Report::default());
        assert_eq!(
            said,
            [
                "0 slow started",
                "0 quick started",
                "2 quick passed in 2 s; running: slow",
                "2 after started",
                "2 after passed in 0 s; running: slow",
                "4 slow passed in 4 s",
                "4 last started",
                "4 last passed in 0 s",
            ]
        );
    }

    #[test]
    fn a_failure_ends_what_comes_after_it_and_lets_the_rest_find_theirs() {
        let host = FakeHost::default();
        host.answers(|line| Some((Some(i32::from(line != "sound")), String::new())));
        host.lasting.replace(vec![
            ("cheap", 9),
            ("sound", 5),
            ("middle", 2),
            ("dear", 60),
        ]);
        let steps = [
            step("sound", &[]),
            step("cheap", &["sound"]),
            step("middle", &[]),
            step("dear", &[]),
            step("later", &["sound"]),
        ];
        let (outcome, said) = run(&host, &steps, &|_| true);
        // `cheap` starts after the failure, since it comes before it.
        assert_eq!(failed(&outcome), ["cheap", "middle"]);
        assert!(said.contains(&"2 middle failed after 2 s".to_owned()));
        assert!(
            said.iter()
                .any(|line| line.ends_with("stopped dear, since middle failed"))
        );
        assert!(!host.was_asked("later"));
        assert!(host.clock.get() < 20, "{said:?}");
    }

    #[test]
    fn the_memory_and_a_cancel_end_all_steps_but_hide_no_failure() {
        let steps = [step("one", &[]), step("two", &[])];
        let during = || "one, two".to_owned();
        let host = |lasting: &[&'static str]| {
            let host = FakeHost::default();
            let lasting = lasting.iter().map(|name| (*name, 60)).collect();
            host.lasting.replace(lasting);
            host
        };

        let grown = host(&["one", "two"]);
        grown.grows_at.set(Some((3, 2048)));
        let (outcome, _) = run(&grown, &steps, &|_| true);
        let (megabytes, both) = (2, during());
        let end = End::Memory {
            megabytes,
            during: both,
        };
        assert_eq!((outcome.failures.len(), outcome.end), (0, Some(end)));
        assert_eq!(grown.signalled(), [100, 101]);

        let cancelled = host(&["one", "two"]);
        let (outcome, _) = run(&cancelled, &steps, &|running| !running.contains("two"));
        assert_eq!(outcome.end, Some(End::Cancelled { during: during() }));
        assert_eq!(cancelled.signalled(), [100, 101]);

        let failing = host(&["one"]);
        failing.answers(|_| Some((Some(1), String::new())));
        failing.grows_at.set(Some((3, 2048)));
        let (outcome, _) = run(&failing, &steps, &|_| true);
        assert_eq!(failed(&outcome), ["two"]);
        assert!(matches!(outcome.end, Some(End::Memory { .. })));
        assert_eq!(failing.signalled(), [100]);
    }

    #[test]
    fn a_failure_at_the_look_that_ends_the_run_is_kept() {
        let host = FakeHost::default();
        host.answers(|line| Some((Some(i32::from(line == "one")), String::new())));
        host.lasting.replace(vec![("one", 5), ("two", 60)]);
        host.grows_at.set(Some((5, 2048)));
        let steps = [step("one", &[]), step("two", &[])];
        let (outcome, _) = run(&host, &steps, &|_| true);
        assert_eq!(failed(&outcome), ["one"]);
        assert!(matches!(outcome.end, Some(End::Memory { .. })));
    }

    #[test]
    fn trouble_with_one_step_hides_no_failure_of_another() {
        let host = FakeHost::default();
        host.answers(|line| Some((Some(i32::from(line == "two")), String::new())));
        host.lasting.replace(vec![("one", 5), ("two", 5)]);
        host.grows_at.set(Some((5, 2048)));
        // Two looks at the starts, and the one that finds the growth.
        host.sighted.set(Some(3));
        let steps = [step("one", &[]), step("two", &[])];
        let (outcome, _) = run(&host, &steps, &|_| true);
        assert_eq!(failed(&outcome), ["two"]);
        assert!(outcome.left.is_some());
    }

    #[test]
    fn trouble_after_a_failure_does_not_hide_it() {
        let host = FakeHost::default();
        host.lasting.replace(vec![("dear", 60)]);
        host.answers(|line| Some((Some(i32::from(line == "cheap")), String::new())));
        // The looks at the two starts work, and none after them.
        host.sighted.set(Some(2));
        let steps = [step("cheap", &[]), step("dear", &[])];
        let (outcome, _) = run(&host, &steps, &|_| true);
        assert_eq!(failed(&outcome), ["cheap"]);
        assert_eq!(outcome.end, Some(End::Trouble("ps failed".to_owned())));
        assert!(outcome.left.is_some(), "nobody saw it gone");
        assert_eq!(host.signalled(), [101], "it is stopped all the same");
    }

    /// A test program, whose line is its name.
    fn tests(name: &str, places: u32) -> Step {
        let left_out = Some(0);
        step(name, &[]).of_kind(Kind::Tests { places, left_out })
    }

    fn ran(tests: u32) -> String {
        format!(
            "running {tests} tests\ntest result: ok. {tests} passed; 0 failed; 0 ignored; \
             0 measured; 0 filtered out; finished in 0.01s\n"
        )
    }

    /// Runs `before`, and beside it a step with these test programs.
    struct Suite {
        home: tempfile::TempDir,
        host: FakeHost,
        said: RefCell<Vec<String>>,
    }

    impl Suite {
        fn new(lasting: &[(&'static str, u64)]) -> Self {
            let host = FakeHost::default();
            host.answers(|line| {
                let list = line == "tests";
                let text = if list { "the list".to_owned() } else { ran(3) };
                Some((Some(0), text))
            });
            host.lasting.replace(lasting.to_vec());
            Self {
                home: tempfile::tempdir().expect("home"),
                host,
                said: RefCell::default(),
            }
        }

        fn run(&self, programs: &[Step], goes_on: &dyn Fn(&str) -> bool) -> Report {
            let steps = [
                step("before", &[]),
                step("tests", &[]).of_kind(Kind::Lists),
                step("after", &["tests"]),
            ];
            Run {
                host: &self.host,
                directory: self.home.path(),
                logs: self.home.path().to_owned(),
                memory_limit_kib: 9,
                limit_s: u64::MAX,
                programs: &|list| {
                    assert_eq!(list, "the list");
                    Ok(programs.to_vec())
                },
                places: &Cell::new(16),
                say: &|line| {
                    let line = line.split(", see").next().unwrap_or(line);
                    let line = format!("{} {line}", self.host.clock.get());
                    self.said.borrow_mut().push(line);
                },
                goes_on,
                has_turn: &|| Ok(true),
            }
            .all(&steps)
        }

        fn log(&self) -> String {
            fs::read_to_string(self.home.path().join("tests.log")).unwrap_or_default()
        }
    }

    #[test]
    fn long_test_programs_run_side_by_side_and_small_ones_in_the_gaps() {
        let suite = Suite::new(&[("long", 100), ("waits", 70), ("small", 5), ("tiny", 5)]);
        let programs = [
            tests("long", 8),
            tests("waits", 8),
            tests("a/small", 4),
            tests("tiny", 4),
            tests("last", 4),
        ];
        let most = Cell::new(0);
        let count = |running: &str| {
            let program = |name: &str| programs.iter().find(|one| one.name == name);
            let running = running.split(", ").filter_map(program);
            let sum = running.map(|one| one.kind.places()).sum::<u32>();
            most.set(most.get().max(sum));
            true
        };
        let outcome = suite.run(&programs, &count);
        assert_eq!(outcome, Report::default());
        assert_eq!(most.get(), 16, "all places are taken, and no more");
        let said = suite.said.borrow();
        for line in [
            "70 waits passed in 70 s, 3 tests",
            "75 a/small passed in 5 s, 3 tests",
            "75 tiny passed in 5 s, 3 tests",
            "100 long passed in 100 s, 3 tests",
            "100 tests passed in 100 s",
            "100 after started",
        ] {
            assert!(said.contains(&line.to_owned()), "{line}: {said:?}");
        }
        assert!(suite.home.path().join("a-small.log").exists());
        assert!(suite.log().contains("a/small passed in 5 s, 3 tests"));
    }

    #[test]
    fn a_program_that_wants_more_places_than_there_are_runs_alone() {
        let suite = Suite::new(&[("huge", 5), ("small", 5)]);
        let programs = [tests("small", 4), tests("huge", 99)];
        assert_eq!(suite.run(&programs, &|_| true), Report::default());
        let said = suite.said.borrow();
        assert!(said.contains(&"10 huge passed in 5 s, 3 tests".to_owned()));
    }

    #[test]
    fn a_program_without_places_starts_beside_full_ones_and_is_waited_for() {
        let suite = Suite::new(&[("free", 90), ("one", 60), ("two", 50), ("next", 10)]);
        let programs = [("free", 0), ("one", 8), ("two", 8), ("next", 8)];
        let programs = programs.map(|(name, places)| tests(name, places));
        assert_eq!(suite.run(&programs, &|_| true), Report::default());
        let said = suite.said.borrow();
        let at = |line: &str| said.iter().any(|one| one.starts_with(line));
        assert!(at("50 two passed in 50 s"), "{said:?}");
        assert!(at("60 next passed in 10 s"), "{said:?}");
        assert!(at("90 free passed in 90 s"), "{said:?}");
        assert!(at("90 after started"), "{said:?}");
    }

    #[test]
    fn a_failed_test_program_ends_no_other_and_the_code_counts_before_the_machine() {
        type Case = (Option<i32>, Option<i32>, Option<i32>);
        let cases: [Case; 4] = [
            (None, Some(101), Some(101)),
            (Some(101), Some(127), Some(101)),
            (Some(126), Some(0), Some(126)),
            (None, Some(0), None),
        ];
        for (one, two, judged) in cases {
            let suite = Suite::new(&[("one", 1), ("two", 5), ("three", 9)]);
            suite.host.answers(move |line| match line {
                "tests" => Some((Some(0), "the list".to_owned())),
                "one" => Some((one, "test a::b ... FAILED\n".to_owned())),
                "two" => Some((two, ran(1))),
                _ => Some((Some(0), ran(3))),
            });
            let programs = ["one", "two", "three"].map(|name| tests(name, 4));
            let outcome = suite.run(&programs, &|_| true);
            assert_eq!(failed(&outcome), ["tests"], "the step has one name");
            assert_eq!(outcome.failures[0].code, judged);
            assert_eq!(outcome.end, None);
            let log = suite.log();
            assert!(log.contains("three passed in 9 s"), "{log}");
            assert!(log.contains("a::b of one"), "{log}");
            assert!(!suite.host.was_asked("after"));
        }
    }

    #[test]
    fn a_failed_test_is_told_at_once_and_once_while_the_others_go_on() {
        let suite = Suite::new(&[("long", 60), ("short", 2), ("killed", 3)]);
        suite.host.answers(|line| {
            // The one that failed first, not the first by name.
            let failed = "test a::c ... FAILED\ntest a::b ... FAILED\n".to_owned();
            Some(match line {
                "tests" => (Some(0), "the list".to_owned()),
                "long" | "short" => (Some(101), failed),
                "killed" => (None, failed),
                _ => (Some(0), ran(3)),
            })
        });
        let programs = ["short", "killed", "long", "good"].map(|name| tests(name, 4));
        let outcome = suite.run(&programs, &|_| true);
        assert_eq!(failed(&outcome), ["tests"]);
        let said = suite.said.borrow();
        let told: Vec<&String> = said.iter().filter(|line| line.contains(ALREADY)).collect();
        // Every start looks at what runs. The step ends after 60 s.
        assert_eq!(
            told,
            [
                "0 failed already: a::c and 1 more of short",
                "0 failed already: a::c and 1 more of killed",
                "0 failed already: a::c and 1 more of long",
            ]
        );
        assert!(said.iter().any(|line| line.starts_with("60 tests failed")));
    }

    #[test]
    fn a_program_that_ends_between_two_looks_tells_its_failed_test_too() {
        let suite = Suite::new(&[]);
        let state = &mut State::default();
        let log = suite.home.path().join("one.log");
        fs::write(&log, "test a::b ... FAILED\n").expect("log");
        let program = suite.host.start(&step("one", &[]), Path::new("/dev/null"));
        let mut one = Active {
            place: 0,
            name: "one".to_owned(),
            kind: tests("one", 4).kind,
            log,
            began: 0,
            program: program.expect("a start"),
            seen: Seen::new(),
            told: false,
        };
        let run = Run {
            host: &suite.host,
            directory: suite.home.path(),
            logs: suite.home.path().to_owned(),
            memory_limit_kib: 9,
            limit_s: u64::MAX,
            programs: &|_| Ok(Vec::new()),
            places: &Cell::new(16),
            say: &|line| suite.said.borrow_mut().push(line.to_owned()),
            goes_on: &|_| true,
            has_turn: &|| Ok(true),
        };
        run.take_program(&mut one, Ended::Failed(Some(101)), state);
        let said = suite.said.borrow();
        assert!(
            matches!(&said[..], [line] if line.starts_with("failed already: a::b of one, see ")),
            "{said:?}"
        );
    }

    #[test]
    fn a_program_that_reports_too_few_tests_fails_the_step() {
        let suite = Suite::new(&[]);
        suite.host.answers(|line| {
            let list = line == "tests";
            let text = if list {
                "the list"
            } else {
                "running 2 tests\n"
            };
            Some((Some(0), text.to_owned()))
        });
        let outcome = suite.run(&[tests("one", 4)], &|_| true);
        assert_eq!(failed(&outcome), ["tests"]);
        assert_eq!(outcome.failures[0].code, Some(1));
        assert!(suite.log().contains("it reports no result"));
    }

    #[test]
    fn tests_that_were_broken_off_are_no_pass_and_leave_nothing() {
        // A cheaper step fails while one program runs and another waits.
        for one_failed in [false, true] {
            let suite = Suite::new(&[("before", 5), ("long", 60), ("quick", 1)]);
            suite.host.answers(move |line| {
                let fails = line == "before" || one_failed && line == "quick";
                let list = line == "tests";
                let text = if list { "the list".to_owned() } else { ran(3) };
                Some((Some(i32::from(fails)), text))
            });
            let programs = [tests("quick", 16), tests("long", 16), tests("never", 16)];
            let outcome = suite.run(&programs, &|_| true);
            let found = if one_failed {
                vec!["before", "tests"]
            } else {
                vec!["before"]
            };
            assert_eq!(failed(&outcome), found);
            assert!(!suite.host.was_asked("never"));
            assert_eq!(suite.host.signalled(), [103], "the one that ran");
            let said = suite.said.borrow();
            assert!(!said.iter().any(|line| line.contains("tests passed")));
        }
        // A cancel does the same.
        let suite = Suite::new(&[("long", 60)]);
        let programs = [tests("long", 16), tests("never", 16)];
        let outcome = suite.run(&programs, &|_| suite.host.clock.get() < 9);
        let during = "long".to_owned();
        assert_eq!(outcome.end, Some(End::Cancelled { during }));
        assert_eq!(failed(&outcome), [""; 0]);
        assert_eq!(suite.host.signalled(), [102]);
        assert!(!suite.home.path().join("children").exists());
    }

    #[test]
    fn a_step_that_ends_while_another_is_cleaned_up_keeps_its_failure() {
        let host = FakeHost::default();
        host.answers(|line| Some((Some(i32::from(line == "two")), String::new())));
        host.lasting.replace(vec![("two", 1)]);
        // The clean-up after `one` takes until `two` has failed.
        host.slow_looks.set(1);
        let home = tempfile::tempdir().expect("home");
        let run = Run {
            host: &host,
            directory: home.path(),
            logs: home.path().to_owned(),
            memory_limit_kib: 9,
            limit_s: u64::MAX,
            programs: &|_| Err(Unlisted::Trouble("no list".to_owned())),
            places: &Cell::new(16),
            say: &|_| {},
            goes_on: &|_| true,
            has_turn: &|| Ok(true),
        };
        let mut state = State::default();
        for (place, name) in ["two", "one"].iter().enumerate() {
            let active = run.start(place, &step(name, &[])).expect("a start");
            state.active.push(active);
        }
        assert_eq!(run.take_ended(&mut state), Ok(()));
        assert!(state.passed.contains("one"));
        assert_eq!(state.failures[&0].code, Some(1));
    }

    #[test]
    fn a_program_that_cannot_start_is_trouble_and_the_rest_no_pass() {
        let suite = Suite::new(&[]);
        suite.host.unstartable.set(Some("two"));
        let outcome = suite.run(&[tests("one", 16), tests("two", 16)], &|_| true);
        let why = "two can't start".to_owned();
        assert_eq!(outcome.end, Some(End::Trouble(why)));
        assert_eq!(failed(&outcome), [""; 0]);
        let said = suite.said.borrow();
        assert!(!said.iter().any(|line| line.contains("tests passed")));
    }

    #[test]
    fn a_list_that_fails_is_a_failure_and_one_that_cannot_be_used_is_trouble() {
        const SECRET: &str = "what Cargo printed";
        type Case = (Option<i32>, Result<Vec<Step>, Unlisted>, Option<i32>);
        let wrong = || Err(Unlisted::Failed("left out".to_owned()));
        let cases: [Case; 4] = [
            (Some(0), wrong(), Some(1)),
            (Some(0), Ok(Vec::new()), Some(1)),
            (Some(101), wrong(), Some(101)),
            (None, wrong(), None),
        ];
        let steps = [step("tests", &[]).of_kind(Kind::Lists)];
        let try_list = |ends: Option<i32>, listed: Result<Vec<Step>, Unlisted>| {
            let host = FakeHost::default();
            host.answers(move |_| Some((ends, SECRET.to_owned())));
            let home = tempfile::tempdir().expect("home");
            let listed = Cell::new(Some(listed));
            let outcome = Run {
                host: &host,
                directory: home.path(),
                logs: home.path().to_owned(),
                memory_limit_kib: 9,
                limit_s: u64::MAX,
                programs: &|_| listed.take().expect("one list"),
                places: &Cell::new(16),
                say: &|line| assert!(!line.contains(SECRET)),
                goes_on: &|_| true,
                has_turn: &|| Ok(true),
            }
            .all(&steps);
            let log = fs::read_to_string(home.path().join("tests.log")).unwrap_or_default();
            assert!(!log.contains(SECRET));
            (outcome, log)
        };
        for (ends, listed, code) in cases {
            let (outcome, log) = try_list(ends, listed);
            assert_eq!(failed(&outcome), ["tests"]);
            assert_eq!(outcome.end, None);
            assert_eq!(outcome.failures[0].code, code);
            assert_ne!(log, "");
        }
        let trouble = "a full disk".to_owned();
        let (outcome, _) = try_list(Some(0), Err(Unlisted::Trouble(trouble.clone())));
        assert_eq!(outcome.end, Some(End::Trouble(trouble)));
        assert_eq!(failed(&outcome), [""; 0]);
    }

    /// Cargo's list can be stopped like any step.
    #[test]
    fn a_list_that_hangs_ends_with_the_run() {
        let suite = Suite::new(&[("tests", 600)]);
        let outcome = suite.run(&[], &|_| suite.host.clock.get() < 9);
        let during = "tests".to_owned();
        assert_eq!(outcome.end, Some(End::Cancelled { during }));
        assert_eq!(suite.host.signalled(), [101]);
    }

    #[test]
    fn a_step_that_can_never_start_is_no_pass() {
        let steps = [step("one", &["none"])];
        let (outcome, _) = run(&FakeHost::default(), &steps, &|_| true);
        let Some(End::Trouble(why)) = outcome.end else {
            panic!("it never ran");
        };
        assert!(why.starts_with("one needs none"), "{why}");
    }

    #[test]
    fn a_run_past_its_limit_is_stopped_and_names_the_tests_that_hang() {
        let home = tempfile::tempdir().expect("home");
        let long = |test: &str| format!("test {test} has been running for over 60 seconds\n");
        let hangs = "tests, where a::hangs and a::alone hung, where a::bad failed";
        let output = format!(
            "\ntest a::bad ... FAILED\n{}{}{}test a::slow ... ok\n\
             test a::panics - should panic ... ok\ntest a::alone ... ",
            long("a::slow"),
            long("a::panics"),
            long("a::hangs")
        );
        // The Mac slept for an hour in the middle of the second run.
        for (name, wait, nap, stopped_at) in [
            ("hangs", 0, 0, 101),
            ("waits", 500, 0, 601),
            ("sleeps", 0, 3_600, 3_695),
            ("ends", 500, 0, 590),
        ] {
            let host = FakeHost::default();
            let lasts = if name == "ends" { 90 } else { 100_000 };
            host.lasting.replace(vec![("tests", lasts)]);
            let output = output.clone();
            host.answers(move |_| Some((Some(0), output.clone())));
            let slept = Cell::new(false);
            let run = Run {
                host: &host,
                directory: home.path(),
                logs: home.path().to_owned(),
                memory_limit_kib: u64::MAX,
                limit_s: 100,
                programs: &|_| Err(Unlisted::Trouble("no list".to_owned())),
                places: &Cell::new(16),
                say: &|_| {},
                goes_on: &|_| {
                    if host.clock.get() >= 40 && !slept.replace(true) {
                        host.clock.set(host.clock.get() + nap);
                    }
                    true
                },
                has_turn: &|| Ok(host.clock.get() >= wait),
            };
            let report = run.all(&[step("tests", &[TURN])]);
            let late = End::Late {
                during: hangs.to_owned(),
            };
            assert_eq!(report.end, (name != "ends").then_some(late), "{name}");
            assert_eq!(report.left, None, "{name}");
            let at = host.clock.get();
            assert!((stopped_at..stopped_at + 10).contains(&at), "{name}: {at}");
        }
    }

    /// A run of real programs in `home`.
    fn really(home: &Path, steps: &[(&str, &str)], goes_on: &dyn Fn(&str) -> bool) -> Report {
        let steps: Vec<Step> = steps
            .iter()
            .map(|(name, script)| Step::new(name, home, &["sh", "-ec", script]))
            .collect();
        let run = Run {
            host: &Machine {
                own_groups: true,
                answer_within: Duration::from_secs(60),
            },
            directory: home,
            logs: home.to_owned(),
            memory_limit_kib: u64::MAX,
            limit_s: u64::MAX,
            programs: &|_| Err(Unlisted::Trouble("no list".to_owned())),
            places: &Cell::new(16),
            say: &|_| {},
            goes_on,
            has_turn: &|| Ok(true),
        };
        run.all(&steps)
    }

    fn runs(home: &Path, file: &str) -> bool {
        let pid = fs::read_to_string(home.join(file)).expect("a pid");
        let host = Machine {
            own_groups: true,
            answer_within: Duration::from_secs(60),
        };
        let pid: u32 = pid.trim().parse().expect("a pid");
        let processes = host.processes().expect("processes");
        processes.iter().any(|process| process.pid == pid)
    }

    /// Waits up to a minute for a file with something in it.
    const WAIT: &str = "wait_for() { n=0; while [ ! -s \"$1\" ]; do n=$((n+1)); \
        [ $n -lt 1200 ] || exit 9; sleep 0.05; done; }; ";

    /// It needs real programs: only they show that a stopped step leaves
    /// nothing, and that the others go on.
    #[test]
    fn a_failed_step_ends_the_dearer_one_with_all_it_started_and_no_cheaper_one() {
        let _alone = starts();
        let home = tempfile::tempdir().expect("home");
        // Each waits for the one after it, so `dear` has started its own program
        // when `fails` ends, and `cheap` ends after both. That program ignores
        // the first signal and outlives its parent.
        let cheap = format!("{WAIT} wait_for failed; sleep 1; touch passed");
        let fails = format!("{WAIT} wait_for nested; echo 1 > failed; exit 1");
        let dear = "sh -c 'trap \"\" TERM; echo $$ > nested; sleep 600; sleep 600'; touch ended";
        let steps = [
            ("cheap", cheap.as_str()),
            ("fails", fails.as_str()),
            ("dear", dear),
        ];
        let outcome = really(home.path(), &steps, &|_| true);
        assert_eq!(
            (failed(&outcome), outcome.end.as_ref()),
            (vec!["fails"], None)
        );
        assert!(home.path().join("passed").exists(), "`cheap` was stopped");
        assert!(
            !home.path().join("ended").exists(),
            "`dear` ended by itself"
        );
        assert!(!runs(home.path(), "nested"));
    }

    /// What starts after the last look and outlives its parent is found by the
    /// group of the step.
    #[test]
    fn a_step_that_has_ended_leaves_nothing_running() {
        let _alone = starts();
        let home = tempfile::tempdir().expect("home");
        let script = "sleep 1; sleep 600 & echo $! > left";
        let outcome = really(home.path(), &[("leaves", script)], &|_| true);
        assert_eq!(outcome, Report::default());
        assert!(!runs(home.path(), "left"));
    }
}
