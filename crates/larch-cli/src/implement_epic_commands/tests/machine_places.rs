//! Several runs of a user on one machine (#10674): together they work on no more
//! child issues than the total, and each closes its epic.
#[cfg(test)]
mod machine_places_tests {
    use super::super::{
        left_jobs::left_jobs_tests::{leave, processes},
        names,
        recovering::recovering_tests::Says,
        session_command::session_command_tests::Host,
        whole_epic::whole_epic_tests::{Plot, Whole},
    };
    use crate::implement_epic_commands::{
        binding::Pace,
        bindings::set_test_processes,
        programs::set_test_programs,
        session_requests::RED_AT_START,
        step_places::{at_work, set_test_places},
    };
    use crate::issue_places::Register;
    use larch_core::{
        implement_epic::{
            forge::ForgeKind,
            table::{StepKind, StepState},
        },
        issue_places::{Asker, Work},
    };
    use larch_test_support::{FakeProcesses, OnTerm};
    use std::{
        cell::Cell,
        fs,
        path::{Path, PathBuf},
        rc::Rc,
        sync::Arc,
    };

    /// The machine that the runs of a test share.
    struct Machine {
        root: tempfile::TempDir,
        processes: Arc<FakeProcesses>,
        clock: Rc<Cell<i64>>,
    }

    impl Machine {
        fn new() -> Self {
            let root = tempfile::tempdir().expect("a directory");
            set_test_places(Some(root.path().join("places")));
            Self {
                root,
                processes: processes(),
                // In the past, since an agent's answer waits for its request's time.
                clock: Rc::new(Cell::new(Host::now() - 1_000)),
            }
        }

        fn registry(&self) -> PathBuf {
            self.root.path().join("registry")
        }

        /// `host` runs here, in the process that is returned.
        fn has(&self, host: &mut Host) -> i32 {
            set_test_processes(Some(self.processes.clone()));
            let registry = self.registry().display().to_string();
            host.env
                .insert("LARCH_BGJOB_REGISTRY_ROOT".to_owned(), registry);
            self.processes.start(Path::new("/"), OnTerm::Ends)
        }

        /// A run with `steps`, past its first checkpoint, where the total is `total`.
        fn run(&self, kind: ForgeKind, steps: &[&str], total: usize) -> Run {
            let steps: Vec<_> = steps.iter().map(|step| (*step, "")).collect();
            let mut host = Host::new(kind, &steps);
            host.settings.total = total;
            let pid = self.has(&mut host);
            host.here(pid);
            Run {
                host: host.begun(),
                pid,
                clock: self.clock.clone(),
            }
        }
    }

    impl Drop for Machine {
        fn drop(&mut self) {
            set_test_places(None);
        }
    }

    struct Run {
        host: Host,
        pid: i32,
        clock: Rc<Cell<i64>>,
    }

    impl Run {
        /// The lines of its next action.
        fn lines(&self) -> Vec<String> {
            self.host.here(self.pid);
            self.call(&[])
        }

        /// Each call comes after the waits of all calls before it, whatever the machine's
        /// clock says.
        fn call(&self, words: &[&str]) -> Vec<String> {
            self.clock.set(self.clock.get() + 11);
            let done = self.host.call_at(&Pace::fake(self.clock.get()), words);
            let lines = done.expect("session").lines;
            println!("{}", lines.join("\n"));
            lines
        }

        /// Start each step it asks for: their names, and the lines after them.
        fn starts(&self) -> (Vec<String>, Vec<String>) {
            let (mut started, mut lines) = (Vec::new(), self.lines());
            while let Some(name) = lines[0].strip_prefix("action start ") {
                let (name, step) = (name.to_owned(), name.trim_end_matches(".1").to_owned());
                let id = format!("id-{step}");
                self.host.agent(&id, &format!("{step} own"), Says::Working);
                lines = self.call(&["--started", &name, "--agent", &id]);
                started.push(step);
            }
            (started, lines)
        }

        /// The step is over, its agent too.
        fn ends(&self, step: &str) {
            self.host.here(self.pid);
            self.host
                .agent(&format!("id-{step}"), &format!("{step} own"), Says::Ended);
            self.host.hand_back_read(step);
            self.host.finish(step);
        }
    }

    fn told(lines: &[String]) -> Vec<&String> {
        let notes = lines.iter();
        notes
            .filter(|it| it.contains("child issues at once"))
            .collect()
    }

