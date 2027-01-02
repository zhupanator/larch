//! The protocol an epic is pinned to and, under protocol 3, its phase (#9548),
//! on both fake forges: what a start and a checkpoint keep, and that each
//! refusal leaves the epic as it is.
#[cfg(test)]
pub(super) mod phases_tests {
    use super::super::{
        ODD_FOLDER, block_on,
        loop_ledger::loop_ledger_tests::{Loop, value},
        names,
        whole_run::scenario_k::install,
        words,
    };
    use crate::implement_epic_commands::{
        FileArgs, ImplementEpicCommand, Run, StartRunArgs,
        binding::Pace,
        bindings::{TEST_ACTIVE_PROTOCOL, TEST_NEWEST_PROTOCOL, runs, set_test_var, state_dir},
        carrying,
        checkpoint::{checkpoint_with, start_run},
        dispatch,
        ledger::v2_loop_dir,
        steps::continuation as continuation_verb,
    };
    use clap::Parser as _;
    use larch_core::implement_epic::{
        blocks::{self, parts},
        forge::{Branch, Comment, ForgeKind, RunForge as _},
        phases::{Phase, Position, Progress, Responsible},
        protocol::ACTIVE,
        table::{StateTable, Step, StepKind, StepState},
    };
    use std::{fs, path::PathBuf};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const REVIEW: Position = Position {
        phase: Phase::GrandReview,
        cycle: 1,
        round: 1,
    };

    /// From here on this larch runs protocols up to `newest`.
    pub(in crate::implement_epic_commands::tests) fn larch_runs(newest: u8) {
        set_test_var(TEST_NEWEST_PROTOCOL, &newest.to_string());
    }

    /// From here on this larch begins new epics on protocol 2, and goes on with those
    /// of protocol 3 (#9577).
    pub(in crate::implement_epic_commands::tests) fn turned_back() {
        larch_runs(3);
        set_test_var(TEST_ACTIVE_PROTOCOL, "2");
    }

    /// A loop of larch 99.1.0, on an epic with one child.
    pub(in crate::implement_epic_commands::tests) fn looped(kind: ForgeKind) -> Loop {
        begun(Loop::new(kind))
    }

    /// `looped`, whose epic has a child.
    fn begun(looped: Loop) -> Loop {
        let kind = looped.world.forge.kind();
        let root = looped.root();
        fs::create_dir_all(root.join(".claude-plugin")).expect("plugin");
        let plugin = r#"{"name":"larch","version":"99.1.0"}"#;
        fs::write(root.join(".claude-plugin/plugin.json"), plugin).expect("plugin.json");
        fs::write(root.join("owner.md"), "Owner.\n").expect("template");
        set_test_var("CLAUDE_PLUGIN_ROOT", &root.display().to_string());
        let n = names(kind);
        looped.world.forge.add_project(n.app);
        let child = format!("{}#2", n.app);
        looped.world.forge.add_issue(&child, "Base", "A leaf.\n");
        let mut state = looped.world.forge.state();
        let main = Branch {
            head: "0".repeat(40),
            protected: false,
            default: true,
        };
        state.branches.insert(format!("{}:main", n.app), main);
        state.issues.get_mut(&child).expect("child").parent = Some(n.epic.to_owned());
        drop(state);
        looped
    }

    fn table(kind: ForgeKind, protocol: u8, note: &str) -> StateTable {
        let mut step = Step::new(
            "s1",
            StepKind::Issue,
            Some(&format!("{}#2", names(kind).app)),
        );
        step.note = note.to_owned();
        StateTable {
            protocol,
            ..StateTable::new(vec![step])
        }
    }

    /// What the epic holds: its description and comments.
    fn epic(looped: &Loop) -> (String, Vec<Comment>) {
        let state = looped.world.forge.state();
        let epic = state.issues[looped.epic].clone();
        drop(state);
        (epic.body, epic.comments)
    }

    fn set_body(looped: &Loop, body: &str) {
        let mut state = looped.world.forge.state();
        state.issues.get_mut(looped.epic).expect("epic").body = body.to_owned();
    }

