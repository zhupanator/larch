//! Runs steps, each as soon as those it needs have passed.
//!
//! The list goes from cheap to dear, and a failure ends only what comes after
//! the failed step in it. So the first step of the list that fails is always
//! found, whatever ends first, and the same code fails in the same step again.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::children::{self, Seen};
use crate::host::{Ended, Host, Process, Running, Step};

const LOOK_AT_PROCESSES_S: u64 = 5;
const POLL: Duration = Duration::from_millis(100);
/// How many polls a stopped program gets to be gone.
const GONE: u32 = 50;

pub struct Run<'a> {
    pub host: &'a dyn Host,
    /// Where the programs of the run are recorded, for whoever comes after it.
    pub directory: &'a Path,
    pub logs: PathBuf,
    pub memory_limit_kib: u64,
    /// Told each start and end.
    pub say: &'a dyn Fn(&str),
    /// Asked every few seconds whether to go on, with the names of what runs.
    pub goes_on: &'a dyn Fn(&str) -> bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Failure {
    pub step: String,
    /// What a program that a signal ended has not.
    pub code: Option<i32>,
    pub log: PathBuf,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Passed,
    /// Every failure that was found, in the order of the list. Never empty.
    Failed(Vec<Failure>),
    /// `fseventsd` grew past the limit.
    Memory {
        megabytes: u64,
        during: String,
    },
    Cancelled {
        during: String,
    },
}

/// A step that runs.
struct Active {
    /// Its place in the list.
    place: usize,
    name: String,
    log: PathBuf,
    began: u64,
    program: Box<dyn Running>,
    seen: Seen,
}