    /// Two runs, and a third one that starts while the two have every place.
    fn a_total_of_two(kind: ForgeKind) {
        let machine = Machine::new();
        let mut runs = vec![
            machine.run(kind, &["a", "b", "c", "d"], 2),
            machine.run(kind, &["e", "f", "g"], 2),
        ];
        let mut at_work: Vec<(usize, String)> = Vec::new();
        let (mut begun, mut had) = (Vec::new(), 0);
        while begun.len() < 9 || !at_work.is_empty() {
            for (at, run) in runs.iter().enumerate() {
                let (started, lines) = run.starts();
                begun.extend(started.iter().cloned());
                at_work.extend(started.into_iter().map(|step| (at, step)));
                assert!(at_work.len() <= 2, "{at_work:?}");
                had = had.max(at_work.len());
                if begun.len() < 9 {
                    assert!(!lines[0].contains("blocked"), "{lines:?}");
                }
            }
            if runs.len() == 2 {
                runs.push(machine.run(kind, &["h", "i"], 2));
                continue;
            }
            assert!(!at_work.is_empty(), "a standstill after {begun:?}");
            let (at, step) = at_work.remove(0);
            runs[at].ends(&step);
        }
        assert_eq!(had, 2);
        // The runs took turns: the last one to come had a place before the first run
        // had begun all of its steps.
        let place = |step: &str| begun.iter().position(|it| it == step);
        assert!(place("h") < place("d"), "{begun:?}");
        begun.sort();
        assert_eq!(begun.concat(), "abcdefghi");
    }

    #[test]
    fn runs_together_never_pass_the_total_on_github() {
        a_total_of_two(ForgeKind::GitHub);
    }

    #[test]
    fn runs_together_never_pass_the_total_on_gitlab() {
        a_total_of_two(ForgeKind::GitLab);
    }

    #[test]
    fn a_step_without_a_place_is_told_of_once_and_starts_by_itself() {
        let machine = Machine::new();
        let first = machine.run(ForgeKind::GitHub, &["a"], 1);
        let second = machine.run(ForgeKind::GitHub, &["b", "c"], 1);
        assert_eq!(first.starts().0, ["a"]);
        let lines = second.lines();
        assert_eq!(lines[0], "action wait -");
        assert!(lines[1].starts_with("why the machine has no free place"));
        let note = "note all runs on this machine together work on at most 1 child issues at once: b, c starts by itself once a place is free";
        assert_eq!(told(&lines), [note]);
        let lines = second.lines();
        assert_eq!(lines[0], "action wait -");
        assert_eq!(told(&lines), Vec::<&String>::new());
        first.ends("a");
        // The run gives the place back with its next action, of whatever kind.
        first.lines();
        assert_eq!(second.starts().0, ["b"]);
    }

    /// A run that breaks off, its step at work in an agent, or in a job.
    #[test]
    fn a_broken_run_gives_its_places_back_once_nothing_works_there() {
        let machine = Machine::new();
        let first = machine.run(ForgeKind::GitHub, &["a"], 1);
        let second = machine.run(ForgeKind::GitHub, &["b"], 1);
        assert_eq!(first.starts().0, ["a"]);
        assert_eq!(second.lines()[0], "action wait -");
        let job = leave(&first.host.step_dir("a"), &machine.registry(), "advance-1");
        machine.processes.end(first.pid);
        let lines = second.lines();
        assert_eq!(lines[0], "action wait -");
        let why = "keeps its place: its job advance-1 may still run";
        assert!(lines.iter().any(|it| it.ends_with(why)), "{lines:?}");
        drop(job);
        assert_eq!(second.lines()[0], "action start b.1");
    }

    /// The session after a broken one breaks off too, and a job of the first goes on.
    #[test]
    fn a_job_of_an_earlier_session_keeps_the_place_of_its_step() {
        let machine = Machine::new();
        let mut first = machine.run(ForgeKind::GitHub, &["a"], 1);
        let second = machine.run(ForgeKind::GitHub, &["b"], 1);
        assert_eq!(first.starts().0, ["a"]);
        let job = leave(&first.host.step_dir("a"), &machine.registry(), "advance-1");
        first.host.broken_off_quietly(2);
        first.host.read_on();
        first.lines();
        assert_eq!(second.lines()[0], "action wait -");
        machine.processes.end(first.pid);
        let lines = second.lines();
        assert_eq!(lines[0], "action wait -");
        let why = "keeps its place: its job advance-1 may still run";
        assert!(lines.iter().any(|it| it.ends_with(why)), "{lines:?}");
        drop(job);
        assert_eq!(second.lines()[0], "action start b.1");
    }