    fn start_run_of(looped: &Loop, n: u32, id: &str, protocol: u8) -> Result<Vec<String>, String> {
        start_run(&StartRunArgs {
            scratch: looped.scratch(),
            epic: looped.epic.to_owned(),
            session: n,
            protocol,
            transcript: Some(looped.transcript.clone()),
            session_id: Some(id.to_owned()),
            loop_dir: Some(looped.dir()),
            limit: None,
        })
        .map(|outcome| outcome.lines)
    }

    /// A session of `protocol`, started and with its run.
    pub(in crate::implement_epic_commands::tests) fn session(
        looped: &Loop,
        n: u32,
        protocol: u8,
    ) -> (Run, Vec<String>) {
        let id = value(&looped.start(), "id").to_owned();
        let lines = start_run_of(looped, n, &id, protocol).expect("start-run");
        let dir = PathBuf::from(lines[0].strip_prefix("run ").expect("run"));
        (Run { dir }, lines)
    }

    pub(in crate::implement_epic_commands::tests) fn checkpoint(
        looped: &Loop,
        run: &Run,
    ) -> Result<Vec<String>, String> {
        let transcripts = looped.world.scratch().join("transcripts");
        fs::create_dir_all(transcripts.join("subagents")).expect("transcripts");
        block_on(checkpoint_with(
            looped.world.dyn_forge(),
            &Pace::fake(0),
            run,
            Some(&transcripts),
            false,
            false,
            None,
        ))
        .map(|outcome| outcome.lines)
    }

    /// The command that `words` give, on `run`.
    fn verb(words: &str, run: &Run) -> ImplementEpicCommand {
        let dir = run.dir.to_str().expect("run");
        let line = format!("implement-epic {words} --run {dir}");
        Line::try_parse_from(line.split(' ')).expect("a verb").verb
    }

    /// `run`'s epic is in its final review `review`, as its own record says.
    pub(in crate::implement_epic_commands::tests) fn in_review(run: &Run, review: u32) {
        let known = Progress::parse(&run.read("progress"));
        let mut one = known.unwrap_or_else(|_| Progress {
            review,
            position: Position::START,
            outstanding: Vec::new(),
            responsible: Responsible {
                run: "run".to_owned(),
                machine: "m-1".to_owned(),
            },
        });
        one.review = review;
        run.write("progress", &one.render()).expect("progress");
    }

    fn progress(run: &Run) -> Progress {
        Progress::parse(&run.read("progress")).expect("progress")
    }

    fn move_to(run: &Run, position: Position) {
        let moved = Progress {
            review: 1,
            position,
            ..progress(run)
        };
        run.write("progress", &moved.render()).expect("progress");
    }

    /// `act` is refused, naming each of `parts`, and the epic stays as it is.
    fn refused<T>(looped: &Loop, parts: &[&str], act: impl FnOnce() -> Result<T, String>) {
        let before = epic(looped);
        let Err(why) = act() else {
            panic!("not refused: {parts:?}");
        };
        for part in parts {
            assert!(why.contains(part), "`{part}` is not in: {why}");
        }
        assert_eq!(epic(looped), before, "{why}");
    }

    /// The brief's `start-run` runs as it is printed (#10667), with a limit and
    /// without one. A loop driver without a transcript gets no brief.
    #[test]
    fn a_session_begins_its_run_by_the_command_of_its_brief() {
        for kind in KINDS {
            for limit in [None, Some("2")] {
                let mut looped = begun(Loop::in_folder(kind, ODD_FOLDER));
                larch_runs(3);
                let start = |it: &Loop| it.start_limited(&it.scratch(), None, &[], None, limit);
                let brief = looped.dir().join("session-1-brief.md");
                let transcript = std::mem::replace(&mut looped.transcript, PathBuf::from("-"));
                let why = start(&looped).expect_err("no transcript");
                assert!(why.contains("transcript"), "{why}");
                assert!(!brief.exists());

                looped.transcript = transcript;
                let given = value(&start(&looped).expect("loop-start"), "limit").to_owned();
                assert_eq!(given == "none", limit.is_none(), "{given}");
                let brief = fs::read_to_string(brief).expect("brief");
                for (name, path) in [
                    ("scratch", looped.scratch()),
                    ("loop", looped.dir()),
                    ("transcript", looped.transcript.clone()),
                ] {
                    let plain = format!("`<{name}>` is `{}`", path.display());
                    assert!(brief.contains(&plain), "{plain}: {brief}");
                }
                let brief = super::super::expanded(&brief);
                let call = |it: &&str| it.contains(" implement-epic start-run ");
                let call = brief.lines().find(call).expect("the command");
                let call = words(call).expect("larch and its words");
                let verb = Line::try_parse_from(&call[1..]).expect("a call").verb;
                let ImplementEpicCommand::StartRun(args) = verb else {
                    panic!("{call:?}");
                };
                assert_eq!(args.protocol, 3);
                assert_eq!(args.transcript.as_ref(), Some(&looped.transcript));
                assert_eq!(args.scratch, looped.scratch());
                assert_eq!(args.loop_dir.as_ref(), Some(&looped.dir()));
                let printed = start_run(&args).expect("start-run").lines;
                assert!(printed[0].starts_with("run "), "{printed:?}");
            }
        }
    }

