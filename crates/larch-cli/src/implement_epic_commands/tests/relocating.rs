//! `loop-relocate` (#10130): a run that its repository's move stopped goes on
//! under the present name.
#[cfg(test)]
mod relocating_tests {
    use super::super::{
        FakeWorkspace, World, block_on, lines,
        loop_ledger::loop_ledger_tests::{Loop, value},
        publishing::publishing_tests::{inputs, place},
        reviewed_at,
    };
    use crate::implement_epic_commands::{
        CheckpointArgs, LoopRelocateArgs, RoundFetchArgs, Run,
        attempts::land,
        binding::Pace,
        checkpoint::checkpoint_verb,
        installation, locks, looping, moving,
        recovering::RECOVERED,
        relocating::{relocate, set_test_break},
        round_files::round_fetch,
    };
    use larch_core::implement_epic::{
        blocks::{self, DurableState},
        forge::{ChangeState, ForgeKind, Moved},
        landing::SentMerge,
        last_line,
        relocation::rename_project,
        rounds::compose_protocol_two_comment,
        table::{StateTable, Step, StepKind, StepState},
    };
    use std::{
        fs,
        path::{Path, PathBuf},
        process::Command,
    };

    const CONTINUATION: &str =
        "#### Where the run stands\nPR a/app#8.\n#### First\nx\n#### Instructions\nx\n";
    const PROSE: &str = "It moved from a/app once.\n";

    /// A loop whose only session a move stopped, and what it left.
    struct Stopped {
        looped: Loop,
        old: PathBuf,
        run: PathBuf,
        number: String,
    }

    fn there(to: &str) -> Moved {
        Moved {
            from: "a/app".to_owned(),
            id: Some(7),
            to: Some(to.to_owned()),
        }
    }

    /// Move `a/app`, its issues and its changes to `new/r` on the forge.
    fn moves(world: &World) {
        let mut state = world.forge.state();
        let issues = std::mem::take(&mut state.issues);
        state.issues = issues
            .into_iter()
            .map(|(name, issue)| (name.replace("a/app#", "new/r#"), issue))
            .collect();
        state
            .moved_projects
            .insert("a/app".to_owned(), there("new/r"));
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git") // lint-raw-git: ok a test's own clone
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .expect("git");
        assert!(output.status.success(), "{args:?}");
        String::from_utf8(output.stdout).expect("text")
    }

    fn stopped() -> Stopped {
        let looped = Loop::new(ForgeKind::GitHub);
        let number = looped.epic.split_once('#').expect("reference").1.to_owned();
        let steps = vec![Step::new("1", StepKind::Issue, Some("a/app#5"))];
        let mut table = StateTable::new(steps);
        table.protocol = 2;
        let state = DurableState {
            table,
            ..DurableState::default()
        };
        let state = blocks::render_state_for(&state, 2);
        let body = blocks::write_block(PROSE, "state", Some(&state)).expect("state");
        looped
            .world
            .forge
            .state()
            .issues
            .get_mut(looped.epic)
            .expect("epic")
            .body = body;
        let started = looped.start();
        let (run, _) = looped.run_limited(1, value(&started, "id"), None);
        let file = run.join("continue.md");
        fs::write(&file, CONTINUATION).expect("continuation");
        let step = run.join("steps/1");
        fs::create_dir_all(step.join("posting/findings-1.md")).expect("step");
        for (name, text) in [
            ("merge-sent.tsv", "a/app#8\n"),
            ("round-1", "2026-01-01T00:00:00Z\ta/app#8\n"),
            ("handback.md", "mr: a/app#8\n"),
            ("inputs-1.md", "pr: a/app#8\n"),
            ("log.md", "- opened a/app#8\n"),
            (
                "posting/findings-1.md/record.json",
                "{\"pr\": \"a/app#8\", \"body\": \"in a/app#8\"}\n",
            ),
        ] {
            fs::write(step.join(name), text).expect(name);
        }
        let clone = step.join("clones/1-1");
        fs::create_dir_all(&clone).expect("clone");
        git(&clone, &["init", "-q"]);
        let url = "https://github.com/a/app.git";
        git(&clone, &["remote", "add", "origin", url]);
        looped.hand_back(1, "blocked", &run, &file.display().to_string(), "none");
        // Its transcript is empty here: a person settled what it left.
        let settled = format!("{}\t-\tnothing runs\n", value(&started, "id"));
        fs::write(looped.dir().join(RECOVERED), settled).expect("settled");
        moves(&looped.world);
        looped.end_as(false).expect("loop-end");
        let old = looped.dir();
        Stopped {
            looped,
            old,
            run,
            number,
        }
    }

