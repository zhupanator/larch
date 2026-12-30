//! What is left of protocol 1, larch 58's: an epic, a loop or a run of it is
//! refused by one message, and nothing of it is changed, on the forge or on
//! disk. `protocol.rs` has the check before every verb.
#[cfg(test)]
mod old_epics_tests {
    use super::super::{
        World, block_on,
        loop_ledger::loop_ledger_tests::{Loop, finished, value},
    };
    use crate::implement_epic_commands::{
        LoopRelocateArgs, RecordSessionArgs, Run,
        binding::Pace,
        checkpoint::checkpoint,
        looping::{end_loop, loop_dir, record_answer},
        record_session::record_session,
        relocating::relocate,
        rule::{Change, write_change},
    };
    use larch_core::implement_epic::{
        blocks::{self, DurableState},
        forge::ForgeKind,
        settings::{Settings, protocol_1_refused},
        table::{StateTable, Step, StepKind},
    };
    use larch_test_support::BodyEdit;
    use std::{
        collections::BTreeMap,
        fs,
        path::{Path, PathBuf},
    };

    /// A description as larch 58 wrote it: a state block with no protocol.
    fn old_body() -> String {
        let table = StateTable::new(vec![Step::new("s1", StepKind::Issue, Some("acme/app#2"))]);
        let state = blocks::render_state(&DurableState {
            table,
            ..DurableState::default()
        });
        blocks::write_block("Plan.\n", "state", Some(&state)).expect("state")
    }

    fn set_body(world: &World, epic: &str, body: &str) {
        let mut state = world.forge.state();
        state.issues.get_mut(epic).expect("epic").body = body.to_owned();
    }