    /// Acceptance 1 and 8: an upgrade to a larch that runs protocol 3 as well
    /// changes no epic that was begun on 2, before its first checkpoint, after
    /// it, or once its loop directory is gone.
    #[test]
    fn an_epic_keeps_the_protocol_it_was_begun_with() {
        for kind in KINDS {
            let looped = looped(kind);
            looped.start();
            let pin = || fs::read_to_string(looped.dir().join("protocol")).expect("pin");
            assert_eq!(pin(), "2\n");
            larch_runs(3);
            let (run, _) = session(&looped, 2, 2);
            assert_eq!(pin(), "2\n");
            run.save_table(&table(kind, 2, "")).expect("table");
            checkpoint(&looped, &run).expect("checkpoint");
            let state = blocks::read_block(&epic(&looped).0, "state").expect("state");
            assert_eq!(blocks::state_protocol(&state), Ok(2));
            assert!(!state.contains("Phase:"), "{state}");
            fs::remove_dir_all(looped.dir()).expect("loop directory");
            looped.start();
            assert_eq!(pin(), "2\n");
        }
    }

    /// #9577: a start of protocol 3 names all that is missing at once, and makes
    /// nothing.
    #[test]
    fn a_start_names_every_missing_piece_at_once() {
        for kind in KINDS {
            let looped = looped(kind);
            larch_runs(3);
            let root = looped.root();
            fs::remove_file(root.join("skills/shared/review/settle.md"))
                .expect("the voices' brief");
            let table = root.join("skills/implement-epic/panel.tsv");
            let rows = fs::read_to_string(&table).expect("table");
            let other = |row: &&str| !row.starts_with("child-peer\t");
            let rows: Vec<_> = rows.lines().filter(other).collect();
            fs::write(&table, rows.join("\n")).expect("table");
            let all = [
                "settle.md is missing",
                "no row assigns child-peer",
                "no independent reviewer can be called: child-generic",
            ];
            refused(&looped, &all, || {
                looped.start_limited(&looped.scratch(), None, &["codex", "opus"], None, None)
            });
            assert!(!looped.dir().exists());
            // An epic of protocol 2 needs none of it.
            larch_runs(2);
            looped.start();
            larch_runs(3);
            looped.start();
        }
    }

    /// #9577: an epic with the same reference on another host shares the scratch
    /// directory, and may be of another protocol.
    #[test]
    fn a_run_of_another_host_holds_no_start() {
        let looped = looped(ForgeKind::GitLab);
        looped.start();
        let beside = |name: &str, host: Option<&str>| {
            let run = looped.dir().with_file_name(name);
            fs::create_dir_all(&run).expect("run");
            let mut files = vec![
                ("epic", format!("{}\n", looped.epic)),
                ("session", "1 20260101T000000Z-ab12\n".to_owned()),
                ("protocol", "3\n".to_owned()),
            ];
            files.extend(host.map(|host| {
                let its = v2_loop_dir(&looped.scratch(), host, looped.epic);
                ("run.tsv", format!("loop\t{}\n", its.display()))
            }));
            for (name, text) in files {
                fs::write(run.join(name), text).expect("file");
            }
        };
        larch_runs(3);
        beside("theirs", Some("other.test"));
        beside("broken-off", None);
        session(&looped, 2, 2);
        beside("own", Some("forge.test"));
        refused(&looped, &["own is of protocol 3", "of protocol 2"], || {
            looped.start_in_scratch()
        });
    }

