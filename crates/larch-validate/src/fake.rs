//! A host for tests that starts no program.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::{PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError};
use std::time::Duration;

use crate::host::{Ended, Host, Process, Step};

/// The answer to one program: its exit code, and its output.
type Answer = Box<dyn Fn(&str) -> Option<(Option<i32>, String)>>;

#[derive(Default)]
pub struct FakeHost {
    processes: RefCell<Vec<Process>>,
    signalled: RefCell<BTreeSet<u32>>,
    answer: RefCell<Option<Answer>>,
    pub asked: RefCell<Vec<String>>,
    /// The settings given to the last program.
    pub env: RefCell<Vec<(String, String)>>,
    pub clock: Cell<u64>,
    /// How many seconds later than asked each sleep ends.
    pub late: Cell<u64>,
    /// `fseventsd` in KiB at each look; the last value stays.
    pub memory: RefCell<Vec<u64>>,
    /// Every look at the processes fails.
    pub blind: Cell<bool>,
    /// Calls that contain this don't end in time.
    pub hanging: Cell<Option<&'static str>>,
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

    pub fn was_asked(&self, part: &str) -> bool {
        self.asked.borrow().iter().any(|line| line.contains(part))
    }

    fn reply(&self, step: &Step) -> (Option<i32>, String) {
        let line = step.argv.join(" ");
        self.asked.borrow_mut().push(line.clone());
        self.env.borrow_mut().clone_from(&step.env);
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

    fn run(
        &self,
        step: &Step,
        log: &Path,
        watch: &mut dyn FnMut(u32, &[Process]) -> bool,
    ) -> Result<Ended, String> {
        let (code, text) = self.reply(step);
        fs::write(log, text).map_err(|error| error.to_string())?;
        if !watch(100, &self.processes()?) {
            return Ok(Ended::Stopped);
        }
        Ok(if code == Some(0) {
            Ended::Passed
        } else {
            Ended::Failed(code)
        })
    }

    fn processes(&self) -> Result<Vec<Process>, String> {
        if self.blind.get() {
            return Err("ps failed".to_owned());
        }
        let mut memory = self.memory.borrow_mut();
        let rss = if memory.len() > 1 {
            memory.remove(0)
        } else {
            memory.first().copied().unwrap_or(0)
        };
        let mut processes = self.processes.borrow().clone();
        processes.push(Process {
            rss_kib: rss,
            ..process(5, 1, 5, "/System/Library/fseventsd")
        });
        Ok(processes)
    }

    fn signal(&self, _name: &str, pids: &BTreeSet<u32>) {
        self.signalled.borrow_mut().extend(pids);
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
    }
}