    /// Every file under `dir`, with its bytes.
    fn tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut files = BTreeMap::new();
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                files.insert(path.clone(), Vec::new());
                files.extend(tree(&path));
            } else {
                let bytes = fs::read(&path).expect("file");
                files.insert(path, bytes);
            }
        }
        files
    }

    /// Larch 58's loop directory of the epic: sessions 1 and 3, the newest
    /// one's hand-back `verdict`, and answers the operator gave since.
    fn old_loop(looped: &Loop, verdict: Option<&str>, answers: bool) -> PathBuf {
        let old = loop_dir(&looped.scratch(), looped.epic);
        fs::create_dir_all(&old).expect("old");
        fs::write(old.join("epic"), format!("{}\n", looped.epic)).expect("epic");
        fs::write(old.join("sessions"), "1\n3\n").expect("sessions");
        if let Some(verdict) = verdict {
            let summary = if verdict == "done" { "/s.md" } else { "none" };
            let text = format!(
                "session: 3\nverdict: {verdict}\nrun: /r\ncontinuation: /c\nsummary: {summary}\nwhy: w\n"
            );
            fs::write(old.join("session-3.md"), text).expect("hand-back");
        }
        if answers {
            fs::write(old.join("answers.md"), "## q1\ngo\n").expect("answers");
        }
        old
    }

    /// `loop-start` is refused for `what`, twice alike, and neither the
    /// scratch directory nor the epic changes.
    fn refuses(looped: &Loop, what: &str) {
        let files = tree(&looped.scratch());
        let body = looped.world.forge.state().issues[looped.epic].body.clone();
        let calls = looped.world.forge.state().calls.clone();
        for _ in 0..2 {
            assert_eq!(
                looped.start_in_scratch(),
                Err(protocol_1_refused(what)),
                "{what}"
            );
        }
        assert_eq!(tree(&looped.scratch()), files);
        let issue = looped.world.forge.state().issues[looped.epic].clone();
        assert_eq!((issue.body, issue.comments.len()), (body, 0));
        assert_eq!(looped.world.forge.state().calls, calls);
    }

    #[test]
    fn loop_start_leaves_an_old_epic_and_its_loop_as_they_are() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            // The records on the epic tell, with or without a loop here.
            let looped = Loop::new(kind);
            set_body(&looped.world, looped.epic, &old_body());
            refuses(&looped, "the epic's state block");
            old_loop(&looped, Some("next"), false);
            refuses(&looped, "the epic's state block");

            // A closed one needs no other larch.
            let mut state = looped.world.forge.state();
            state.issues.get_mut(looped.epic).expect("epic").open = false;
            drop(state);
            fs::remove_dir_all(looped.scratch()).expect("no loop");
            assert_eq!(
                looped.start_in_scratch(),
                Err(format!(
                    "{} is closed: there is no run to start",
                    looped.epic
                ))
            );

            // Its running loop does, before its first records and after.
            for (verdict, answers) in [
                (None, false),
                (Some("next"), false),
                (Some("blocked"), true),
            ] {
                let looped = Loop::new(kind);
                let old = old_loop(&looped, verdict, answers);
                refuses(&looped, &old.display().to_string());
            }
            let looped = Loop::new(kind);
            let old = old_loop(&looped, None, false);
            fs::write(old.join("session-3.md"), "junk\n").expect("hand-back");
            fs::write(old.join("broken"), "\n").expect("broken");
            refuses(&looped, &old.display().to_string());
        }
    }

    /// An ended loop of larch 58, or a lone run of it, whose epic has no
    /// records: the epic was begun, so it is not taken for a new one. Once
    /// the epic has records of protocol 2, they are only left as they are.
    #[test]
    fn an_epic_begun_by_larch_58_is_not_taken_for_a_new_one() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let ended = |looped: &Loop, verdict| old_loop(looped, Some(verdict), false);
            for verdict in ["done", "tripwire", "blocked"] {
                let looped = Loop::new(kind);
                let old = ended(&looped, verdict);
                refuses(&looped, &old.display().to_string());
            }
            let looped = Loop::new(kind);
            let run = looped.scratch().join("implement-epic/a-app-1-Ab12Cd");
            fs::create_dir_all(&run).expect("run");
            fs::write(run.join("epic"), format!("{}\n", looped.epic)).expect("epic");
            fs::write(run.join("state.tsv"), "").expect("state");
            refuses(&looped, &run.display().to_string());
            // Another epic's says nothing of this one.
            fs::write(run.join("epic"), "other/x#9\n").expect("epic");
            looped.start();

            let looped = Loop::new(kind);
            let old = ended(&looped, "tripwire");
            let state = blocks::render_state_for(&DurableState::default(), 2);
            let body = blocks::write_block("Plan.\n", "state", Some(&state)).expect("state");
            set_body(&looped.world, looped.epic, &body);
            let files = tree(&old);
            let printed = looped.start();
            assert_eq!(value(&printed, "loop"), looped.dir().display().to_string());
            assert_eq!(tree(&old), files);
        }
    }

    /// The new loop's own directory: pinned to 1, or a loop of protocol 2
    /// that lost its pin or has a damaged one, it is refused; one that only
    /// a broken-off first start made goes on.
    #[test]
    fn loop_start_reads_the_pin_of_the_loop_it_goes_on_with() {
        let kind = ForgeKind::GitHub;
        let looped = Loop::new(kind);
        fs::create_dir_all(looped.dir()).expect("dir");
        fs::write(looped.dir().join("migration.md"), "kept s1\n").expect("migration");
        let id = value(&looped.start(), "id").to_owned();
        let run = looped.run(1, &id);
        let next = run.join("continue.md");
        fs::write(
            &next,
            "#### Where the run stands\nx\n#### First\nx\n#### Instructions\nx\n",
        )
        .expect("continuation");
        looped.hand_back(1, "next", &run, &next.display().to_string(), "none");
        looped.end();

        let pin = looped.dir().join("protocol");
        fs::write(&pin, "1\n").expect("pin");
        refuses_pin(
            &looped,
            &protocol_1_refused(&looped.dir().display().to_string()),
        );
        fs::write(&pin, "x\n").expect("pin");
        refuses_pin(&looped, "`x` is not a protocol (1 or 2)");
        fs::write(&pin, "").expect("pin");
        refuses_pin(&looped, "`` is not a protocol (1 or 2)");
        fs::remove_file(&pin).expect("no pin");
        refuses_pin(&looped, "lost its `protocol` file: nothing was changed");
        fs::write(&pin, "2\n").expect("pin");
        assert_eq!(value(&looped.start(), "session"), "2");
    }

    /// `loop-start` is refused with `why` in its message, nothing changed.
    fn refuses_pin(looped: &Loop, why: &str) {
        let files = tree(&looped.scratch());
        let refused = looped.start_in_scratch().expect_err("refused");
        assert!(refused.contains(why), "{refused}");
        assert_eq!(tree(&looped.scratch()), files);
    }

    /// The verbs that take a loop or a run themselves, called past the check
    /// before every verb, change nothing of an old one.
    #[test]
    fn a_loop_of_larch_58_is_not_ended_answered_or_moved() {
        let looped = Loop::new(ForgeKind::GitHub);
        let old = old_loop(&looped, Some("done"), false);
        fs::write(old.join("asked.tsv"), "q1\tWhich?\n").expect("asked");
        let files = tree(&looped.scratch());
        let refused = protocol_1_refused(&old.display().to_string());
        let pace = Pace::fake(0);
        assert_eq!(
            end_loop(&old, &|_| None, &pace).map(drop),
            Err(refused.clone())
        );
        assert_eq!(
            record_answer(&old, "q1", "go", None, &pace).map(drop),
            Err(refused.clone())
        );
        let args = LoopRelocateArgs {
            dir: old,
            from: None,
            to: "new/name".to_owned(),
            dry_run: false,
        };
        assert_eq!(relocate(&args, &pace).map(drop), Err(refused));
        assert_eq!(tree(&looped.scratch()), files);
    }

    /// `loop-end` of a session whose run is of protocol 1, or has a damaged
    /// pin, is refused, nothing changed: not the loop, the run or its clones.
    #[test]
    fn loop_end_refuses_a_session_s_old_or_damaged_run() {
        for (pin, why) in [
            (Some("1\n"), "is of protocol 1, larch 58's"),
            (Some("x\n"), "`x` is not a protocol (1 or 2)"),
            (None, "lost its `protocol` file"),
        ] {
            let looped = Loop::new(ForgeKind::GitHub);
            let run = done(&looped);
            match pin {
                Some(pin) => fs::write(run.join("protocol"), pin).expect("pin"),
                None => fs::remove_file(run.join("protocol")).expect("no pin"),
            }
            let files = tree(&looped.scratch());
            let refused = looped.end_as(false).expect_err("refused");
            assert!(refused.contains(why), "{pin:?}: {refused}");
            assert_eq!(tree(&looped.scratch()), files, "{pin:?}");
        }
    }

    /// The cleaning at a loop's end leaves the clones of another run of the
    /// epic, one of larch 58, and still deletes its own.
    #[test]
    fn the_end_of_a_loop_cleans_no_run_of_larch_58() {
        let looped = Loop::new(ForgeKind::GitHub);
        let run = done(&looped);
        let old = run.with_file_name("a-app-1-Ab12Cd");
        fs::create_dir_all(old.join("clones/s1-own-1/target")).expect("clone");
        fs::write(old.join("epic"), format!("{}\n", looped.epic)).expect("epic");
        fs::write(old.join("clones/s1-own-1/work.rs"), "mine\n").expect("work");
        let files = tree(&old);
        assert_eq!(looped.end()[0], "done");
        assert_eq!(tree(&old), files);
    }

    /// Session 1 of a new loop, done, with a clone in its run: the run.
    fn done(looped: &Loop) -> PathBuf {
        let id = value(&looped.start(), "id").to_owned();
        let run = looped.run(1, &id);
        let clone = run.join("clones/s1-own-1");
        fs::create_dir_all(&clone).expect("clone");
        fs::write(clone.join("work.rs"), "mine\n").expect("work");
        let summary = finished(&run);
        looped.hand_back(1, "done", &run, "none", &summary.display().to_string());
        run
    }

    /// Protocol 1's records that reach the epic between a protocol-2
    /// writer's read and its write stay as they are: a checkpoint, `rule` and
    /// `Parallel:` read the description again and refuse it.
    #[test]
    fn records_of_protocol_1_are_not_written_over() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let refused = protocol_1_refused("the epic's state block");
            for late in [false, true] {
                let looped = Loop::new(kind);
                let id = value(&looped.start(), "id").to_owned();
                let run = Run {
                    dir: looped.run(1, &id),
                };
                let table =
                    StateTable::new(vec![Step::new("s1", StepKind::Issue, Some("acme/app#2"))]);
                run.save_table(&table).expect("table");
                let world = &looped.world;
                let put = || {
                    if late {
                        set_body(world, looped.epic, "Plan.\n");
                        let edit = BodyEdit::Replace(old_body());
                        world.forge.state().body_edits.push_back(edit);
                    } else {
                        set_body(world, looped.epic, &old_body());
                    }
                };
                let left = |why: Result<(), String>| {
                    assert_eq!(why, Err(refused.clone()), "late {late}");
                    assert_eq!(world.forge.state().issues[looped.epic].body, old_body());
                };
                let transcripts = world.scratch().join("transcripts");
                fs::create_dir_all(transcripts.join("subagents")).expect("transcripts");
                put();
                left(
                    block_on(checkpoint(
                        world.dyn_forge(),
                        &run,
                        Some(&transcripts),
                        false,
                        false,
                    ))
                    .map(drop),
                );
                let entry = ["- a rule".to_owned()];
                let project = "acme/app";
                for change in [Change::Rule(&entry), Change::Parallel { project, n: 2 }] {
                    put();
                    left(
                        block_on(write_change(
                            world.dyn_forge(),
                            &world.pace,
                            &Settings::default(),
                            looped.epic,
                            &change,
                        ))
                        .map(drop),
                    );
                }
            }
        }
    }

    /// `record-session --key`, which has no run to tell the protocol, writes
    /// no costs to an epic of protocol 1.
    #[test]
    fn record_session_without_a_run_reads_the_epic_s_protocol() {
        let looped = Loop::new(ForgeKind::GitHub);
        set_body(&looped.world, looped.epic, &old_body());
        let args = RecordSessionArgs {
            epic: looped.epic.to_owned(),
            session: 1,
            run: None,
            key: Some("20260101T000000Z".to_owned()),
            transcript: Some(looped.transcript.clone()),
            note: "lost".to_owned(),
        };
        assert_eq!(
            record_session(&args).map(drop),
            Err(protocol_1_refused("the epic's state block"))
        );
        let comments = looped.world.forge.state().issues[looped.epic]
            .comments
            .len();
        assert_eq!(comments, 0);
    }
}
