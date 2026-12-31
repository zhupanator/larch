//! A whole epic of protocol 3 (#9574), driven by the `session` command alone: a
//! scripted host starts its agents, and the calls of the review are played.
#[cfg(test)]
mod phase_order_tests {
    use super::super::{
        epic_check::epic_check_tests::Reviewed,
        recovering::recovering_tests::Says,
        session_command::session_command_tests::{Host, verb},
    };
    use crate::implement_epic_commands::{
        GrandTurnArgs, Run, binding::Pace, closing::reviewed, epic_driver::turn_at,
        epic_resolution::folder, programs::set_test_programs, progress,
    };
    use crate::review_engine_commands::records::LEDGER;
    use larch_core::implement_epic::{
        closing,
        forge::ForgeKind,
        grand_driver::cycle_of,
        phases::Phase,
        requests::Request,
        table::{Step, StepKind},
    };
    use larch_test_support::RecordedGit;
    use std::{
        cell::{Cell, RefCell},
        fs,
        rc::Rc,
        sync::Arc,
    };

    type Plays = Rc<dyn Fn(&[String])>;

    struct Whole {
        host: Host,
        review: Rc<RefCell<Reviewed>>,
        /// The phase whose first job stays under way.
        halts: Rc<Cell<Option<Phase>>>,
        /// Does what a job of these words would.
        plays: Plays,
        /// The words of the job that halted.
        halted: Rc<RefCell<Vec<String>>>,
        /// The number of the PR that lands next.
        next: Cell<u32>,
        /// The actions given, but for waits.
        acts: RefCell<Vec<String>>,
    }

    impl Whole {
        /// An epic whose one child landed. The next `finds` rounds find something.
        fn new(finds: u8) -> Self {
            let review = Reviewed::landed(ForgeKind::GitHub);
            set_test_programs(Arc::new(RecordedGit::new("phase_order")));
            Host::plugin(&review.epic.looped);
            let run = review.epic.run.clone();
            run.write("owner-mode", "wakes\t-\n").expect("mode");
            let mut host = Host::over(review.epic.looped.clone(), run);
            host.agent_of(1, "s1", Says::Working);
            let review = Rc::new(RefCell::new(review));
            let left = Cell::new(finds);
            let own = review.clone();
            let plays: Plays = Rc::new(move |words| played(&own, &left, words));
            let halts = Rc::new(Cell::new(None));
            let halted = Rc::new(RefCell::default());
            let (of, stop, kept, play) =
                (review.clone(), halts.clone(), halted.clone(), plays.clone());
            host.plays = Some(Box::new(move |words| {
                if stop.get() == Some(phase_of(&of.borrow().epic.run)) {
                    kept.replace(words.to_vec());
                    return None;
                }
                play(words);
                Some(0)
            }));
            Self {
                host,
                review,
                halts,
                plays,
                halted,
                next: Cell::new(20),
                acts: RefCell::default(),
            }
        }

        fn phase(&self) -> Phase {
            phase_of(&self.host.run)
        }

        /// Go on until the first job of `phase` is under way: its name. The closing
        /// has none, and asks for `finish`.
        fn halts_in(&self, phase: Phase) -> Option<String> {
            self.halts.set(Some(phase));
            let lines = self.goes();
            assert_eq!(self.phase(), phase);
            self.halts.set(None);
            let halted = lines[0] == "action wait -";
            assert_eq!(halted, phase != Phase::Closing, "{phase:?} {lines:?}");
            self.host.jobs().pop().filter(|_| halted)
        }

        /// Do what the command asks for until the session ends or halts: the lines
        /// of the last action.
        fn goes(&self) -> Vec<String> {
            let mut given = None;
            for _ in 0..80 {
                let lines = given.take().unwrap_or_else(|| self.host.call(&[]));
                let act = lines[0].strip_prefix("action ").expect("an action");
                if act.starts_with("end ") || self.halts.get() == Some(self.phase()) {
                    return lines;
                }
                let (kind, name) = act.split_once(' ').expect("a name");
                if kind != "wait" {
                    self.acts.borrow_mut().push(act.to_owned());
                }
                match kind {
                    "start" | "wake" => given = self.agent(name, &lines),
                    "record" => {
                        verb(&["checkpoint", "--run", &self.host.dir()]).expect("checkpoint");
                    }
                    "judge" if name.starts_with('@') => {}
                    "wait" => {}
                    _ => panic!("{lines:?}"),
                }
            }
            panic!("it never ends: {:?}", self.acts.borrow());
        }

