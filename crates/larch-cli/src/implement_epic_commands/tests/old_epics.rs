//! An epic whose records are of protocol 1, and a loop or run directory whose
//! `protocol` file is not `2`: refused, with nothing changed on the forge or on
//! disk. `protocol.rs` has the check before every verb.
#[cfg(test)]
pub mod old_epics_tests {
    use super::super::{
        World, block_on,
        loop_ledger::loop_ledger_tests::{Loop, finished, value},
    };
    use crate::implement_epic_commands::{
        LoopRelocateArgs, MigrateArgs, Run,
        binding::Pace,
        bindings::runs,
        check_pin,
        checkpoint::checkpoint,
        looping::{end_loop, record_answer},
        migrating::migrate,
        origins::record_report,
        relocating::relocate,
        rule::{Change, write_change},
        waitlist::add_row,
    };
    use larch_core::implement_epic::{
        blocks::{self, DurableState},
        forge::ForgeKind,
        settings::Settings,
        table::{StateTable, Step, StepKind, WaitingKind},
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
    pub fn tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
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

    /// `loop-start` is refused for `what`, twice alike, and neither the
    /// scratch directory nor the epic changes.
    fn refuses(looped: &Loop, what: &str) {
        let files = tree(&looped.scratch());
        let body = looped.world.forge.state().issues[looped.epic].body.clone();
        let calls = looped.world.forge.state().calls.clone();
        for _ in 0..2 {
            assert_eq!(
                looped.start_in_scratch(),
                runs().check(what, 1).map(|()| Vec::new()),
                "{what}"
            );
        }
        assert_eq!(tree(&looped.scratch()), files);
        let issue = looped.world.forge.state().issues[looped.epic].clone();
        assert_eq!((issue.body, issue.comments.len()), (body, 0));
        assert_eq!(looped.world.forge.state().calls, calls);
    }

    /// An epic with records of protocol 1 is refused by `loop-start`; one that
    /// no run recorded anything on starts.
    #[test]
    fn loop_start_leaves_an_old_epic_and_starts_a_new_one() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let looped = Loop::new(kind);
            set_body(&looped.world, looped.epic, &old_body());
            refuses(&looped, "the epic's state block");
            set_body(&looped.world, looped.epic, "Plan.\n");
            assert_eq!(value(&looped.start(), "session"), "1");
        }
    }

    /// The loop's own directory with a `protocol` file that holds something
    /// else than `2` or is lost is refused; one that only a broken-off first
    /// start made goes on.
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
        for (text, found) in DAMAGED {
            put_pin(&pin, text);
            let files = tree(&looped.scratch());
            let refused = looped.start_in_scratch().expect_err("refused");
            assert!(refused.contains(found), "{refused}");
            assert_eq!(tree(&looped.scratch()), files);
        }
        fs::write(&pin, "2\n").expect("pin");
        assert_eq!(value(&looped.start(), "session"), "2");
    }

    /// Pins that are not protocol 2's, and what the refusal says of them.
    const DAMAGED: [(Option<&str>, &str); 7] = [
        (Some("1\n"), "is of protocol 1"),
        (Some("3\n"), "is of protocol 3"),
        (Some("x\n"), "holds `x`"),
        (Some("2\n\n"), "holds `2\\n`"),
        (Some(" 2\n"), "holds ` 2`"),
        (Some(""), "holds ``"),
        (None, "is missing"),
    ];

    fn put_pin(file: &Path, text: Option<&str>) {
        match text {
            Some(text) => fs::write(file, text).expect("pin"),
            None => fs::remove_file(file).expect("no pin"),
        }
    }

    /// The verbs that find or check their loop themselves change nothing of
    /// one with such a pin.
    #[test]
    fn a_loop_of_another_protocol_is_not_ended_answered_moved_or_migrated() {
        let looped = Loop::new(ForgeKind::GitHub);
        looped.start();
        let dir = looped.dir();
        let pace = Pace::fake(0);
        for (text, found) in DAMAGED {
            put_pin(&dir.join("protocol"), text);
            let files = tree(&looped.scratch());
            let refused = check_pin(&dir).expect_err("refused");
            assert!(refused.contains(found), "{refused}");
            let relocated = LoopRelocateArgs {
                dir: dir.clone(),
                from: None,
                to: "new/name".to_owned(),
                dry_run: false,
            };
            let migrated = MigrateArgs {
                scratch: looped.scratch(),
                epic: looped.epic.to_owned(),
                step: "s1".to_owned(),
                head: format!("acme/app#7={}", "a".repeat(40)),
                dry_run: false,
            };
            for said in [
                end_loop(&dir, &|_| None, &pace).map(drop),
                record_answer(&dir, "q1", "go", None, &pace).map(drop),
                relocate(&relocated, &pace).map(drop),
                migrate(&migrated).map(drop),
            ] {
                assert_eq!(said, Err(refused.clone()), "{text:?}");
            }
            assert_eq!(tree(&looped.scratch()), files);
        }
    }

    /// `loop-end` of a session whose run has such a pin is refused, nothing
    /// changed: not the loop, the run or its clones; also where the end finds
    /// the run itself, its hand-back broken.
    #[test]
    fn loop_end_refuses_a_session_s_damaged_run() {
        for (text, found) in DAMAGED {
            let looped = Loop::new(ForgeKind::GitHub);
            let run = done(&looped);
            put_pin(&run.join("protocol"), text);
            for _ in 0..2 {
                let files = tree(&looped.scratch());
                let refused = looped.end_as(false).expect_err("refused");
                assert!(refused.contains(found), "{text:?}: {refused}");
                assert_eq!(tree(&looped.scratch()), files, "{text:?}");
                fs::write(looped.dir().join("session-1.md"), "junk\n").expect("hand-back");
            }
        }
    }

    /// The run of the session under way with such a pin takes no answer and no
    /// report, and nothing of them is kept in its loop.
    #[test]
    fn a_damaged_active_run_takes_no_answer_and_no_report() {
        for (text, found) in DAMAGED {
            let looped = Loop::new(ForgeKind::GitHub);
            let id = value(&looped.start(), "id").to_owned();
            let run = looped.run(1, &id);
            let opened = Run { dir: run.clone() };
            let table = StateTable::new(vec![Step::new("s1", StepKind::Issue, None)]);
            opened.save_table(&table).expect("table");
            let holds = ["s1".to_owned()];
            add_row(&opened, WaitingKind::Question, "q1", &holds, "Go on?").expect("question");
            put_pin(&run.join("protocol"), text);
            let files = tree(&looped.scratch());
            let (dir, pace) = (looped.dir(), Pace::fake(0));
            for refused in [
                record_answer(&dir, "q1", "Yes.", None, &pace).map(drop),
                record_report(&dir, "a", "A report.", looped.root(), &pace).map(drop),
            ] {
                let why = refused.expect_err("refused");
                assert!(why.contains(found), "{text:?}: {why}");
            }
            assert_eq!(tree(&looped.scratch()), files, "{text:?}");
        }
    }

    /// Of a session's two runs, the one that its end is of tells: with the
    /// hand-back of the older rejected, that is the newer.
    #[test]
    fn loop_end_reads_the_pin_of_the_run_it_ends() {
        for (text, found) in DAMAGED {
            let looped = Loop::new(ForgeKind::GitHub);
            let id = value(&looped.start(), "id").to_owned();
            let runs = [looped.run(1, &id), looped.run(1, &id)];
            looped.hand_back(1, "next", &runs[0], "/none.md", "none");
            let pins = runs.map(|run| run.join("protocol"));
            put_pin(&pins[1], text);
            let files = tree(&looped.scratch());
            let refused = looped.end_as(false).expect_err("refused");
            assert!(refused.contains(found), "{text:?}: {refused}");
            assert_eq!(tree(&looped.scratch()), files, "{text:?}");
            fs::write(&pins[1], "2\n").expect("pin");
            put_pin(&pins[0], text);
            assert!(looped.end()[0].starts_with("start\tbroken\t"), "{text:?}");
        }
    }

    /// Another run of the epic with such a pin stops no loop whose own pin is
    /// fine: it starts, ends and cleans its own clones, and leaves that run's.
    #[test]
    fn a_damaged_run_beside_it_stops_no_loop_and_is_left() {
        // A sound pin first: that run's clone does go, so the others could.
        for text in [Some("2\n")]
            .into_iter()
            .chain(DAMAGED.map(|(text, _)| text))
        {
            let looped = Loop::new(ForgeKind::GitHub);
            let old = looped.scratch().join("implement-epic/a-app-1-Ab12Cd");
            let clone = old.join("steps/s1/clones/own-1");
            fs::create_dir_all(&clone).expect("clone");
            fs::write(old.join("epic"), format!("{}\n", looped.epic)).expect("epic");
            fs::write(old.join("session"), "1 20260101T000000Z\n").expect("session");
            fs::write(old.join("protocol"), "2\n").expect("pin");
            put_pin(&old.join("protocol"), text);
            let files = tree(&old);
            let run = done(&looped);
            let ended = looped.end_as(false).expect("loop-end");
            assert_eq!(ended[0], "done", "{text:?}");
            if text == Some("2\n") {
                assert!(!clone.exists(), "{ended:?}");
            } else {
                assert_eq!(tree(&old), files, "{text:?}");
            }
            assert!(!run.join("steps/s1/clones/own-1").exists(), "{ended:?}");
        }
    }

    /// Session 1 of a new loop, done, with a clone in its run: the run.
    fn done(looped: &Loop) -> PathBuf {
        let id = value(&looped.start(), "id").to_owned();
        let run = looped.run(1, &id);
        let opened = Run { dir: run.clone() };
        let table = StateTable::new(vec![Step::new("s1", StepKind::Issue, None)]);
        opened.save_table(&table).expect("table");
        let clone = run.join("steps/s1/clones/own-1");
        fs::create_dir_all(&clone).expect("clone");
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
            for late in [false, true] {
                let looped = Loop::new(kind);
                let id = value(&looped.start(), "id").to_owned();
                let run = Run {
                    dir: looped.run(1, &id),
                };
                let refused = runs().check("the epic's state block", 1).expect_err("old");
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
}
