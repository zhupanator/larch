//! `finish` of an epic of protocol 3 on both fake forges (#9574): what keeps the
//! epic open, and that a decision is kept before the close and read after it.
#[cfg(test)]
mod closing_tests {
    use super::super::{
        block_on,
        loop_ledger::loop_ledger_tests::Loop,
        names,
        phases::phases_tests::{checkpoint, larch_runs, looped, session},
    };
    use crate::implement_epic_commands::{
        Outcome, Run,
        closing::{finish, kept_private},
        epic_resolution::{folder, private_lost},
        ledger,
        lifting::loop_dir,
        progress::advance,
        urgent,
        waitlist::add_row,
    };
    use larch_core::{
        implement_epic::{
            blocks,
            closing::Review,
            forge::{Failure, FailureKind, ForgeKind},
            going_on::{Action, Course},
            phases::{Phase, Position},
            resolution::{Account, LeftHarm},
            table::{StateTable, Step, StepKind, StepState, WaitingKind},
        },
        review_engine::subject::{Place, Severity, Unit},
    };
    use larch_test_support::CallHook;
    use std::{collections::BTreeSet, fs, path::PathBuf, sync::Arc};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const WORDS: &str = "The settings have a page.";

    fn at(phase: Phase) -> Position {
        Position {
            phase,
            cycle: 1,
            round: 1,
        }
    }

    /// The records of a review that found nothing.
    fn quiet(epic: &str) -> Review {
        let place = Place {
            subject: epic.to_owned(),
            unit: Unit::Epic { cycle: 1 },
            round: 1,
        };
        Review {
            course: Course {
                position: at(Phase::Closing),
                due: vec![Action::Resolve(Vec::new())],
                decided: vec![(place, "round 1: C0 B0".to_owned())],
            },
            resolution: Some(Account {
                frozen: true,
                ..Account::default()
            }),
            taken: BTreeSet::new(),
            findings: Vec::new(),
            open: Vec::new(),
            unfiled: Vec::new(),
            unseen: Vec::new(),
            smaller: Vec::new(),
            private: Vec::new(),
        }
    }

    /// A defect that stays in `project`, and of which nobody is told.
    fn left_in(project: &str) -> LeftHarm {
        LeftHarm {
            name: "R1".to_owned(),
            project: project.to_owned(),
            severity: Severity::Blocking,
            private: false,
            regression: false,
            what: None,
            told: Vec::new(),
            unmet: Vec::new(),
        }
    }

    /// An epic whose one child is done and whose review is over, at its closing.
    struct Ended {
        looped: Loop,
        run: Run,
    }

    impl Ended {
        fn new(kind: ForgeKind) -> Self {
            let looped = looped(kind);
            larch_runs(3);
            let (run, _) = session(&looped, 1, 3);
            let child = format!("{}#2", names(kind).app);
            let mut step = Step::new("s1", StepKind::Issue, Some(&child));
            step.state = StepState::Done;
            let table = StateTable {
                protocol: 3,
                ..StateTable::new(vec![step])
            };
            run.save_table(&table).expect("table");
            looped
                .world
                .forge
                .state()
                .issues
                .get_mut(&child)
                .expect("child")
                .open = false;
            checkpoint(&looped, &run).expect("first checkpoint");
            for phase in [Phase::GrandReview, Phase::Resolution, Phase::Closing] {
                advance(&run, at(phase)).expect("a legal move");
                checkpoint(&looped, &run).expect("checkpoint");
            }
            Self { looped, run }
        }

        fn finish_with(&self, review: &Result<Review, String>) -> Result<Outcome, String> {
            block_on(finish(
                self.looped.world.dyn_forge(),
                &self.run,
                WORDS,
                |_| review.clone(),
            ))
        }

        fn finish(&self) -> Result<Outcome, String> {
            self.finish_with(&Ok(quiet(self.looped.epic)))
        }

