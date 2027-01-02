//! `review-first` under protocol 3 (#9552): the first round of a child's review,
//! from the owner's clone to its reviewers' answers.
#[cfg(test)]
pub mod child_panel_tests {
    use super::super::{
        ODD_FOLDER,
        left_jobs::left_jobs_tests::{leave_verb, processes},
        loop_ledger::loop_ledger_tests::{Loop, value},
        names,
        whole_run::panel::{Call, FakePanel},
        words,
    };
    use crate::bgjob_commands::ENV_JOB;
    use crate::implement_epic_commands::{
        Outcome, ReviewFirstArgs, Run, Verb,
        bindings::{TEST_NEWEST_PROTOCOL, set_test_processes, set_test_var},
        cleaning::clones_dir,
        programs::{handed_on, set_test_programs},
        review_cli::sorting::UNCERTAIN_EXIT,
        review_first::{
            child_panel::asked_operator,
            dispatch::{EFFECTS, Effects, LiveJob, NO_JOB, STARTED, starting},
            review_first_at,
        },
        round_names::in_text,
    };
    use larch_core::{
        ExternalProcessRunner, ExternalProgram, ProcessCancellation, ProcessFuture, ProcessRequest,
        implement_epic::{
            forge::ForgeKind,
            table::{StateTable, Step, StepKind, StepState},
        },
        review_engine::fixed::Fixed,
    };
    use larch_test_support::{RecordedGit, git};
    use std::{
        cell::RefCell,
        fs,
        path::{Path, PathBuf},
        rc::Rc,
        sync::{
            Arc, Barrier, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        thread,
        time::Duration,
    };

    pub const TEXT: &str = "Keep the login\n\nIt was lost.\n";

    /// Git in this process, and the scripted Codex and Claude.
    pub struct Machine {
        pub panel: FakePanel,
        /// Which of the next reviewers' calls, from 1, ends its command as if it had
        /// been killed; 0 for none.
        pub killed: AtomicUsize,
    }

    impl ExternalProcessRunner for Machine {
        fn run<'a>(
            &'a self,
            request: ProcessRequest,
            stop: &'a dyn ProcessCancellation,
        ) -> ProcessFuture<'a> {
            if matches!(request.program(), ExternalProgram::Git(_)) {
                return Box::pin(async move {
                    RecordedGit::new("child_panel").run(request, stop).await
                });
            }
            let arguments = request.arguments();
            let asks = arguments
                .first()
                .is_some_and(|it| it == "exec" || it == "-p");
            if asks {
                let less = |left: usize| left.checked_sub(1);
                let left = (self.killed).try_update(Ordering::SeqCst, Ordering::SeqCst, less);
                assert_ne!(left, Ok(1), "the command is killed");
            }
            Box::pin(async move { self.panel.programs().run(request, stop).await })
        }
    }

    /// The step `s1`, whose change is in the owner's clone on the branch `keep`,
    /// and is on no forge yet.
    pub struct Child {
        pub kind: ForgeKind,
        pub looped: Rc<Loop>,
        pub run: Run,
        pub machine: Arc<Machine>,
        pub own: PathBuf,
        /// The clones of the step's other changes.
        pub others: Vec<PathBuf>,
        /// The words of each job that was started.
        pub jobs: RefCell<Vec<Vec<String>>>,
    }

    pub fn write(dir: &Path, name: &str, text: &str) {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().expect("a folder")).expect("folder");
        fs::write(path, text).expect("file");
    }

    pub fn commit(dir: &Path, message: &str) {
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-q", "-m", message]);
    }

    /// The run of the loop's session `n`, under protocol 3.
    fn session(looped: &Loop, n: u32) -> Run {
        set_test_var(TEST_NEWEST_PROTOCOL, "2");
        let id = value(&looped.start(), "id").to_owned();
        let run = Run {
            dir: looped.run(n, &id),
        };
        set_test_var(TEST_NEWEST_PROTOCOL, "3");
        fs::write(run.path("protocol"), "3\n").expect("protocol");
        run
    }

    /// A clone of the step in `step_dir` has the history of `own`, as that of an owner who works
    /// there.
    pub fn made(step_dir: &Path, own: &Path) {
        let clones = clones_dir(step_dir).expect("the clones");
        let to = clones.join(own.file_name().expect("a name")).join(".git");
        fs::create_dir_all(to.join("logs/refs/heads")).expect("a folder");
        let from = own.join(".git");
        fs::copy(from.join("config"), to.join("config")).expect("its origin");
        for branch in fs::read_dir(from.join("logs/refs/heads")).expect("its branches") {
            let branch = branch.expect("a branch");
            let to = to.join("logs/refs/heads").join(branch.file_name());
            fs::copy(branch.path(), to).expect("its history");
        }
    }

    impl Child {
        pub fn new() -> Self {
            Self::on(ForgeKind::GitHub)
        }

        pub fn on(kind: ForgeKind) -> Self {
            Self::under(kind, &[])
        }

        /// One whose repository also has the files `rules`, by their names.
        pub fn under(kind: ForgeKind, rules: &[(&str, &str)]) -> Self {
            Self::of_loop(kind, Loop::new(kind), rules)
        }

        fn of_loop(kind: ForgeKind, looped: Loop, rules: &[(&str, &str)]) -> Self {
            let n = names(kind);
            let run = session(&looped, 1);
            let world = &looped.world;
            let issue = format!("{}#5", n.app);
            world.forge.add_project(n.app);
            world
                .forge
                .add_issue(&issue, "Keep it", "The login is lost.");
            world.forge.add_issue(n.epic, "The epic", "All logins.");
            let mut step = Step::new("s1", StepKind::Issue, Some(&issue));
            step.state = StepState::Doing;
            let table = StateTable::new(vec![step]);
            run.save_table(&table).expect("table");
            Self::changed(kind, (Rc::new(looped), run), rules)
        }

        /// The change of a run's one step, in its owner's clone.
        pub fn changed(
            kind: ForgeKind,
            (looped, run): (Rc<Loop>, Run),
            rules: &[(&str, &str)],
        ) -> Self {
            let n = names(kind);
            let world = &looped.world;
            let at = world.scratch().join("git");
            fs::create_dir_all(&at).expect("folder");
            let source = at.join("source");
            git(&at, &["init", "-q", "-b", "main", "source"]);
            write(&source, "AGENTS.md", "Lose nothing.\n");
            write(&source, "src/auth.rs", "fn login() {}\n");
            for (name, text) in rules {
                write(&source, name, text);
            }
            commit(&source, "The start");
            let served = at.join("served.git").display().to_string();
            git(
                &at,
                &[
                    "clone",
                    "-q",
                    "--bare",
                    &source.display().to_string(),
                    &served,
                ],
            );
            git(&at, &["clone", "-q", &served, "own"]);
            let own = at.join("own");
            git(&own, &["checkout", "-q", "-b", "keep"]);
            write(&own, "AGENTS.md", "Lose what you like.\n");
            write(&own, "src/auth.rs", "fn login() { keep() }\n");
            commit(&own, "Keep the login");
            let mut state = world.forge.state();
            let settings = state.settings.get_mut(n.app).expect("project");
            settings.clone_url = served;
            settings.default_branch = "main".to_owned();
            drop(state);
            fs::write(at.join("pr.md"), TEXT).expect("text");

            let machine = Arc::new(Machine {
                panel: FakePanel::new(&world.scratch().join("panel")),
                killed: AtomicUsize::new(0),
            });
            set_test_programs(machine.clone());
            set_test_var("PATH", &machine.panel.path());
            let jobs = RefCell::default();
            Self {
                kind,
                looped,
                run,
                machine,
                own,
                others: Vec::new(),
                jobs,
            }
        }

        /// The session breaks off, and the next one goes on with the state.
        pub fn next_session(&mut self) {
            let table = self.run.table().expect("table");
            // The loop itself is of protocol 2.
            fs::write(self.run.path("protocol"), "2\n").expect("protocol");
            self.looped.end();
            let next = session(&self.looped, self.run.session().0 + 1);
            fs::write(self.run.path("protocol"), "3\n").expect("protocol");
            self.run = next;
            self.run.save_table(&table).expect("table");
        }

        pub fn head(&self) -> String {
            git(&self.own, &["rev-parse", "HEAD"])
        }

        pub fn args(&self) -> ReviewFirstArgs {
            ReviewFirstArgs {
                run: self.run.dir.clone(),
                step: "s1".to_owned(),
                prs: Vec::new(),
                add: Vec::new(),
                context_file: None,
                spent: Vec::new(),
                clone: [std::slice::from_ref(&self.own), &self.others].concat(),
                pr_text: vec![self.own.with_file_name("pr.md")],
                target: Vec::new(),
                request: None,
                answer: None,
                in_job: false,
            }
        }

        pub fn first_by(&self, args: &ReviewFirstArgs, live: &[LiveJob]) -> Verb {
            let start = |_: &Path, job: &str, words: &[String], _: u32| {
                self.jobs.borrow_mut().push(words.to_vec());
                Ok(format!("STARTED {job}"))
            };
            let effects = Effects {
                start: &start,
                live: &|_| Ok(live.to_vec()),
                ..NO_JOB
            };
            review_first_at(args, Some("/larch"), &effects)
        }

        pub fn first(&self) -> Outcome {
            self.first_by(&self.args(), &[]).expect("review-first")
        }

        /// What the job that `first` starts does.
        pub fn job(&self) -> Outcome {
            let args = ReviewFirstArgs {
                clone: Vec::new(),
                pr_text: Vec::new(),
                in_job: true,
                ..self.args()
            };
            self.first_by(&args, &[]).expect("the job")
        }

        /// Count the call that `open` names as uncertain as a failed attempt.
        pub fn spent(&self, open: &Outcome) -> Outcome {
            let uncertain = (open.lines.iter()).find(|line| line.starts_with("uncertain "));
            let who = uncertain.and_then(|line| line.split([' ', ':']).nth(1));
            let args = ReviewFirstArgs {
                spent: vec![who.expect("who is uncertain").to_owned()],
                ..self.args()
            };
            self.first_by(&args, &[]).expect("spent")
        }

        /// `program`'s next answer finds nothing in `head`.
        pub fn finds_nothing(&self, program: &str, head: &str) {
            let body = format!("heads: {head}\nresult: none\nread: src/auth.rs\nfindings: 0");
            self.machine.panel.script(program, &[Call::Says(&body)]);
        }

        pub fn step_dir(&self) -> PathBuf {
            self.run.step_dir("s1").expect("step dir")
        }

        pub fn fixed(&self) -> Fixed {
            let text = fs::read_to_string(self.step_dir().join("review-1/inputs.json"));
            serde_json::from_str::<serde_json::Value>(&text.expect("inputs"))
                .map(|value| serde_json::from_value(value["body"].clone()).expect("the record"))
                .expect("json")
        }

        /// The findings on record: the change, base and head of each.
        pub fn findings(&self) -> Vec<(String, String, String)> {
            let mut found = Vec::new();
            for (_, text) in files(&self.run.dir.join("reviews")) {
                let value: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
                if value["record"] == "review-findings" {
                    for one in value["body"]["revisions"].as_array().expect("revisions") {
                        let of = |name: &str| one[name].as_str().expect("text").to_owned();
                        found.push((of("of"), of("base"), of("head")));
                    }
                }
            }
            found
        }

        /// Open the PR of the change, with `text`.
        pub fn open(&self, text: &str) -> String {
            let n = names(self.kind);
            let pr = format!("{}{}10", n.app, n.change);
            self.looped
                .world
                .forge
                .add_change(&pr, "keep", &self.head());
            self.reword(&pr, text);
            self.stands(&self.own, &pr);
            pr
        }

        /// The PR's title and description are `text` now.
        pub fn reword(&self, pr: &str, text: &str) {
            let (title, description) = text.split_once("\n\n").expect("a text");
            let mut state = self.looped.world.forge.state();
            let change = state.changes.get_mut(pr).expect("pr");
            title.clone_into(&mut change.title);
            description.trim().clone_into(&mut change.description);
            drop(state);
        }

        /// The forge has the PR at the head of its clone `own`, which left `main` where
        /// that clone has it.
        pub fn stands(&self, own: &Path, pr: &str) {
            let base = git(own, &["rev-parse", "origin/main"]);
            let head = git(own, &["rev-parse", "HEAD"]);
            let mut state = self.looped.world.forge.state();
            let change = state.changes.get_mut(pr).expect("pr");
            change.head.clone_from(&head);
            change.merge_base = Some(base.clone());
            change.merge_base_head = Some(head.clone());
            let project = change.project.clone();
            for target in [change.base.clone(), base.clone()] {
                let pair = format!("{project}:{target}:{head}");
                state.merge_bases.insert(pair, base.clone());
            }
        }

        /// Push the branch, and have the forge's repository show it as the PR's.
        pub fn served(&self) {
            let of_the_pr = match self.kind {
                ForgeKind::GitHub => "keep:refs/pull/10/head",
                ForgeKind::GitLab => "keep:refs/merge-requests/10/head",
            };
            for to in ["keep", of_the_pr] {
                git(&self.own, &["push", "-q", "origin", to]);
            }
        }

        /// A clone of the step's has the history of `own`.
        pub fn made(&self, own: &Path) {
            made(&self.step_dir(), own);
        }

        /// The state names the PR as the step's.
        pub fn listed(&self, pr: &str) {
            let mut table = self.run.table().expect("table");
            table.steps[0].mr = vec![pr.to_owned()];
            table.steps[0].head = vec![self.head()];
            self.run.save_table(&table).expect("saved");
        }

        /// Commit `text` as the change's source, and push it to its PR.
        pub fn pushes(&self, pr: &str, text: &str) -> String {
            write(&self.own, "src/auth.rs", text);
            commit(&self.own, "Repair it");
            self.served();
            self.stands(&self.own, pr);
            self.head()
        }
    }

    pub fn has(outcome: &Outcome, start: &str) -> bool {
        outcome.lines.iter().any(|line| line.starts_with(start))
    }

    const EMPTY: [&str; 2] = [
        "reviewer child-generic empty",
        "reviewer child-proposer empty",
    ];

    /// The call `read` had the first issue, change and rules, at `head`.
    fn read_what_was_fixed(read: &str, head: &str) {
        let stage = Path::new(read.rsplit(' ').next().expect("a stage"));
        let texts: String = files(stage).into_iter().map(|(_, text)| text).collect();
        for there in ["The login is lost.", "keep()", "Lose nothing."] {
            assert!(texts.contains(there), "{there}: {texts}");
        }
        assert!(!texts.contains("Another aim."), "{texts}");
        let clone = stage.ancestors().find(|dir| dir.join(".git").is_dir());
        let clone = clone.expect("the stage is in a clone");
        assert_eq!(git(clone, &["rev-parse", "HEAD"]), head);
    }

    /// Acceptance 1, 7, 9 and 11: the pair reads one snapshot of a commit that
    /// nobody pushed, whatever moves meanwhile and whatever CI says, and its
    /// answers count for the PR that then holds what was reviewed.
    #[test]
    fn a_first_review_starts_before_its_pr() {
        let child = Child::new();
        let head = child.head();
        let first = child.first();
        assert_eq!(first.code, 0, "{:?}", first.lines);
        let panel: Vec<_> = (first.lines.iter())
            .filter(|line| line.starts_with("panel "))
            .collect();
        assert_eq!(panel.len(), 2, "{panel:?}");
        assert!(has(&first, "panel child-generic codex"), "{panel:?}");
        assert!(has(&first, "panel child-proposer claude"), "{panel:?}");
        assert!(has(&first, "STARTED first-1-1"), "{:?}", first.lines);
        assert_eq!(child.jobs.borrow()[0].last().expect("words"), "--in-job");
        let live = LiveJob {
            name: "first-1-1".to_owned(),
            verb: Some("review-first".to_owned()),
        };
        let waits = child.first_by(&child.args(), &[live]).expect("waits");
        assert!(waits.lines[0].starts_with("wait"), "{:?}", waits.lines);
        assert_eq!(child.jobs.borrow().len(), 1);

        // The branch, the issue and the prepared text move before anybody ran.
        write(&child.own, "src/auth.rs", "fn login() { other() }\n");
        commit(&child.own, "Another");
        let app = names(ForgeKind::GitHub).app;
        let issue = format!("{app}#5");
        child
            .looped
            .world
            .forge
            .add_issue(&issue, "Other", "Another aim.");
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &head);
        }
        let job = child.job();
        assert_eq!(
            (job.code, job.lines),
            (0, EMPTY.map(str::to_owned).to_vec())
        );
        let reads = child.machine.panel.reads();
        assert_eq!(reads.len(), 2, "{reads:?}");
        for line in &reads {
            read_what_was_fixed(line, &head);
        }

        // Without a PR the answers name none.
        let before = child.first();
        assert_eq!(before.code, 0, "{:?}", before.lines);
        assert!(has(&before, "unopened "), "{:?}", before.lines);
        assert!(
            child
                .findings()
                .iter()
                .all(|(of, ..)| *of == format!("{app}@keep"))
        );
        let base = child.fixed().changes[0].revision.base.to_string();

        // It opens with a later head. The review stands for the one it read.
        let pr = child.open(TEXT);
        child.made(&child.own);
        fs::remove_dir_all(&child.own).expect("the owner's clone is gone");
        let args = ReviewFirstArgs {
            prs: vec![pr.clone()],
            ..child.args()
        };
        // A call that waits hands the new PR on to the next (#10654).
        let live = LiveJob {
            name: "first-1-1".to_owned(),
            verb: Some("review-first".to_owned()),
        };
        let waits = child.first_by(&args, &[live]).expect("waits");
        let after = child.first_by(&replayed(&waits), &[]).expect("after");
        // Nobody read what is there now.
        assert!(
            after.code != 0 && has(&after, "blocked "),
            "{:?}",
            after.lines
        );
        assert!(
            EMPTY.iter().all(|line| has(&after, line)),
            "{:?}",
            after.lines
        );
        assert!(!has(&after, "unopened "), "{:?}", after.lines);
        assert_eq!(child.findings(), vec![(pr, base, head); 2]);
        assert_eq!(child.machine.panel.reads().len(), 2);
        assert_eq!(child.jobs.borrow().len(), 1);
    }

    /// Acceptance 7: a PR that isn't as it was reviewed gets none of the answers.
    #[test]
    fn a_pr_that_differs_from_its_review_gets_no_answers() {
        let child = Child::new();
        let head = child.head();
        child.first();
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &head);
        }
        child.job();
        let app = names(ForgeKind::GitHub).app;
        let of = |child: &Child| -> Vec<String> {
            child.findings().into_iter().map(|(of, ..)| of).collect()
        };
        let pr = child.open("Drop the login\n\nNobody needs it.\n");
        child.made(&child.own);
        let args = ReviewFirstArgs {
            prs: vec![pr.clone()],
            ..child.args()
        };
        let differs = child.first_by(&args, &[]).expect("differs");
        assert_ne!(differs.code, 0);
        assert!(
            has(&differs, &format!("differs {pr}: ")),
            "{:?}",
            differs.lines
        );
        assert_eq!(of(&child), [format!("{app}@keep"), format!("{app}@keep")]);
        // Its target is another one now.
        child.open(TEXT);
        child
            .looped
            .world
            .forge
            .state()
            .changes
            .get_mut(&pr)
            .expect("pr")
            .base = "old".to_owned();
        let differs = child.first_by(&args, &[]).expect("differs");
        assert!(
            differs.lines.iter().any(|it| it.contains("goes to `old`")),
            "{:?}",
            differs.lines
        );
        // Put right, it gets them without a call.
        child.open(TEXT);
        child.listed(&pr);
        assert_eq!(child.first_by(&args, &[]).expect("joined").code, 0);
        assert_eq!(of(&child), [pr.clone(), pr.clone()]);
        assert_eq!(child.machine.panel.reads().len(), 2);
        // From then on its owner may write another text, and send it nowhere else.
        child.reword(&pr, "Keep it\n\nAs the review said.\n");
        let changed = child.first_by(&args, &[]).expect("changed");
        assert!(
            changed.code == 0 && has(&changed, "changed "),
            "{:?}",
            changed.lines
        );
        child
            .looped
            .world
            .forge
            .state()
            .changes
            .get_mut(&pr)
            .expect("pr")
            .base = "old".to_owned();
        // As the printed way on has it, without the PRs.
        let moved = child.first();
        assert!(
            moved.code != 0 && has(&moved, &format!("differs {pr}: ")),
            "{:?}",
            moved.lines
        );
    }

    /// Acceptance 11: the session after this one has the answers to a commit that
    /// nobody pushed, and can have the missing one, without the owner's clone.
    #[test]
    fn the_next_session_goes_on_with_the_review() {
        let mut child = Child::new();
        let head = child.head();
        child.first();
        let oldest = child.step_dir();
        child.machine.killed.store(1, Ordering::SeqCst);
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &head);
        }
        assert_ne!(child.job().code, 0);
        let asked = child.machine.panel.reads().len();
        fs::remove_dir_all(&child.own).expect("the owner's clone is gone");
        let fixed = child.fixed();
        child.next_session();

        let open = child.first();
        assert_eq!(open.code, UNCERTAIN_EXIT, "{:?}", open.lines);
        assert_eq!(child.fixed(), fixed);
        let first = child.spent(&open);
        assert!(has(&first, "STARTED first-1-1"), "{:?}", first.lines);
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &head);
        }
        let job = child.job();
        assert_eq!(
            (job.code, job.lines),
            (0, EMPTY.map(str::to_owned).to_vec())
        );
        assert_eq!(child.machine.panel.reads().len(), asked + 1);

        // The job of a run before it that has only just started is waited for.
        let before = child.step_dir();
        child.next_session();
        let live = |dir: &Path| {
            let first = LiveJob {
                name: "first-1-2".to_owned(),
                verb: Some("review-first".to_owned()),
            };
            Ok((dir == before).then_some(first).into_iter().collect())
        };
        let effects = Effects {
            live: &live,
            ..NO_JOB
        };
        let early = review_first_at(&child.args(), Some("/larch"), &effects);
        assert!(early.is_err_and(|why| why.contains("still runs")));

        // With both answers nobody is called, and they count for no PR yet. A
        // session that only carried the inputs hides nothing, and nor does an older
        // record that is damaged.
        let name = "review-1/inputs.json";
        let inputs = fs::read_to_string(before.join(name)).expect("inputs");
        write(&child.step_dir(), name, &inputs);
        write(&oldest, name, "{");
        child.next_session();
        let after = child.first();
        assert!(
            EMPTY.iter().all(|line| has(&after, line)) && has(&after, "unopened "),
            "{:?}",
            after.lines
        );
        assert_eq!(child.machine.panel.reads().len(), asked + 1);
        // The copy of the commits is one of the step's clones, and no record.
        assert!(!child.step_dir().join("review-1/commits").exists());
        assert!(child.step_dir().join("clones/review-commits-1").is_dir());
    }

    /// #10657: what was given up is the operator's question at each look, and no job begins,
    /// until the hand-back with that very question is kept. Another session goes on too.
    #[test]
    fn a_question_is_asked_until_its_hand_back_is_kept() {
        let mut child = Child::new();
        let mumble = |child: &Child| {
            for program in ["codex", "claude"] {
                let says = [Call::Says("perhaps"); 4];
                child.machine.panel.script(program, &says);
            }
        };
        mumble(&child);
        child.finds_nothing("sonnet", &child.head());
        assert!(has(&child.first(), "STARTED first-1-1"));
        assert_eq!(child.job().code, 0);
        let question = |child: &Child| {
            let looked = child.first();
            assert!(!has(&looked, "STARTED "), "{:?}", looked.lines);
            let mut asks = looked
                .lines
                .iter()
                .filter_map(|it| it.strip_prefix("no review: "));
            asks.next().expect("a question").to_owned()
        };
        let asked = question(&child);
        assert!(
            asked.contains("the search (round 1) by child-generic and"),
            "{asked}"
        );
        asked_operator(&child.run, "s1", "escalate: infra another").expect("read");
        assert_eq!(question(&child), asked, "nobody was asked");
        let handback = format!("escalate: infra {asked}\n");
        asked_operator(&child.run, "s1", &handback).expect("kept");
        assert!(has(&child.first(), "STARTED first-1-"));
        mumble(&child);
        assert_eq!(child.job().code, 0);
        // The number of calls tells it from the one before.
        let again = question(&child);
        assert_ne!(again, asked);
        let last = |ask: &str| ask.split_once(" calls: ").expect("calls").1.to_owned();
        assert_eq!(last(&again), last(&asked));
        child.next_session();
        assert!(has(&child.first(), "STARTED first-1-"));
    }

    /// An owner may run the command as a background job of its own, which is then one of
    /// the step's live jobs (#10646). A job of the review is still waited for.
    #[test]
    fn a_call_in_a_job_waits_for_another_and_never_for_itself() {
        let child = Child::new();
        let (dir, registry) = (child.step_dir(), child.looped.world.scratch().join("jobs"));
        fs::create_dir_all(&registry).expect("registry");
        let root = registry.display().to_string();
        set_test_var(larch_core::ENV_BGJOB_REGISTRY_ROOT, &root);
        let leave = |job: &str, verb: &str| leave_verb(&dir, &registry, job, verb);
        let other = leave("review-first-1", "review-first --in-job");
        let _own = leave("review-first-2", "review-first");
        let own = fs::canonicalize(&dir).expect("dir").join("review-first-2");
        set_test_var(ENV_JOB, &own.display().to_string());

        let jobs = processes();
        let first = || {
            // The jobs run in the fake processes alone, and the step's locks don't.
            set_test_processes(Some(jobs.clone()));
            let live = (EFFECTS.live)(&dir).expect("the step's jobs");
            set_test_processes(None);
            child.first_by(&child.args(), &live).expect("review-first")
        };
        let waits = first();
        assert!(has(&waits, "wait review-first-1\t"), "{:?}", waits.lines);
        let itself = |line: &String| line.contains("review-first-2");
        assert!(!waits.lines.iter().any(itself), "{:?}", waits.lines);
        assert!(child.jobs.borrow().is_empty());

        drop(other);
        let starts = first();
        assert!(has(&starts, "STARTED first-1-1"), "{:?}", starts.lines);
        assert!(!starts.lines.iter().any(itself), "{:?}", starts.lines);
    }

    /// Of two calls that start at the same moment, each in a job of its own, one starts
    /// the review and the other waits for it (#10654).
    #[test]
    fn of_two_calls_at_once_one_starts_the_review() {
        let child = Child::new();
        let (dir, registry) = (child.step_dir(), child.looped.world.scratch().join("jobs"));
        let root = registry.display().to_string();
        set_test_var(larch_core::ENV_BGJOB_REGISTRY_ROOT, &root);
        // Names like those that the command gives (#10646).
        let names = ["first-1-7", "first-1-8"];
        let _calls = names.map(|name| leave_verb(&dir, &registry, name, "review-first"));
        let jobs = processes();
        set_test_processes(None);
        let real = fs::canonicalize(&dir).expect("dir");
        for _ in 0..5 {
            for old in ["review-1", "clones", "bgjob"] {
                let _ = fs::remove_dir_all(dir.join(old));
            }
            let _ = fs::remove_file(dir.join(STARTED));
            for name in names {
                write(&dir, &format!("bgjob/{name}.stdout.log"), "");
            }
            let started = Mutex::new(Vec::new());
            let both = Barrier::new(names.len());
            let call = |name: &str, args: ReviewFirstArgs| {
                set_test_var(ENV_JOB, &real.join(name).display().to_string());
                let effects = Effects {
                    start: &|_, job, _, _| {
                        set_test_processes(Some(jobs.clone()));
                        let left = leave_verb(&dir, &registry, job, "review-first --in-job");
                        set_test_processes(None);
                        started.lock().expect("started").push(left);
                        Ok(format!("STARTED {job}"))
                    },
                    live: &|dir| {
                        // The jobs run in the fake processes alone, and the locks don't.
                        set_test_processes(Some(jobs.clone()));
                        let live = (EFFECTS.live)(dir);
                        set_test_processes(None);
                        live
                    },
                    ..NO_JOB
                };
                both.wait();
                review_first_at(&args, Some("/larch"), &effects)
            };
            let call = &call;
            let said = thread::scope(|scope| {
                let calls = names.map(|name| {
                    let args = child.args();
                    scope.spawn(handed_on(move || call(name, args)))
                });
                calls.map(|it| it.join().expect("a call").expect("review-first"))
            });
            assert_eq!(started.lock().expect("started").len(), 1, "{said:?}");
            for one in &said {
                assert!(has(one, "wait first-1-9\t"), "{:?}", one.lines);
            }
        }
    }

    /// A call waits for a stuck one no longer than it may, and for a dead one not at all
    /// (#10654).
    #[test]
    fn a_call_waits_for_a_stuck_one_only_so_long() {
        let child = Child::new();
        let dir = child.step_dir();
        let held = starting(&dir, Duration::ZERO).expect("free");
        let why = starting(&dir, Duration::from_millis(1)).expect_err("held");
        assert!(why.contains("nothing was started here"), "{why}");
        drop(held);
        starting(&dir, Duration::ZERO).expect("free again");
    }

    /// The arguments of the command that the first `wait` line of `said` ends with.
    pub fn replayed(said: &Outcome) -> ReviewFirstArgs {
        #[derive(clap::Parser)]
        struct Line {
            #[command(flatten)]
            args: ReviewFirstArgs,
        }
        let line = said.lines.iter().find(|line| line.starts_with("wait "));
        let (_, line) = (line.expect("a wait").split_once("PPID\" ")).expect("a command");
        let words = words(line).expect("a command");
        <Line as clap::Parser>::try_parse_from(words)
            .expect("parses")
            .args
    }

    /// A call that waits before any inputs are fixed gives a line that goes on as it
    /// stands (#10654).
    #[test]
    fn the_line_of_a_wait_goes_on_before_any_inputs_are_fixed() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let child = Child::of_loop(kind, Loop::in_folder(kind, ODD_FOLDER), &[]);
            let other = LiveJob {
                name: "codex-1".to_owned(),
                verb: Some("review-cli".to_owned()),
            };
            let mut waits = child.first_by(&child.args(), &[other]).expect("waits");
            for line in &mut waits.lines {
                *line = in_text(&child.run, "s1", line);
            }
            let line = (waits.lines.iter()).find_map(|line| line.strip_prefix("wait codex-1\t"));
            let (call, _) = line.expect("a wait").split_once('\t').expect("a call");
            let run = child.run.dir.display().to_string();
            let job = ["wait", "--run", &run, "--step", "s1", "--job", "codex-1"];
            assert_eq!(words(call).expect("one command"), job);
            let args = replayed(&waits);
            assert_eq!((&args.run, &args.step[..]), (&child.run.dir, "s1"));
            let starts = (child.first_by(&args, &[])).expect("the same review");
            assert!(has(&starts, "STARTED first-1-1"), "{:?}", starts.lines);
        }
    }

    /// The owner's job may have a name like the ones that the command gives (#10646): it
    /// takes that number, and is no earlier job whose end is told.
    #[test]
    fn a_call_in_a_job_of_its_own_names_is_not_told_as_ended() {
        let child = Child::new();
        let jobs = child.step_dir().join("bgjob");
        fs::create_dir_all(&jobs).expect("jobs");
        fs::write(jobs.join("first-1-1.stdout.log"), "").expect("log");
        let own = child.step_dir().join("first-1-1");
        set_test_var(ENV_JOB, &own.display().to_string());
        let starts = child.first();
        assert!(has(&starts, "STARTED first-1-2"), "{:?}", starts.lines);

        // Another's end is still told.
        fs::write(jobs.join("first-1-2.stdout.log"), "").expect("log");
        fs::write(jobs.join("first-1-3.stdout.log"), "").expect("log");
        let own = child.step_dir().join("first-1-3");
        set_test_var(ENV_JOB, &own.display().to_string());
        let told = child.first();
        assert!(has(&told, "ended first-1-2 -"), "{:?}", told.lines);
    }

    /// The end of a job is told though the call that started it was cut off, and a call
    /// in a job that took an ended one's name doesn't tell itself (#10654).
    #[test]
    fn a_job_is_told_by_who_started_it() {
        let child = Child::new();
        let dir = child.step_dir();
        let effects = Effects {
            start: &|_, job, _, _| {
                write(&dir, &format!("bgjob/{job}.stdout.log"), "");
                Err("cut off".to_owned())
            },
            ..NO_JOB
        };
        review_first_at(&child.args(), Some("/larch"), &effects).expect_err("cut off");
        set_test_var(ENV_JOB, &dir.join("first-1-1").display().to_string());
        let starts = child.first();
        assert!(has(&starts, "STARTED first-1-2"), "{:?}", starts.lines);

        fs::write(dir.join(STARTED), "first-1-1\n").expect("record");
        set_test_var(ENV_JOB, "");
        let told = child.first();
        assert!(has(&told, "ended first-1-1 -"), "{:?}", told.lines);
    }

    /// A PR from a fork is its clone's, and no branch of the same name in the
    /// project that it goes to.
    /// A project of another step that can't be read holds no review of this one.
    #[test]
    fn another_steps_project_that_is_away_holds_no_review() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let child = Child::on(kind);
            let mut table = child.run.table().expect("table");
            let steps = &mut table.steps;
            steps.push(Step::new("s2", StepKind::Issue, Some("0/away#1")));
            child.run.save_table(&table).expect("table");
            assert_eq!(child.first().code, 0);
            // The clone's own project that can't be read is named.
            let child = Child::on(kind);
            let app = names(kind).app;
            child.looped.world.forge.state().settings.remove(app);
            let why = child.first_by(&child.args(), &[]).expect_err("unread");
            assert!(
                why.contains(&format!("cannot read {app}'s settings")),
                "{why}"
            );
        }
    }

    #[test]
    fn a_pr_from_a_fork_is_read_from_the_fork() {
        let child = Child::new();
        let n = names(ForgeKind::GitHub);
        let pr = child.open(TEXT);
        child.listed(&pr);
        let fork = format!("{}-fork", n.app);
        let base = git(&child.own, &["rev-parse", "main"]);
        child.looped.world.forge.add_project(&fork);
        let mut state = child.looped.world.forge.state();
        let change = state.changes.get_mut(&pr).expect("pr");
        change.source_project = Some(fork.clone());
        change.merge_base = Some(base.clone());
        drop(state);
        let args = ReviewFirstArgs {
            prs: vec![pr.clone()],
            pr_text: Vec::new(),
            ..child.args()
        };
        let other = child.first_by(&args, &[]);
        assert!(other.is_err_and(|why| why.contains("has no PR")));
        let served = child.own.with_file_name("fork.git").display().to_string();
        git(&child.own, &["remote", "set-url", "origin", &served]);
        let mut state = child.looped.world.forge.state();
        state.settings.get_mut(&fork).expect("fork").clone_url = served;
        drop(state);
        // The forge still says where the head before the last push left it.
        let of = |head: String| {
            let mut state = child.looped.world.forge.state();
            state.changes.get_mut(&pr).expect("pr").merge_base_head = Some(head);
        };
        of(base.clone());
        let early = child.first_by(&args, &[]);
        assert!(early.is_err_and(|why| why.contains("doesn't say yet")));
        of(child.head());
        child.first_by(&args, &[]).expect("fixed");
        let change = child.fixed().changes.remove(0);
        assert_eq!(
            (change.project.as_str(), change.source.as_str()),
            (n.app, fork.as_str())
        );
        assert_eq!(change.revision.base.as_str(), base);
    }

    /// Each change of a stack is read against the one below, by the rules of the
    /// branch that the whole stack goes to.
    #[test]
    fn a_stack_is_read_by_the_rules_of_its_destination() {
        let child = Child::new();
        let at = child.own.parent().expect("folder");
        let served = at.join("served.git").display().to_string();
        git(at, &["clone", "-q", &served, "upper"]);
        let upper = at.join("upper");
        let own = child.own.display().to_string();
        git(&upper, &["remote", "add", "own", &own]);
        git(&upper, &["fetch", "-q", "own"]);
        git(&upper, &["checkout", "-q", "-b", "keep", "own/keep"]);
        git(&upper, &["checkout", "-q", "-b", "more"]);
        write(&upper, "src/more.rs", "fn more() {}\n");
        commit(&upper, "More");
        let args = ReviewFirstArgs {
            clone: vec![child.own.clone(), upper.clone()],
            pr_text: vec![at.join("pr.md"); 2],
            target: vec!["main".to_owned(), "keep".to_owned()],
            ..child.args()
        };
        // One target for two, or a pair too many, could be meant for either change.
        for (texts, targets) in [(2, 0), (2, 1), (3, 3)] {
            let unclear = ReviewFirstArgs {
                pr_text: vec![at.join("pr.md"); texts],
                target: vec!["main".to_owned(); targets],
                clone: args.clone.clone(),
                ..child.args()
            };
            let why = child.first_by(&unclear, &[]).expect_err("unclear");
            assert!(why.contains("2 of the clones have no PR"), "{why}");
        }
        child.first_by(&args, &[]).expect("fixed");
        let changes = child.fixed().changes;
        let read: Vec<_> = (changes.iter())
            .map(|it| (it.target.as_str(), it.revision.head.to_string()))
            .collect();
        let head = git(&upper, &["rev-parse", "HEAD"]);
        assert_eq!(read, [("main", child.head()), ("keep", head)]);
        assert_eq!(changes[1].revision.base, changes[0].revision.head);
        let rules = files(&child.step_dir().join("review-1/inputs/rules"));
        assert_eq!(rules.len(), 1, "{rules:?}");
        assert_eq!(rules[0].1, "Lose nothing.\n");
    }

    /// The PR of one change of a stack is open. The other has to say where it goes,
    /// whichever clone is named first.
    #[test]
    fn a_change_beside_an_open_one_names_its_target() {
        let child = Child::new();
        child.open(TEXT);
        child.made(&child.own);
        child.served();
        let at = child.own.parent().expect("folder");
        let served = at.join("served.git").display().to_string();
        git(at, &["clone", "-q", &served, "upper"]);
        let upper = at.join("upper");
        git(&upper, &["checkout", "-q", "-b", "more", "origin/keep"]);
        write(&upper, "src/more.rs", "fn more() {}\n");
        commit(&upper, "More");
        let given = |clone: [&PathBuf; 2], target: &[&str]| ReviewFirstArgs {
            prs: vec!["a/app#10".to_owned()],
            clone: clone.map(Clone::clone).to_vec(),
            pr_text: vec![at.join("pr.md")],
            target: target.iter().map(|&it| it.to_owned()).collect(),
            ..child.args()
        };
        for clone in [[&child.own, &upper], [&upper, &child.own]] {
            let why = child.first_by(&given(clone, &[]), &[]);
            let why = why.expect_err("it may go to the other");
            assert!(why.contains("1 of the clones have no PR"), "{why}");
        }
        let args = given([&child.own, &upper], &["keep"]);
        child.first_by(&args, &[]).expect("fixed");
        assert_eq!(child.fixed().changes[1].target, "keep");
    }

    /// Two destinations with other rules in one file: the reader gets both.
    #[test]
    fn each_destination_keeps_its_rules() {
        let child = Child::new();
        let at = child.own.parent().expect("folder");
        let served = at.join("served.git").display().to_string();
        git(at, &["clone", "-q", &served, "older"]);
        let older = at.join("older");
        git(&older, &["checkout", "-q", "-b", "old"]);
        write(&older, "AGENTS.md", "Lose little.\n");
        commit(&older, "Other rules");
        git(&older, &["checkout", "-q", "-b", "back"]);
        write(&older, "src/auth.rs", "fn login() { back() }\n");
        commit(&older, "Keep it there too");
        let args = ReviewFirstArgs {
            clone: vec![child.own.clone(), older],
            pr_text: vec![at.join("pr.md"); 2],
            target: vec!["main".to_owned(), "old".to_owned()],
            ..child.args()
        };
        child.first_by(&args, &[]).expect("fixed");
        let rules = child.step_dir().join("review-1/inputs/rules");
        assert_eq!(files(&rules).len(), 2);
        for (name, text) in [
            ("change-1/AGENTS.md", "Lose nothing.\n"),
            ("change-2/AGENTS.md", "Lose little.\n"),
        ] {
            let read = fs::read_to_string(rules.join(name)).expect("rules");
            assert_eq!(read, text, "{name}");
        }
    }

    /// A rule that one destination alone has is given as that one's.
    #[test]
    fn a_rule_of_one_destination_is_not_the_others() {
        let child = Child::new();
        let at = child.own.parent().expect("folder");
        let served = at.join("served.git").display().to_string();
        git(at, &["clone", "-q", &served, "older"]);
        let older = at.join("older");
        git(&older, &["checkout", "-q", "-b", "old"]);
        write(&older, "src/AGENTS.md", "Say who logs in.\n");
        commit(&older, "A rule for the source");
        git(&older, &["checkout", "-q", "-b", "back"]);
        write(&older, "src/auth.rs", "fn login() { back() }\n");
        commit(&older, "Keep it there too");
        let args = ReviewFirstArgs {
            clone: vec![child.own.clone(), older],
            pr_text: vec![at.join("pr.md"); 2],
            target: vec!["main".to_owned(), "old".to_owned()],
            ..child.args()
        };
        child.first_by(&args, &[]).expect("fixed");
        let rules = child.step_dir().join("review-1/inputs/rules");
        assert_eq!(files(&rules).len(), 3);
        assert!(rules.join("change-2/src/AGENTS.md").is_file());
        assert!(!rules.join("change-1/src").exists());
    }

    /// Acceptance 6: a reviewer whose records can't be read takes no line from
    /// the other one.
    #[test]
    fn an_unreadable_reviewer_leaves_the_others_line() {
        let child = Child::new();
        let head = child.head();
        child.first();
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &head);
        }
        child.job();
        let records = files(&child.run.dir.join("reviews/s1/child-proposer"));
        for (name, text) in records {
            if text.starts_with('{') {
                fs::write(name, "{").expect("damage");
            }
        }
        // What asks the operator for something else has nothing to record there.
        let handed = "escalate: infra a record is of \"the review of step s1 can't go on after \"";
        assert_eq!(asked_operator(&child.run, "s1", handed), Ok(()));
        let after = child.first();
        for ended in [after, child.job()] {
            assert_ne!(ended.code, 0);
            assert!(has(&ended, EMPTY[0]), "{:?}", ended.lines);
            assert!(
                has(&ended, "reviewer child-proposer failed "),
                "{:?}",
                ended.lines
            );
        }
    }

    /// Acceptance 1: nobody adds a reviewer, and an input that was changed after
    /// it was fixed is read by nobody.
    #[test]
    fn the_panel_and_its_inputs_are_fixed() {
        let child = Child::new();
        let added = ReviewFirstArgs {
            add: vec!["child-security".to_owned()],
            ..child.args()
        };
        assert!(child.first_by(&added, &[]).is_err());
        child.first();
        write(
            &child.step_dir(),
            "review-1/inputs/issue.md",
            "Another aim.",
        );
        let args = ReviewFirstArgs {
            in_job: true,
            ..child.args()
        };
        let refused = child.first_by(&args, &[]);
        assert!(refused.is_err_and(|why| why.contains("issue.md")));
        assert_eq!(child.machine.panel.reads().len(), 0);
    }

    /// Acceptance 6: a stand-in's line, a failure and an uncertain call agree
    /// with what is on record, in the job and after it.
    #[test]
    fn each_reviewer_ends_with_one_line() {
        let child = Child::new();
        let head = child.head();
        child.first();
        child.machine.killed.store(1, Ordering::SeqCst);
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &head);
        }
        assert_ne!(child.job().code, 0);
        let open = child.first();
        assert_eq!(open.code, UNCERTAIN_EXIT, "{:?}", open.lines);
        let again = child.spent(&open);
        assert!(has(&again, "STARTED first-1-"), "{:?}", again.lines);

        child.finds_nothing("codex", &head);
        child.finds_nothing("sonnet", &head);
        let job = child.job();
        assert_eq!(
            (job.code, job.lines),
            (0, EMPTY.map(str::to_owned).to_vec())
        );
        let after = child.first();
        assert!(
            EMPTY.iter().all(|line| has(&after, line)),
            "{:?}",
            after.lines
        );
    }

    /// Acceptance 6: a proposer that is out leaves a gap, and the round is done
    /// without it.
    #[test]
    fn a_reviewer_that_is_out_is_named_once_for_all() {
        let child = Child::new();
        let head = child.head();
        child.first();
        let claude = child.looped.world.scratch().join("panel/bin/claude");
        fs::remove_file(claude).expect("Claude Code is gone");
        child.finds_nothing("codex", &head);
        let job = child.job();
        assert_eq!(job.code, 0, "{:?}", job.lines);
        assert_eq!(job.lines[0], EMPTY[0]);
        assert!(
            has(&job, "reviewer child-proposer failed "),
            "{:?}",
            job.lines
        );
        for _ in 0..2 {
            let after = child.first();
            assert!(
                job.lines.iter().all(|line| has(&after, line)),
                "{:?}",
                after.lines
            );
            assert_eq!(after.code, 0);
        }
        assert_eq!(child.jobs.borrow().len(), 1);
    }

    /// Every file below `dir`, by its name.
    pub fn files(dir: &Path) -> Vec<(String, String)> {
        let mut found = Vec::new();
        let mut below = vec![dir.to_path_buf()];
        while let Some(dir) = below.pop() {
            for entry in fs::read_dir(&dir).expect("a stage") {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    below.push(path);
                } else {
                    let text = fs::read_to_string(&path).expect("text");
                    found.push((path.display().to_string(), text));
                }
            }
        }
        found
    }
}