    /// The agent of a broken session goes on in the process of that one, and the session
    /// after it breaks off too.
    #[test]
    fn an_agent_of_an_earlier_session_keeps_the_place_of_its_step() {
        let machine = Machine::new();
        let mut first = machine.run(ForgeKind::GitHub, &["a"], 1);
        let second = machine.run(ForgeKind::GitHub, &["b"], 1);
        assert_eq!(first.starts().0, ["a"]);
        first.host.broken_off_quietly(2);
        let before = first.pid;
        first.pid = machine.processes.start(Path::new("/"), OnTerm::Ends);
        first.host.here(first.pid);
        first.host.read_on();
        first.lines();
        machine.processes.end(first.pid);
        assert_eq!(second.lines()[0], "action wait -");
        machine.processes.end(before);
        assert_eq!(second.lines()[0], "action start b.1");
    }

    /// Starts alone wait for the repair of their project.
    #[test]
    fn the_checks_of_a_step_go_on_beside_a_repair_of_its_project() {
        let kind = ForgeKind::GitHub;
        let machine = Machine::new();
        let mut run = machine.run(kind, &["a"], 1);
        let app = names(kind).app;
        assert_eq!(run.starts().0, ["a"]);
        run.host.leaves_its_check(kind, "a");
        // The next session has no request of the step that keeps its place.
        run.host.broken_off_quietly(2);
        machine.processes.end(run.pid);
        run.pid = machine.processes.start(Path::new("/"), OnTerm::Ends);
        run.host.here(run.pid);
        run.host.read_on();
        // Red since the run's first look: that repair holds its project's starts back.
        let red = format!("{}\n", app.to_ascii_lowercase());
        run.host.run.write(RED_AT_START, &red).expect("the record");
        *run.host.first.borrow_mut() = vec![format!("red-main {app} mine 90")];
        assert_eq!(run.lines()[0], "action start @red-main.1");
        assert_eq!(run.host.jobs(), ["a:advance-1"]);
    }

    /// A chore has no request, and stays to do until its job is over.
    #[test]
    fn a_chore_at_work_has_a_place() {
        let machine = Machine::new();
        let run = machine.run(ForgeKind::GitHub, &["a", "b"], 1);
        run.host.row("a", |step| step.kind = StepKind::Chore);
        for _ in 0..3 {
            assert_eq!(run.lines()[0], "action wait -");
        }
        assert_eq!(run.host.jobs(), ["a:chore-1"]);
        run.host.end_job("a:chore-1", 0);
        run.host.finish("a");
        assert_eq!(run.lines()[0], "action start b.1");
    }

    /// Dropping a step ends no job.
    #[test]
    fn a_job_of_a_dropped_step_keeps_its_place() {
        let machine = Machine::new();
        let first = machine.run(ForgeKind::GitHub, &["a"], 1);
        let second = machine.run(ForgeKind::GitHub, &["b"], 1);
        assert_eq!(first.starts().0, ["a"]);
        let job = leave(&first.host.step_dir("a"), &machine.registry(), "build-1");
        first.ends("a");
        first.host.row("a", |step| step.state = StepState::Dropped);
        first.lines();
        assert_eq!(second.lines()[0], "action wait -");
        drop(job);
        first.lines();
        assert_eq!(second.lines()[0], "action start b.1");
    }

    /// What nobody can tell counts for the step that was under way alone, and for a
    /// repair of some project.
    #[test]
    fn unread_work_counts_where_work_began() {
        let machine = Machine::new();
        let run = machine.run(ForgeKind::GitHub, &["a", "b"], 1);
        run.host.row("a", |step| step.state = StepState::Doing);
        let of_both = |is_known| {
            let left = ["a", "b"].map(|step| (step.to_owned(), is_known)).into();
            let table = run.host.run.table().expect("table");
            let all = at_work(&run.host.run, &table, &left, &[]).expect("the work");
            all.into_iter().map(|work| work.name).collect::<Vec<_>>()
        };
        let counted = || of_both(false);
        assert_eq!(counted(), ["a"]);
        // An agent known to be at work counts, though the epic doesn't show its start.
        assert_eq!(of_both(true), ["a", "b"]);
        let red = run.host.run.dir.join("red-main");
        fs::create_dir_all(&red).expect("folder");
        fs::write(red.join("request-1.json"), "{").expect("a damaged request");
        assert_eq!(counted(), ["a", "@red-main:*"]);
        fs::write(machine.registry(), "no directory").expect("the registry");
        assert_eq!(counted(), ["a", "@red-main:*"]);
        run.host.row("b", |step| step.state = StepState::Dropped);
        assert_eq!(counted(), ["a", "@red-main:*"]);
    }

