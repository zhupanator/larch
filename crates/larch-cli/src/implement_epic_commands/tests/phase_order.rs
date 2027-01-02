//! A whole epic of protocol 3 (#9574), driven by the `session` command alone: a
//! scripted host starts its agents, and the calls of the review are played.
#[cfg(test)]
mod phase_order_tests {
    use super::super::{
        epic_check::epic_check_tests::Reviewed,
        filing::filing_tests::round,
        names,
        phases::phases_tests::turned_back,
        recovering::recovering_tests::Says,
        session_command::session_command_tests::{Host, verb},
    };
    use crate::implement_epic_commands::{
        GrandTurnArgs, Run,
        binding::Pace,
        bindings::runs,
        closing::reviewed,
        epic_check,
        epic_driver::{self, turn_at},
        epic_resolution::folder,
        programs::set_test_programs,
        progress,
    };
    use crate::implement_epic_commands::{
        closing::kept_private, epic_snapshot, finding::judged::of_epic::withheld,
    };
    use crate::review_engine_commands::{
        grand_tests::review_engine_grand_tests::verdict, records::LEDGER,
    };
    use larch_core::implement_epic::{
        blocks, closing,
        forge::ForgeKind,
        going_on::Action,
        grand_driver::{Standing, cycle_of},
        phases::Phase,
        requests::Request,
        table::{MovedRow, Step, StepKind},
    };
    use larch_core::review_engine::{
        call::{CallId, Duty},
        conversation::Launched,
        record::write,
        subject::{Assignment, Party, Place, Unit},
        verdict::Side,
    };
    use larch_test_support::RecordedGit;
    use std::{
        cell::{Cell, RefCell},
        collections::BTreeSet,
        fs,
        rc::Rc,
        sync::Arc,
    };

    type Plays = Rc<dyn Fn(&[String])>;

    struct Whole {
        host: Host,
        review: Rc<RefCell<Reviewed>>,
        /// The phase whose first job stays under way.
        halts: Rc<Cell<Option<(Phase, u8)>>>,
        /// Does what a job of these words would.
        plays: Plays,
        /// The words of the job that halted.
        halted: Rc<RefCell<Vec<String>>>,
        /// The number of the PR that lands next.
        next: Cell<u32>,
        /// The actions given, but for waits.
        acts: RefCell<Vec<String>>,
        /// Whether the session answers what a step's older defect waits for.
        settles: Cell<bool>,
    }

    impl Whole {
        /// An epic whose one child landed. The next `finds` rounds find something.
        fn new(finds: u8) -> Self {
            Self::on(ForgeKind::GitHub, finds)
        }

        /// [`Self::new`] on a forge of `kind`.
        fn on(kind: ForgeKind, finds: u8) -> Self {
            let review = Reviewed::landed(kind);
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
                if is_there(stop.get(), &of.borrow().epic.run) {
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
                settles: Cell::new(true),
            }
        }

        fn phase(&self) -> Phase {
            phase_of(&self.host.run)
        }

        /// Go on until the first job of `phase` is under way: its name. The closing
        /// has none, and asks for `finish`.
        fn halts_in(&self, phase: Phase) -> Option<String> {
            self.halts_at(phase, 1)
        }

