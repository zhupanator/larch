//! The check of the default branch's CI that each landed commit is owed
//! (#9792), over cut-off calls and sessions, on both fake forges.
#[cfg(test)]
mod owed_checks_tests {
    use super::super::{
        block_on, check, lines,
        loop_ledger::loop_ledger_tests::{Loop, value},
        names, unowed,
    };
    use crate::implement_epic_commands::{
        FoundArgs, Outcome, PostMergeArgs, Run,
        binding::Pace,
        checkpoint::{checkpoint, finish_epic},
        landing::record_landing,
        locks::stand_ins::StandIn,
        owed_checks::check as post_merge,
        steps,
    };
    use larch_core::implement_epic::{
        ci::{Check, CheckState, Conclusion},
        forge::{ChangeState, ChildStatus, DefaultCi, FailureKind, ForgeKind},
        ops::Op,
        owed_check::{self, Standing},
        settings::limits,
        table::{StateTable, Step, StepKind, StepState},
    };
    use larch_test_support::FakeChange;
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const LIMIT: i64 = limits::POST_MERGE_SECONDS.cast_signed();

    fn sha(digit: char) -> String {
        digit.to_string().repeat(40)
    }

    /// A loop's session with `s1` agreed on a PR of the app and one of the lib.
    struct Fixture {
        looped: Loop,
        run: Run,
        kind: ForgeKind,
        pace: Pace,
    }

    impl Fixture {
        fn new(kind: ForgeKind) -> Self {
            let looped = Loop::new(kind);
            let id = value(&looped.start(), "id").to_owned();
            let run = Run {
                dir: looped.run(1, &id),
            };
            let n = names(kind);
            let forge = &looped.world.forge;
            forge.add_project(n.app);
            forge.add_project(n.lib);
            let issue = format!("{}#2", n.app);
            forge.add_issue(&issue, "Leaf", "A leaf.\n");
            forge.state().issues.get_mut(&issue).expect("issue").parent = Some(n.epic.to_owned());
            let mut step = Step::new("s1", StepKind::Issue, Some(&issue));
            step.state = StepState::Agreed;
            step.decided_alone = Some(0);
            step.mr = vec![
                format!("{}{}7", n.app, n.change),
                format!("{}{}8", n.lib, n.change),
            ];
            step.head = vec![sha('1'), sha('2')];
            let mut table = StateTable::new(vec![step]);
            table.protocol = 2;
            run.save_table(&table).expect("table");
            Self {
                looped,
                run,
                kind,
                pace: Pace::fake(1_000_000),
            }
        }

        fn app(&self) -> &'static str {
            names(self.kind).app
        }

        /// Record that the landing merged the app's PR as `aaa…` and the
        /// lib's as `bbb…`.
        fn lands(&self) -> Vec<String> {
            let n = names(self.kind);
            let output = format!(
                "head {}{}7 {} {}\nhead {}{}8 {} {}\nmerged s1",
                n.app,
                n.change,
                sha('1'),
                sha('a'),
                n.lib,
                n.change,
                sha('2'),
                sha('b')
            );
            block_on(record_landing(
                self.looped.world.dyn_forge(),
                &self.run,
                "s1",
                &output,
            ))
            .expect("record")
        }

        /// What the forge shows of `commit`'s CI, look by look.
        fn shows(&self, project: &str, commit: char, looks: Vec<Option<DefaultCi>>) {
            let at = format!("{project}@{}", sha(commit));
            let mut state = self.looped.world.forge.state();
            state.default_ci.insert(at, looks.into());
        }

        fn wait_on(&self, pace: &Pace, project: &str, commit: char) -> Outcome {
            block_on(post_merge(
                self.looped.world.dyn_forge(),
                pace,
                &self.run,
                &self.args(project, commit, None),
                &mut |_| {},
            ))
            .expect("post-merge")
        }

        fn wait(&self, commit: char) -> Outcome {
            self.wait_on(&self.pace, self.app(), commit)
        }

        fn args(&self, project: &str, commit: char, reported: Option<&str>) -> PostMergeArgs {
            PostMergeArgs {
                run: self.run.dir.clone(),
                project: project.to_owned(),
                commit: sha(commit),
                reported: reported.map(str::to_owned),
            }
        }

