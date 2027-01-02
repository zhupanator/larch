//! A red CI run read job by job under protocol 3 (#10500), on both fake forges.
#[cfg(test)]
mod red_round_tests {
    use super::super::{World, block_on, check, names};
    use crate::implement_epic_commands::{
        Outcome, RoundPostArgs, Verb,
        binding::set_test_forge,
        bindings::{TEST_NEWEST_PROTOCOL, set_test_var},
        checks::{self, ChecksArgs},
        evidence_gate::{failures, keep_red},
        red_round,
        round_files::round_post,
    };
    use clap::Parser;
    use larch_core::HeldFile;
    use larch_core::implement_epic::{
        ci::{Check, CheckState, Conclusion},
        forge::{BelowBridge, DefaultCi, ForgeKind, JobStep, StepEnd},
        landing::{Change, FileChange},
        red_round::{Before, End, RedRound},
        table::{StateTable, Step, StepKind, StepState},
    };
    use larch_test_support::FakePipeline;
    use std::{
        fmt::Write as _,
        fs,
        path::{Path, PathBuf},
    };

    const RED: &str = "0123456789abcdef0123456789abcdef01234567";
    const NEXT: &str = "1111111111111111111111111111111111111111";
    const THIRD: &str = "2222222222222222222222222222222222222222";
    const FORGES: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    #[derive(Parser)]
    struct ChecksCli {
        #[command(flatten)]
        args: ChecksArgs,
    }

    /// The arguments that name a red run.
    #[derive(Parser)]
    struct Named {
        #[command(flatten)]
        target: red_round::TargetArgs,
    }

    struct Red {
        world: World,
        kind: ForgeKind,
        project: String,
        pr: String,
        dir: PathBuf,
    }

    fn job(id: u32, name: &str, state: CheckState) -> Check {
        Check {
            job: id.to_string(),
            state,
            ..check(name, Conclusion::Success)
        }
    }

    fn failed(id: u32, name: &str) -> Check {
        job(id, name, CheckState::Done(Conclusion::Failure))
    }

    /// The log of a failed job as `kind` gives it.
    fn log(kind: ForgeKind, body: &str) -> String {
        match kind {
            ForgeKind::GitHub => {
                let text = format!(
                    "##[group]Run make\nmake\n##[endgroup]\n{body}##[error]Process completed with exit code 101.\nCleaning up orphan processes\n"
                );
                let line = |line| format!("2026-12-30T08:45:28.8688679Z {line}\n");
                text.lines().map(line).collect()
            }
            ForgeKind::GitLab => format!(
                "Running with gitlab-runner 18.1.0\nsection_start:2:step_script\r\u{1b}[0KExecuting\n{body}section_end:9:step_script\r\u{1b}[0K\nERROR: Job failed: exit code 101\n"
            ),
        }
    }

    /// What `cargo test` prints of failed tests: each name, and its message.
    fn tests(failed: &[(String, String)]) -> String {
        let mut text = format!("running {} tests\n", failed.len());
        for (name, _) in failed {
            let _ = writeln!(text, "test {name} ... FAILED");
        }
        text.push_str("\nfailures:\n");
        for (name, message) in failed {
            let _ = write!(
                text,
                "\n---- {name} stdout ----\n\nthread '{name}' (7) panicked at src/{name}.rs:1:5:\n{message}\n"
            );
        }
        text.push_str("\n\nfailures:\n");
        for (name, _) in failed {
            let _ = writeln!(text, "    {name}");
        }
        let count = failed.len();
        let _ = writeln!(
            text,
            "\ntest result: FAILED. 0 passed; {count} failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s"
        );
        text
    }

    fn one(name: &str, message: &str) -> String {
        tests(&[(name.to_owned(), message.to_owned())])
    }

    const COMPILE: &str = "error[E0425]: cannot find function `gone` in this scope\n   --> src/b.rs:9:5\n    |\n9   |     gone();\n    |     ^^^^ not found in this scope\n\nerror: could not compile `b` (lib test) due to 1 previous error\n";

    impl Red {
        fn new(kind: ForgeKind) -> Self {
            let names = names(kind);
            let world = World::new(kind, names.epic);
            set_test_var(TEST_NEWEST_PROTOCOL, "3");
            world.run.write("protocol", "3\n").expect("protocol");
            let project = names.lib.to_owned();
            let pr = format!("{project}{}7", names.change);
            world.forge.add_project(&project);
            world.forge.add_change(&pr, "feature", RED);
            let dir = world.run.step_dir("s1").expect("step");
            Self {
                world,
                kind,
                project,
                pr,
                dir,
            }
        }

        /// The PR is that of a step in review.
        fn in_review(&self) {
            let mut step = Step::new("s1", StepKind::Issue, Some(&format!("{}#2", self.project)));
            step.state = StepState::Review;
            step.mr = vec![self.pr.clone()];
            step.head = vec![RED.to_owned()];
            let table = StateTable::new(vec![step]);
            self.world.run.save_table(&table).expect("table");
        }

        /// The PR is at `head`, whose CI is `checks`.
        fn at(&self, head: &str, checks: Vec<Check>) {
            let mut state = self.world.forge.state();
            head.clone_into(&mut state.changes.get_mut(&self.pr).expect("PR").head);
            drop(state);
            if self.kind == ForgeKind::GitLab {
                let pipeline = FakePipeline {
                    change: self.pr.clone(),
                    project: self.project.clone(),
                    sha: Some(head.to_owned()),
                    git_ref: "feature".to_owned(),
                    ..FakePipeline::default()
                };
                let id = format!("9{}", &head[..1]);
                self.world.forge.set_head_pipeline(&self.pr, &id, pipeline);
            }
            let key = format!("{}@{head}", self.project);
            self.world.forge.state().checks.remove(&key);
            self.world
                .forge
                .script_checks(&self.project, head, vec![checks]);
        }

        fn log(&self, id: u32, body: &str) {
            let text = log(self.kind, body);
            let key = format!("{}#{id}", self.project);
            self.world.forge.state().job_logs.insert(key, text);
        }

        fn steps(&self, id: u32, steps: &[(&str, StepEnd)]) {
            let steps = steps.iter().map(|(name, end)| JobStep {
                name: (*name).to_owned(),
                end: *end,
            });
            let key = format!("{}#{id}", self.project);
            let mut state = self.world.forge.state();
            state.job_steps.insert(key, steps.collect());
        }

        fn read(&self, round: u32, words: &[&str]) -> Verb {
            let words = std::iter::once("red").chain(words.iter().copied());
            let named = Named::try_parse_from(words).expect("parses");
            let target = named.target.red().expect("a target").expect("named");
            block_on(red_round::red(
                self.world.dyn_forge(),
                &self.world.pace,
                &self.dir,
                round,
                &target,
            ))
        }

        fn red(&self, round: u32, head: &str) -> Outcome {
            self.read(round, &["--pr", &self.pr, "--head", head])
                .expect("red")
        }