        /// [`Self::halts_in`], in the cycle `cycle` or a later one.
        fn halts_at(&self, phase: Phase, cycle: u8) -> Option<String> {
            self.halts.set(Some((phase, cycle)));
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
                let halts = is_there(self.halts.get(), &self.host.run);
                // The closing has no job that could halt.
                let halts = halts && (act == "wait -" || self.phase() == Phase::Closing);
                if halts || act.starts_with("end ") {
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
                    "judge" if name.starts_with('@') => {
                        let held = |it: &String| it.contains("--without") || it.contains("--lost");
                        if lines.iter().any(held) {
                            return lines;
                        }
                    }
                    "judge" if name == "older" => {
                        assert_eq!(
                            lines[2],
                            "line @cycle-1 maybe 1 B001 a/app#1 [EPIC] Ship it"
                        );
                        let text = "## 1 B001\nat: a/app#1\n";
                        let file = self.host.run.dir.join("my-look");
                        fs::write(&file, text).expect("answer");
                        // It is shown the claim itself, and the epic hears no title.
                        let claims = lines[3].strip_prefix("line @cycle-1 claims ");
                        let claims = fs::read_to_string(claims.expect("a file")).expect("claims");
                        assert!(claims.contains("it is lost"), "{claims}");
                        let file = file.display().to_string();
                        let answer = ["--step", "@cycle-1", "--looked", &file];
                        let dir = self.host.dir();
                        let words = ["file-older", "--run", &dir].into_iter().chain(answer);
                        verb(&words.collect::<Vec<_>>()).expect("filed");
                    }
                    "judge" if name == "s1:older" => {
                        if !self.settles.get() {
                            continue;
                        }
                        let like = (lines.iter())
                            .filter_map(|it| it.strip_prefix("line s1 maybe 1 B001 "))
                            .filter_map(|it| Some(it.split_once(' ')?.0));
                        let like = like.collect::<Vec<_>>().join(", ");
                        let file = self.host.run.dir.join("my-look");
                        // Nobody knows what its reviewers read, so it needs other words.
                        let needs = lines
                            .iter()
                            .any(|it| it.starts_with("line s1 word 1 B001: "));
                        assert!(needs, "{lines:?}");
                        let words = "title: an old stop\nfailure: it stops\nevidence: code src/a.rs:1: it stops";
                        fs::write(&file, format!("## 1 B001\nat: {like}\n{words}\n"))
                            .expect("answer");
                        let claims = lines
                            .iter()
                            .find_map(|it| it.strip_prefix("line s1 claims "));
                        let claims = fs::read_to_string(claims.expect("a file")).expect("claims");
                        assert!(claims.contains("an old stop"), "{claims}");
                        let file = file.display().to_string();
                        let of = ["--run", &self.host.dir(), "--step", "s1", "--looked", &file];
                        let done = verb(&[&["file-older"], &of[..]].concat());
                        let lines = done.expect("filed").lines;
                        assert!(!lines.iter().any(|it| it.starts_with("look ")), "{lines:?}");
                    }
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

        /// The last two lines of `next`.
        fn told_next(&self) -> Vec<String> {
            let lines = verb(&["next", "--run", &self.host.dir()])
                .expect("next")
                .lines;
            lines[lines.len() - 2..].to_vec()
        }

        fn jobs(&self) -> Vec<String> {
            let jobs = self.host.jobs().into_iter();
            jobs.filter_map(|it| Some(it.split_once(':')?.1.to_owned()))
                .collect()
        }
    }

    /// Whether the epic is in the phase of `halt`, and in its cycle or a later one.
    fn is_there(halt: Option<(Phase, u8)>, run: &Run) -> bool {
        halt.is_some_and(|(phase, cycle)| {
            let now = progress::of_run(run).expect("read").expect("one").position;
            now.phase == phase && now.cycle >= cycle
        })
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
        assert_eq!(
            whole.told_next(),
            ["phase closing cycle 1 round 1 can be closed", "done"]
        );
    }

    /// An older defect that the voices send to be filed gets its issue once, before the
    /// epic can be closed.
    #[test]
    fn an_older_defect_gets_its_issue_before_the_end() {
        let mut whole = Whole::new(1);
        whole.review.borrow_mut().judge = || verdict("B001 | file | moderate | src/a.rs:1 has it");
        whole.halts_in(Phase::Resolution);
        let forge = whole.host.looped.world.forge.clone();
        let filed = || {
            let issues = forge.state().issues.clone();
            let marked = |body: &str| body.contains("implement-epic:sorted:");
            issues.values().filter(|it| marked(&it.body)).count()
        };
        assert_eq!(filed(), 1);
        let unfiled = "missing filing of @cycle-1 1 B001: run `file-older`";
        assert!(!missing(&whole).contains(&unfiled.to_owned()));
        // The run forgets it: the epic can't be closed, and the marker finds it again.
        let rows = epic_snapshot::folder(&whole.host.run).join("filed");
        fs::remove_dir_all(&rows).expect("rows");
        assert!(missing(&whole).contains(&unfiled.to_owned()));
        let job = whole.host.jobs().pop().expect("a job");
        (whole.plays)(&whole.halted.take());
        whole.host.end_job(&job, 0);
        assert_eq!(whole.goes()[0], "action end phase-done");
        assert_eq!(missing(&whole), Vec::<String>::new());
        assert_eq!(filed(), 1);
        // One that the session's words told to be about security has no issue to get.
        assert_eq!(
            withheld(&whole.host.run).expect("read"),
            Vec::<String>::new()
        );
        let rows = fs::read_dir(&rows).expect("rows").next().expect("one");
        fs::write(rows.expect("a file").path(), "1\tB001\tprivate\n").expect("row");
        let told = withheld(&whole.host.run).expect("read");
        assert_eq!(told, ["it is lost (may be about security)"]);
        assert_eq!(missing(&whole), Vec::<String>::new());
        // Another session of the loop has these answers, and the first one's files.
        let kept = whole.host.run.dir.join("steps/s1/private-C1-R1-F9.md");
        fs::write(&kept, "").expect("a file");
        whole.host.broken_off_quietly(2);
        assert!(!kept.starts_with(&whole.host.run.dir));
        assert_eq!(missing(&whole), Vec::<String>::new());
        let private = kept_private(&whole.host.run).expect("read");
        assert_eq!(private, [kept.display().to_string()]);
    }

    /// #10618: an older defect that the review of a step found long ago, and that a later
    /// session has only the earlier run's records of, holds the epic open. Each session
    /// is asked for it until it is filed.
    fn an_unfiled_older_defect_of_a_step_holds_the_epic(kind: ForgeKind) {
        let mut whole = Whole::on(kind, 0);
        whole.halts_in(Phase::Resolution);
        let app = names(kind).app;
        let forge = whole.host.looped.world.forge.clone();
        forge.add_issue(&format!("{app}#8"), "It is slow", "See src/a.rs.");
        let claims = [
            ("src/a.rs:1", "an old stop", Side::File),
            ("src/a.rs:2", "an old security hole", Side::File),
        ];
        let unit = Unit::Child {
            step: "s1".to_owned(),
        };
        let claims = round(
            whole.host.looped.epic,
            unit,
            &[format!("{app}#11")],
            &claims,
        );
        let dir = whole.host.run.dir.join("steps/s1/review-1");
        fs::create_dir_all(&dir).expect("a round");
        fs::write(dir.join("sorted.json"), write(&claims).expect("text")).expect("claims");

        let job = whole.host.jobs().pop().expect("a job");
        whole.host.lose_job(&job);
        whole.settles.set(false);
        let finish = |whole: &Whole| {
            let run = &whole.host.run;
            run.write("said.md", "All of it works.\n").expect("text");
            let file = run.dir.join("said.md").display().to_string();
            verb(&["finish", "--run", &whole.host.dir(), "--file", &file]).expect("an answer")
        };
        for session in [2, 3] {
            if session == 2 {
                whole.host.broken_off_quietly(session);
            } else {
                // The loop stopped with it, and the operator goes on.
                let table = whole.host.run.table().expect("table");
                whole.host.agent_of(2, "s2", Says::Ended);
                whole.host.followed(session, "\tblocked\t");
                whole.host.run.save_table(&table).expect("table");
            }
            whole.review.borrow_mut().epic.run = whole.host.run.clone();
            whole.host.read_on();
            whole.acts.borrow_mut().clear();
            whole.settles.set(session == 3);
            let lines = whole.goes();
            assert!(
                whole.acts.borrow().contains(&"judge s1:older".to_owned()),
                "{:?} {lines:?}",
                whole.acts.borrow()
            );
            let done = finish(&whole);
            if session == 2 {
                assert_eq!(lines[0], "action end operator", "{lines:?}");
                let why = "why an older defect that the review found has no issue yet";
                assert_eq!(lines[1], why);
                let unfiled = "missing filing of s1 1 B001: run `file-older`";
                assert_eq!((done.code, done.lines), (1, vec![unfiled.to_owned()]));
            } else {
                assert_eq!(lines[0], "action end phase-done", "{lines:?}");
                let then = format!("then session --run {}", whole.host.dir());
                assert!(lines.contains(&then), "{lines:?}");
                assert_eq!(done.code, 0, "{:?}", done.lines);
            }
        }
        let state = forge.state();
        assert!(!state.issues[whole.host.looped.epic].open);
        let filed = state.issues.values().filter(|it| it.title == "an old stop");
        assert_eq!(filed.count(), 1);
        drop(state);
        let told = withheld(&whole.host.run).expect("read");
        assert_eq!(told, ["an old security hole (may be about security)"]);
    }

    #[test]
    fn an_unfiled_older_defect_of_a_step_holds_the_epic_on_github() {
        an_unfiled_older_defect_of_a_step_holds_the_epic(ForgeKind::GitHub);
    }

    #[test]
    fn an_unfiled_older_defect_of_a_step_holds_the_epic_on_gitlab() {
        an_unfiled_older_defect_of_a_step_holds_the_epic(ForgeKind::GitLab);
    }

    /// A later cycle's snapshot that lacks a text tells how that very one goes on.
    #[test]
    fn a_later_snapshot_that_lacks_a_text_names_its_own_cycle() {
        let mut whole = Whole::new(1);
        let plays = whole.plays.clone();
        whole.host.plays = Some(Box::new(move |words| {
            if words[2] == "epic-snapshot" && words[6] == "2" {
                return Some(1);
            }
            plays(words);
            Some(0)
        }));
        let lines = whole.goes();
        let run = whole.host.dir();
        let way_on =
            format!("command epic-snapshot --run {run} --cycle 2 --without <issue> '<why>'");
        assert!(lines.contains(&way_on), "{lines:?}");
        let told = whole.told_next();
        assert!(told[0].ends_with(" runs epic-snapshot"), "{told:?}");
    }

    /// The commands of a held round run as they are printed (#10667), and the round goes
    /// on.
    #[test]
    fn a_launch_with_no_known_end_is_settled_by_the_printed_commands() {
        let mut whole = Whole::new(0);
        let (plays, run) = (whole.plays.clone(), whole.host.run.clone());
        let launched = Launched {
            call: CallId {
                place: Place {
                    subject: run.epic(),
                    unit: Unit::Epic { cycle: 1 },
                    round: 1,
                },
                reviewer: Party::new("epic-generic").expect("party"),
                stands_for: None,
                assignment: Assignment::whole(),
                duty: Duty::Search,
                part: 1,
                attempt: 1,
            },
            launch: 1,
        };
        let name = launched.to_string();
        let first = Cell::new(true);
        whole.host.plays = Some(Box::new(move |words| {
            if words[2] != "grand-review" || !first.replace(false) {
                plays(words);
                return Some(0);
            }
            let stand = Standing::held("an end is unknown", vec![launched.clone()]);
            let stand = serde_json::to_string_pretty(&stand).expect("text") + "\n";
            let dir = epic_snapshot::cycle_dir(&run, 1).join("driver");
            fs::create_dir_all(&dir).expect("folder");
            fs::write(dir.join("stand-round-1.json"), stand).expect("written");
            Some(0)
        }));
        let lines = whole.goes();
        let printed = |label: &str| {
            let line = lines.iter().find_map(|it| it.strip_prefix(label));
            line.unwrap_or_else(|| panic!("no {label}: {lines:?}"))
        };
        // The launch is one word in quotes, and nothing follows it.
        let quoted: Vec<&str> = printed("command ").split('"').collect();
        let [call, launch, ""] = quoted[..] else {
            panic!("{quoted:?}");
        };
        let words: Vec<&str> = call.trim_end().split(' ').chain([launch]).collect();
        let done = verb(&words).expect("counted");
        assert_eq!(done.lines, [format!("lost {name}")]);
        let then = printed("then ");
        let words = then.strip_prefix(&format!("session --run {} ", whole.host.dir()));
        let words: Vec<&str> = words.expect("the call").split(' ').collect();
        assert_eq!(words, ["--done", "@cycle-1:grand-review-1"]);
        whole.host.call(&words);
        assert_eq!(whole.goes()[0], "action end phase-done");
        assert_ne!(whole.phase(), Phase::GrandReview);
    }

    /// `next` tells what the session does, though no step is left. The last words of a
    /// round reach the session after its end.
    #[test]
    fn next_and_the_session_say_the_same() {
        let whole = Whole::new(0);
        whole.halts_in(Phase::GrandReview);
        assert_eq!(
            whole.told_next(),
            [
                "phase grand-review cycle 1 round 1 runs epic-snapshot",
                "review"
            ]
        );
        let job = whole.host.jobs().pop().expect("a job");
        (whole.plays)(&whole.halted.take());
        whole.host.end_job(&job, 0);
        whole.halts_in(Phase::Resolution);
        let run = &whole.host.run;
        let mut last = Standing::asking(Vec::new());
        last.lines = [
            "filed\ta/app#9\thttps://forge.test/9",
            "added\tb1",
            "adopt\ta/app#9\tno: child limit",
            "wait\t60",
            "private\tb1\t/own/steps/b1/private-1.md",
            "untold\tC1-R1-F1",
        ]
        .map(str::to_owned)
        .to_vec();
        last.done = true;
        let work = epic_driver::round_work(1);
        epic_driver::keep(run, &epic_driver::dir(run, 1), &work, last).expect("kept");
        let lines = whole.host.call(&[]);
        let private = "line private b1 /own/steps/b1/private-1.md";
        assert_eq!(lines[..2], ["action judge @cycle-1", private]);
        let lines = whole.host.call(&[]);
        assert_eq!(lines[..2], ["action judge @cycle-1", "why untold C1-R1-F1"]);
        // What is left is told without the private file.
        let lines = whole.host.call(&[]);
        assert_eq!(lines[0], "action wait -");
        assert!(lines.contains(&"open judge @cycle-1 untold C1-R1-F1".to_owned()));
        assert!(
            !lines.iter().any(|it| it.contains("private-1.md")),
            "{lines:?}"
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
        // What was moved out is asked of the forge that `finish` has.
        let moved = "a/app#91";
        whole
            .host
            .looped
            .world
            .forge
            .add_issue(moved, "Moved", "A leaf.\n");
        run.save_moved(&[MovedRow {
            issue: moved.to_owned(),
            to: None,
            repairs: None,
        }])
        .expect("moved");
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
        let review = reviewed(run, BTreeSet::new()).expect("the evidence");
        closing::missing(at, Ok(&review))
    }

    /// Acceptance 3: a child that is added in `phase` lands, and is reviewed before the
    /// epic can be closed. While the review's loop runs it brings another cycle.
    fn a_child_may_come_in(phase: Phase, cycles: usize) {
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
        let jobs = whole.jobs();
        let snapshots = jobs.iter().filter(|it| *it == "epic-snapshot-1");
        assert_eq!(snapshots.count(), cycles, "{jobs:?}");
        assert_eq!(whole.phase(), Phase::Closing);
        assert_eq!(missing(&whole), Vec::<String>::new());
    }

    #[test]
    fn a_child_may_come_in_the_final_review() {
        a_child_may_come_in(Phase::GrandReview, 2);
    }

    #[test]
    fn a_child_may_come_among_the_repairs() {
        a_child_may_come_in(Phase::Repairs, 2);
    }

    /// #10655: no search follows the second cycle. A child that comes among its repairs
    /// is finished and has its own check, and only then does the resolution begin.
    #[test]
    fn a_child_that_comes_after_the_last_search_is_finished_and_checked() {
        let whole = Whole::new(2);
        let job = whole.halts_at(Phase::Repairs, 2).expect("a job");
        whole.child("extra", 90);
        (whole.plays)(&whole.halted.take());
        whole.host.end_job(&job, 0);
        let lines = whole.goes();
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        assert!(whole.acts.borrow().contains(&"start extra.1".to_owned()));
        assert_eq!(missing(&whole), Vec::<String>::new());
        let jobs = whole.jobs();
        let snapshots = jobs.iter().filter(|it| *it == "epic-snapshot-1");
        assert_eq!(snapshots.count(), 2, "{jobs:?}");
        // Its own check is the last one, before the first job of the resolution.
        let ends: Vec<&str> = jobs.iter().map(String::as_str).rev().take(2).collect();
        assert_eq!(ends, ["grand-resolve-1", "grand-check-2"], "{jobs:?}");
        let course = epic_check::course(&whole.host.run).expect("a course");
        assert_eq!(course.due, [Action::Resolve(Vec::new())]);
    }

    #[test]
    fn a_child_may_come_in_the_resolution() {
        a_child_may_come_in(Phase::Resolution, 1);
    }

    #[test]
    fn a_child_may_come_in_the_closing() {
        a_child_may_come_in(Phase::Closing, 1);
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

    /// Acceptance 2 of #9577: an epic of protocol 3 whose review has begun finishes on
    /// it with a larch that begins new epics on protocol 2 again.
    fn an_epic_finishes_after_the_switch_was_turned_back(kind: ForgeKind) {
        let mut whole = Whole::on(kind, 1);
        let job = whole.halts_in(Phase::GrandReview).expect("a job");
        whole.host.lose_job(&job);
        turned_back();
        assert_eq!(runs().active, 2);
        whole.host.agent_of(1, "s1", Says::Ended);
        whole.host.followed(2, "\tbroken\t");
        whole.review.borrow_mut().epic.run = whole.host.run.clone();
        whole.host.read_on();
        let lines = whole.goes();
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        // The finding's repair was a child, and the second cycle reviewed it.
        let acts = whole.acts.borrow().clone();
        assert!(
            acts.iter().any(|act| act.starts_with("start b")),
            "{acts:?}"
        );
        assert_eq!(acts.last().expect("one"), "start @cycle-2.1");
        let run = &whole.host.run;
        run.write("said.md", "All of it works.\n").expect("text");
        let file = run.dir.join("said.md").display().to_string();
        let done = verb(&["finish", "--run", &whole.host.dir(), "--file", &file]);
        let done = done.expect("an answer");
        assert_eq!(done.code, 0, "{:?}", done.lines);
        assert_eq!(run.protocol(), Ok(3));
        let state = whole.host.looped.world.forge.state();
        let epic = &state.issues[whole.host.looped.epic];
        assert!(!epic.open);
        let kept = blocks::read_block(&epic.body, "state").expect("state");
        assert_eq!(blocks::state_protocol(&kept), Ok(3));
        drop(state);
    }

    #[test]
    fn an_epic_finishes_after_the_switch_was_turned_back_on_github() {
        an_epic_finishes_after_the_switch_was_turned_back(ForgeKind::GitHub);
    }

    #[test]
    fn an_epic_finishes_after_the_switch_was_turned_back_on_gitlab() {
        an_epic_finishes_after_the_switch_was_turned_back(ForgeKind::GitLab);
    }

    #[test]
    fn a_new_session_goes_on_in_the_final_review() {
        a_new_session_goes_on_in(Phase::GrandReview, 4);
    }

    #[test]
    fn a_new_session_goes_on_among_the_repairs() {
        a_new_session_goes_on_in(Phase::Repairs, 9);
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