        /// The agent of the request `name` does its work. What the command gave
        /// meanwhile, if that begins another.
        fn agent(&self, name: &str, lines: &[String]) -> Option<Vec<String>> {
            let (key, _) = Request::named(name).expect("a request");
            let said = lines.iter().find_map(|it| it.strip_prefix("description "));
            let said = said.map_or_else(|| format!("{key} own"), str::to_owned);
            let id = format!("id-{}", key.trim_start_matches('@'));
            self.host.agent(&id, &said, Says::Working);
            let given = self.host.call(&["--started", name, "--agent", &id]);
            let begins = ["action start ", "action wake "];
            let begins = begins.iter().any(|it| given[0].starts_with(it));
            let given = begins.then_some(given);
            if let Some(cycle) = cycle_of(key) {
                self.review.borrow().answered(cycle, |question, answer| {
                    let file = self.host.run.dir.join("my-answer");
                    fs::write(&file, answer).expect("answer");
                    let args = GrandTurnArgs {
                        run: self.host.run.dir.clone(),
                        step: key.to_owned(),
                        attempt: 1,
                        answer: Some(question.to_owned()),
                        file: Some(file),
                    };
                    let pace = Pace::fake(Host::now());
                    turn_at(&args, &pace, &self.host.settings).expect("taken");
                });
                self.host.agent(&id, &said, Says::Ended);
                return given;
            }
            let number = self.next.replace(self.next.get() + 1);
            let text = format!("one\n{number}\n");
            self.review.borrow().lands(key, number, &text);
            // The scripted driver judges only listed criteria: a repair's issue has none.
            let mut state = self.host.looped.world.forge.state();
            for issue in state.issues.values_mut() {
                let listed = "\n1. It is repaired.\n\nWhat shows a real repair:";
                issue.body = issue.body.replace("What shows a real repair:", listed);
            }
            drop(state);
            self.host.finish(key);
            self.host.agent(&id, &said, Says::Ended);
            self.host.hand_back_read(key);
            given
        }

        /// Add an ordinary child to the epic.
        fn child(&self, name: &str, number: u32) {
            let issue = format!("a/app#{number}");
            let forge = &self.host.looped.world.forge;
            let body = "A leaf.\n\n## Acceptance\n\n1. All of it.\n";
            forge.add_issue(&issue, name, body);
            let epic = self.host.looped.epic.to_owned();
            let mut state = forge.state();
            state.issues.get_mut(&issue).expect("child").parent = Some(epic);
            drop(state);
            let mut table = self.host.run.table().expect("table");
            let mut step = Step::new(name, StepKind::Issue, Some(&issue));
            step.decided_alone = Some(0);
            table.steps.push(step);
            self.host.run.save_table(&table).expect("table");
        }

        fn jobs(&self) -> Vec<String> {
            let jobs = self.host.jobs().into_iter();
            jobs.filter_map(|it| Some(it.split_once(':')?.1.to_owned()))
                .collect()
        }
    }

    fn phase_of(run: &Run) -> Phase {
        let now = progress::of_run(run).expect("read");
        now.expect("one").position.phase
    }

    /// What the job `words` does, with the review's calls played.
    fn played(review: &RefCell<Reviewed>, finds: &Cell<u8>, words: &[String]) {
        let review = review.borrow();
        match words[2].as_str() {
            "epic-snapshot" => {
                let lines = review
                    .epic
                    .verb(&format!("epic-snapshot --cycle {}", words[6]));
                lines.expect("a snapshot");
            }
            "grand-review" => {
                let left = finds.get();
                let lines = review.review(left > 0);
                if left > 0 && lines.contains(&"done".to_owned()) {
                    finds.set(left - 1);
                }
            }
            "grand-check" => {
                review.check().expect("a check");
            }
            "grand-resolve" => {
                review.epic.verb("grand-resolve").expect("a resolution");
            }
            other => panic!("{other}"),
        }
    }

    /// Acceptance 1: with nothing to find the epic is over after one round. Only the
    /// driver is woken, for the map.
    #[test]
    fn an_epic_with_nothing_to_find_closes_after_one_round() {
        let whole = Whole::new(0);
        let lines = whole.goes();
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        assert_eq!(whole.phase(), Phase::Closing);
        assert_eq!(
            whole.jobs(),
            [
                "epic-snapshot-1",
                "grand-review-1",
                "grand-review-2",
                "grand-resolve-1"
            ]
        );
        assert_eq!(
            *whole.acts.borrow(),
            ["record checkpoint", "start @cycle-1.1"]
        );
    }