    /// An epic that was filed and planned long ago, with children and nothing of
    /// a run in it, starts under what larch runs now (#9576).
    #[test]
    fn an_epic_filed_earlier_starts_under_the_active_protocol() {
        for (kind, active) in KINDS.into_iter().flat_map(|kind| [(kind, 2), (kind, 3)]) {
            let looped = looped(kind);
            set_body(&looped, "Plan.\n\n## Order\n\n1. The base.\n");
            larch_runs(active);
            let started = looped.start();
            assert_eq!(value(&started, "protocol"), active.to_string());
            assert_eq!(value(&started, "steps"), "none");
            let pin = fs::read_to_string(looped.dir().join("protocol")).expect("pin");
            assert_eq!(pin, format!("{active}\n"));
        }
    }

    /// Acceptance 2 and 8: what this larch can't go on with, and records that
    /// contradict each other.
    #[test]
    fn a_refusal_changes_nothing() {
        for kind in KINDS {
            let looped = looped(kind);
            larch_runs(3);
            let (run, _) = session(&looped, 1, 3);
            let version = runs().version;

            // Before the first checkpoint only the loop and its run can tell.
            let pin = looped.dir().join("protocol");
            fs::write(&pin, "2\n").expect("pin");
            let ledger = || fs::read_to_string(looped.dir().join("sessions.tsv")).expect("ledger");
            let before = ledger();
            refused(
                &looped,
                &["of protocol 3", "of protocol 2", &version],
                || looped.start_in_scratch(),
            );
            assert_eq!(ledger(), before);
            fs::write(&pin, "3\n").expect("pin");

            run.save_table(&table(kind, 3, "")).expect("table");
            checkpoint(&looped, &run).expect("checkpoint");
            let three = epic(&looped).0;

            // The released larch runs 2.
            larch_runs(2);
            let id = "20260101T000000Z-ab12";
            let newer = ["is of protocol 3", version.as_str(), "nothing was changed"];
            refused(&looped, &newer, || looped.start_in_scratch());
            refused(&looped, &newer, || start_run_of(&looped, 1, id, 2));
            refused(&looped, &newer, || checkpoint(&looped, &run));
            fs::remove_dir_all(looped.dir()).expect("loop directory");
            refused(&looped, &newer, || looped.start_in_scratch());

            larch_runs(3);
            for (line, what) in [
                ("Protocol: 9", "is of protocol 9"),
                ("Protocol: next", "unknown protocol `next`"),
            ] {
                set_body(&looped, &three.replace("Protocol: 3", line));
                refused(&looped, &[what, &version], || looped.start_in_scratch());
                refused(&looped, &[what, &version], || checkpoint(&looped, &run));
            }

            // The epic says 3, and its loop, its run or the call says 2.
            set_body(&looped, &three);
            looped.start();
            let both = ["of protocol 3", "of protocol 2", version.as_str()];
            let command = || dispatch(verb("checkpoint", &run)).map(|outcome| outcome.lines);
            command().expect("the loop and the run agree");
            fs::write(looped.dir().join("protocol"), "2\n").expect("pin");
            refused(&looped, &both, command);
            fs::write(looped.dir().join("protocol"), "3\n").expect("pin");
            refused(&looped, &both, || start_run_of(&looped, 1, id, 2));
            fs::write(looped.dir().join("protocol"), "2\n").expect("pin");
            refused(&looped, &both, || looped.start_in_scratch());
            fs::write(run.dir.join("protocol"), "2\n").expect("pin");
            refused(&looped, &both, || checkpoint(&looped, &run));
        }
    }

