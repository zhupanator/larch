//! A host for tests that starts no program.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::Duration;

use crate::host::{Ended, Host, Process, Step};

/// The answer to one program: whether it passed, and its output.
type Answer = Box<dyn Fn(&str) -> Option<(bool, String)>>;

#[derive(Default)]
pub struct FakeHost {
    processes: RefCell<Vec<Process>>,
    signalled: RefCell<BTreeSet<u32>>,
    answer: RefCell<Option<Answer>>,
    pub asked: RefCell<Vec<String>>,
    pub clock: Cell<u64>,
    /// `fseventsd` in KiB at each look; the last value stays.
    pub memory: RefCell<Vec<u64>>,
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

impl FakeHost {
    pub fn show(&self, processes: &[Process]) {
        *self.processes.borrow_mut() = processes.to_vec();
    }

    pub fn signalled(&self) -> Vec<u32> {
        self.signalled.borrow().iter().copied().collect()
    }

    /// Answer a command line; `None` is a pass without output.
    pub fn answers(&self, answer: impl Fn(&str) -> Option<(bool, String)> + 'static) {
        *self.answer.borrow_mut() = Some(Box::new(answer));
    }

    pub fn was_asked(&self, part: &str) -> bool {
        self.asked.borrow().iter().any(|line| line.contains(part))
    }

    fn reply(&self, step: &Step) -> (bool, String) {
        let line = step.argv.join(" ");
        self.asked.borrow_mut().push(line.clone());
        self.answer
            .borrow()
            .as_ref()
            .and_then(|answer| answer(&line))
            .unwrap_or((true, String::new()))
    }
}

impl Host for FakeHost {
    fn capture(&self, step: &Step) -> Result<(bool, String), String> {
        Ok(self.reply(step))
    }

    fn run(
        &self,
        step: &Step,
        log: &Path,
        watch: &mut dyn FnMut(u32, &[Process]) -> bool,
    ) -> Result<Ended, String> {
        let (passed, text) = self.reply(step);
        fs::write(log, text).map_err(|error| error.to_string())?;
        if !watch(100, &self.processes()?) {
            return Ok(Ended::Stopped);
        }
        Ok(if passed { Ended::Passed } else { Ended::Failed })
    }

    fn processes(&self) -> Result<Vec<Process>, String> {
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
        self.clock.set(self.clock.get() + time.as_secs().max(1));
    }
}