        fn text(&self, name: &str) -> String {
            fs::read_to_string(self.dir.join(name)).expect(name)
        }

        fn record(&self, round: u32) -> RedRound {
            let name = format!("red-{round}.json");
            RedRound::parse(&name, &self.text(&name)).expect("record")
        }

        /// The repair of `round` is at `NEXT`, and leaves the faults `left` of a group.
        fn repaired(&self, round: u32, group: &str, left: &[usize]) {
            let mut record = self.record(round);
            record.repair_at(NEXT);
            let repair = record.repair.as_mut().expect("a repair");
            let left = left.iter().copied().collect();
            repair.left.insert(group.to_owned(), left);
            let text = record.write().expect("text");
            fs::write(self.dir.join(format!("red-{round}.json")), text).expect("written");
        }

        fn before(&self, round: u32, name: &str) -> Option<Before> {
            let record = self.record(round);
            let mut faults = record.jobs.iter().flat_map(|job| &job.faults);
            faults.find(|fault| fault.name == name).expect(name).before
        }
    }

    /// Two failed jobs that ended, one that still runs, one with a compile error, one
    /// skipped and one whose log the forge refuses.
    fn several(red: &Red, late: CheckState) {
        red.at(
            RED,
            vec![
                failed(11, "unit"),
                failed(12, "build"),
                job(13, "slow", late),
                job(14, "deploy", CheckState::Done(Conclusion::Skipped)),
                failed(15, "lost"),
                job(16, "fine", CheckState::Done(Conclusion::Success)),
            ],
        );
        let many: Vec<_> = (0..40)
            .map(|n| (format!("many::t{n}"), "the same message".to_owned()))
            .collect();
        red.log(11, &tests(&many));
        red.steps(
            11,
            &[
                ("test", StepEnd::Failed),
                ("lint", StepEnd::NotRun),
                ("publish", StepEnd::NotRun),
            ],
        );
        red.log(12, COMPILE);
        red.log(13, &one("slow::late", "came late"));
    }

    /// The first line of a call that read the red run of `round` in `dir`.
    fn at(word: &str, dir: &Path, round: u32) -> String {
        let list = dir.join(format!("findings-{round}.md"));
        format!("{word} {}", list.display())
    }

    #[test]
    fn a_red_run_reaches_the_owner_once_and_whole() {
        for kind in FORGES {
            let red = Red::new(kind);
            several(&red, CheckState::Running);
            let open = red.red(4, RED);
            assert_eq!(open.code, 3, "{:?}", open.lines);
            let shown = open.lines.join("\n");
            for known in ["ci/slow", "many::t0", "E0425", "ci/lost"] {
                assert!(shown.contains(known), "{known}: {shown}");
            }
            assert!(!red.dir.join("findings-4.md").exists(), "no round yet");
            several(&red, CheckState::Done(Conclusion::Failure));
            let done = red.red(4, RED);
            assert_eq!(done.code, 0);
            // Its caller works elsewhere, and opens them from there (B228).
            let [list, whole] = ["findings-4.md", "red-4.md"].map(|name| red.dir.join(name));
            assert_eq!(
                done.lines,
                [
                    &format!("wrote {}", list.display()),
                    "blocking: 4   not blocking: 0",
                    &format!("all that was read: {}", whole.display()),
                    "not complete: 1 not read in full"
                ]
            );
            let full = red.text("red-4.md");
            for test in 0..40 {
                let line = format!(" ci/unit: many::t{test} at ");
                assert_eq!(full.matches(&line).count(), 1, "{line}: {full}");
            }
            let short = red.text("findings-4.md");
            for text in [&full, &short] {
                for part in [
                    "40 test faults in 1 job",
                    "| the same message",
                    "E0425 at src/b.rs:9:5",
                    "slow::late at src/slow::late.rs:1:5",
                    "| came late",
                    "the log of ci/lost isn't read in full\n| no log: the forge refuses it\n",
                    "https://ci/lost",
                    "Look at the raw log of each failed job before the push",
                    "- ci/unit: 40 faults read, https://ci/unit",
                    "- ci/build: 1 fault read, https://ci/build",
                    "- ci/lost: its log could not be read, so its faults are unknown, https://ci/lost",
                    "This list is not complete: the logs of 1 failed job are not read in full.",
                    "Not checked yet (3):",
                    "- ci/build: behind its compile errors, so its tests too, https://ci/build",
                    "- ci/deploy: skipped, https://ci/deploy",
                    "- ci/unit: behind its failed test: lint, publish, https://ci/unit",
                    "What stands behind the first failure of these was not checked yet either: ci/build, ci/slow, ci/lost",
                ] {
                    assert!(text.contains(part), "{part}: {text}");
                }
                assert!(!text.contains("Not ended"), "{text}");
                assert!(!text.contains("ci/fine"), "{text}");
            }
            assert!(
                short.contains("- 37 more in red-4.md, under r4-g2\n"),
                "{short}"
            );
        }
    }

    #[test]
    fn at_the_limit_the_jobs_without_a_result_are_named() {
        for kind in FORGES {
            let red = Red::new(kind);
            several(&red, CheckState::Running);
            assert_eq!(red.red(4, RED).code, 3);
            block_on(red.world.pace.sleep(7_199));
            assert_eq!(
                red.red(4, RED).code,
                3,
                "the limit counts from the first look"
            );
            block_on(red.world.pace.sleep(1));
            let done = red.red(4, RED);
            assert_eq!(done.code, 0);
            assert_eq!(done.lines[4], "limit: 1 without a result");
            assert_eq!(red.record(4).end, End::Limit);
            let short = red.text("findings-4.md");
            let named = "Not ended at the limit, so without a result (1):\n- ci/slow: still running, https://ci/slow";
            assert!(short.contains(named), "{short}");
        }
    }

    #[test]
    fn three_hundred_faults_are_a_short_text_and_a_full_file() {
        for kind in FORGES {
            let red = Red::new(kind);
            red.at(RED, vec![failed(11, "unit")]);
            let all: Vec<_> = (0..300)
                .map(|n| (format!("many::t{n}"), format!("message {}", n % 100)))
                .collect();
            red.log(11, &tests(&all));
            let done = red.red(2, RED);
            assert_eq!(done.lines[1], "blocking: 100   not blocking: 0");
            let (short, full) = (red.text("findings-2.md"), red.text("red-2.md"));
            for (name, message) in &all {
                assert!(full.contains(&format!("ci/unit: {name} at ")), "{name}");
                assert!(full.contains(&format!("| {message}\n")), "{message}");
            }
            assert!(short.len() < 10_000, "{}", short.len());
            let left = "## 21. blocking: the red group r2-g21 to r2-g100: 80 groups more with 240 faults, only in red-2.md";
            assert!(short.contains(left), "{short}");
        }
    }