fn names(active: &[Active]) -> String {
    let names: Vec<&str> = active.iter().map(|one| one.name.as_str()).collect();
    names.join(", ")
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
    pub fn all(&self, steps: &[Step]) -> Result<Outcome, String> {
        let mut active = Vec::new();
        let outcome = self.go(steps, &mut active);
        let stopped = self.stop(active);
        children::stop(self.host, self.directory)?;
        let outcome = outcome?;
        stopped?;
        Ok(outcome)
    }

    fn go(&self, steps: &[Step], active: &mut Vec<Active>) -> Result<Outcome, String> {
        let mut waiting: Vec<usize> = (0..steps.len()).collect();
        let mut passed = BTreeSet::new();
        let mut failures = BTreeMap::new();
        let mut looked = 0;
        loop {
            // What comes after a failure is not started any more.
            let end = failures.keys().next().copied().unwrap_or(steps.len());
            let (ready, rest): (Vec<_>, Vec<_>) = waiting.into_iter().partition(|place| {
                *place < end && steps[*place].needs.iter().all(|name| passed.contains(name))
            });
            waiting = rest;
            for place in &ready {
                active.push(self.start(*place, &steps[*place])?);
            }
            if active.is_empty() {
                break;
            }
            if !ready.is_empty() || self.host.now() >= looked + LOOK_AT_PROCESSES_S {
                looked = self.host.now();
                if let Some(outcome) = self.look(active)? {
                    if failures.is_empty() {
                        return Ok(outcome);
                    }
                    // What was found is true, whatever ended the search for more.
                    break;
                }
            }
            let running = active.len();
            for (place, failure) in self.ended(active, &mut passed)? {
                failures.insert(place, failure);
            }
            if active.len() == running {
                self.host.sleep(POLL);
            } else if let Some((first, failure)) = failures.first_key_value() {
                let after = active.extract_if(.., |one| one.place > *first).collect();
                self.stop_after(after, &failure.step)?;
            }
        }
        if !failures.is_empty() {
            return Ok(Outcome::Failed(failures.into_values().collect()));
        }
        if let Some(place) = waiting.first() {
            return Err(format!(
                "{} needs {}, which no step before it is",
                steps[*place].name,
                steps[*place].needs.join(", ")
            ));
        }
        Ok(Outcome::Passed)
    }

    fn start(&self, place: usize, step: &Step) -> Result<Active, String> {
        let log = self.logs.join(format!("{}.log", step.name));
        (self.say)(&format!("{} started", step.name));
        Ok(Active {
            place,
            name: step.name.clone(),
            began: self.host.now(),
            program: self.host.start(step, &log)?,
            log,
            seen: Seen::new(),
        })
    }

    /// Note what the steps have started, and find a reason to end the run.
    fn look(&self, active: &mut [Active]) -> Result<Option<Outcome>, String> {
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
        let during = names(active);
        let memory = memory_kib(&processes);
        if memory > self.memory_limit_kib {
            let megabytes = memory / 1024;
            return Ok(Some(Outcome::Memory { megabytes, during }));
        }
        if !(self.goes_on)(&during) {
            return Ok(Some(Outcome::Cancelled { during }));
        }
        Ok(None)
    }

    /// Take the steps that have ended out of `active`. The failed ones are
    /// returned with their places, the others added to `passed`.
    fn ended(
        &self,
        active: &mut Vec<Active>,
        passed: &mut BTreeSet<String>,
    ) -> Result<Vec<(usize, Failure)>, String> {
        let mut failures = Vec::new();
        let mut at = 0;
        while at < active.len() {
            let Some(ended) = active[at].program.ended()? else {
                at += 1;
                continue;
            };
            let one = active.remove(at);
            // What a step leaves running would disturb the others.
            if !children::stop_seen(self.host, &one.seen)? {
                return Err(format!("programs that {} left still run", one.name));
            }
            let seconds = self.host.now().saturating_sub(one.began);
            let rest = if active.is_empty() {
                String::new()
            } else {
                format!("; running: {}", names(active))
            };
            match ended {
                Ended::Passed => {
                    (self.say)(&format!("{} passed in {seconds} s{rest}", one.name));
                    passed.insert(one.name);
                }
                Ended::Failed(code) => {
                    (self.say)(&format!(
                        "{} failed after {seconds} s, see {}",
                        one.name,
                        one.log.display()
                    ));
                    let failure = Failure {
                        step: one.name,
                        code,
                        log: one.log,
                    };
                    failures.push((one.place, failure));
                }
            }
        }
        Ok(failures)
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

    /// Stop steps with all they started, and take their ends.
    fn stop(&self, steps: Vec<Active>) -> Result<(), String> {
        if steps.is_empty() {
            return Ok(());
        }
        let stopped = names(&steps);
        let seen = steps.iter().flat_map(|one| one.seen.clone()).collect();
        let gone = children::stop_seen(self.host, &seen);
        for mut one in steps {
            let mut polls = 0;
            while one.program.ended()?.is_none() {
                if polls == GONE {
                    return Err(format!("{} does not end", one.name));
                }
                // Without a look at the processes it is all that is known.
                self.host.signal("-KILL", &[one.program.pid()].into());
                self.host.sleep(POLL);
                polls += 1;
            }
        }
        if gone? {
            Ok(())
        } else {
            Err(format!("programs of {stopped} still run"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{FakeHost, starts};
    use crate::host::Machine;
    use std::cell::RefCell;
    use std::fs;

    /// A step of the fake host, whose line is its name.
    fn step(name: &str, needs: &[&str]) -> Step {
        Step::new(name, Path::new("/"), &[name]).after(needs)
    }

    /// The outcome, and what was said with the second in which it was.
    fn run(
        host: &FakeHost,
        steps: &[Step],
        goes_on: &dyn Fn(&str) -> bool,
    ) -> (Result<Outcome, String>, Vec<String>) {
        let home = tempfile::tempdir().expect("home");
        let said = RefCell::new(Vec::new());
        let run = Run {
            host,
            directory: home.path(),
            logs: home.path().to_owned(),
            memory_limit_kib: 9,
            say: &|line| {
                let line = line.split(", see").next().unwrap_or(line);
                said.borrow_mut()
                    .push(format!("{} {line}", host.clock.get()));
            },
            goes_on,
        };
        let outcome = run.all(steps);
        assert!(!home.path().join("children").exists());
        (outcome, said.into_inner())
    }

    fn failed(outcome: Result<Outcome, String>) -> Vec<String> {
        match outcome {
            Ok(Outcome::Failed(failures)) => failures.into_iter().map(|one| one.step).collect(),
            other => panic!("no failure: {other:?}"),
        }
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
        assert_eq!(outcome, Ok(Outcome::Passed));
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
        assert_eq!(failed(outcome), ["cheap", "middle"]);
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
        let lasting = vec![("one", 60), ("two", 60)];
        let during = || "one, two".to_owned();

        let host = FakeHost::default();
        host.lasting.replace(lasting.clone());
        host.memory.replace(vec![1, 2048]);
        let (outcome, _) = run(&host, &steps, &|_| true);
        let megabytes = 2;
        let during_both = during();
        assert_eq!(
            outcome,
            Ok(Outcome::Memory {
                megabytes,
                during: during_both
            })
        );
        assert_eq!(host.signalled(), [100, 101]);

        let host = FakeHost::default();
        host.lasting.replace(lasting);
        let (outcome, _) = run(&host, &steps, &|_| false);
        assert_eq!(outcome, Ok(Outcome::Cancelled { during: during() }));
        assert_eq!(host.signalled(), [100, 101]);

        let host = FakeHost::default();
        host.lasting.replace(vec![("one", 60)]);
        host.answers(|_| Some((Some(1), String::new())));
        host.memory.replace(vec![1, 1, 1, 2048]);
        let (outcome, _) = run(&host, &steps, &|_| true);
        assert_eq!(failed(outcome), ["two"]);
        assert_eq!(host.signalled(), [100]);
    }

    #[test]
    fn a_step_that_can_never_start_is_no_pass() {
        let steps = [step("one", &["none"])];
        let (outcome, _) = run(&FakeHost::default(), &steps, &|_| true);
        let why = outcome.expect_err("it never ran");
        assert!(why.starts_with("one needs none"), "{why}");
    }

    #[test]
    fn a_machine_that_shows_no_processes_ends_the_run() {
        let host = FakeHost::default();
        host.blind.set(true);
        let home = tempfile::tempdir().expect("home");
        let run = Run {
            host: &host,
            directory: home.path(),
            logs: home.path().to_owned(),
            memory_limit_kib: 9,
            say: &|_| {},
            goes_on: &|_| true,
        };
        host.lasting.replace(vec![("one", 60)]);
        assert_eq!(run.all(&[step("one", &[])]), Err("ps failed".to_owned()));
        assert_eq!(host.signalled(), [100]);
    }

    /// It needs real programs: only they show that a stopped step leaves
    /// nothing, and that the others go on.
    #[test]
    fn a_failed_step_ends_the_dearer_one_with_all_it_started_and_no_cheaper_one() {
        let _alone = starts();
        let home = tempfile::tempdir().expect("home");
        let host = Machine {
            own_groups: true,
            answer_within: Duration::from_secs(60),
        };
        let shell = |name, script| Step::new(name, home.path(), &["sh", "-ec", script]);
        // Each waits for the one after it, so `dear` has started its own program
        // when `fails` ends, and `cheap` ends after both.
        let steps = [
            shell(
                "cheap",
                "while [ ! -e failed ]; do sleep 0.05; done; sleep 1; touch passed",
            ),
            shell(
                "fails",
                "while [ ! -s dear ]; do sleep 0.05; done; touch failed; exit 1",
            ),
            shell("dear", "sleep 60 & echo $! > dear; wait"),
        ];
        let run = Run {
            host: &host,
            directory: home.path(),
            logs: home.path().to_owned(),
            memory_limit_kib: u64::MAX,
            say: &|_| {},
            goes_on: &|_| true,
        };
        let outcome = run.all(&steps);
        assert_eq!(failed(outcome), ["fails"]);
        assert!(home.path().join("passed").exists(), "`cheap` was stopped");
        let nested = fs::read_to_string(home.path().join("dear")).expect("a pid");
        let nested: u32 = nested.trim().parse().expect("a pid");
        let processes = host.processes().expect("processes");
        assert!(processes.iter().all(|process| process.pid != nested));
    }
}
