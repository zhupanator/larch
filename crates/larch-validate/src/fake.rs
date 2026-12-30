//! A host for tests that starts no program.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError};
use std::time::Duration;

use crate::host::{Ended, Host, Process, Running, Step};

/// The answer to one program: its exit code, and its output.
type Answer = Box<dyn Fn(&str) -> Option<(Option<i32>, String)>>;

#[derive(Default)]
pub struct FakeHost {
    processes: Rc<RefCell<Vec<Process>>>,
    signalled: Rc<RefCell<BTreeSet<u32>>>,
    answer: RefCell<Option<Answer>>,
    pub asked: RefCell<Vec<String>>,
    /// The directory of each of them.
    pub places: RefCell<Vec<PathBuf>>,
    /// The settings given to the last program.
    pub env: RefCell<Vec<(String, String)>>,
    /// Whether the last program may sign in.
    pub signs_in: Cell<bool>,
    pub clock: Rc<Cell<u64>>,
    /// How many seconds a program whose line contains this runs. Others end at
    /// once.
    pub lasting: RefCell<Vec<(&'static str, u64)>>,
    started: Cell<u32>,
    /// A file that is there from this second on.
    pub appears: RefCell<Option<(u64, PathBuf)>>,
    /// How many seconds later than asked each sleep ends.
    pub late: Cell<u64>,
    /// `fseventsd` in KiB at each look; the last value stays.
    pub memory: RefCell<Vec<u64>>,
    /// `fseventsd` has this many KiB from this second on.
    pub grows_at: Cell<Option<(u64, u64)>>,
    /// Every look at the processes fails.
    pub blind: Cell<bool>,
    /// How many looks work before every later one fails.
    pub sighted: Cell<Option<u32>>,
    /// This program outlives its first signal, and the look after that fails.
    pub stubborn: Cell<Option<u32>>,
    blinks: Cell<bool>,
    /// No signal ends a program.
    pub immortal: Cell<bool>,
    /// How many seconds each look at the processes takes.
    pub slow_looks: Cell<u64>,
    /// The step of this name can't be started.
    pub unstartable: Cell<Option<&'static str>>,
    /// Calls that contain this don't end in time.
    pub hanging: Cell<Option<&'static str>>,
}

/// A program of `FakeHost`. It ends at its time, or when it gets a signal.
struct Program {
    pid: u32,
    until: u64,
    ended: Ended,
    clock: Rc<Cell<u64>>,
    signalled: Rc<RefCell<BTreeSet<u32>>>,
    processes: Rc<RefCell<Vec<Process>>>,
    text: Option<String>,
}

impl Running for Program {
    fn pid(&self) -> u32 {
        self.pid
    }

    fn ended(&mut self) -> Result<Option<Ended>, String> {
        if self.signalled.borrow().contains(&self.pid) {
            return Ok(Some(Ended::Failed(None)));
        }
        if self.clock.get() < self.until {
            return Ok(None);
        }
        self.processes
            .borrow_mut()
            .retain(|process| process.pid != self.pid);
        Ok(Some(self.ended))
    }

    fn told(&mut self) -> Result<String, String> {
        self.text.take().ok_or_else(|| "it has no pipe".to_owned())
    }
}

pub fn process(pid: u32, parent: u32, group: u32, program: &str) -> Process {
    Process {
        pid,
        parent,
        group,
        rss_kib: 1,
        started: "Mon Dec 28 07:01:02 2026".to_owned(),
        program: program.to_owned(),
    }
}

/// A program that starts has a copy of every open file until it runs, so a lock
/// that a test has just freed could seem held. Tests with locks share this, and
/// a test that starts programs has it alone.
static STARTS: RwLock<()> = RwLock::new(());

/// A directory for a test that takes locks.
pub struct Home {
    directory: tempfile::TempDir,
    _no_starts: RwLockReadGuard<'static, ()>,
}

impl Home {
    pub fn new(directory: tempfile::TempDir) -> Self {
        Self {
            _no_starts: STARTS.read().unwrap_or_else(PoisonError::into_inner),
            directory,
        }
    }

    pub fn path(&self) -> &Path {
        self.directory.path()
    }
}

/// For a test that starts programs. It never queues for the lock, since that
/// would stop a test that takes a second `Home`.
pub fn starts() -> RwLockWriteGuard<'static, ()> {
    loop {
        match STARTS.try_write() {
            Ok(guard) => return guard,
            Err(TryLockError::Poisoned(poisoned)) => return poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(1)),
        }
    }
}

impl FakeHost {
    pub fn show(&self, processes: &[Process]) {
        *self.processes.borrow_mut() = processes.to_vec();
    }

    pub fn signalled(&self) -> Vec<u32> {
        self.signalled.borrow().iter().copied().collect()
    }