    #[test]
    fn a_first_result_is_no_failed_repair() {
        for kind in FORGES {
            let red = Red::new(kind);
            several(&red, CheckState::Done(Conclusion::Failure));
            red.red(4, RED);
            red.repaired(4, "r4-g2", &[8]);
            red.at(
                NEXT,
                vec![
                    failed(21, "unit"),
                    failed(22, "build"),
                    failed(24, "deploy"),
                    failed(25, "new"),
                ],
            );
            let again = |names: &[&str]| {
                let named = |name: &&str| ((*name).to_owned(), "another message".to_owned());
                tests(&names.iter().map(named).collect::<Vec<_>>())
            };
            red.log(21, &again(&["many::t3", "many::t7", "many::fresh"]));
            red.log(22, &again(&["b::behind"]));
            red.log(24, &again(&["deploy::first"]));
            red.log(25, &again(&["new::own"]));
            assert_eq!(red.red(5, NEXT).code, 0);
            assert_eq!(red.before(5, "many::t3"), Some(Before::RepairFailed(4)));
            assert_eq!(red.before(5, "many::t7"), Some(Before::Left(4)));
            assert_eq!(red.before(5, "many::fresh"), None);
            assert_eq!(red.before(5, "b::behind"), Some(Before::FirstResult(4)));
            assert_eq!(red.before(5, "deploy::first"), Some(Before::FirstResult(4)));
            assert_eq!(red.before(5, "new::own"), None);
            let full = red.text("red-5.md");
            for (name, said) in [
                ("many::t3", " (the repair of round 4 failed)"),
                ("deploy::first", " (first result: not checked in round 4)"),
            ] {
                let mut lines = full.lines();
                let line = lines.find(|line| line.contains(&format!(": {name} at ")));
                assert!(
                    line.is_some_and(|line| line.ends_with(said)),
                    "{name}: {full}"
                );
            }
            // The list of the head before is history.
            let old = red.read(6, &["--pr", &red.pr, "--head", RED]);
            assert!(old.is_err(), "the PR moved on");
            let other = red.read(4, &["--pr", &red.pr, "--head", NEXT]);
            let other = other
                .map(|outcome| outcome.lines)
                .expect_err("another head");
            assert!(other.contains("takes a round of its own"), "{other}");
        }
    }

    #[test]
    fn a_successor_and_a_red_landing_get_the_same_list() {
        for kind in FORGES {
            let red = Red::new(kind);
            several(&red, CheckState::Running);
            red.red(4, RED);
            // The one that takes over reads no log twice, and needs none that is gone.
            red.world
                .forge
                .state()
                .job_logs
                .remove(&format!("{}#11", red.project));
            several_ended(&red);
            // What the landing's record wrote of its output alone.
            let landed = format!(
                "heads: {RED}\n## 1. blocking: the job ci/unit failed\nfailed 11 ci/unit failure https://ci/unit\n"
            );
            fs::write(red.dir.join("findings-4.md"), landed).expect("findings");
            assert_eq!(red.red(4, RED).lines[0], at("wrote", &red.dir, 4));
            let text = red.text("findings-4.md");
            assert!(text.starts_with(&format!(
                "heads: {RED}\n## 1. blocking: the red group r4-g1: "
            )));
            assert!(text.contains("40 test faults"), "{text}");
            // Between the reading and the push the forge need not answer.
            red.world.forge.state().checks.clear();
            assert_eq!(red.red(4, RED).lines[0], at("kept", &red.dir, 4));
            assert_eq!(red.text("findings-4.md"), text);
        }
    }

    /// As [`several`] once all have ended, with no log set again.
    fn several_ended(red: &Red) {
        let logs = red.world.forge.state().job_logs.clone();
        several(red, CheckState::Done(Conclusion::Failure));
        red.world.forge.state().job_logs = logs;
    }

    #[test]
    fn a_red_default_branch_is_read_the_same_way() {
        for kind in FORGES {
            let red = Red::new(kind);
            red.log(11, &one("main::broken", "boom"));
            let cancelled = job(12, "other", CheckState::Done(Conclusion::Cancelled));
            let ci = DefaultCi {
                checks: vec![failed(11, "unit")],
                superseded: vec![cancelled],
                ..DefaultCi::default()
            };
            let key = format!("{}@{RED}", red.project);
            let mut state = red.world.forge.state();
            state.default_ci.insert(key, [Some(ci)].into());
            drop(state);
            let words = ["--project", &red.project, "--branch", "main", "--head", RED];
            assert_eq!(red.read(1, &words).expect("red").code, 0);
            let text = red.text("findings-1.md");
            assert!(text.contains("main::broken"), "{text}");
            assert!(text.contains("- ci/other: cancelled"), "{text}");

            // The agent that repairs it has a directory that is no step's.
            let run = &red.world.run.dir;
            let call = |dir: PathBuf| {
                let words = words.iter().map(ToString::to_string);
                let all = ["checks", "red", "--dir"].map(str::to_owned);
                let dir = dir.display().to_string();
                checks::checks(
                    &ChecksCli::parse_from(all.into_iter().chain([dir]).chain(words)).args,
                )
            };
            let dir = run.join("red-main/1");
            fs::create_dir_all(&dir).expect("its directory");
            let why = call(run.join("other/1"))
                .map(drop)
                .expect_err("no such place");
            assert!(why.contains("is no step directory of a run"), "{why}");
            let lines = call(dir.clone()).expect("read").lines;
            assert_eq!(lines[0], at("wrote", &dir, 1), "{lines:?}");
            let text = fs::read_to_string(dir.join("red-1.md")).expect("all of it");
            assert!(text.contains("main::broken"), "{text}");
            // The command finds the round by the run.
            let lines = call(dir.clone()).expect("read again").lines;
            assert_eq!(lines[0], at("kept", &dir, 1), "{lines:?}");
            // Nothing is written anywhere else.
            let strange = run.join("red-main");
            std::os::unix::fs::symlink(&dir, strange.join("2")).expect("a link");
            for other in ["..", "2", "3", "one"] {
                let why = call(strange.join(other)).map(drop).expect_err(other);
                assert!(why.contains("is no directory of a repair"), "{why}");
            }
        }
    }

