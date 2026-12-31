//! `review-first` under protocol 3 (#9552): the first round of a child's review,
//! from the owner's clone to its reviewers' answers.
#[cfg(test)]
mod child_panel_tests {
    use super::super::{
        World, names,
        whole_run::panel::{Call, FakePanel},
    };
    use crate::implement_epic_commands::{
        Outcome, ReviewFirstArgs, Verb,
        bindings::{TEST_NEWEST_PROTOCOL, set_test_var},
        programs::set_test_programs,
        review_cli::sorting::UNCERTAIN_EXIT,
        review_first::{
            dispatch::{Effects, LiveJob, NO_JOB},
            review_first_at,
        },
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
        panic::{AssertUnwindSafe, catch_unwind},
        path::{Path, PathBuf},
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };

    const TEXT: &str = "Keep the login\n\nIt was lost.\n";

    /// Git in this process, and the scripted Codex and Claude.
    struct Machine {
        panel: FakePanel,
        /// The next reviewer's call ends its command as if it had been killed.
        killed: AtomicBool,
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
            assert!(
                !(asks && self.killed.swap(false, Ordering::SeqCst)),
                "the command is killed"
            );
            Box::pin(async move { self.panel.programs().run(request, stop).await })
        }
    }

    /// The step `s1`, whose change is in the owner's clone on the branch `keep`,
    /// and is on no forge yet.
    struct Child {
        world: World,
        machine: Arc<Machine>,
        own: PathBuf,
        /// The words of each job that was started.
        jobs: RefCell<Vec<Vec<String>>>,
    }

    fn write(dir: &Path, name: &str, text: &str) {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().expect("a folder")).expect("folder");
        fs::write(path, text).expect("file");
    }

    fn commit(dir: &Path, message: &str) {
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-q", "-m", message]);
    }

    impl Child {
        fn new() -> Self {
            let n = names(ForgeKind::GitHub);
            let world = World::new(ForgeKind::GitHub, n.epic);
            set_test_var(TEST_NEWEST_PROTOCOL, "3");
            fs::write(world.run.path("protocol"), "3\n").expect("protocol");
            let issue = format!("{}#5", n.app);
            world.forge.add_project(n.app);
            world
                .forge
                .add_issue(&issue, "Keep it", "The login is lost.");
            world.forge.add_issue(n.epic, "The epic", "All logins.");
            let mut step = Step::new("s1", StepKind::Issue, Some(&issue));
            step.state = StepState::Doing;
            let table = StateTable::new(vec![step]);
            world.run.save_table(&table).expect("table");

            let at = world.scratch().join("git");
            fs::create_dir_all(&at).expect("folder");
            let source = at.join("source");
            git(&at, &["init", "-q", "-b", "main", "source"]);
            write(&source, "AGENTS.md", "Lose nothing.\n");
            write(&source, "src/auth.rs", "fn login() {}\n");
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
                killed: AtomicBool::new(false),
            });
            set_test_programs(machine.clone());
            set_test_var("PATH", &machine.panel.path());
            let jobs = RefCell::default();
            Self {
                world,
                machine,
                own,
                jobs,
            }
        }

        fn head(&self) -> String {
            git(&self.own, &["rev-parse", "HEAD"])
        }

        fn args(&self) -> ReviewFirstArgs {
            ReviewFirstArgs {
                run: self.world.run.dir.clone(),
                step: "s1".to_owned(),
                prs: Vec::new(),
                add: Vec::new(),
                context_file: None,
                spent: Vec::new(),
                clone: vec![self.own.clone()],
                pr_text: vec![self.own.with_file_name("pr.md")],
                target: Vec::new(),
                in_job: false,
            }
        }

        fn first_by(&self, args: &ReviewFirstArgs, live: &[LiveJob]) -> Verb {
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

        fn first(&self) -> Outcome {
            self.first_by(&self.args(), &[]).expect("review-first")
        }

        /// What the job that `first` starts does.
        fn job(&self) -> Outcome {
            let args = ReviewFirstArgs {
                clone: Vec::new(),
                pr_text: Vec::new(),
                in_job: true,
                ..self.args()
            };
            self.first_by(&args, &[]).expect("the job")
        }

        /// `program`'s next answer finds nothing in `head`.
        fn finds_nothing(&self, program: &str, head: &str) {
            let body = format!("heads: {head}\nresult: none\nread: src/auth.rs\nfindings: 0");
            self.machine.panel.script(program, &[Call::Says(&body)]);
        }

        fn step_dir(&self) -> PathBuf {
            self.world.run.step_dir("s1").expect("step dir")
        }

        fn fixed(&self) -> Fixed {
            let text = fs::read_to_string(self.step_dir().join("review-1/inputs.json"));
            serde_json::from_str::<serde_json::Value>(&text.expect("inputs"))
                .map(|value| serde_json::from_value(value["body"].clone()).expect("the record"))
                .expect("json")
        }

        /// The findings on record: the change, base and head of each.
        fn findings(&self) -> Vec<(String, String, String)> {
            let mut found = Vec::new();
            for (_, text) in files(&self.world.run.dir.join("reviews")) {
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
        fn open(&self, text: &str) -> String {
            let app = names(ForgeKind::GitHub).app;
            let pr = format!("{app}#10");
            self.world.forge.add_change(&pr, "keep", &self.head());
            let (title, description) = text.split_once("\n\n").expect("a text");
            let mut state = self.world.forge.state();
            let change = state.changes.get_mut(&pr).expect("pr");
            title.clone_into(&mut change.title);
            description.trim().clone_into(&mut change.description);
            drop(state);
            pr
        }
    }

    fn has(outcome: &Outcome, start: &str) -> bool {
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
        child.world.forge.add_issue(&issue, "Other", "Another aim.");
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
        fs::remove_dir_all(&child.own).expect("the owner's clone is gone");
        let args = ReviewFirstArgs {
            prs: vec![pr.clone()],
            ..child.args()
        };
        let after = child.first_by(&args, &[]).expect("after");
        assert_eq!(after.code, 0, "{:?}", after.lines);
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
        assert_eq!(child.first_by(&args, &[]).expect("joined").code, 0);
        assert_eq!(of(&child), [pr.clone(), pr]);
        assert_eq!(child.machine.panel.reads().len(), 2);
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
        child.machine.killed.store(true, Ordering::SeqCst);
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &head);
        }
        assert!(catch_unwind(AssertUnwindSafe(|| child.job())).is_err());
        let open = child.first();
        assert_eq!(open.code, UNCERTAIN_EXIT, "{:?}", open.lines);
        let uncertain = (open.lines.iter()).find(|line| line.starts_with("uncertain "));
        let who = uncertain.and_then(|line| line.split([' ', ':']).nth(1));
        let who = who.expect("who is uncertain").to_owned();
        let spent = ReviewFirstArgs {
            spent: vec![who],
            ..child.args()
        };
        let again = child.first_by(&spent, &[]).expect("again");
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
        let claude = child.world.scratch().join("panel/bin/claude");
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
    fn files(dir: &Path) -> Vec<(String, String)> {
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