    impl Stopped {
        fn relocate(&self, to: &str, dry_run: bool) -> Result<Vec<String>, String> {
            let args = LoopRelocateArgs {
                dir: self.old.clone(),
                from: None,
                to: to.to_owned(),
                dry_run,
            };
            relocate(&args, &Pace::fake(0)).map(|outcome| lines(Ok(outcome)))
        }

        /// `loop-relocate` of the repository of a step.
        fn relocate_step(&self, from: &str, to: &str) -> Result<Vec<String>, String> {
            let args = LoopRelocateArgs {
                dir: self.old.clone(),
                from: Some(from.to_owned()),
                to: to.to_owned(),
                dry_run: false,
            };
            relocate(&args, &Pace::fake(0)).map(|outcome| lines(Ok(outcome)))
        }

        fn body(&self) -> String {
            self.looped.world.forge.state().issues[&format!("new/r#{}", self.number)]
                .body
                .clone()
        }

        /// Every file of the loops and runs, with its text, and the epic's.
        fn all(&self) -> Vec<(PathBuf, String)> {
            let mut found = vec![(PathBuf::new(), self.body())];
            let mut left = vec![self.looped.scratch()];
            while let Some(dir) = left.pop() {
                for entry in fs::read_dir(&dir).expect("directory") {
                    let path = entry.expect("entry").path();
                    if path.is_dir() {
                        left.push(path);
                    } else {
                        let text = fs::read(&path).expect("file");
                        found.push((path, String::from_utf8_lossy(&text).into_owned()));
                    }
                }
            }
            found.sort();
            found
        }

        /// All of the run has the new name, its history the old one, and the
        /// next session starts from it.
        fn goes_on(mut self) {
            let epic = format!("new/r#{}", self.number);
            let body = self.body();
            assert!(body.starts_with(PROSE), "{body}");
            let state = blocks::read_block(&body, "state").expect("state");
            assert!(state.contains("new/r#5") && !state.contains("\ta/app#"));
            assert!(!self.old.exists());
            let read = |name: &str| fs::read_to_string(self.run.join(name)).expect(name);
            for (name, text) in [
                ("epic", format!("{epic}\n")),
                ("continue.md", CONTINUATION.replace("a/app#8", "new/r#8")),
                ("renamed.tsv", "a/app\tnew/r\t7\n".to_owned()),
                ("steps/1/merge-sent.tsv", "new/r#8\n".to_owned()),
                ("steps/1/handback.md", "mr: new/r#8\n".to_owned()),
                ("steps/1/inputs-1.md", "pr: a/app#8\n".to_owned()),
                ("steps/1/log.md", "- opened a/app#8\n".to_owned()),
                (
                    "steps/1/posting/findings-1.md/record.json",
                    "{\"pr\": \"new/r#8\", \"body\": \"in a/app#8\"}\n".to_owned(),
                ),
            ] {
                assert_eq!(read(name), text, "{name}");
            }
            assert!(read("steps/1/round-1").ends_with("\tnew/r#8\n"));
            let clone = self.run.join("steps/1/clones/1-1");
            assert_eq!(
                git(&clone, &["remote", "get-url", "origin"]).trim(),
                "https://github.com/new/r.git"
            );
            let old_epic = self.looped.epic;
            self.looped.epic = Box::leak(epic.clone().into_boxed_str());
            let dir = self.looped.dir();
            assert_eq!(installation::loop_dirs(&epic).expect("record"), [dir]);
            let left = installation::loop_dirs(old_epic).expect("record");
            assert_eq!(left, [] as [PathBuf; 0]);
            // The driver's next session, in the same loop, from the file.
            let started = self.looped.start_limited(
                &self.looped.scratch(),
                Some("2"),
                &[],
                Some(&self.run.join("continue.md")),
                None,
            );
            let started = started.expect("loop-start");
            assert_eq!(value(&started, "session"), "2");
            let (run, _) = self.looped.run_limited(2, value(&started, "id"), None);
            let state = fs::read_to_string(run.join("state.tsv")).expect("state");
            assert!(state.contains("new/r#5"), "{state}");
            drop(self);
        }
    }