    /// The process of its session lives, and nothing was heard of the run for long: the
    /// agents' own records tell it, here to an asker that is no epic's run.
    #[test]
    fn an_agent_that_may_still_act_keeps_the_place_of_its_step() {
        let machine = Machine::new();
        let first = machine.run(ForgeKind::GitHub, &["a"], 1);
        assert_eq!(first.starts().0, ["a"]);
        let register = Register::new(machine.root.path().join("places"), 1);
        let asker = Asker {
            of: "another".to_owned(),
            process: None,
        };
        let work = Work {
            name: "issue".to_owned(),
            jobs: vec![machine.root.path().to_owned()],
            run: None,
            begun: false,
            left: false,
        };
        let asks = |after: i64| {
            let wants = std::slice::from_ref(&work);
            let turn = register.renew(&asker, (&[], wants), machine.clock.get() + after);
            turn.expect("a turn")
        };
        let turn = asks(0);
        assert!(
            turn.places.is_empty() && turn.kept.is_empty(),
            "{:?}",
            turn.kept
        );
        let turn = asks(1000);
        assert!(turn.places.is_empty());
        assert!(turn.kept[0].starts_with("a of "), "{:?}", turn.kept);
        first.host.agent("id-a", "a own", Says::Ended);
        first.host.agent_of(1, "s1", Says::Ended);
        let turn = asks(1000);
        assert!(turn.places.contains("issue"), "{:?}", turn.kept);
    }

    #[test]
    fn the_repair_of_a_red_default_branch_waits_for_no_place() {
        let machine = Machine::new();
        let first = machine.run(ForgeKind::GitHub, &["a"], 1);
        let second = machine.run(ForgeKind::GitHub, &["b"], 1);
        assert_eq!(first.starts().0, ["a"]);
        let app = names(ForgeKind::GitHub).app;
        *second.host.first.borrow_mut() = vec![format!("red-main {app} mine 90")];
        assert_eq!(second.lines()[0], "action start @red-main.1");
        let repair = format!("red-main {app}");
        assert_eq!(
            second.host.started("@red-main.1", "id-r", &repair),
            "wait -"
        );
        // It counts: the end of the other step leaves no place for a third run.
        first.ends("a");
        first.lines();
        let third = machine.run(ForgeKind::GitHub, &["c"], 1);
        assert_eq!(third.lines()[0], "action wait -");
        second.host.here(second.pid);
        second.host.first.borrow_mut().clear();
        second.host.agent("id-r", &repair, Says::Ended);
        // The third one waited longer, so the place is its own.
        assert_eq!(second.lines()[0], "action wait -");
        assert_eq!(third.lines()[0], "action start c.1");
    }

    /// Two epics that close with one place for both.
    fn one_place_for_two(kind: ForgeKind) {
        let machine = Machine::new();
        let app = names(kind).app;
        let whole = |steps: &[(&str, &str, &str)]| {
            let mut whole = Whole::new(kind, steps, Plot::default());
            whole.host.settings.total = 1;
            // It stops at each wait, for the other one's turn.
            let mut stopped = false;
            *whole.halts.borrow_mut() = Box::new(move |at| {
                stopped = at == "action wait -" && !stopped;
                stopped
            });
            let pid = machine.has(&mut whole.host);
            (whole, pid)
        };
        let runs = [whole(&[("s1", app, "")]), whole(&[("s1", app, "")])];
        let here = |(whole, pid): &(Whole, i32)| {
            whole.host.here(*pid);
            set_test_programs(whole.machine.clone());
        };
        let mut at: Vec<Option<Vec<String>>> = vec![None, None];
        let mut waited = 0;
        for turn in 0.. {
            assert!(turn < 100, "a standstill");
            let ended = |lines: &Option<Vec<String>>| {
                lines
                    .as_ref()
                    .is_some_and(|it| it[0] == "action end phase-done")
            };
            if at.iter().all(ended) {
                break;
            }
            let (run, lines) = (&runs[turn % 2], &mut at[turn % 2]);
            if ended(lines) {
                continue;
            }
            here(run);
            let next = lines
                .take()
                .map_or_else(|| run.0.goes(), |had| run.0.goes_on(had));
            waited += usize::from(next[1].starts_with("why the machine has no free place"));
            *lines = Some(next);
        }
        assert!(waited > 0);
        for run in &runs {
            here(run);
            run.0.finishes();
        }
    }

    #[test]
    fn a_total_of_one_closes_two_epics_on_github() {
        one_place_for_two(ForgeKind::GitHub);
    }

    #[test]
    fn a_total_of_one_closes_two_epics_on_gitlab() {
        one_place_for_two(ForgeKind::GitLab);
    }
}