    /// Acceptance 1: one with findings goes through every phase.
    #[test]
    fn an_epic_with_a_finding_goes_through_every_phase() {
        let whole = Whole::new(1);
        let lines = whole.goes();
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        assert_eq!(whole.phase(), Phase::Closing);
        // One child repairs the finding, and the second cycle asks only for the map.
        let repairs = |act: &&String| act.starts_with("start b");
        let acts = whole.acts.borrow().clone();
        assert_eq!(acts.iter().filter(repairs).count(), 1, "{acts:?}");
        assert_eq!(acts.last().expect("one"), "start @cycle-2.1");
        let run = &whole.host.run;
        run.write("said.md", "All of it works.\n").expect("text");
        let file = run.dir.join("said.md").display().to_string();
        let finish = || verb(&["finish", "--run", &whole.host.dir(), "--file", &file]);
        // Without the record of the resolution the epic stays open.
        let kept = folder(run).join(LEDGER);
        let text = fs::read_to_string(&kept).expect("the resolution");
        fs::remove_file(&kept).expect("removed");
        let done = finish().expect("an answer");
        assert_eq!(done.code, 1);
        assert_eq!(
            done.lines,
            ["missing resolution: nothing says that all was looked at"]
        );
        fs::write(&kept, text).expect("back");
        let done = finish().expect("an answer");
        assert_eq!(done.code, 0, "{:?}", done.lines);
        let epic = whole.host.looped.epic;
        assert!(!whole.host.looped.world.forge.state().issues[epic].open);
    }

    /// Acceptance 5: a run that may start nothing new leaves the review where it is.
    #[test]
    fn a_stop_leaves_the_review_to_the_next_session() {
        let whole = Whole::new(0);
        let job = whole.halts_in(Phase::GrandReview).expect("a job");
        let tripped = "tripped a 200.00 100.00\n";
        whole.host.run.write("tripped", tripped).expect("stop");
        (whole.plays)(&whole.halted.take());
        whole.host.end_job(&job, 0);
        assert_eq!(whole.goes()[0], "action end tripwire");
        assert_eq!((whole.phase(), whole.jobs().len()), (Phase::GrandReview, 1));
    }

    /// What `finish` would still miss of the review.
    fn missing(whole: &Whole) -> Vec<String> {
        let run = &whole.host.run;
        let at = progress::of_run(run).expect("read").expect("one").position;
        closing::missing(at, Ok(&reviewed(run).expect("the evidence")))
    }

    /// Acceptance 3: a child that is added in `phase` lands, and is reviewed before the
    /// epic can be closed.
    fn a_child_may_come_in(phase: Phase) {
        let whole = Whole::new(u8::from(phase == Phase::Repairs));
        let job = whole.halts_in(phase);
        whole.child("extra", 90);
        if let Some(job) = job {
            (whole.plays)(&whole.halted.take());
            whole.host.end_job(&job, 0);
        }
        let lines = whole.goes();
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        assert!(whole.acts.borrow().contains(&"start extra.1".to_owned()));
        assert_eq!(whole.phase(), Phase::Closing);
        assert_eq!(missing(&whole), Vec::<String>::new());
    }

    #[test]
    fn a_child_may_come_in_the_final_review() {
        a_child_may_come_in(Phase::GrandReview);
    }

    #[test]
    fn a_child_may_come_among_the_repairs() {
        a_child_may_come_in(Phase::Repairs);
    }

    #[test]
    fn a_child_may_come_in_the_resolution() {
        a_child_may_come_in(Phase::Resolution);
    }

    #[test]
    fn a_child_may_come_in_the_closing() {
        a_child_may_come_in(Phase::Closing);
    }

    /// Acceptance 5: a session that breaks off in `phase` leaves the rest to the next
    /// one, which makes only the job again that was under way.
    fn a_new_session_goes_on_in(phase: Phase, jobs: usize) {
        let mut whole = Whole::new(u8::from(phase == Phase::Repairs));
        let job = whole.halts_in(phase);
        let again = usize::from(job.is_some());
        if let Some(job) = job {
            whole.host.lose_job(&job);
        }
        whole.host.broken_off_quietly(2);
        whole.review.borrow_mut().epic.run = whole.host.run.clone();
        whole.host.read_on();
        assert_eq!(whole.phase(), phase);
        let lines = whole.goes();
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        assert_eq!(whole.jobs().len(), jobs + again, "{:?}", whole.jobs());
        assert_eq!(missing(&whole), Vec::<String>::new());
    }

    #[test]
    fn a_new_session_goes_on_in_the_final_review() {
        a_new_session_goes_on_in(Phase::GrandReview, 4);
    }

    #[test]
    fn a_new_session_goes_on_among_the_repairs() {
        a_new_session_goes_on_in(Phase::Repairs, 13);
    }

    #[test]
    fn a_new_session_goes_on_in_the_resolution() {
        a_new_session_goes_on_in(Phase::Resolution, 4);
    }

    #[test]
    fn a_new_session_goes_on_in_the_closing() {
        a_new_session_goes_on_in(Phase::Closing, 4);
    }
}