    #[test]
    fn a_stopped_run_goes_on_under_the_new_name() {
        let stopped = stopped();
        let before = stopped.all();
        let shown = stopped.relocate("new/r", true).expect("dry run");
        assert_eq!(shown.last().expect("last"), "nothing was changed");
        assert_eq!(stopped.all(), before);
        let told = stopped.relocate("new/r", false).expect("loop-relocate");
        let epic = format!("new/r#{}", stopped.number);
        assert!(told.contains(&format!("epic\t{epic}")), "{told:?}");
        let resume = told.last().expect("last");
        assert!(resume.starts_with(&format!("resume\t/implement-epic {epic}")));
        let after = stopped.all();
        assert_eq!(
            stopped.relocate("new/r", false),
            Ok(vec![format!("relocated already\t{epic}")])
        );
        assert_eq!(stopped.all(), after);
        stopped.goes_on();
    }

    /// Broken off after each write, no session starts, and the same command
    /// ends in the same place.
    #[test]
    fn a_relocation_broken_off_is_finished_by_the_same_command() {
        for writes in 1.. {
            let stopped = stopped();
            set_test_break(Some(writes));
            let broken = stopped.relocate("new/r", false);
            set_test_break(None);
            if broken.is_ok() {
                assert!(writes > 12, "{writes} writes");
                break;
            }
            assert_eq!(broken, Err("broken off".to_owned()), "after {writes}");
            let mut stopped = stopped;
            let old = stopped.looped.epic;
            stopped.looped.epic = Box::leak(format!("new/r#{}", stopped.number).into_boxed_str());
            if stopped.looped.dir().exists() {
                let refused = stopped
                    .looped
                    .start_limited(&stopped.looped.scratch(), Some("2"), &[], None, None)
                    .err();
                // After the last write only the answer was lost.
                if let Some(refused) = refused {
                    assert!(refused.contains("loop-relocate"), "{refused}");
                } else {
                    continue;
                }
            }
            stopped.looped.epic = old;
            stopped.relocate("new/r", false).expect("again");
            stopped.goes_on();
        }
    }

    #[test]
    fn a_loop_that_may_not_be_relocated_is_left_as_it_was() {
        let refused = |change: &dyn Fn(&Stopped), to: &str, words: &str| {
            let stopped = stopped();
            change(&stopped);
            let before = stopped.all();
            let why = stopped.relocate(to, false).expect_err(words);
            assert!(why.contains(words), "{words}: {why}");
            assert_eq!(stopped.all(), before, "{words}");
        };
        // Another repository than the one the old name leads to.
        refused(
            &|_| (),
            "other/r",
            "is new/r now (repository 7), not other/r",
        );
        // The old name answers for itself, or with nothing.
        refused(
            &|stopped| {
                let mut state = stopped.looped.world.forge.state();
                state.moved_projects.clear();
                let epic = state.issues[&format!("new/r#{}", stopped.number)].clone();
                state.issues.insert(stopped.looped.epic.to_owned(), epic);
            },
            "new/r",
            "still answers",
        );
        refused(
            &|stopped| stopped.looped.world.forge.state().moved_projects.clear(),
            "new/r",
            "nothing shows",
        );
        // A new place that could not be read.
        refused(
            &|stopped| {
                let place = Moved {
                    to: None,
                    ..there("new/r")
                };
                let mut state = stopped.looped.world.forge.state();
                state.moved_projects.insert("a/app".to_owned(), place);
            },
            "new/r",
            "its new place is unknown",
        );
        // A session that is not concluded.
        refused(
            &|stopped| {
                let path = stopped.old.join("sessions.tsv");
                let text = fs::read_to_string(&path).expect("ledger");
                let rows = text.replace("\tblocked\ta reason", "\t-\t-");
                assert_ne!(rows, text);
                fs::write(&path, rows).expect("ledger");
            },
            "new/r",
            "is not concluded",
        );
        // A job or an agent that may still act.
        refused(
            &|stopped| fs::remove_file(stopped.old.join(RECOVERED)).expect("settled"),
            "new/r",
            "is not at rest",
        );
        // A live loop, of this very process.
        refused(
            &|stopped| {
                let env = &crate::implement_epic_commands::bindings::env;
                let locks = looping::epic_locks(stopped.looped.epic, &stopped.old, env);
                let line = locks::loop_line(std::process::id(), None, &stopped.old, "x");
                fs::write(locks.expect("locks").looping, line).expect("lock");
            },
            "new/r",
            "a live loop of",
        );
        // A loop of the present name.
        refused(
            &|stopped| {
                let name = stopped.old.file_name().expect("name").to_string_lossy();
                let there = name.replace("a_2fapp", "new_2fr");
                assert_ne!(there, name);
                fs::create_dir(stopped.old.with_file_name(there)).expect("loop");
            },
            "new/r",
            "is a loop of new/r#",
        );
    }