    /// Answer a command line; `None` is a pass without output.
    pub fn answers(&self, answer: impl Fn(&str) -> Option<(Option<i32>, String)> + 'static) {
        *self.answer.borrow_mut() = Some(Box::new(answer));
    }

    /// The answer so far, for one that adds to it.
    pub fn take_answer(&self) -> Answer {
        self.answer.take().unwrap_or_else(|| Box::new(|_| None))
    }

    pub fn was_asked(&self, part: &str) -> bool {
        self.asked.borrow().iter().any(|line| line.contains(part))
    }

    fn begin(&self, step: &Step, code: Option<i32>, text: Option<String>) -> Box<dyn Running> {
        let line = step.argv.join(" ");
        let seconds = self
            .lasting
            .borrow()
            .iter()
            .find(|(part, _)| line.contains(part))
            .map_or(0, |(_, seconds)| *seconds);
        let pid = 100 + self.started.replace(self.started.get() + 1);
        self.processes
            .borrow_mut()
            .push(process(pid, 1, pid, &step.name));
        Box::new(Program {
            pid,
            until: self.clock.get() + seconds,
            ended: if code == Some(0) {
                Ended::Passed
            } else {
                Ended::Failed(code)
            },
            clock: Rc::clone(&self.clock),
            signalled: Rc::clone(&self.signalled),
            processes: Rc::clone(&self.processes),
            text,
        })
    }

    fn reply(&self, step: &Step) -> (Option<i32>, String) {
        let line = step.argv.join(" ");
        self.asked.borrow_mut().push(line.clone());
        self.places.borrow_mut().push(step.cwd.clone());
        self.env.borrow_mut().clone_from(&step.env);
        self.signs_in.set(step.signs_in);
        assert!(!step.signs_in || step.argv[0] != "make", "{line}");
        self.answer
            .borrow()
            .as_ref()
            .and_then(|answer| answer(&line))
            .unwrap_or((Some(0), String::new()))
    }
}

impl Host for FakeHost {
    fn capture(&self, step: &Step) -> Result<(Option<i32>, String), String> {
        let reply = self.reply(step);
        match self.hanging.get() {
            Some(part) if step.argv.join(" ").contains(part) => {
                Err(format!("`{part}` did not end within 300 s and was stopped"))
            }
            _ => Ok(reply),
        }
    }

    fn start(&self, step: &Step, log: &Path) -> Result<Box<dyn Running>, String> {
        let (code, text) = self.reply(step);
        fs::write(log, text).map_err(|error| error.to_string())?;
        if self.unstartable.get().is_some_and(|name| step.name == name) {
            return Err(format!("{} can't start", step.name));
        }
        Ok(self.begin(step, code, None))
    }

    fn pipe(&self, step: &Step) -> Result<Box<dyn Running>, String> {
        let (code, text) = self.reply(step);
        Ok(self.begin(step, code, Some(text)))
    }

    fn processes(&self) -> Result<Vec<Process>, String> {
        self.clock.set(self.clock.get() + self.slow_looks.get());
        if let Some(left) = self.sighted.get() {
            self.blind.set(left == 0);
            self.sighted.set(Some(left.saturating_sub(1)));
        }
        if self.blind.get() || self.blinks.take() {
            return Err("ps failed".to_owned());
        }
        let mut memory = self.memory.borrow_mut();
        let rss = if memory.len() > 1 {
            memory.remove(0)
        } else {
            memory.first().copied().unwrap_or(0)
        };
        let rss = match self.grows_at.get() {
            Some((from, grown)) if self.clock.get() >= from => grown,
            _ => rss,
        };
        let mut processes = self.processes.borrow().clone();
        processes.push(Process {
            rss_kib: rss,
            ..process(5, 1, 5, "/System/Library/fseventsd")
        });
        Ok(processes)
    }

    fn signal(&self, _name: &str, pids: &BTreeSet<u32>) {
        if self.immortal.get() {
            return;
        }
        let mut pids = pids.clone();
        if self.stubborn.get().is_some_and(|pid| pids.remove(&pid)) {
            self.stubborn.set(None);
            self.blinks.set(true);
        }
        self.signalled.borrow_mut().extend(&pids);
        self.processes
            .borrow_mut()
            .retain(|process| !pids.contains(&process.pid));
    }

    fn now(&self) -> u64 {
        self.clock.get()
    }

    fn sleep(&self, time: Duration) {
        let seconds = time.as_secs().max(1) + self.late.get();
        self.clock.set(self.clock.get() + seconds);
        if let Some((from, path)) = &*self.appears.borrow()
            && self.clock.get() >= *from
        {
            fs::write(path, "").expect("a file");
        }
    }
}