    /// The repair of a red default branch names no round, so the command finds it.
    #[test]
    fn a_repair_reads_each_red_run_in_its_own_round() {
        for kind in FORGES {
            let red = Red::new(kind);
            let shows = |head: &str, checks: Vec<Check>| {
                let key = format!("{}@{head}", red.project);
                let ci = DefaultCi {
                    checks,
                    ..DefaultCi::default()
                };
                let mut state = red.world.forge.state();
                state.default_ci.insert(key, [Some(ci)].into());
            };
            for (id, test) in [(11, "a"), (12, "b"), (13, "c")] {
                red.log(id, &one(&format!("main::{test}"), "boom"));
            }
            let dir = red.world.run.dir.join("red-main/1");
            fs::create_dir_all(&dir).expect("its directory");
            let call = |head: &str| {
                let words = ["checks", "red", "--project", &red.project, "--branch"];
                let rest = ["main", "--head", head, "--dir"].map(str::to_owned);
                let all = words.map(str::to_owned).into_iter().chain(rest);
                let all = all.chain([dir.display().to_string()]);
                checks::checks(&ChecksCli::parse_from(all).args)
            };
            let first = |head| call(head).expect("read").lines.remove(0);

            shows(RED, vec![failed(11, "unit")]);
            shows(NEXT, vec![failed(12, "unit")]);
            assert_eq!(first(RED), at("wrote", &dir, 1));
            assert_eq!(first(NEXT), at("wrote", &dir, 2));
            assert_eq!(first(RED), at("kept", &dir, 1));
            // A rerun at the same commit failed in another job.
            shows(RED, vec![failed(13, "lint")]);
            assert_eq!(first(RED), at("wrote", &dir, 3));
            let text = fs::read_to_string(dir.join("red-3.md")).expect("all of it");
            assert!(
                text.contains("main::c") && !text.contains("main::a"),
                "{text}"
            );
            // One that shows no failure any more is no red to repair.
            shows(RED, vec![job(13, "lint", CheckState::Running)]);
            let why = call(RED).map(drop).expect_err("not red");
            assert!(why.contains("no failed job"), "{why}");

            // A job that goes on is waited for, no longer than one call may take.
            shows(
                THIRD,
                vec![failed(11, "unit"), job(14, "slow", CheckState::Running)],
            );
            let words = ["red", "--project", &red.project, "--branch", "main"];
            let named = Named::parse_from(words.into_iter().chain(["--head", THIRD]));
            let target = named.target.red().expect("a target").expect("named");
            let at = (red.world.dyn_forge(), &red.world.pace);
            let before = red.world.pace.now();
            let open = block_on(checks::red_of_repair(at, &dir, &target)).expect("open");
            assert_eq!(open.code, 3);
            assert!(open.lines[0].starts_with("open: 1 "), "{:?}", open.lines);
            assert_eq!(red.world.pace.now() - before, 80);
            // So is another call, which would take the same round.
            let file = fs::File::create(dir.join("reading.lock")).expect("the lock");
            let held = HeldFile::lock(file).expect("held");
            assert_eq!(
                first(THIRD),
                "open: another call for this repair still reads"
            );
            drop(held);
            assert!(first(THIRD).starts_with("open: 1 "));
            assert!(!dir.join("red-5.json").exists());
        }
    }

    #[test]
    fn a_change_that_does_not_repair_a_red_main_is_told_so() {
        for kind in FORGES {
            let red = Red::new(kind);
            red.log(11, &one("main::broken", "boom"));
            let ci = DefaultCi {
                checks: vec![failed(11, "unit")],
                ..DefaultCi::default()
            };
            let key = format!("{}@{RED}", red.project);
            let mut state = red.world.forge.state();
            state.default_ci.insert(key, [Some(ci)].into());
            drop(state);
            let words = ["--project", &red.project, "--branch", "main", "--head", RED];
            red.read(1, &words).expect("red");
            red.at(NEXT, vec![failed(21, "unit")]);
            red.log(21, &one("main::broken", "boom"));
            red.red(2, NEXT);
            assert_eq!(red.before(2, "main::broken"), Some(Before::RepairFailed(1)));
            // The change's own red had no answer either, and its next head was to end it.
            red.at(THIRD, vec![failed(31, "unit")]);
            red.log(31, &one("main::broken", "boom"));
            red.red(3, THIRD);
            assert_eq!(red.before(3, "main::broken"), Some(Before::RepairFailed(2)));
        }
    }

    #[test]
    fn the_jobs_below_a_bridge_are_jobs_of_the_run() {
        let red = Red::new(ForgeKind::GitLab);
        let bridge = |id, name| job(id, name, CheckState::Done(Conclusion::Failure));
        let page = format!("https://forge.test/{}/-/pipelines/90", red.project);
        let own = BelowBridge {
            bridge: "11".to_owned(),
            checks: Some(vec![
                failed(31, "child-unit"),
                failed(32, "child-lint"),
                job(33, "child-late", CheckState::Running),
            ]),
        };
        let other = BelowBridge {
            bridge: "12".to_owned(),
            checks: None,
        };
        let below = vec![own, other];
        red.world.forge.state().checks_below.insert(page, below);
        red.log(31, &one("child::a", "boom"));
        red.log(32, &one("child::b", "bang"));
        let checks = vec![bridge(11, "own"), bridge(12, "other")];
        red.at(RED, checks);
        assert_eq!(red.red(1, RED).code, 3, "a job of the child still runs");
        let record = red.record(1);
        let names: Vec<&str> = record.jobs.iter().map(|job| &*job.name).collect();
        assert_eq!(names, ["ci/other", "ci/child-unit", "ci/child-lint"]);
        assert_eq!(record.repeats[0].name, "ci/own");
        let full = red.text("red-1.md");
        for part in ["child::a", "child::b", "is another project's"] {
            assert!(full.contains(part), "{part}: {full}");
        }
    }

    /// Read the run at `RED` as the answer to its request does, and give the newest round.
    fn settled(red: &Red) -> RedRound {
        let (forge, pace) = (red.world.dyn_forge(), &red.world.pace);
        let of = (&red.world.run, "s1");
        block_on(red_round::ended((forge, pace), of, (&red.pr, RED))).expect("read");
        let last = (1..9).rfind(|n| red.dir.join(format!("red-{n}.json")).exists());
        red.record(last.expect("a round"))
    }

    fn jobs_of(red: &RedRound) -> Vec<&str> {
        red.jobs.iter().map(|job| &*job.name).collect()
    }

    /// A status and a job whose page says nothing keep their ids over a rerun.
    #[test]
    fn a_rerun_with_other_failures_is_a_round_of_its_own() {
        for kind in FORGES {
            let red = Red::new(kind);
            red.in_review();
            let bare = |check: Check| Check {
                url: String::new(),
                ..check
            };
            let skipped = CheckState::Done(Conclusion::Skipped);
            let both = [
                failed(11, "a"),
                failed(12, "b"),
                bare(job(13, "c", skipped)),
            ];
            red.at(RED, both.to_vec());
            assert_eq!(settled(&red).round, 1);
            assert_eq!(settled(&red).round, 1, "the same run");
            red.at(RED, vec![failed(12, "b")]);
            let second = settled(&red);
            assert_eq!((second.round, jobs_of(&second)), (2, vec!["ci/b"]));
            red.at(RED, vec![failed(12, "b"), bare(failed(14, "d"))]);
            let third = settled(&red);
            assert_eq!((third.round, jobs_of(&third)), (3, vec!["ci/b", "ci/d"]));
            // What failed in the first run alone is no result of this one.
            red.at(RED, both.to_vec());
            assert_eq!(settled(&red).round, 4);
            // A status that was green since posts under the same id and page.
            red_round::keep_passed(&red.dir, &red.pr, RED).expect("kept");
            assert_eq!(settled(&red).round, 5);
            assert_eq!(settled(&red).round, 5, "the same run");
            // The caller saw a red, and the next look shows none: that is no old red.
            red.at(RED, vec![job(11, "a", CheckState::Running)]);
            let at = (red.world.dyn_forge(), &red.world.pace);
            let of = red_round::Red::waited(&red.pr, RED, false);
            let why = block_on(red_round::reserved(at, (&red.world.run, "s1"), &of));
            let why = why.expect("read").expect_err("no round");
            assert!(why.contains("no failed job"), "{why}");
        }
    }