    /// A relocated run lands its step under the new name: a merge sent before
    /// the move is checked and not sent again, and a round record posted under
    /// the old name is fetched (#10130).
    #[test]
    fn a_relocated_run_fetches_and_lands_its_step() {
        let mut stopped = stopped();
        stopped.relocate("new/r", false).expect("loop-relocate");
        let epic = format!("new/r#{}", stopped.number);
        stopped.looped.epic = Box::leak(epic.into_boxed_str());
        let file = stopped.run.join("continue.md");
        let looped = &stopped.looped;
        let started = looped.start_limited(&looped.scratch(), Some("2"), &[], Some(&file), None);
        let started = started.expect("loop-start");
        let (dir, _) = looped.run_limited(2, value(&started, "id"), None);
        let run = Run { dir };
        let step_dir = run.step_dir("1").expect("step");
        // The step's PR, its reviews and the merge that was sent for it.
        let (pr, head) = ("new/r#8".to_owned(), "1".repeat(40));
        let forge = &looped.world.forge;
        forge.add_project("new/r");
        forge.add_change(&pr, "5-x", &head);
        let mut record = inputs(1, &["a/app#8".to_owned()]);
        "1".clone_into(&mut record.step);
        "a/app".clone_into(&mut record.prs[0].source_project);
        let body = compose_protocol_two_comment("1", "inputs-1.md", "x", &record.text());
        place(&looped.world, &pr, &body.expect("body"));
        let mut table = run.table().expect("table");
        let row = table.get_mut("1").expect("row");
        row.state = StepState::Agreed;
        row.mr = vec![pr.clone()];
        row.head = vec![head.clone()];
        run.save_table(&table).expect("table");
        fs::remove_file(step_dir.join("inputs-1.md")).ok();
        let fetched = round_fetch(&RoundFetchArgs {
            run: run.dir.clone(),
            step: "1".to_owned(),
            prs: Vec::new(),
        });
        let fetched = lines(fetched);
        assert!(
            !fetched.iter().any(|line| line.contains("skipped")),
            "{fetched:?}"
        );
        let text = fs::read_to_string(step_dir.join("inputs-1.md")).expect("fetched");
        assert_eq!(text, record.text());
        fs::remove_file(step_dir.join("inputs-1.md")).expect("removed");
        reviewed_at(&step_dir, &head);
        let sent = SentMerge {
            pr: "a/app#8".to_owned(),
            head: head.clone(),
            agreed: head,
            queue: false,
            at: 0,
        };
        let sent = rename_project(&sent.line(), "a/app", "new/r");
        fs::write(step_dir.join("merge-sent.tsv"), sent).expect("sent");
        {
            let mut state = forge.state();
            let change = state.changes.get_mut(&pr).expect("change");
            change.state = ChangeState::Merged;
            change.merge_commit = Some("2".repeat(40));
            state.calls.clear();
        }
        let workspace = FakeWorkspace::default();
        let world = &looped.world;
        let landed = block_on(land(
            world.dyn_forge(),
            &world.pace,
            &run,
            &workspace,
            "1",
            None,
        ));
        let landed = landed.expect("land").join("\n");
        let last = last_line(&landed);
        assert!(last.contains("merged"), "{landed}");
        let calls = forge.state().calls.clone();
        assert!(
            !calls.iter().any(|call| call.starts_with("merge ")),
            "{calls:?}"
        );
        assert!(
            !calls.iter().any(|call| call.contains("a/app")),
            "{calls:?}"
        );
        drop(stopped);
    }