    /// Acceptance 4: the phase, the run's identity and its machine, folded
    /// into overflow comments and read by a new session.
    #[test]
    fn the_phase_survives_a_fold_and_a_new_session() {
        for kind in KINDS {
            let looped = looped(kind);
            larch_runs(3);
            let (first, _) = session(&looped, 1, 3);
            let begun = progress(&first);
            assert_eq!(begun.position, Position::START);
            // On GitHub twice what a description holds, in lines that each fit
            // a comment. GitLab's holds a megabyte, too much for a unit test.
            let folds = kind == ForgeKind::GitHub;
            let long = "n".repeat(if folds { 40_000 } else { 1 });
            let mut whole = table(kind, 3, &long);
            for n in 2..=4 {
                let mut step = whole.steps[0].clone();
                step.name = format!("s{n}");
                step.issue = Some(format!("{}#{}", names(kind).app, n + 1));
                step.state = StepState::Done;
                whole.steps.push(step);
            }
            first.save_table(&whole).expect("table");
            checkpoint(&looped, &first).expect("first checkpoint");
            move_to(&first, REVIEW);
            checkpoint(&looped, &first).expect("the review begins");
            let (body, comments) = epic(&looped);
            assert_eq!(comments.iter().any(|one| parts::is_part(&one.body)), folds);
            let state = blocks::read_block(&body, "state").expect("state");
            assert_eq!(blocks::state_protocol(&state), Ok(3));

            let (second, _) = session(&looped, 2, 3);
            let kept = progress(&second);
            assert_eq!(kept.position, REVIEW);
            assert_eq!(kept.responsible, begun.responsible);
            checkpoint(&looped, &second).expect("the next session's checkpoint");

            // Back is no legal move.
            move_to(&second, Position::START);
            refused(
                &looped,
                &["grand-review cycle 1 round 1", "children cycle 0 round 0"],
                || checkpoint(&looped, &second),
            );
            move_to(&second, REVIEW);
            let mut other = progress(&second);
            other.responsible.run = "20250101T000000Z-ffff".to_owned();
            second.write("progress", &other.render()).expect("other");
            refused(&looped, &["20250101T000000Z-ffff"], || {
                checkpoint(&looped, &second)
            });
            second.write("progress", &kept.render()).expect("own");

            // Another machine: none of the epic's commands go on there.
            let machine = state_dir().expect("state directory").join("machine");
            fs::write(&machine, "m-ffffffffffffffff\n").expect("machine");
            let parts = ["m-ffffffffffffffff", kept.responsible.machine.as_str()];
            refused(&looped, &parts, || looped.start_in_scratch());
            refused(&looped, &parts, || {
                start_run_of(&looped, 2, "20260101T000000Z-ab12", 3)
            });
            refused(&looped, &parts, || checkpoint(&looped, &second));
            // A damaged name is no new machine.
            fs::write(&machine, "\n").expect("machine");
            refused(&looped, &["no name of this machine"], || {
                checkpoint(&looped, &second)
            });
        }
    }

    #[test]
    fn no_step_starts_before_the_first_checkpoint() {
        let kind = ForgeKind::GitHub;
        for (protocol, waits) in [(2, false), (3, true)] {
            let looped = looped(kind);
            larch_runs(protocol);
            let (run, _) = session(&looped, 1, protocol);
            run.save_table(&table(kind, protocol, "")).expect("table");
            let on_s1 = |words: &str| dispatch(verb(words, &run)).map(|outcome| outcome.lines);
            let held = |words: &str| {
                on_s1(words).is_err_and(|why| why.contains("run `checkpoint` before"))
            };
            let template = looped.root().join("owner.md");
            let brief = format!(
                "brief --step s1 --role owner --template {}",
                template.display()
            );
            let verbs = [
                "step start s1",
                &brief,
                "chore --step s1",
                "reformat-do --step s1",
            ];
            if waits {
                for words in verbs {
                    refused(&looped, &["run `checkpoint` before"], || on_s1(words));
                }
                assert_eq!(run.table().expect("table").steps[0].state, StepState::Todo);
                assert!(!run.dir.join("steps/s1").exists());
            }
            checkpoint(&looped, &run).expect("checkpoint");
            for words in verbs {
                assert!(!held(words), "{words}");
            }
        }
    }

    fn continuation(phase: &str) -> String {
        format!("#### Where the run stands\n{phase}\n#### First\nx\n#### Instructions\nx\n")
    }