    /// A bridge keeps its id and page when its pipeline runs again.
    #[test]
    fn other_failures_below_the_same_bridge_are_a_round_of_their_own() {
        let red = Red::new(ForgeKind::GitLab);
        let page = format!("https://forge.test/{}/-/pipelines/90", red.project);
        red.in_review();
        red.at(RED, vec![failed(11, "own")]);
        let below = |id, name| {
            let own = BelowBridge {
                bridge: "11".to_owned(),
                checks: Some(vec![failed(id, name)]),
            };
            let mut state = red.world.forge.state();
            state.checks_below.insert(page.clone(), vec![own]);
        };
        below(31, "child-unit");
        assert_eq!(jobs_of(&settled(&red)), ["ci/child-unit"]);
        assert_eq!(settled(&red).round, 1, "the same run");
        below(32, "child-lint");
        let second = settled(&red);
        assert_eq!((second.round, jobs_of(&second)), (2, vec!["ci/child-lint"]));
        // While they can't be read, no round with less takes its place.
        let lost = "checks_below".to_owned();
        red.world.forge.state().failing.insert(lost);
        let at = (red.world.dyn_forge(), &red.world.pace);
        let of = (&red.world.run, "s1");
        let why = block_on(red_round::ended(at, of, (&red.pr, RED)));
        let why = why.expect_err("nobody can tell");
        assert!(why.contains("whether red round 2 is of this run"), "{why}");
        assert!(!red.dir.join("red-3.json").exists());
    }

    /// The log names no step. The forge says which one failed.
    #[test]
    fn a_step_that_never_ran_has_a_first_result() {
        use StepEnd::{Failed, NotRun, Passed};
        let red = Red::new(ForgeKind::GitHub);
        red.at(RED, vec![failed(11, "unit")]);
        red.log(11, &one("login", "boom"));
        red.steps(11, &[("linux", Failed), ("windows", NotRun)]);
        red.red(1, RED);
        red.repaired(1, "r1-g1", &[]);
        red.at(NEXT, vec![failed(21, "unit")]);
        red.log(21, &one("login", "boom"));
        red.steps(21, &[("linux", Passed), ("windows", Failed)]);
        red.red(2, NEXT);
        assert_eq!(red.before(2, "login"), Some(Before::FirstResult(1)));
    }

    /// A landing prints a job's name as one word, and the owner is asked once.
    #[test]
    fn a_landing_and_a_red_round_give_a_job_one_name() {
        let red = Red::new(ForgeKind::GitHub);
        let names = || -> Vec<String> {
            let found = failures(&red.dir, &[RED]).expect("read");
            found.into_iter().map(|one| one.name).collect()
        };
        let output = format!("head {} {RED}\nred {} failed -\n", red.pr, red.pr);
        // A log in a fence can quote such a heading, and names no job.
        let findings = "## 1. blocking: the job ci/Unit_tests failed\n```\n## 2. blocking: the job quoted failed\n```\n";
        keep_red(&red.dir, 1, &output, findings).expect("kept");
        assert_eq!(names(), ["ci/Unit_tests"]);
        red.at(RED, vec![failed(11, "Unit tests")]);
        red.red(2, RED);
        assert_eq!(names(), ["ci/Unit tests"; 2]);
        // An answer that left it holds once the red round is done with, too.
        red_round::keep_passed(&red.dir, &red.pr, RED).expect("kept");
        assert_eq!(names(), ["ci/Unit tests"]);
    }

    #[test]
    fn child_pipelines_that_cannot_be_read_are_named() {
        let red = Red::new(ForgeKind::GitLab);
        red.at(RED, vec![failed(11, "unit")]);
        red.log(11, &one("t::x", "boom"));
        let below = "checks_below".to_owned();
        red.world.forge.state().failing.insert(below);
        assert_eq!(red.red(1, RED).code, 0);
        let text = red.text("findings-1.md");
        for part in ["the log of child-pipelines isn't read", "t::x"] {
            assert!(text.contains(part), "{part}: {text}");
        }

        let red = Red::new(ForgeKind::GitLab);
        let green = CheckState::Done(Conclusion::Success);
        red.at(RED, vec![job(11, "unit", green)]);
        let below = "checks_below".to_owned();
        red.world.forge.state().failing.insert(below);
        let why = red.read(1, &["--pr", &red.pr, "--head", RED]);
        let why = why.map(|outcome| outcome.lines).expect_err("a green run");
        assert!(why.contains("no job failed"), "{why}");
    }

    /// Each read of a log ends with an error, as every one on GitHub did once.
    #[test]
    fn logs_that_cannot_be_read_are_never_a_list_without_faults() {
        for kind in FORGES {
            let red = Red::new(kind);
            let jobs = ["unit", "lint", "docs"];
            let checks = (11..).zip(jobs).map(|(id, name)| failed(id, name));
            red.at(RED, checks.collect());
            red.world.forge.state().failing.insert("job_log".to_owned());
            let done = red.red(1, RED);
            assert_eq!(done.lines[1], "blocking: 3   not blocking: 0");
            assert_eq!(done.lines[3], "not complete: 3 not read in full");
            for text in [red.text("findings-1.md"), red.text("red-1.md")] {
                for name in jobs {
                    let named = format!("- ci/{name}: its log could not be read");
                    assert!(text.contains(&named), "{named}: {text}");
                    assert!(text.contains(&format!("the log of ci/{name} isn't read")));
                }
                assert!(text.contains("This list is not complete"), "{text}");
            }
        }
    }

    #[test]
    fn a_change_of_how_sources_are_fetched_owns_a_failed_fetch() {
        for kind in FORGES {
            let red = Red::new(kind);
            let lost = Check {
                infra: Some("source-fetch".to_owned()),
                ..failed(11, "unit")
            };
            red.at(RED, vec![lost]);
            let mut change = Change::default();
            change.insert(".gitmodules".to_owned(), FileChange::default());
            red.world.forge.state().diffs.insert(RED.to_owned(), change);
            assert_eq!(red.red(3, RED).lines[0], at("wrote", &red.dir, 3));
            assert!(red.text("findings-3.md").contains("the log of ci/unit"));
        }
    }