    /// A `checkpoint` after the move is refused with both places, and what it
    /// has not written stays for the one after the relocation (#10130).
    #[test]
    fn a_checkpoint_after_a_move_keeps_what_it_has_not_written() {
        let stopped = stopped();
        let run = Run {
            dir: stopped.run.clone(),
        };
        let mut table = run.table().expect("table");
        table.get_mut("1").expect("row").state = StepState::Review;
        run.save_table(&table).expect("table");
        let transcripts = stopped.looped.scratch().join("transcripts");
        fs::create_dir_all(transcripts.join("subagents")).expect("transcripts");
        let table = run.read("state.tsv");
        let body = stopped.body();
        let why = checkpoint_verb(&CheckpointArgs {
            run: run.dir.clone(),
            transcripts: Some(transcripts),
            late: false,
            epic_closed: false,
            note: None,
        })
        .map(|_| ())
        .expect_err("moved");
        assert!(why.contains("a/app has moved to new/r"), "{why}");
        assert!(why.contains("loop-relocate"), "{why}");
        assert_eq!(run.read("state.tsv"), table);
        assert_eq!(stopped.body(), body);
        stopped.relocate("new/r", false).expect("loop-relocate");
        let table = run.table().expect("table");
        let row = table.get("1").expect("row");
        assert_eq!(row.state, StepState::Review);
        assert_eq!(row.issue.as_deref(), Some("new/r#5"));
    }

    /// A step's repository moved, and the epic's did not: the loop keeps its
    /// name and place, and only that repository's is changed.
    #[test]
    fn a_steps_repository_is_relocated_alone() {
        let stopped = stopped();
        let read = |name: &str| fs::read_to_string(stopped.run.join(name)).expect(name);
        // Back where it was: here only the step's `b/lib` moves, to `c/lib`.
        let mut state = stopped.looped.world.forge.state();
        state.moved_projects.clear();
        let name = format!("new/r#{}", stopped.number);
        let mut epic = state.issues.remove(&name).expect("epic");
        epic.body = epic.body.replace("a/app#5", "b/lib#5");
        state.issues.insert(stopped.looped.epic.to_owned(), epic);
        let place = Moved {
            from: "b/lib".to_owned(),
            ..there("c/lib")
        };
        state.moved_projects.insert("b/lib".to_owned(), place);
        drop(state);
        fs::write(stopped.run.join("steps/1/round-1"), "x\tb/lib!8\n").expect("round");
        let told = stopped.relocate_step("b/lib", "c/lib").expect("relocated");
        assert_eq!(told[0], "relocate\tb/lib\tc/lib");
        assert!(stopped.old.exists());
        assert_eq!(read("epic").trim(), stopped.looped.epic);
        assert_eq!(read("steps/1/round-1"), "x\tc/lib!8\n");
        assert_eq!(read("steps/1/merge-sent.tsv"), "a/app#8\n");
        let body = stopped.looped.world.forge.state().issues[stopped.looped.epic]
            .body
            .clone();
        assert!(
            body.contains("c/lib#5") && !body.contains("b/lib#5"),
            "{body}"
        );
        let record = installation::loop_dirs(stopped.looped.epic).expect("record");
        assert_eq!(record, std::slice::from_ref(&stopped.old));
        let again = stopped.relocate_step("b/lib", "c/lib").expect("again");
        assert_eq!(
            again,
            [format!("relocated already\t{}", stopped.looped.epic)]
        );
        // One that has not moved.
        let why = stopped
            .relocate_step("d/lib", "e/lib")
            .expect_err("not moved");
        assert!(why.contains("nothing shows"), "{why}");
    }

    /// The record of a move to another installation goes along.
    #[test]
    fn the_evidence_of_an_installation_move_goes_along() {
        let stopped = stopped();
        let old = stopped.looped.epic;
        let name = stopped.old.file_name().expect("name").to_string_lossy();
        installation::note_moved(old, &name, true).expect("evidence");
        // Evidence with no record is damage, and stops the relocation there.
        let refused = stopped.relocate("new/r", false).expect_err("damaged");
        assert!(refused.contains("cannot tell"), "{refused}");
        installation::note_moved(old, &name, false).expect("evidence");
        stopped.relocate("new/r", false).expect("again");
        assert!(moving::seen(old).expect("no record").is_none());
        stopped.goes_on();
    }
}
