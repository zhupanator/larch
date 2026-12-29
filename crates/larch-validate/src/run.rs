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
    /// A program could not be started or looked after.
    Trouble(String),
}

/// How a run went. It is a pass only if all is empty.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Every failure that was found, in the order of the list. They are true
    /// whatever ended the search for more.
    pub failures: Vec<Failure>,
    pub end: Option<End>,
    /// What could not be stopped. It may still run, so nothing may start.
    pub left: Option<String>,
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

pub fn fseventsd(processes: &[Process]) -> impl Iterator<Item = &Process> {
    processes
        .iter()
        .filter(|process| process.program.rsplit('/').next() == Some("fseventsd"))
}

pub fn memory_kib(processes: &[Process]) -> u64 {
    fseventsd(processes).map(|process| process.rss_kib).sum()
}

impl Run<'_> {
    /// Run the steps to their end. Nothing that they started runs after it.
    pub fn all(&self, steps: &[Step]) -> Report {
        let mut active = Vec::new();
        let mut failures = BTreeMap::new();
        let ended = self.go(steps, &mut active, &mut failures);
        // What has ended by itself has its own result, whatever ended the run.
        let taken = self.take_ended(&mut active, &mut BTreeSet::new(), &mut failures);
        // Each is tried, whatever comes of the others.
        let stopped = [
            taken,
            self.stop(active),
            children::stop(self.host, self.directory),
        ];
        let left: Vec<String> = stopped.into_iter().filter_map(Result::err).collect();
        Report {
            failures: failures.into_values().collect(),
            end: ended.unwrap_or_else(|why| Some(End::Trouble(why))),
            left: (!left.is_empty()).then(|| left.join("; ")),
        }
    }

    fn go(
        &self,
        steps: &[Step],
        active: &mut Vec<Active>,
        failures: &mut BTreeMap<usize, Failure>,
    ) -> Result<Option<End>, String> {
        let mut waiting: Vec<usize> = (0..steps.len()).collect();
        let mut passed = BTreeSet::new();
        let mut looked = 0;
        loop {
            // What comes after a failure is not started any more.
            let last = failures.keys().next().copied().unwrap_or(steps.len());
            let (ready, rest): (Vec<_>, Vec<_>) = waiting.into_iter().partition(|place| {
                *place < last && steps[*place].needs.iter().all(|name| passed.contains(name))
            });
            waiting = rest;
            for place in ready {
                active.push(self.start(place, &steps[place])?);
                // Each is on record at once, for whoever comes after a dead run.
                looked = self.host.now();
                if let Some(end) = self.look(active)? {
                    return Ok(Some(end));
                }
            }
            if active.is_empty() {
                break;
            }
            // The clock can be set back.
            let now = self.host.now();
            if now < looked || now >= looked + LOOK_AT_PROCESSES_S {
                looked = self.host.now();
                if let Some(end) = self.look(active)? {
                    return Ok(Some(end));
                }
            }
            let running = active.len();
            self.take_ended(active, &mut passed, failures)?;
            if active.len() == running {
                self.host.sleep(POLL);
            } else if let Some((first, failure)) = failures.first_key_value() {
                let after = active.extract_if(.., |one| one.place > *first).collect();
                self.stop_after(after, &failure.step)?;
            }
        }
        if let Some(place) = waiting.first()
            && failures.is_empty()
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
    /// `failures`. Trouble with one hides no other.
    fn take_ended(
        &self,
        active: &mut Vec<Active>,
        passed: &mut BTreeSet<String>,
        failures: &mut BTreeMap<usize, Failure>,
    ) -> Result<(), String> {
        let mut wrong = Vec::new();
        let mut at = 0;
        while at < active.len() {
            let ended = active[at].program.ended().unwrap_or_else(|why| {
                wrong.push(why);
                None
            });
            let Some(ended) = ended else {
                at += 1;
                continue;
            };
            let one = active.remove(at);
            let root = (one.program.pid(), true);
            let seconds = self.host.now().saturating_sub(one.began);
            let rest = if active.is_empty() {
                String::new()
            } else {
                format!("; running: {}", names(active))
            };
            match ended {
                Ended::Passed => {
                    (self.say)(&format!("{} passed in {seconds} s{rest}", one.name));
                    passed.insert(one.name.clone());
                }
                Ended::Failed(code) => {
                    (self.say)(&format!(
                        "{} failed after {seconds} s, see {}",
                        one.name,
                        one.log.display()
                    ));
                    let failure = Failure {
                        step: one.name.clone(),
                        code,
                        log: one.log,
                    };
                    failures.insert(one.place, failure);
                }
            }
            // What a step leaves running would disturb the others.
            match children::stop_seen(self.host, self.directory, &[root], one.seen) {
                Ok(true) => {}
                Ok(false) => wrong.push(format!("programs that {} left still run", one.name)),
                Err(why) => wrong.push(why),
            }
        }
        if wrong.is_empty() {
            Ok(())
        } else {
            Err(wrong.join("; "))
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
    ) -> (Report, Vec<String>) {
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

    #[test]
    fn a_step_that_can_never_start_is_no_pass() {
        let steps = [step("one", &["none"])];
        let (outcome, _) = run(&FakeHost::default(), &steps, &|_| true);
        let Some(End::Trouble(why)) = outcome.end else {
            panic!("it never ran");
        };
        assert!(why.starts_with("one needs none"), "{why}");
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
            say: &|_| {},
            goes_on,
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