    #[test]
    fn a_continuation_that_contradicts_the_phase_is_an_anomaly() {
        let kind = ForgeKind::GitHub;
        let looped = looped(kind);
        larch_runs(3);
        let (run, _) = session(&looped, 1, 3);
        run.save_table(&table(kind, 3, "")).expect("table");
        let own = continuation("Phase: children cycle 0 round 0");
        run.write("continue.md", &own).expect("continuation");
        checkpoint(&looped, &run).expect("checkpoint");
        let (next, lines) = session(&looped, 2, 3);
        assert!(!next.exists("anomalies.md"), "{lines:?}");

        let body = epic(&looped).0;
        let changed = body.replace(&own, &continuation("Phase: closing cycle 1 round 1"));
        assert_ne!(changed, body);
        set_body(&looped, &changed);
        let (next, lines) = session(&looped, 3, 3);
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("anomaly A1 ") && line.contains("the state wins")),
            "{lines:?}"
        );
        assert!(
            next.read("anomalies.md")
                .contains("closing cycle 1 round 1")
        );
        assert_eq!(progress(&next).position, Position::START);

        // A continuation given in the place of the epic's.
        let given = looped.world.scratch().join("given.md");
        let file = FileArgs {
            run: next.dir.clone(),
            file: given.clone(),
        };
        for (phase, agrees) in [
            ("children cycle 0 round 0", true),
            ("closing cycle 1 round 1", false),
        ] {
            fs::write(&given, continuation(&format!("Phase: {phase}"))).expect("given");
            let lines = carrying::read(&next.dir, Some(&given)).expect("read").lines;
            let noted = lines.iter().any(|line| line.starts_with("anomaly A2 "));
            assert_eq!(noted, !agrees, "{lines:?}");
            assert_eq!(continuation_verb(&file).is_ok(), agrees);
        }
        assert_eq!(progress(&next).position, Position::START);

        // One that lies in an earlier run starts the next session too.
        run.write(
            "continue.md",
            &continuation("Phase: closing cycle 1 round 1"),
        )
        .expect("continuation");
        let inside = run.dir.join("continue.md");
        looped
            .start_limited(&looped.scratch(), Some("2"), &[], Some(&inside), None)
            .expect("the session can note it");
    }

    #[derive(clap::Parser)]
    struct Line {
        #[command(subcommand)]
        verb: ImplementEpicCommand,
    }

    /// #9577: the packaged plugin begins a new epic on protocol 3 and leaves a
    /// running one on 2. Without a brief of the review or an assignment it begins
    /// none.
    #[test]
    fn the_packaged_plugin_begins_on_protocol_three_or_not_at_all() {
        for kind in KINDS {
            let packaged = || {
                let looped = looped(kind);
                install(looped.root(), "99.1.0");
                set_test_var(TEST_ACTIVE_PROTOCOL, &ACTIVE.to_string());
                looped
            };
            let older = packaged();
            set_test_var(TEST_ACTIVE_PROTOCOL, "2");
            assert_eq!(value(&older.start(), "protocol"), "2");
            set_test_var(TEST_ACTIVE_PROTOCOL, &ACTIVE.to_string());
            assert_eq!(value(&older.start(), "protocol"), "2");
            assert_eq!(value(&packaged().start(), "protocol"), "3");

            let no_brief = packaged();
            let brief = no_brief.root().join("skills/shared/review/settle.md");
            fs::remove_file(brief).expect("the voices' brief");
            refused(&no_brief, &["settle.md is missing"], || {
                no_brief.start_in_scratch()
            });
            let no_row = packaged();
            let table = no_row.root().join("skills/implement-epic/panel.tsv");
            let rows = fs::read_to_string(&table).expect("table");
            let rows = rows.lines().filter(|row| !row.starts_with("child-peer\t"));
            let rows = rows.collect::<Vec<_>>().join("\n");
            fs::write(&table, rows).expect("table");
            refused(&no_row, &["no row assigns child-peer"], || {
                no_row.start_in_scratch()
            });
            assert!(!no_brief.dir().exists() && !no_row.dir().exists());
        }
    }

    /// #9577: what the shipped larch begins, and what it goes on with, also once a
    /// release turned the switch back.
    #[test]
    fn a_new_epic_takes_the_active_protocol_and_a_running_one_keeps_its_own() {
        for kind in KINDS {
            let begins = |active: u8| set_test_var(TEST_ACTIVE_PROTOCOL, &active.to_string());
            let older = looped(kind);
            begins(2);
            assert_eq!(value(&older.start(), "protocol"), "2");
            begins(ACTIVE);
            assert_eq!(value(&older.start(), "protocol"), "2");
            let newer = looped(kind);
            begins(ACTIVE);
            session(&newer, 1, 3);
            begins(2);
            assert_eq!(value(&newer.start(), "protocol"), "3");
        }
    }
}