        fn reported(&self, by: &str) -> Result<Vec<String>, String> {
            block_on(post_merge(
                self.looped.world.dyn_forge(),
                &self.pace,
                &self.run,
                &self.args(self.app(), 'a', Some(by)),
                &mut |_| {},
            ))
            .map(|outcome| outcome.lines)
        }

        /// The lib's commit was green: only the app's is left.
        fn lib_is_green(&self) {
            let lib = names(self.kind).lib;
            self.shows(lib, 'b', vec![Some(read(vec![done("build")]))]);
            let outcome = self.wait_on(&self.pace, lib, 'b');
            assert!(outcome.lines[0].starts_with("pipeline green"));
        }

        fn note(&self) -> String {
            let table = self.run.table().expect("table");
            table.get("s1").expect("s1").note.clone()
        }

        fn standings(&self) -> Vec<Standing> {
            owed_check::all(&self.note())
                .map(|check| check.standing)
                .collect()
        }

        fn next(&self) -> Vec<String> {
            let mut said = lines(steps::next(&self.run));
            said.retain(|line| line.starts_with("post-merge "));
            said
        }

        fn checkpoint(&self) -> Vec<String> {
            let forge = self.looped.world.dyn_forge();
            block_on(checkpoint(forge, &self.run, None, false, false))
                .expect("checkpoint")
                .lines
        }

        /// The session breaks off, and another starts.
        fn next_session(&mut self, n: u32) {
            assert!(self.looped.end()[0].contains("\tbroken\t"));
            let id = value(&self.looped.start(), "id").to_owned();
            self.run = Run {
                dir: self.looped.run(n, &id),
            };
        }

        fn looks(&self) -> usize {
            self.count("default-ci ")
        }

        fn count(&self, call: &str) -> usize {
            let state = self.looped.world.forge.state();
            state
                .calls
                .iter()
                .filter(|had| had.starts_with(call))
                .count()
        }

        fn anomalies(&self) -> usize {
            self.run.read("anomalies.md").matches("Where: ").count()
        }

        /// Every step closed and the epic's end asked for.
        fn finishes(&self) -> Outcome {
            let mut table = self.run.table().expect("table");
            for step in &mut table.steps {
                step.state = StepState::Done;
                if let Some(issue) = &step.issue {
                    let forge = self.looped.world.dyn_forge();
                    block_on(forge.set_status(issue, ChildStatus::Done)).expect("closed");
                }
            }
            self.run.save_table(&table).expect("table");
            let forge = self.looped.world.dyn_forge();
            block_on(finish_epic(forge, &self.run, "All landed.")).expect("finish")
        }

        fn bug(&self, title: &str) -> Result<Vec<String>, String> {
            let body = self.run.dir.join("bug.md");
            fs::write(&body, "It broke.\n").expect("body");
            steps::found(&FoundArgs {
                run: self.run.dir.clone(),
                kind: "bug".to_owned(),
                step: "s1".to_owned(),
                project: self.app().to_owned(),
                title: title.to_owned(),
                body_file: body,
                against: Some("s1".to_owned()),
                commit: Some(sha('a')),
                ..FoundArgs::default()
            })
            .map(|outcome| outcome.lines)
        }

        /// The comments of the epic that tell of a red commit.
        fn told(&self) -> usize {
            self.looped.world.forge.state().issues[self.looped.epic]
                .comments
                .iter()
                .filter(|comment| comment.body.contains(" was red at "))
                .count()
        }

        fn bgjob(&self) -> PathBuf {
            self.run.dir.join("steps/s1/bgjob")
        }

        /// A `post-merge` job as an older larch left it.
        fn old_job(&self, number: u32, code: Option<i32>, lines: &str, said: &str) {
            fs::create_dir_all(self.bgjob()).expect("bgjob");
            let file = |end: &str| self.bgjob().join(format!("post-merge-{number}.{end}"));
            fs::write(file("stdout.log"), lines).expect("log");
            fs::write(file("stderr.log"), said).expect("log");
            if let Some(code) = code {
                fs::write(file("result.env"), format!("BGJOB_RC={code}\n")).expect("result");
            }
        }