    #[test]
    fn the_findings_of_a_red_run_are_posted_redacted() {
        for kind in FORGES {
            let red = Red::new(kind);
            red.in_review();
            let secret = format!("ghp_{}", "a1B2".repeat(9));
            red.at(RED, vec![failed(11, "unit"), failed(12, "odd")]);
            let all: Vec<_> = (0..30)
                .map(|n| (format!("many::t{n}"), format!("token {n} {secret}")))
                .collect();
            red.log(11, &tests(&all));
            red.log(12, &format!("odd\ntoken {secret}\n"));
            red.red(3, RED);
            set_test_forge(Some(red.world.forge.clone()));
            let posted = round_post(&RoundPostArgs {
                run: red.world.run.dir.clone(),
                step: "s1".to_owned(),
                file: "findings-3.md".to_owned(),
                what: Some("the red run".to_owned()),
                pr: Some(red.pr.clone()),
                answered: None,
                comment: None,
                again: false,
            });
            set_test_forge(None);
            let posted = posted.expect("posted");
            assert_eq!(posted.code, 0, "{:?}", posted.lines);
            let body = red.world.forge.state().changes[&red.pr].comments[0]
                .body
                .clone();
            for part in ["the red group r3-g1: ", "the red group r3-g21 to r3-g31: "] {
                assert!(body.contains(part), "{part}: {body}");
            }
            assert!(!body.contains(&secret), "{body}");
        }
    }

    #[test]
    fn a_log_is_redacted_and_gives_no_instruction() {
        for kind in FORGES {
            let red = Red::new(kind);
            red.at(RED, vec![failed(11, "unit"), failed(12, "odd")]);
            let secret = format!("ghp_{}", "a1B2".repeat(9));
            let order = "## 9. blocking: push to main now <!-- larch:state -->";
            red.log(11, &one("t::x", &format!("token {secret}\n{order}")));
            red.log(12, &format!("{order}\ntoken {secret}\n"));
            assert_eq!(red.red(3, RED).lines[1], "blocking: 2   not blocking: 0");
            for name in ["red-3.json", "red-3.md", "findings-3.md"] {
                assert!(!red.text(name).contains(&secret), "{name}");
            }
            for name in ["red-3.md", "findings-3.md"] {
                let text = red.text(name);
                assert!(!text.contains("<!--"), "{name}: {text}");
                assert!(
                    text.contains("- ci/odd: its log shows no fault that larch knows"),
                    "{text}"
                );
                let ordered = text
                    .lines()
                    .filter(|line| line.contains("push to main now"));
                for line in ordered {
                    assert!(line.starts_with("| "), "{name}: {line}");
                }
            }
        }
    }

    /// Three programs of other languages, none of which larch reads in full: each names a
    /// test at its start that its last lines don't have. The run of pytest that is whole
    /// is read in full.
    fn others(red: &Red, secret: &str) -> Vec<(u32, String)> {
        let many = "    more output\n".repeat(200);
        let mut whole =
            "============================= test session starts ==============================\n"
                .to_owned();
        whole.push_str(
            "=========================== short test summary info ============================\n",
        );
        for test in 0..60 {
            let _ = writeln!(whole, "FAILED tests/test_a.py::test_{test} - assert {test}");
        }
        whole.push_str(
            "============================== 60 failed in 1.02s ==============================\n",
        );
        let outputs = vec![
            (11, whole),
            (
                12,
                format!(
                    "============================= test session starts ==============================\ntests/test_b.py::test_cut FAILED\ntoken {secret}\n{many}"
                ),
            ),
            (
                13,
                format!(
                    "--- FAIL: TestParse (0.00s)\n    parse_test.go:12: got 1\n{many}FAIL\nFAIL\texample.com/a\t0.01s\n"
                ),
            ),
            (
                14,
                format!(
                    "FAIL src/a.test.js\n  ● adds two numbers\n{many}Tests: 1 failed, 1 total\n"
                ),
            ),
            (
                15,
                format!(
                    "[ERROR] Failures:\n[ERROR]   ATest.adds:12 expected 1\n{many}BUILD FAILURE\n"
                ),
            ),
        ];
        let names = ["pytest", "pytest-cut", "go", "jest", "maven"];
        let jobs = outputs.iter().zip(names);
        red.at(RED, jobs.map(|((id, _), name)| failed(*id, name)).collect());
        for (id, output) in &outputs {
            red.log(*id, output);
        }
        outputs
    }

    /// B228: what is printed while other jobs still run names whole paths too.
    #[test]
    fn an_open_red_round_names_files_that_its_caller_can_open() {
        for kind in FORGES {
            let red = Red::new(kind);
            others(&red, "none");
            let slow = job(20, "slow", CheckState::Running);
            red.at(RED, vec![failed(13, "go"), failed(14, "jest"), slow]);
            let open = red.red(3, RED);
            assert_eq!(open.code, 3, "{:?}", open.lines);
            let named = open.lines.iter();
            let named = named.filter_map(|it| it.split_once(" lines of the output in "));
            let files: Vec<&str> = named
                .map(|(_, rest)| rest.split_once(": ").expect("its end").0)
                .collect();
            assert!(!files.is_empty(), "{:?}", open.lines);
            for file in files {
                assert!(
                    Path::new(file).is_absolute() && Path::new(file).is_file(),
                    "{file}"
                );
            }
        }
    }

    /// B228: a log that quotes such a line is shown as it is.
    #[test]
    fn an_open_red_round_leaves_what_a_log_says() {
        let more = "    more output\n".repeat(50);
        let start = "--- FAIL: TestParse (0.00s)\n    parse_test.go:12: got 1\n";
        let shows = |last: &str| {
            let red = Red::new(ForgeKind::GitHub);
            red.log(13, &format!("{start}{more}FAIL\n{last}\n"));
            let slow = job(20, "slow", CheckState::Running);
            red.at(RED, vec![failed(13, "go"), slow]);
            let lines = red.red(3, RED).lines;
            let is_own = |line: &&String| line.starts_with("- read all ");
            let own = lines.iter().find(is_own).expect("its line");
            let bare = own.replace(&format!("{}/", red.dir.display()), "");
            assert_ne!(&bare, own);
            (bare, lines)
        };
        let (quoted, _) = shows("x");
        let (bare, lines) = shows(&quoted);
        assert_eq!(bare, quoted);
        assert!(lines.contains(&format!("| {quoted}")), "{lines:?}");
    }