        /// `finish` is refused with these lines, and the epic stays open.
        fn refused(&self, review: &Result<Review, String>, want: &[&str]) {
            let outcome = self.finish_with(review).expect("an answer");
            assert_eq!((outcome.code, outcome.lines), (1, texts(want)));
            assert!(self.is_open());
            assert!(!self.run.exists("summary.md"));
        }

        fn is_open(&self) -> bool {
            self.looped.world.forge.state().issues[self.looped.epic].open
        }

        fn closes(&self) -> usize {
            let calls = self.looped.world.forge.state().calls.clone();
            let closes = calls.iter().filter(|it| it.starts_with("close-epic"));
            closes.count()
        }

        /// The bodies of the epic's comments that keep a decision.
        fn kept(&self) -> Vec<String> {
            let epic = self.looped.world.forge.state().issues[self.looped.epic].clone();
            let all = epic.comments.into_iter().map(|it| it.body);
            all.filter(|it| it.starts_with("<!-- implement-epic:closing:"))
                .collect()
        }
    }

    fn texts(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|it| (*it).to_owned()).collect()
    }

    #[test]
    fn a_whole_epic_is_closed_once_and_its_figures_are_the_records() {
        for kind in KINDS {
            let ended = Ended::new(kind);
            let epic = ended.looped.epic;
            let outcome = ended.finish().expect("finish");
            assert_eq!(
                (outcome.code, &*outcome.lines[0]),
                (0, &*format!("closed {epic}"))
            );
            assert!(!ended.is_open());
            let summary = ended.run.read("summary.md");
            for part in [
                WORDS,
                "Child Issues: 1",
                "The final review: 1 cycle, 1 round.",
                "- cycle 1, round 1: C0 B0",
                "- the epic's own steps: 0 h 0 min, ",
            ] {
                assert!(summary.contains(part), "no `{part}` in {summary}");
            }
            let kept = ended.kept();
            assert_eq!(kept.len(), 1);
            assert!(!kept[0].contains(WORDS), "{}", kept[0]);
            assert!(kept[0].contains("1 cycle, 1 round"), "{}", kept[0]);

            // Asked again it reads the decision, whatever the evidence says now.
            ended.run.write("summary.md", "").expect("lost");
            let again = ended.finish_with(&Err("unread".to_owned())).expect("again");
            assert_eq!(again.lines[0], format!("already-closed {epic}"));
            assert_eq!(ended.run.read("summary.md"), summary);
            assert_eq!(ended.closes(), 1);
        }
    }

    /// B662: work that came in while the decision was written is asked about before the close.
    #[test]
    fn a_child_that_comes_while_the_decision_is_written_keeps_the_epic_open() {
        for (kind, is_new) in KINDS.into_iter().flat_map(|it| [(it, true), (it, false)]) {
            let ended = Ended::new(kind);
            let forge = Arc::clone(&ended.looped.world.forge);
            let (epic, app) = (ended.looped.epic, names(kind).app);
            let child = format!("{app}#{}", if is_new { 9 } else { 2 });
            let of = child.clone();
            let comes = move || {
                if is_new {
                    forge.add_issue(&of, "b", "A leaf.\n");
                }
                let mut state = forge.state();
                let issue = state.issues.get_mut(&of).expect("child");
                issue.parent = Some(epic.to_owned());
                issue.open = true;
                drop(state);
            };
            let hook = [("post_comment".to_owned(), CallHook(Box::new(comes)))];
            ended.looped.world.forge.state().before.extend(hook);
            let outcome = ended.finish().expect("an answer");
            assert_eq!(outcome.code, 1, "{:?}", outcome.lines);
            assert!(outcome.lines[0].contains(&child), "{:?}", outcome.lines);
            assert!(ended.is_open() && !ended.run.exists("summary.md"));
            assert_eq!(ended.closes(), 0);

            let mut state = ended.looped.world.forge.state();
            state.issues.get_mut(&child).expect("child").open = false;
            drop(state);
            assert_eq!(ended.finish().expect("finish").code, 0);
            assert!(!ended.is_open());
        }
    }

    /// The approval of a red default branch's repair is asked for and holds no step, so the
    /// epic closes before it comes.
    #[test]
    fn an_approval_that_holds_no_step_keeps_no_epic_open() {
        for kind in KINDS {
            let ended = Ended::new(kind);
            let separator = if kind == ForgeKind::GitLab { '!' } else { '#' };
            let change = format!("{}{separator}5", names(kind).app);
            add_row(&ended.run, WaitingKind::Approval, &change, &[], "a repair").expect("asked");
            checkpoint(&ended.looped, &ended.run).expect("checkpoint");
            let outcome = ended.finish().expect("finish");
            assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
            assert!(!ended.is_open());
            let again = ended.finish().expect("again").lines;
            assert!(again[0].starts_with("already-closed "), "{again:?}");
        }
    }

    /// Point 1 of #10605: only the operator reads what became of each finding.
    #[test]
    fn what_became_of_the_findings_is_for_the_operator() {
        for kind in KINDS {
            let ended = Ended::new(kind);
            let app = names(kind).app;
            let findings = vec![
                format!(
                    "{app} C1-R1-F1 \"A page is lost\": no repair in a cycle; then `repair` in the resolution: b3, {app}#9, done; checked: it holds"
                ),
                format!("{app} C1-R1-F2 (private): b4, {app}#10, done; checked: it doesn't hold"),
            ];
            let review = Review {
                findings: findings.clone(),
                ..quiet(ended.looped.epic)
            };
            let outcome = ended.finish_with(&Ok(review)).expect("an answer");
            assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
            let summary = ended.run.read("summary.md");
            let [kept] = &ended.kept()[..] else {
                panic!("{:?}", ended.kept());
            };
            for line in findings {
                assert!(summary.contains(&format!("- {line}\n")), "{summary}");
                assert!(!kept.contains(&line), "{kept}");
            }
            assert!(!kept.contains("C1-R1-F"), "{kept}");
        }
    }

    #[test]
    fn a_lost_reply_is_read_from_the_epic() {
        for kind in KINDS {
            let ended = Ended::new(kind);
            let epic = ended.looped.epic;
            let refusal = Failure::new(FailureKind::Timeout, "the close timed out");
            let refusals = [("close_epic".to_owned(), [refusal].into())];
            ended.looped.world.forge.state().refusals.extend(refusals);
            let why = ended.finish().expect_err("it was not closed");
            assert!(why.contains("was not closed: ") && why.contains("Run `finish` again"));
            assert!(ended.is_open() && !ended.run.exists("summary.md"));
            assert_eq!(ended.kept().len(), 1, "decided before the close");

            let lost = "close_epic".to_owned();
            ended.looped.world.forge.state().lost_answers.insert(lost);
            let outcome = ended.finish().expect("finish");
            assert_eq!(outcome.lines[0], format!("closed {epic}"));
            assert_eq!((ended.closes(), ended.kept().len()), (1, 1));
        }
    }

    #[test]
    fn a_new_session_ends_with_the_summary_and_closes_nothing_again() {
        for kind in KINDS {
            let ended = Ended::new(kind);
            let looped = &ended.looped;
            ended.finish().expect("finish");
            let summary = ended.run.read("summary.md");
            // The session broke off before it could tell anybody.
            fs::remove_file(ended.run.dir.join("summary.md")).expect("lost");
            let calls = looped.world.forge.state().calls.len();
            let lines = looped.start_in_scratch().expect("the end");
            assert_eq!(lines[0], "done");
            urgent::note(&lines).expect("`--asap` has nothing to mark");
            let ledger = fs::read_to_string(looped.dir().join("sessions.tsv")).expect("ledger");
            assert!(ledger.trim_end().ends_with("broke off"), "{ledger}");
            assert!(ledger.contains("\tdone\t"), "{ledger}");
            assert_eq!(
                lines.last().expect("a last"),
                "terminal\tlifecycle-finalize"
            );
            // What may be posted is the epic's copy, and the operator's own comes apart.
            let own = looped.dir().join("closing.md");
            assert_eq!(lines[lines.len() - 2], format!("own\t{}", own.display()));
            assert!(fs::read_to_string(own).expect("own").contains(&summary));
            let for_all = lines[1..lines.len() - 2].join("\n") + "\n";
            assert_eq!(for_all, ended.run.read("summary-for-all.md"));
            assert!(
                summary.contains(WORDS) && !for_all.contains(WORDS),
                "{for_all}"
            );

            // Nothing of the run is left on this machine.
            fs::remove_dir_all(looped.dir()).expect("loop directory");
            let lines = looped.start_in_scratch().expect("the end").join("\n");
            assert!(lines.contains("1 cycle, 1 round") && !lines.contains(WORDS));
            assert!(!lines.contains("own\t"), "{lines}");
            assert!(lines.contains("only in the run's files"), "{lines}");
            assert_eq!(looped.world.forge.state().calls.len(), calls);

            // A comment that isn't the run's own proves nothing.
            let mut state = looped.world.forge.state();
            let issue = state.issues.get_mut(looped.epic).expect("epic");
            for comment in &mut issue.comments {
                comment.trusted = false;
                comment.author = "stranger".to_owned();
            }
            drop(state);
            let why = looped.start_in_scratch().expect_err("no decision");
            assert!(why.contains("is closed: there is no run to start"), "{why}");
        }
    }

    /// The operator posts what `loop-end` prints, so their own copy is only named.
    #[test]
    fn what_may_be_posted_comes_apart_from_the_operators_copy() {
        for kind in KINDS {
            let ended = Ended::new(kind);
            ended.finish().expect("finish");
            let summary = ended.run.dir.join("summary.md").display().to_string();
            (ended.looped).hand_back(1, "done", &ended.run.dir, "none", &summary);
            let printed = ended.looped.end();
            assert_eq!(printed[0], "done", "{printed:?}");
            assert!(printed.contains(&format!("own\t{summary}")), "{printed:?}");
            let text = printed.join("\n");
            assert!(text.contains("1 cycle, 1 round") && !text.contains(WORDS));
            assert!(ended.run.read("summary.md").contains(WORDS));
        }
    }

    /// A run that no longer says its form gets no summary printed that may be the operator's.
    #[test]
    fn a_run_that_cannot_be_read_has_its_summary_only_named() {
        let ended = Ended::new(ForgeKind::GitHub);
        ended.finish().expect("finish");
        let summary = ended.run.dir.join("summary.md").display().to_string();
        fs::remove_file(ended.run.dir.join("epic")).expect("lost");
        (ended.looped).hand_back(1, "done", &ended.run.dir, "none", &summary);
        let printed = ended.looped.end();
        assert!(printed.contains(&format!("own\t{summary}")), "{printed:?}");
        assert!(!printed.join("\n").contains(WORDS), "{printed:?}");
    }

    /// The copy that may be posted is the epic's to the letter, without a secret.
    #[test]
    fn the_copy_for_all_is_as_the_epic_has_it() {
        let ended = Ended::new(ForgeKind::GitHub);
        let secret = format!("ghp_{}", "a1B2c3D4e5F6".repeat(3));
        let mut state = ended.looped.world.forge.state();
        let epic = state.issues.get_mut(ended.looped.epic).expect("epic");
        epic.title = format!("[EPIC] Ship {secret}");
        drop(state);
        ended.finish().expect("finish");
        let for_all = ended.run.read("summary-for-all.md");
        assert!(!for_all.contains(&secret), "{for_all}");
        let kept = ended.kept();
        assert!(kept[0].contains(for_all.trim_end()), "{kept:?}");
    }

    #[test]
    fn a_recovered_close_leaves_other_records_alone() {
        let ended = Ended::new(ForgeKind::GitHub);
        let looped = &ended.looped;
        ended.finish().expect("finish");
        let [ledger, own] = ["sessions.tsv", "epic"].map(|name| looped.dir().join(name));
        let text = |path| fs::read_to_string(path).expect("a file of the loop");
        let is_left = |want: &str| {
            fs::write(&ledger, want).expect("ledger");
            assert_eq!(looped.start_in_scratch().expect("the end")[0], "done");
            assert_eq!(text(&ledger), want);
        };
        let rows = text(&ledger);
        let name = text(&own);
        fs::write(&own, "other/app#9\n").expect("epic");
        is_left(&rows);
        fs::write(&own, name).expect("epic");
        // Its last session ended at its limit, and a later one closed the epic.
        let open = rows.trim_end().strip_suffix("\t-\t-").expect("open");
        is_left(&format!("{open}\tlimit\tthree children\n"));
    }

    #[test]
    fn a_comment_that_failed_is_made_by_the_next_finish() {
        for kind in KINDS {
            let ended = Ended::new(kind);
            let mut state = ended.looped.world.forge.state();
            state.issues.get_mut(ended.looped.epic).expect("epic").open = false;
            let refusal = Failure::new(FailureKind::Timeout, "no answer");
            let refusals = [("post_comment".to_owned(), [refusal].into())];
            state.refusals.extend(refusals);
            drop(state);
            ended.finish().expect_err("the comment failed");
            assert_eq!(ended.kept(), texts(&[]));
            ended.finish().expect("finish");
            assert_eq!((ended.kept().len(), ended.closes()), (1, 0));
        }
    }

    /// The epic's copy of the summary says of a private step what the epic's
    /// state does; the one of this machine says all.
    #[test]
    fn the_public_summary_withholds_what_the_state_does() {
        for kind in KINDS {
            for public in [true, false] {
                let ended = Ended::new(kind);
                let app = names(kind).app;
                let lib = names(kind).lib;
                let mut table = ended.run.table().expect("table");
                table.steps[0].issue = Some(format!("{lib}#2"));
                table.steps[0].note = format!("post-merge unknown {app} {} hush", "a".repeat(40));
                ended.run.save_accepting(&table).expect("table");
                ended.looped.world.forge.add_project(app);
                ended.looped.world.forge.add_project(lib);
                let mut state = ended.looped.world.forge.state();
                state.settings.get_mut(lib).expect("lib").public_files = public;
                let child = state.issues[&format!("{app}#2")].clone();
                state.issues.insert(format!("{lib}#2"), child);
                drop(state);
                checkpoint(&ended.looped, &ended.run).expect("checkpoint");
                let done = ended.finish().expect("finish");
                assert_eq!(done.code, 0, "{:?}", done.lines);
                let kept = ended.kept();
                assert_eq!(kept[0].contains("hush"), public, "{kept:?}");
                assert!(kept[0].contains("Unknown result: "), "{kept:?}");
                assert!(ended.run.read("summary.md").contains("hush"));
            }
        }
    }

    #[test]
    fn two_states_on_the_epic_are_no_evidence() {
        let ended = Ended::new(ForgeKind::GitHub);
        let mut state = ended.looped.world.forge.state();
        let issue = state.issues.get_mut(ended.looped.epic).expect("epic");
        let own = blocks::read_block(&issue.body, "state").expect("state");
        let [begin, end] = ["begin", "end"].map(|it| format!("<!-- implement-epic:state:{it} -->"));
        issue.body = format!("{}\n{begin}\n{own}\n{end}\n", issue.body);
        drop(state);
        ended.finish().expect_err("which one counts?");
        assert!(ended.is_open());
        assert_eq!(ended.kept(), texts(&[]));
    }

    #[test]
    fn a_decision_ends_no_epic_that_went_on() {
        for kind in KINDS {
            let ended = Ended::new(kind);
            let looped = &ended.looped;
            ended.finish().expect("finish");
            let set = |open: bool| {
                let mut state = looped.world.forge.state();
                state.issues.get_mut(looped.epic).expect("epic").open = open;
            };
            // Opened again, it got one more step, and a person closed it.
            set(true);
            let mut table = ended.run.table().expect("table");
            let mut step = Step::new("s2", StepKind::Skill, None);
            step.state = StepState::Done;
            table.steps.push(step);
            ended.run.save_table(&table).expect("table");
            checkpoint(looped, &ended.run).expect("checkpoint");
            set(false);
            let why = looped.start_in_scratch().expect_err("not its end");
            assert!(why.contains("is closed: there is no run to start"), "{why}");
        }
    }

    #[test]
    fn a_session_that_was_overtaken_closes_nothing() {
        for kind in KINDS {
            let ended = Ended::new(kind);
            let (next, _) = session(&ended.looped, 2, 3);
            let mut table = next.table().expect("table");
            table.steps[0].note = "another session wrote this".to_owned();
            next.save_table(&table).expect("table");
            checkpoint(&ended.looped, &next).expect("checkpoint");
            let why = ended.finish().expect_err("it is behind");
            assert!(why.contains("a state that this run never loaded"), "{why}");
            assert!(ended.is_open());
            assert_eq!(ended.kept(), texts(&[]));
        }
    }

    /// Another run of the loop of `run`.
    fn beside(run: &Run) -> PathBuf {
        let name = run.dir.file_name().expect("a name").to_string_lossy();
        let other = run.dir.with_file_name(format!("{name}-earlier"));
        fs::create_dir(&other).expect("folder");
        for file in ["epic", "session", ledger::RUN_TSV] {
            fs::copy(run.path(file), other.join(file)).expect("copied");
        }
        other
    }

    #[test]
    fn what_is_missing_keeps_the_epic_open_and_is_named() {
        for kind in KINDS {
            let ended = Ended::new(kind);
            let (epic, app) = (ended.looped.epic, names(kind).app);
            let quiet = || quiet(epic);
            ended.refused(
                &Err("no round is on record".to_owned()),
                &["missing the final review's records: no round is on record"],
            );
            let mut review = quiet();
            review.course.due = vec![Action::Verify { cycle: 1 }];
            review.open = vec![format!("issue for {app} C1-R1-F1")];
            ended.refused(
                &Ok(review),
                &[
                    "missing check of the repairs of cycle 1",
                    &format!("missing issue for {app} C1-R1-F1"),
                ],
            );

            let mut review = quiet();
            review.resolution = None;
            ended.refused(
                &Ok(review),
                &["missing resolution: nothing says that all was looked at"],
            );

            // A defect that stays is told of in an issue that isn't there.
            let mut review = quiet();
            let told = format!("{app}#77");
            review.resolution = Some(Account {
                left: vec![LeftHarm {
                    told: vec![told.clone(), "docs/limits.md".to_owned()],
                    ..left_in(app)
                }],
                frozen: true,
                ..Account::default()
            });
            let outcome = ended.finish_with(&Ok(review)).expect("an answer");
            let want = format!("missing follow-up issue {told}: ");
            assert!(outcome.lines[0].starts_with(&want), "{:?}", outcome.lines);
            assert_eq!((outcome.code, outcome.lines.len()), (1, 1));

            // The private text about it is gone, or is no such text.
            let mut account = Account {
                left: vec![left_in(app)],
                ..Account::default()
            };
            account.left[0].told =
                vec!["the file left-x1-app.md on the machine that ran the epic".to_owned()];
            let gone = ["private record left-x1-app.md of R1"];
            assert_eq!(private_lost(&ended.run, &account).expect("read"), gone);
            let dir = folder(&ended.run);
            fs::create_dir_all(&dir).expect("folder");
            fs::write(dir.join("left-x1-app.md"), "").expect("cut");
            assert_eq!(private_lost(&ended.run, &account).expect("read"), gone);
            let text = format!("# Left in {app}\nIt leaks.\n\n## What was tried\n\nnothing\n");
            fs::write(dir.join("left-x1-app.md"), text).expect("text");
            assert_eq!(private_lost(&ended.run, &account).expect("read"), [""; 0]);
            // The project got another name since: the file keeps the old one.
            let shared = loop_dir(&ended.run).expect("a loop");
            let line = format!("/loops/old\t{app}\tnew/home\t7\tdone\n");
            fs::write(shared.join("relocations.tsv"), line).expect("a move");
            account.left[0].project = "new/home".to_owned();
            assert_eq!(private_lost(&ended.run, &account).expect("read"), [""; 0]);
            account.left[0].project = "a/other".to_owned();
            assert_eq!(private_lost(&ended.run, &account).expect("read"), gone);
            fs::remove_file(shared.join("relocations.tsv")).expect("no move");
            // The summary names each, those of the repairs too.
            let step = ended.run.step_dir("s1").expect("folder");
            fs::create_dir_all(&step).expect("folder");
            fs::write(step.join("private-C1-R1-F1.md"), "").expect("text");
            // So is what the session had for the operator alone.
            let session = ended.run.dir.join("steps/@session");
            fs::create_dir_all(&session).expect("folder");
            fs::write(session.join("private-1.md"), "").expect("text");
            let of_earlier = beside(&ended.run).join("steps/@session");
            fs::create_dir_all(&of_earlier).expect("folder");
            fs::write(of_earlier.join("private-1.md"), "").expect("text");
            let kept = kept_private(&ended.run).expect("read");
            assert_eq!(kept.len(), 4, "{kept:?}");
            assert_ne!(kept[0], kept[1]);
            for own in &kept[..2] {
                assert!(own.ends_with("/steps/@session/private-1.md"), "{own}");
            }
            assert!(kept[2].ends_with("s1/private-C1-R1-F1.md"), "{kept:?}");
            assert!(kept[3].ends_with("/left-x1-app.md"), "{kept:?}");

            // The run is ahead of what the epic holds.
            let mut table = ended.run.table().expect("table");
            let mut step = table.steps[0].clone();
            step.name = "s2".to_owned();
            step.issue = None;
            step.kind = StepKind::Skill;
            step.state = StepState::Todo;
            table.steps.push(step);
            ended.run.save_table(&table).expect("table");
            checkpoint(&ended.looped, &ended.run).expect("checkpoint");
            ended.refused(&Ok(quiet()), &["open step s2 todo"]);
            table.steps[1].state = StepState::Done;
            ended.run.save_table(&table).expect("table");
            ended.refused(
                &Ok(quiet()),
                &["missing checkpoint: the epic's description doesn't say yet that all is done"],
            );
            checkpoint(&ended.looped, &ended.run).expect("checkpoint");
            assert_eq!(ended.finish().expect("finish").code, 0);
        }
    }

    #[test]
    fn an_epic_inside_the_epic_is_named_before_a_close_is_tried() {
        let ended = Ended::new(ForgeKind::GitLab);
        let forge = &ended.looped.world.forge;
        forge.add_issue("g&3", "Later", "Plan.\n");
        let set = |open: bool, parent: Option<&str>| {
            let mut state = forge.state();
            let nested = state.issues.get_mut("g&3").expect("nested");
            nested.open = open;
            nested.parent = parent.map(str::to_owned);
            drop(state);
        };
        for open in [true, false] {
            set(open, Some("g&1"));
            let outcome = ended.finish().expect("an answer");
            assert_eq!((outcome.code, outcome.lines.len()), (1, 1));
            assert!(outcome.lines[0].starts_with("open epic g&3: "));
            assert!(ended.is_open() && ended.closes() == 0);
        }
        // The operator closed it by hand.
        forge.state().issues.get_mut("g&1").expect("epic").open = false;
        let outcome = ended.finish().expect("finish");
        assert_eq!(outcome.lines[0], "already-closed g&1");
        assert!(ended.run.read("summary.md").contains(WORDS));
        assert_eq!(ended.closes(), 0);
        let lines = ended.looped.start_in_scratch().expect("the end");
        assert!(lines[0] == "done" && !lines.iter().any(|it| it.contains(WORDS)));
        assert!(lines.iter().any(|it| it.starts_with("own\t")), "{lines:?}");
    }
}