        /// Make the state and the loop as a larch without the record left them.
        fn as_older(&self) {
            let mut table = self.run.table().expect("table");
            let step = table.get_mut("s1").expect("s1");
            step.note = unowed(&step.note);
            self.run.save_accepting(&table).expect("table");
            self.checkpoint();
            let _ = fs::remove_dir_all(self.looped.dir().join("post-merge"));
        }
    }

    fn done(name: &str) -> Check {
        check(name, Conclusion::Success)
    }

    fn running() -> Check {
        Check {
            state: CheckState::Running,
            ..done("build")
        }
    }

    fn red() -> Check {
        check("build", Conclusion::Failure)
    }

    fn infra() -> Check {
        Check {
            infra: Some("runner_system_failure".to_owned()),
            ..red()
        }
    }

    fn read(checks: Vec<Check>) -> DefaultCi {
        let failed = checks.iter().any(Check::failed);
        DefaultCi {
            pipeline: "1".to_owned(),
            status: if failed { "failed" } else { "success" }.to_owned(),
            url: "https://ci/pipelines/1".to_owned(),
            checks,
            ..DefaultCi::default()
        }
    }

    /// Acceptance 1 and 3: the merge is recorded, the session breaks off, and
    /// its successor checks the very commits, each once, with no other merge.
    #[test]
    fn a_successor_completes_the_owed_checks_of_each_commit() {
        for kind in KINDS {
            let mut fixture = Fixture::new(kind);
            let (app, lib) = (names(kind).app, names(kind).lib);
            let recorded = fixture.lands();
            assert!(recorded.contains(&format!("landed {app} {}", sha('a'))));
            // Another command's note does not lose them.
            lines(steps::set(&crate::implement_epic_commands::SetArgs {
                run: fixture.run.dir.clone(),
                step: "s1".to_owned(),
                fields: vec!["note=something else".to_owned()],
                force: false,
            }));
            fixture.checkpoint();
            fixture.next_session(2);
            assert_eq!(
                fixture.next(),
                [
                    format!("post-merge s1 {app} {} owed", sha('a')),
                    format!("post-merge s1 {lib} {} owed", sha('b')),
                ]
            );
            let refused = fixture.finishes();
            assert_eq!(refused.code, 1);
            assert!(
                refused.lines[0].starts_with("open post-merge s1 "),
                "{:?}",
                refused.lines
            );
            fixture.lib_is_green();
            fixture.shows(app, 'a', vec![Some(read(vec![done("build")]))]);
            let first = fixture.wait('a').lines;
            assert_eq!(unowed(&fixture.note()), "something else");
            assert_eq!(fixture.standings(), []);
            let looks = fixture.looks();
            assert_eq!(fixture.wait('a').lines, first, "a replay gives the result");
            assert_eq!(fixture.looks(), looks);
            assert_eq!(fixture.count("merge "), 0);
            assert_eq!(fixture.finishes().code, 0);
        }
    }

    /// Acceptance 1 and 5: exit 3 leaves the check owed with its first limit;
    /// a session later one look settles it.
    #[test]
    fn a_wait_past_its_limit_looks_once_more() {
        for kind in KINDS {
            for ends_green in [true, false] {
                let mut fixture = Fixture::new(kind);
                fixture.lands();
                fixture.lib_is_green();
                fixture.shows(fixture.app(), 'a', vec![Some(read(vec![running()]))]);
                assert_eq!(fixture.wait('a').code, 3);
                assert_eq!(fixture.pace.now(), 1_000_000 + LIMIT);
                fixture.checkpoint();
                fixture.next_session(2);
                assert_eq!(fixture.standings(), [Standing::Owed]);
                // Its step is not closed yet: slow CI gets the time others need.
                assert_eq!(fixture.next(), Vec::<String>::new());
                if ends_green {
                    fixture.shows(fixture.app(), 'a', vec![Some(read(vec![done("build")]))]);
                }
                let looks = fixture.looks();
                let outcome = fixture.wait('a');
                assert_eq!((outcome.code, fixture.looks()), (0, looks + 1));
                assert_eq!(fixture.pace.now(), 1_000_000 + LIMIT, "no fresh wait");
                let unknown = "pipeline unknown the pipeline did not end within the time limit";
                assert_eq!(outcome.lines[0] == unknown, !ends_green);
                assert_eq!(fixture.anomalies(), usize::from(!ends_green));
                fixture.wait('a');
                assert_eq!(fixture.anomalies(), usize::from(!ends_green));
                let finished = fixture.finishes();
                assert_eq!(finished.code, 0, "{:?}", finished.lines);
                let summary = fixture.run.read("summary.md");
                assert_eq!(summary.contains("Unknown result: "), !ends_green);
                assert_eq!(fixture.run.waiting().expect("waiting").len(), 0);
            }
        }
    }

    /// Acceptance 1: a call cut off in its wait goes on with the retries it
    /// spent and the limit it had.
    #[test]
    fn a_cut_off_wait_keeps_its_retries_and_its_limit() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.lands();
            let app = fixture.app();
            fixture.shows(app, 'a', vec![Some(read(vec![infra()]))]);
            let forge = &fixture.looped.world.forge;
            // The second look fails as often as a call asks: a cut.
            forge.state().pass_first.insert("default_ci".to_owned(), 1);
            let tries = limits::CI_READ_TRIES;
            forge
                .state()
                .fail_times
                .insert("default_ci".to_owned(), tries);
            let cut = block_on(post_merge(
                fixture.looped.world.dyn_forge(),
                &fixture.pace,
                &fixture.run,
                &fixture.args(app, 'a', None),
                &mut |_| {},
            ));
            assert!(cut.is_err());
            assert_eq!(fixture.count("retry "), 1);
            assert!(fixture.standings().contains(&Standing::Owed));
            // The retried job stands as it was: its successor is waited for.
            assert_eq!(fixture.wait('a').code, 3);
            assert_eq!(fixture.count("retry "), 1);
            assert_eq!(fixture.pace.now(), 1_000_000 + LIMIT);
            if kind == ForgeKind::GitLab {
                let last = format!("default-ci {app} {} 1", sha('a'));
                let calls = forge.state().calls.clone();
                let looked = calls.iter().rfind(|call| call.starts_with("default-ci "));
                assert_eq!(looked, Some(&last), "the followed pipeline is kept");
            }
        }
    }

    /// Acceptance 5: a pipeline that was seen and is gone is no sign that no
    /// CI applies, and what the forge refuses for good is not asked for ever.
    #[test]
    fn what_can_never_be_read_ends_as_unknown() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.lands();
            fixture.lib_is_green();
            let looks = vec![Some(read(vec![running()])), None];
            fixture.shows(fixture.app(), 'a', looks);
            assert_eq!(fixture.wait('a').code, 3);
            let outcome = fixture.wait('a');
            assert_eq!(
                outcome.lines[0],
                "pipeline unknown the pipeline seen before is gone"
            );
            assert_eq!(fixture.anomalies(), 1);
            assert_eq!(fixture.finishes().code, 0);

            let fixture = Fixture::new(kind);
            fixture.lands();
            fixture.lib_is_green();
            let forge = &fixture.looped.world.forge;
            for _ in 0..=LIMIT / 300 {
                forge.script_refusal("default_ci", FailureKind::NotFound, "no such commit");
            }
            let outcome = fixture.wait('a');
            assert_eq!(fixture.pace.now(), 1_000_000 + LIMIT, "it was asked again");
            assert_eq!(
                outcome.lines[0],
                "pipeline unknown the forge does not show it"
            );

            // #10716: no hour for answers that contradict each other.
            let other = Fixture::new(kind);
            other.lands();
            other.lib_is_green();
            for _ in 0..limits::CI_READ_TRIES {
                let forge = &other.looped.world.forge;
                forge.script_refusal("default_ci", FailureKind::Contradicted, "`a` goes on");
            }
            let told = other.wait('a').lines;
            assert_eq!(told[0], "pipeline unknown contradicted: `a` goes on");
            assert!(other.pace.now() < 1_000_000 + 300, "{}", other.pace.now());
            assert_eq!(other.anomalies(), 1);
            assert_eq!(fixture.anomalies(), 1);
            let finished = fixture.finishes();
            assert_eq!(finished.code, 0);
            assert!(fixture.run.read("summary.md").contains(&sha('a')));
        }
    }

    /// What the forge refuses, as with a lost right, or fails to give stays
    /// owed: a refusal is asked again, and a call past the limit that fails is
    /// no result until the third.
    #[test]
    fn a_failed_read_leaves_the_check_owed() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.lands();
            fixture.lib_is_green();
            let forge = &fixture.looped.world.forge;
            fixture.shows(fixture.app(), 'a', vec![Some(read(vec![done("build")]))]);
            for _ in 0..limits::CI_READ_TRIES {
                forge.script_refusal("default_ci", FailureKind::Denied, "401");
            }
            assert!(fixture.wait('a').lines[0].starts_with("pipeline green "));

            let fixture = Fixture::new(kind);
            fixture.lands();
            fixture.lib_is_green();
            fixture.shows(fixture.app(), 'a', vec![Some(read(vec![running()]))]);
            assert_eq!(fixture.wait('a').code, 3);
            let forge = &fixture.looped.world.forge;
            forge.state().failing.insert("default_ci".to_owned());
            for _ in 0..2 {
                assert_eq!(fixture.wait('a').code, 3);
                assert_eq!(fixture.standings(), [Standing::Owed]);
            }
            let outcome = fixture.wait('a');
            assert!(outcome.lines[0].starts_with("pipeline unknown "));
            assert_eq!(fixture.anomalies(), 1);

            // A known red stays one, whatever its logs would tell.
            let fixture = Fixture::new(kind);
            fixture.lands();
            fixture.lib_is_green();
            let mut fetch = infra();
            fetch.infra = Some("get_sources_failure".to_owned());
            let mut spent = read(vec![fetch]);
            spent.retries.insert("ci/build".to_owned(), 2);
            fixture.shows(fixture.app(), 'a', vec![Some(spent)]);
            let forge = &fixture.looped.world.forge;
            forge.script_refusal("landed_files", FailureKind::NotFound, "gone");
            let said = fixture.wait('a').lines;
            assert!(said.iter().any(|line| line.ends_with(": undetermined")));
            assert!(said.last().expect("line").starts_with("unreported "));
            assert_eq!(fixture.anomalies(), 0);
        }
    }

    /// A repository without CI owes nothing for long.
    #[test]
    fn a_project_without_ci_ends_the_check() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.lands();
            fixture.lib_is_green();
            let mut state = fixture.looped.world.forge.state();
            state
                .requires_checks
                .insert(fixture.app().to_owned(), false);
            drop(state);
            let outcome = fixture.wait('a');
            assert!(outcome.lines[0].starts_with("pipeline none "));
            assert!(fixture.pace.now() - 1_000_000 < 300);
            assert_eq!((fixture.standings(), fixture.anomalies()), (vec![], 0));
        }
    }

    /// Acceptance 2: a red of the code's keeps its diagnosis until its bug is
    /// filed, once, and told, once, however often it is cut off.
    #[test]
    fn a_red_commit_gets_one_bug_and_one_note() {
        for kind in KINDS {
            let mut fixture = Fixture::new(kind);
            fixture.lands();
            fixture.lib_is_green();
            fixture.shows(fixture.app(), 'a', vec![Some(read(vec![red()]))]);
            assert!(fixture.bug("Early").is_err(), "no red is known yet");
            let said = fixture.wait('a').lines;
            assert!(
                fixture.bug("a | b").is_err(),
                "a refused title is not used again"
            );
            let unreported = format!("unreported {} {}", fixture.app(), sha('a'));
            assert!(said[1].starts_with("failed build-1 "), "{said:?}");
            assert_eq!(said.last(), Some(&unreported));
            fixture.checkpoint();
            // Cut off after the diagnosis.
            fixture.next_session(2);
            let line = format!("post-merge s1 {} {} red", fixture.app(), sha('a'));
            assert_eq!(fixture.next(), [line]);
            let looks = fixture.looks();
            assert_eq!(fixture.wait('a').lines, said);
            assert_eq!(fixture.looks(), looks);
            // Cut off once the issue is there and before anything knows it.
            let before = fixture.run.read("state.tsv");
            let place = fs::read_dir(fixture.looped.dir().join("post-merge"))
                .expect("checks")
                .map(|entry| entry.expect("entry").path())
                .find(|path| path.display().to_string().contains(&sha('a')))
                .expect("the commit's file");
            let filed = fixture.bug("The build broke").expect("found");
            assert!(filed[0].starts_with("filed\t"), "{filed:?}");
            let issue = filed[0].split('\t').nth(1).expect("issue").to_owned();
            forget_report(&place);
            fixture.run.write("state.tsv", &before).expect("state");
            let again = fixture.bug("Main is red").expect("found");
            assert!(again[0].starts_with(&format!("commented\t{issue}\t")));
            assert_eq!(fixture.count("create-issue "), 1);
            assert_eq!(fixture.standings(), [Standing::Bug(issue.clone())]);
            let reported = format!("reported {} {} {issue}", fixture.app(), sha('a'));
            // Reported, but cut off before the note said so: only its end is owed.
            let told = fixture.run.read("state.tsv");
            fixture.run.write("state.tsv", &before).expect("state");
            let owed = format!("post-merge s1 {} {} owed", fixture.app(), sha('a'));
            assert_eq!(fixture.next(), [owed]);
            fixture.run.write("state.tsv", &told).expect("state");
            let third = fixture.bug("Main is red").expect("found");
            assert_eq!(third.last(), Some(&reported));
            // Told, but cut off before that was kept.
            let before = fixture.run.read("state.tsv");
            fixture.checkpoint();
            assert_eq!(fixture.standings(), []);
            fixture.run.write("state.tsv", &before).expect("state");
            fixture.checkpoint();
            assert_eq!((fixture.told(), fixture.standings()), (1, vec![]));
            assert_eq!(fixture.wait('a').lines.last(), Some(&reported));
            assert_eq!(fixture.standings(), []);
        }
    }

    /// The file `place` as a call cut off right after it filed the bug left it.
    fn forget_report(place: &Path) {
        let text = fs::read_to_string(place).expect("progress");
        let mut progress: serde_json::Value = serde_json::from_str(&text).expect("json");
        assert!(progress["title"].is_string());
        progress["reported"] = serde_json::Value::Null;
        fs::write(place, progress.to_string()).expect("progress");
    }

    /// The record of one commit's check says nothing of another's (#10465): a result
    /// filed under the wrong name, or a record that names no commit, leaves the check
    /// to be made.
    #[test]
    fn another_commits_result_ends_no_check() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.lands();
            fixture.lib_is_green();
            let checks = fixture.looped.dir().join("post-merge");
            let file = |of: &str| {
                fs::read_dir(&checks)
                    .expect("checks")
                    .map(|entry| entry.expect("entry").path())
                    .find(|path| {
                        path.file_name().is_some_and(|name| {
                            name.to_string_lossy().starts_with(of)
                                && name.to_string_lossy().ends_with(".json")
                        })
                    })
                    .expect("a record")
            };
            let green = fs::read_to_string(file(&sha('b'))).expect("the lib's");
            // The app's record, then put the lib's in its place.
            fixture.shows(fixture.app(), 'a', vec![Some(read(vec![running()]))]);
            assert_eq!(fixture.wait('a').code, 3);
            let place = file(&sha('a'));
            for other in [green.as_str(), "{}"] {
                fs::write(&place, other).expect("misplaced");
                fixture.shows(fixture.app(), 'a', vec![Some(read(vec![running()]))]);
                assert_eq!(fixture.wait('a').code, 3, "{other}");
                assert_eq!(fixture.standings(), [Standing::Owed], "{other}");
            }
        }
    }

    /// A merge that `step merged` or `step close` records owes its check as a landing's
    /// does (#10465), and one whose commit the forge doesn't name yet isn't recorded.
    #[test]
    fn a_merge_recorded_by_step_owes_its_checks() {
        for kind in KINDS {
            for op in [Op::Merged, Op::Close] {
                let fixture = Fixture::new(kind);
                let n = names(kind);
                let forge = &fixture.looped.world.forge;
                let merges = [(n.app, 7, '1', 'a'), (n.lib, 8, '2', 'b')];
                for (project, number, head, commit) in merges {
                    let pr = format!("{project}{}{number}", n.change);
                    forge.add_change(&pr, "b", &sha(head));
                    let merge_commit = (number == 7).then(|| sha(commit));
                    let change = |change: &mut FakeChange| {
                        change.state = ChangeState::Merged;
                        change.merge_commit = merge_commit;
                    };
                    forge.state().changes.entry(pr).and_modify(change);
                }
                let step = || {
                    let forge = fixture.looped.world.dyn_forge();
                    block_on(steps::step_op(forge, &fixture.run, "s1", &op))
                };
                let refused = step().expect_err("one has no commit yet");
                assert!(refused.contains("no full merge commit of"), "{refused}");
                assert_eq!(fixture.standings(), []);
                let lib = format!("{}{}8", n.lib, n.change);
                let mut state = forge.state();
                state.changes.get_mut(&lib).expect("lib").merge_commit = Some(sha('b'));
                drop(state);
                step().expect("recorded");
                let note = fixture.note();
                for (project, commit) in [(n.app, 'a'), (n.lib, 'b')] {
                    let owed = format!("post-merge owed {project} {}", sha(commit));
                    assert!(note.contains(&owed), "{note}");
                }
            }
        }
    }

    /// A note that says a check is over, set before the merge is recorded, ends nothing
    /// (#10465).
    #[test]
    fn a_notes_words_end_no_check() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            let (app, commit) = (fixture.app(), sha('a'));
            for said in [
                format!("post-merge unknown {app} {commit} already checked"),
                format!("post-merge bug {app} {commit} {app}#9"),
            ] {
                lines(steps::set(&crate::implement_epic_commands::SetArgs {
                    run: fixture.run.dir.clone(),
                    step: "s1".to_owned(),
                    fields: vec![format!("note=mine ; {said}")],
                    force: false,
                }));
                assert_eq!(fixture.note(), "mine");
            }
            fixture.lands();
            assert_eq!(fixture.standings(), [Standing::Owed, Standing::Owed]);
        }
    }

    /// A red that another report covers, or that the session judged to be no
    /// bug, ends with it.
    #[test]
    fn a_red_ends_with_the_report_the_session_names() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.lands();
            fixture.lib_is_green();
            fixture.shows(fixture.app(), 'a', vec![Some(read(vec![red()]))]);
            let issue = format!("{}#9", fixture.app());
            assert!(fixture.reported(&issue).is_err(), "it was not checked yet");
            fixture.wait('a');
            let other = steps::log_anomaly(&fixture.run, "another", "s1", "-", "-");
            assert_eq!(other, Ok(1));
            for wrong in ["9", "A7", "A1", "it is fine", "a/b#x", &issue] {
                assert!(fixture.reported(wrong).is_err(), "{wrong}");
            }
            fixture
                .looped
                .world
                .forge
                .add_issue(&issue, "Main is red", "It is.\n");
            fixture.reported(&issue).expect("reported");
            assert_eq!(fixture.standings(), [Standing::Bug(issue)]);
            fixture.checkpoint();
            assert_eq!((fixture.told(), fixture.standings()), (1, vec![]));
        }
    }

    /// Acceptance 2: an infrastructure red gives one anomaly, also when the
    /// call that logged it was cut off.
    #[test]
    fn an_infrastructure_red_gives_one_anomaly() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.lands();
            fixture.lib_is_green();
            let mut spent = read(vec![infra()]);
            spent.retries.insert("ci/build".to_owned(), 2);
            fixture.shows(fixture.app(), 'a', vec![Some(spent)]);
            let before = fixture.run.read("state.tsv");
            let first = fixture.wait('a').lines;
            assert!(first.last().expect("line").starts_with("anomaly A1 "));
            assert_eq!(fixture.standings(), []);
            fixture.run.write("state.tsv", &before).expect("state");
            fixture.wait('a');
            assert_eq!((fixture.anomalies(), fixture.standings()), (1, vec![]));
        }
    }

    /// Acceptance 3: a call beside a live check waits for it and takes its
    /// result; one beside a dead check goes on itself.
    #[test]
    fn a_surviving_check_is_waited_for() {
        let fixture = Fixture::new(ForgeKind::GitHub);
        fixture.lands();
        fixture.shows(fixture.app(), 'a', vec![Some(read(vec![done("build")]))]);
        let result = fixture.wait('a').lines;
        let looks = fixture.looks();
        let checks = fixture.looped.dir().join("post-merge");
        let file = fs::read_dir(&checks)
            .expect("checks")
            .map(|entry| entry.expect("entry").path())
            .find(|path| path.extension().is_some_and(|end| end == "json"))
            .expect("the commit's file");
        let kept = fs::read_to_string(&file).expect("kept");
        fs::remove_file(&file).expect("file");
        let lock = file.with_extension("lock");
        let holder = StandIn::new();
        fs::write(&lock, format!("{} post-merge x\n", holder.pid())).expect("lock");
        let (then_file, then_lock) = (file, lock.clone());
        let pace = Pace::fake_then(1_000_000, move |now| {
            if now >= 1_000_060 && then_lock.exists() {
                fs::write(&then_file, &kept).expect("result");
                fs::remove_file(&then_lock).expect("unlocked");
            }
        });
        let outcome = fixture.wait_on(&pace, fixture.app(), 'a');
        assert_eq!((outcome.lines, fixture.looks()), (result.clone(), looks));
        assert!(pace.now() >= 1_000_060);
        fs::write(&lock, format!("{} post-merge x\n", holder.pid())).expect("lock");
        drop(holder);
        assert_eq!(fixture.wait('a').lines, result);
        assert!(!lock.exists());
    }

    /// Acceptance 4: the checks that sessions of an older larch left.
    #[test]
    fn an_older_loops_checks_are_taken_over() {
        for kind in KINDS {
            let owed = |project: &str, commit| format!("post-merge owed {project} {}", sha(commit));
            let (app, lib) = (names(kind).app, names(kind).lib);
            let both = format!("{} ; {}", owed(app, 'a'), owed(lib, 'b'));
            // Cut off in its wait, at its limit, or before any check.
            for job in [Some(None), Some(Some(3)), None] {
                let mut fixture = Fixture::new(kind);
                fixture.lands();
                if let Some(code) = job {
                    fixture.old_job(1, code, "", "");
                }
                fixture.as_older();
                fixture.next_session(2);
                assert_eq!((fixture.note(), fixture.anomalies()), (both.clone(), 0));
                // Broken off before a checkpoint, it is taken over again.
                fixture.next_session(3);
                assert_eq!(fixture.note(), both, "{job:?}");
                // A checkpoint gives the epic what was taken over, once.
                fixture.app_is_green();
                fixture.lib_is_green();
                fixture.wait('a');
                fixture.checkpoint();
                fixture.next_session(4);
                assert_eq!(fixture.note(), "");
            }
            let named = format!("post-merge on {}: at the limit", sha('a'));
            let red = "pipeline red failed u\n";
            for (second, said, first, note, anomalies) in [
                // Each has its result.
                (Some(0), "", "", String::new(), 0),
                // The other one of the two has.
                (Some(3), named.as_str(), "", owed(app, 'a'), 1),
                // Whether the bug of a red one was filed is not known.
                (Some(0), "", red, String::new(), 1),
            ] {
                let mut fixture = Fixture::new(kind);
                fixture.lands();
                fixture.old_job(1, Some(0), first, "");
                fixture.old_job(2, second, "", said);
                fixture.as_older();
                fixture.next_session(2);
                assert_eq!((fixture.note(), fixture.anomalies()), (note, anomalies));
            }
        }
    }

    impl Fixture {
        /// The app's commit is green.
        fn app_is_green(&self) {
            self.shows(self.app(), 'a', vec![Some(read(vec![done("build")]))]);
        }
    }
}