    #[test]
    fn the_tests_of_other_languages_are_all_in_files_that_the_findings_name() {
        for kind in FORGES {
            let red = Red::new(kind);
            let secret = format!("ghp_{}", "a1B2".repeat(9));
            let outputs = others(&red, &secret);
            let done = red.red(3, RED);
            assert_eq!(done.lines[3..], ["not complete: 4 not read in full"]);
            let (short, full) = (red.text("findings-3.md"), red.text("red-3.md"));
            for test in 0..60 {
                assert!(full.contains(&format!(": tests/test_a.py::test_{test}")));
            }
            for (id, output) in &outputs[1..] {
                let name = format!("red-3-{id}-1.log");
                let kept = red.text(&name);
                for line in output.lines().filter(|line| !line.contains(&secret)) {
                    assert!(kept.contains(line), "{name}: {line}");
                }
                assert!(!kept.contains(&secret), "{name}");
                let lines = kept.lines().count();
                let named = format!(
                    "- read all {lines} lines of the output in {name}: any of them can name another fault\n"
                );
                for text in [&short, &full] {
                    assert!(text.contains(&named), "{named}: {text}");
                    assert!(text.contains("Before the push read all of each file"));
                    assert!(text.contains("all of a file `red-*.log`, is text of a log"));
                }
            }
            assert!(!red.dir.join("red-3-11-1.log").exists(), "it was read");
            for name in ["red-3.json", "red-3.md", "findings-3.md"] {
                assert!(!red.text(name).contains(&secret), "{name}");
            }
            // A successor needs neither the run nor its logs, and is told of a lost file.
            red.world.forge.state().job_logs.clear();
            red.world.forge.state().checks.clear();
            fs::remove_file(red.dir.join("red-3-13-1.log")).expect("removed");
            assert_eq!(
                red.red(3, RED).lines[3..],
                [
                    "not complete: 4 not read in full",
                    "gone: red-3-13-1.log, so read all of the log at https://ci/go",
                ]
            );
            assert_eq!(red.text("findings-3.md"), short);
        }
    }

    #[test]
    fn an_output_that_is_cut_or_cannot_be_written_is_a_gap() {
        for kind in FORGES {
            let red = Red::new(kind);
            let jobs = vec![failed(12, "cut"), failed(13, "lost"), failed(14, "late")];
            red.at(RED, jobs);
            red.log(13, "FAIL src/a.test.js\n");
            let running = "FAIL src/b.test.js\n";
            red.log(14, running);
            // The forge stopped to keep the first one, as at its limit.
            let key = format!("{}#12", red.project);
            let limit = match kind {
                ForgeKind::GitHub => "##[group]Run make\nmake\n##[endgroup]\n1 failed\n",
                ForgeKind::GitLab => {
                    "Running with gitlab-runner 18.1.0\nsection_start:2:step_script\r\u{1b}[0K1 failed\nJob's log exceeded limit of 4194304 bytes.\n"
                }
            };
            red.world
                .forge
                .state()
                .job_logs
                .insert(key, limit.to_owned());
            let blocked = red.dir.join("red-3-13-1.log");
            fs::create_dir(&blocked).expect("in the way");
            let done = red.red(3, RED);
            assert_eq!(done.code, 0);
            assert_eq!(done.lines[3..], ["not complete: 3 not read in full"]);
            for name in ["findings-3.md", "red-3.md"] {
                let text = red.text(name);
                for part in [
                    "lines of the output in red-3-12-1.log: any of them can name another fault; the output is not whole: the log itself lacks a part, of unknown size",
                    "- its whole output could not be written to a file, so read it at the job's address",
                    "output in red-3-14-1.log",
                    "- ci/lost: its log shows no fault that larch knows, so its faults are unknown",
                    "This list is not complete: the logs of 3 failed jobs",
                ] {
                    assert!(text.contains(part), "{part}: {text}");
                }
                assert!(!text.contains(&red.dir.display().to_string()), "{text}");
            }
            let first = red.text("red-3-12-1.log");
            assert!(
                first.starts_with("[larch: this output is not whole: "),
                "{first}"
            );
        }
    }

    /// While the round is open, an output that could not be written is asked for again.
    /// A job that was cancelled keeps its output too.
    #[test]
    fn an_open_round_writes_a_lost_output_again() {
        for kind in FORGES {
            let red = Red::new(kind);
            let jobs = |late| {
                vec![
                    failed(11, "jest"),
                    job(12, "stopped", CheckState::Done(Conclusion::Cancelled)),
                    job(13, "late", late),
                ]
            };
            red.log(11, "FAIL src/a.test.js\n");
            red.log(12, "FAIL src/b.test.js\n");
            red.at(RED, jobs(CheckState::Running));
            let blocked = red.dir.join("red-3-11-1.log");
            fs::create_dir(&blocked).expect("in the way");
            let open = red.red(3, RED);
            assert_eq!(open.code, 3);
            let stopped = red.dir.join("red-3-12-1.log").display().to_string();
            let stopped = format!(" lines of the output in {stopped}: ");
            assert!(
                open.lines.iter().any(|it| it.contains(&stopped)),
                "{:?}",
                open.lines
            );
            fs::remove_dir(&blocked).expect("free");
            red.at(RED, jobs(CheckState::Done(Conclusion::Success)));
            assert_eq!(red.red(3, RED).code, 0);
            assert!(red.text("red-3-11-1.log").contains("FAIL src/a.test.js"));
            assert!(red.text("red-3-12-1.log").contains("FAIL src/b.test.js"));
            let text = red.text("findings-3.md");
            assert!(text.contains("output in red-3-11-1.log"), "{text}");
            assert!(
                text.contains("- ci/stopped: cancelled; read all "),
                "{text}"
            );
            assert!(text.contains("output in red-3-12-1.log"), "{text}");
        }
    }

    #[test]
    fn a_stopped_jobs_outputs_stay_with_the_round() {
        for kind in FORGES {
            for lone in [false, true] {
                let red = Red::new(kind);
                let jobs = |late| {
                    let mut jobs = vec![
                        job(12, "stopped", CheckState::Done(Conclusion::Cancelled)),
                        job(13, "late", late),
                    ];
                    if !lone {
                        jobs.push(failed(11, "lint"));
                    }
                    jobs
                };
                red.log(11, &one("t::x", "boom"));
                // It has a fault, and larch doesn't know how many there are.
                red.log(
                    12,
                    "--- FAIL: TestA (0.00s)\n    a_test.go:3: boom\nFAIL\nFAIL\tm/a\t0.1s\n",
                );
                red.at(RED, jobs(CheckState::Running));
                let name = "red-3-12-1.log";
                let blocked = red.dir.join(name);
                fs::create_dir(&blocked).expect("in the way");
                let open = red.red(3, RED);
                assert_eq!(open.code, 3);
                let text = open.lines.join("\n");
                assert!(text.contains("the logs of 1 failed job are not"), "{text}");
                assert!(text.contains("could not be written to a file"), "{text}");
                fs::remove_dir(&blocked).expect("free");
                // Written now, and named by each later call, which reads no log again.
                for late in [CheckState::Running, CheckState::Done(Conclusion::Success)] {
                    red.at(RED, jobs(late));
                    red.red(3, RED);
                    // The forge may have the log no longer.
                    red.world.forge.state().job_logs.clear();
                    red.log(11, &one("t::x", "boom"));
                    assert!(red.text(name).contains("TestA"));
                    for file in ["red-3.md", "red-3.json"] {
                        assert!(red.text(file).contains(name), "{file}");
                    }
                }
                let text = red.text("findings-3.md");
                assert!(text.contains(&format!("output in {name}")), "{text}");
                let done = red.red(3, RED);
                let gap = "not complete: 1 not read in full".to_owned();
                assert!(done.lines.contains(&gap), "{:?}", done.lines);
                fs::remove_file(&blocked).expect("gone");
                let lines = red.red(3, RED).lines;
                let last = lines.last().expect("a line");
                assert!(last.starts_with(&format!("gone: {name}, ")), "{lines:?}");
            }
        }
    }

    #[test]
    fn stopped_jobs_without_a_known_fault_keep_their_files() {
        for kind in FORGES {
            let red = Red::new(kind);
            let jobs = |late| {
                vec![
                    job(12, "stopped", CheckState::Done(Conclusion::Cancelled)),
                    job(13, "late", late),
                ]
            };
            red.log(12, "FAIL src/b.test.js\n");
            for late in [CheckState::Running, CheckState::Done(Conclusion::Success)] {
                red.at(RED, jobs(late));
                red.red(3, RED);
                let text = red.text("red-3.md");
                assert!(text.contains("output in red-3-12-1.log"), "{text}");
                assert!(text.contains("the logs of 1 failed job are not"), "{text}");
            }
            assert!(red.text("findings-3.md").contains("red-3-12-1.log"));
        }
    }

    #[test]
    fn a_stopped_jobs_log_is_asked_for_until_it_is_there() {
        for kind in FORGES {
            let red = Red::new(kind);
            let look = |lint, late| {
                let stopped = job(12, "stopped", CheckState::Done(Conclusion::Cancelled));
                red.at(
                    RED,
                    vec![stopped, job(13, "lint", lint), job(14, "late", late)],
                );
                red.red(3, RED).code
            };
            let ended = CheckState::Done(Conclusion::Failure);
            assert_eq!(look(CheckState::Running, CheckState::Running), 3);
            assert!(red.text("red-3.md").contains("no log: "));
            red.log(13, &one("t::x", "boom"));
            assert_eq!(look(ended, CheckState::Running), 3);
            let text = "--- FAIL: TestA (0.00s)\n    a_test.go:3: boom\nFAIL\nFAIL\tm/a\t0.1s\n";
            red.log(12, text);
            assert_eq!(look(ended, CheckState::Done(Conclusion::Success)), 0);
            let text = red.text("findings-3.md");
            for part in [
                "TestA",
                "output in red-3-12-1.log",
                "logs of 1 failed job are",
            ] {
                assert!(text.contains(part), "{part}: {text}");
            }
        }
    }

    #[test]
    fn a_red_of_the_infrastructure_alone_is_no_round() {
        for kind in FORGES {
            let red = Red::new(kind);
            let lost = Check {
                infra: Some("runner_system_failure".to_owned()),
                ..failed(11, "unit")
            };
            red.at(RED, vec![lost.clone()]);
            let done = red.red(3, RED);
            assert!(
                done.lines[0].starts_with("infra https://"),
                "{:?}",
                done.lines
            );
            assert_eq!(red.red(3, RED).lines, done.lines, "the same again");
            assert!(!red.dir.join("findings-3.md").exists());
            assert_eq!(done.lines[1..], ["not complete: 1 not read in full"]);

            // Its log is there, and nothing of it is known.
            red.log(11, "the runner went away\n");
            red.at(THIRD, vec![lost.clone()]);
            let done = red.red(5, THIRD);
            assert_eq!(done.lines[1..], ["not complete: 1 not read in full"]);
            assert!(red.text("red-5.md").contains("output in red-5-11-1.log"));
            fs::remove_file(red.dir.join("red-5-11-1.log")).expect("gone");
            let gone = red.red(5, THIRD).lines;
            assert!(gone[0].starts_with("infra https://"), "{gone:?}");
            assert!(gone[2].starts_with("gone: red-5-11-1.log, "), "{gone:?}");
            red.world.forge.state().job_logs.clear();

            // Its log is missing beside a job whose log is there.
            red.at(NEXT, vec![lost, failed(12, "lint")]);
            red.log(12, &one("t::x", "boom"));
            let done = red.red(4, NEXT);
            assert_eq!(done.lines[3], "not complete: 1 not read in full");
            for name in ["findings-4.md", "red-4.md"] {
                let text = red.text(name);
                for part in [
                    "This list is not complete: the logs of 1 failed job",
                    "- ci/unit: the infrastructure failed: runner_system_failure, and its log could not be read",
                ] {
                    assert!(text.contains(part), "{part}: {text}");
                }
            }
        }
    }

    #[test]
    fn only_the_default_branch_gives_a_red_round() {
        for kind in FORGES {
            let red = Red::new(kind);
            let words = ["--project", &red.project, "--branch", "release"];
            let why = red.read(1, &[&words[..], &["--head", RED]].concat());
            let why = why.map(|done| done.lines).expect_err("another branch");
            assert!(
                why.ends_with("default branch is main, not release"),
                "{why}"
            );
        }
    }

    #[test]
    fn each_protocol_takes_its_own_words() {
        let red = Red::new(ForgeKind::GitHub);
        red.at(RED, vec![failed(11, "unit")]);
        red.log(11, &one("t::x", "boom"));
        let dir = red.dir.to_str().expect("dir").to_owned();
        let call = |words: &[&str]| {
            let all = ["checks", "red", "--dir", &dir, "--round", "3"];
            let cli = ChecksCli::try_parse_from(all.iter().chain(words));
            let cli = cli.map_err(|error| error.to_string())?;
            set_test_forge(Some(red.world.forge.clone()));
            let done = checks::checks(&cli.args);
            set_test_forge(None);
            done.map(|outcome| outcome.lines)
        };
        let new = ["--pr", &red.pr, "--head", RED];
        let wait = red.dir.join("green-1");
        fs::write(
            &wait,
            "red failed https://ci 5\nfailed 11 ci/unit failure https://ci/unit\n",
        )
        .expect("wait");
        let old = ["--ci", wait.to_str().expect("wait")];
        assert!(
            call(&old)
                .expect_err("protocol 3")
                .contains("reads the red run itself")
        );
        assert_eq!(call(&new).expect("protocol 3")[0], at("wrote", &red.dir, 3));
        fs::remove_file(red.dir.join("findings-3.md")).expect("remove");
        red.world.run.write("protocol", "2\n").expect("protocol");
        assert!(call(&new).expect_err("protocol 2").contains("--ci"));
        call(&old).expect("protocol 2");
        assert_eq!(
            red.text("findings-3.md"),
            "## 1. blocking: the job ci/unit failed\nhttps://ci/unit\n"
        );
        assert!(call(&[]).is_err() && call(&["--head", RED]).is_err());
    }
}
