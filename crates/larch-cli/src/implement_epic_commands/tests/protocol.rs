//! The run's protocol meeting the epic's records (#9140, rules 6, 7, 9, 10):
//! a checkpoint writes `Protocol: 2`, protocol 1, an unknown protocol and
//! unpaired marks are refused by every reader, and `/audit-epic-run` reports
//! an unreadable state block as a fault. On both forges.
#[cfg(test)]
mod protocol_tests {
    use super::super::{World, block_on, lines, names, old_epics::old_epics_tests::tree};
    use crate::audit_epic_run_commands::audited::audited;
    use crate::implement_epic_commands::{
        ImplementEpicCommand, StartRunArgs,
        bindings::runs,
        checkpoint::{checkpoint, start_run},
        dispatch, refuse_protocol,
    };
    use larch_core::implement_epic::{
        blocks::{self, DurableState},
        forge::ForgeKind,
        table::{StateTable, Step, StepKind},
    };
    use std::{fs, path::Path};

    const BROKEN: &str = "the epic's state block is broken: its begin and end marks don't pair. Mend the description by hand";

    fn world(kind: ForgeKind) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.app);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        let child = format!("{}#2", n.app);
        world.forge.add_issue(&child, "Base", "A leaf.\n");
        world
            .forge
            .state()
            .issues
            .get_mut(&child)
            .expect("child")
            .parent = Some(n.epic.to_owned());
        world
    }

    fn body(world: &World, epic: &str) -> String {
        world.forge.state().issues[epic].body.clone()
    }

    fn set_body(world: &World, epic: &str, body: &str) {
        world.forge.state().issues.get_mut(epic).expect("epic").body = body.to_owned();
    }

    /// `start-run` of session 2 into the scratch `name`.
    fn start(world: &World, epic: &str, name: &str) -> Result<Vec<String>, String> {
        start_run(&StartRunArgs {
            scratch: world.scratch().join(name),
            epic: epic.to_owned(),
            session: 2,
            protocol: 2,
            transcript: None,
            session_id: None,
            loop_dir: None,
            limit: None,
        })
        .map(|outcome| outcome.lines)
    }

    fn run_checkpoint(world: &World) -> Result<Vec<String>, String> {
        let transcripts = world.scratch().join("transcripts");
        std::fs::create_dir_all(transcripts.join("subagents")).expect("transcripts");
        block_on(checkpoint(
            world.dyn_forge(),
            &world.run,
            Some(&transcripts),
            false,
            false,
        ))
        .map(|outcome| outcome.lines)
    }

    fn state_faults(world: &World, epic: &str, name: &str) -> String {
        audited(&world.forge, epic, &world.scratch().join(name))
            .expect("audit")
            .faults("state")
            .join("\n")
    }

    fn records_meet(kind: ForgeKind) {
        let n = names(kind);
        let world = world(kind);
        world.claude_session("0b6fd1c2");
        assert!(
            lines(start_run(&StartRunArgs {
                scratch: world.scratch().join("first"),
                epic: n.epic.to_owned(),
                session: 1,
                protocol: 2,
                transcript: None,
                session_id: None,
                loop_dir: None,
                limit: None,
            }))
            .contains(&"state none".to_owned()),
            "an epic with no state block may start under protocol 2"
        );

        // Protocol 2's first checkpoint writes `Protocol: 2` first in the
        // block, past the hidden writer line (#9144).
        let table = StateTable::new(vec![Step::new(
            "s1",
            StepKind::Issue,
            Some(&format!("{}#2", n.app)),
        )]);
        world.run.save_table(&table).expect("table");
        let written = run_checkpoint(&world).expect("checkpoint");
        assert!(written[0].starts_with("checkpoint "), "{written:?}");
        let good = body(&world, n.epic);
        let state = blocks::read_block(&good, "state").expect("state block");
        assert!(
            state.starts_with(&format!(
                "{}\nProtocol: 2\n",
                blocks::writer_line("20260101T000000Z", "2026-01-01T00:00:00Z")
            )),
            "{state}"
        );
        assert!(
            start(&world, n.epic, "two")
                .expect("start-run")
                .contains(&"state loaded".to_owned())
        );
        // The audit reads protocol-2 records: no state fault (the bare run
        // logged no timeline, a fault of its own).
        let faults = state_faults(&world, n.epic, "audit-2");
        assert_eq!(faults, "");

        // Marks that don't pair: refused by the reader and the checkpoint,
        // the body unchanged.
        let broken = format!("{good}\n<!-- implement-epic:state:begin -->\n");
        set_body(&world, n.epic, &broken);
        assert_eq!(run_checkpoint(&world), Err(BROKEN.to_owned()));
        assert_eq!(body(&world, n.epic), broken);
        assert_eq!(start(&world, n.epic, "broken"), Err(BROKEN.to_owned()));
        let faults = state_faults(&world, n.epic, "audit-broken");
        assert!(faults.contains(BROKEN), "{faults}");

        // Records of an unknown protocol: refused by every reader.
        let newer = good.replace("Protocol: 2", "Protocol: 9");
        set_body(&world, n.epic, &newer);
        assert_eq!(
            start(&world, n.epic, "newer"),
            runs()
                .check("the epic's state block", 9)
                .map(|()| Vec::new())
        );
        let faults = state_faults(&world, n.epic, "audit-newer");
        assert!(faults.contains("it declares protocol 9"), "{faults}");

        // Protocol 1's records are refused by the checkpoint and the start,
        // which make nothing and leave the body alone.
        let old = blocks::write_block(
            &good,
            "state",
            Some(&blocks::render_state(&DurableState {
                table,
                ..DurableState::default()
            })),
        )
        .expect("protocol-1 state");
        set_body(&world, n.epic, &old);
        let why = runs().check("the epic's state block", 1).expect_err("old");
        let refused = Err(why);
        assert_eq!(start(&world, n.epic, "old"), refused);
        assert!(!world.scratch().join("old").exists());
        assert_eq!(run_checkpoint(&world), refused);
        assert_eq!(body(&world, n.epic), old);
    }

    #[derive(clap::Parser)]
    struct Line {
        #[command(subcommand)]
        verb: ImplementEpicCommand,
    }

    /// Verbs that name a run (`RUN`) or a step directory of it (`DIR`);
    /// `FILE` and `HEAD` stand for a path and a value.
    const RUN_VERBS: [&str; 30] = [
        "next --run RUN",
        "brief --run RUN --step s1 --role owner --template FILE",
        "step --run RUN start s1",
        "watch --run RUN",
        "ci-wait --run RUN --pr acme/app#7 --head HEAD",
        "post-merge --run RUN --project acme/app --commit HEAD",
        "land --run RUN --step s1",
        "land-record --run RUN --step s1 --file FILE",
        "round --run RUN --step s1",
        "round-post --run RUN --step s1 --file x.md",
        "round-fetch --run RUN --step s1",
        "reformat-do --run RUN --step s1",
        "reformat-check --run RUN --step s1",
        "chore --run RUN --step s1",
        "skill-record --run RUN --step s1",
        "record --run RUN --step s1",
        "checkpoint --run RUN",
        "waiting-check --run RUN",
        "clean --run RUN --step s1",
        "clone --run RUN --step s1",
        "found --run RUN --kind bug --step s1 --project acme/app --title t --body-file FILE",
        "waiting-add --run RUN --kind question --why w",
        "continuation --run RUN --file FILE",
        "finish --run RUN --file FILE",
        "checks plan --dir DIR --round 1 codex",
        "checks merge --dir DIR --round 1 --into 2 codex",
        "checks after --dir DIR --round 1 --into 2 codex",
        "checks exhausted --dir DIR --round 1 --into 2",
        "checks red --dir DIR --round 2 --ci FILE",
        "log --run RUN --step s1 --phase note --text x",
    ];

    /// Verbs that name a loop directory (`LOOP`).
    const LOOP_VERBS: [&str; 7] = [
        "start-run --scratch x --epic acme/app#1 --session 1 --protocol 2 --session-id 20260101T000000Z-0001 --loop LOOP",
        "loop-end --loop LOOP",
        "loop-answer --loop LOOP --reference q1 --answer go",
        "loop-hold --loop LOOP --words hold",
        "loop-word --loop LOOP --words merged",
        "loop-report --loop LOOP --agent a1 --report done",
        "move-check --epic acme/app#1 --at LOOP",
    ];

    /// What the check before every verb says of `line`.
    fn checked(line: &str, run: &Path, looped: &Path) -> Result<(), String> {
        use clap::Parser;
        let step = run.join("steps/s1");
        let head = "a".repeat(40);
        let argv = line.split(' ').map(|token| match token {
            "RUN" => run.to_str().expect("run"),
            "DIR" => step.to_str().expect("step"),
            "LOOP" => looped.to_str().expect("loop"),
            "FILE" => "x.md",
            "HEAD" => head.as_str(),
            other => other,
        });
        let parsed = Line::try_parse_from(std::iter::once("implement-epic").chain(argv))
            .unwrap_or_else(|error| panic!("{line}: {error}"));
        let said = refuse_protocol(&parsed.verb);
        if said.is_err() {
            assert_eq!(dispatch(parsed.verb).map(drop), said, "{line}");
        }
        said
    }

    /// Every verb on a run or loop directory whose `protocol` file holds
    /// something else than `2`, or is lost, gives the one refusal and changes
    /// nothing; so does a verb of a run whose loop has such a file.
    #[test]
    fn every_verb_reads_the_pin_of_its_run_and_loop() {
        let world = world(ForgeKind::GitHub);
        let run = world.run.dir.as_path();
        let looped = world.scratch().join("implement-epic-loop-1");
        fs::create_dir_all(&looped).expect("loop");
        fs::write(looped.join("epic"), "acme/app#1\n").expect("epic");
        fs::write(looped.join("sessions"), "1\n").expect("sessions");
        let pin = |text: Option<&str>| {
            for dir in [run, &looped] {
                let file = dir.join("protocol");
                match text {
                    Some(text) => fs::write(&file, text).expect("pin"),
                    None if file.exists() => fs::remove_file(&file).expect("no pin"),
                    None => {}
                }
            }
        };
        let all = |expected: &dyn Fn(&Path) -> Result<(), String>| {
            for line in RUN_VERBS {
                assert_eq!(checked(line, run, &looped), expected(run), "{line}");
            }
            for line in LOOP_VERBS {
                assert_eq!(checked(line, run, &looped), expected(&looped), "{line}");
            }
        };
        pin(Some("2\n"));
        all(&|_| Ok(()));
        for (text, found) in [
            (None, "is missing"),
            (Some("0\n"), "holds `0`"),
            (Some("x\n"), "holds `x`"),
            (Some("2\n\n"), "holds `2\\n`"),
            (Some(" 2\n"), "holds ` 2`"),
            (Some("\n"), "holds ``"),
        ] {
            pin(text);
            let files = tree(world.scratch());
            all(&|dir| Err(runs().pin_refused(&dir.display().to_string(), found)));
            assert_eq!(tree(world.scratch()), files);
        }
        // One of another larch's names its protocol, whichever it is.
        for protocol in [1, 3] {
            pin(Some(&format!("{protocol}\n")));
            all(&|dir| runs().check(&dir.display().to_string(), protocol));
        }
        pin(Some("\n"));
        fs::write(run.join("protocol"), "2\n").expect("pin");
        let pairs = format!("loop\t{}\nloop_id\tl\n", looped.display());
        fs::write(run.join("run.tsv"), pairs).expect("run");
        for line in RUN_VERBS {
            let refused = runs().pin_refused(&looped.display().to_string(), "holds ``");
            assert_eq!(checked(line, run, &looped), Err(refused), "{line}");
        }
        // Processes are stopped whatever became of the loop.
        assert_eq!(checked("stop-jobs --run RUN", run, &looped), Ok(()));
    }

    /// Larch 58's calls themselves: a run started without `--protocol 2`, and
    /// `round --dir`.
    #[test]
    fn larch_58_s_calls_are_refused() {
        let none = Path::new("none");
        for (line, what) in [
            (
                "start-run --scratch none --epic acme/app#1 --session 1",
                "the run asked for",
            ),
            (
                "start-run --scratch none --epic acme/app#1 --session 1 --protocol 1",
                "the run asked for",
            ),
            ("round --dir none", "`round --dir`"),
        ] {
            assert_eq!(checked(line, none, none), runs().check(what, 1), "{line}");
        }
        assert!(!none.exists());
    }

    /// #10100: each list of a stack's heads or merges may start with the `-`
    /// of its merged first PR, given as the docs do.
    #[test]
    fn a_list_may_start_with_the_dash_of_a_merged_pr() {
        use clap::Parser;
        for line in [
            "review-panel --run R --step s1 --role check --round 2 --prs a#1,a#2 --call codex b c --before -,abc",
            "review-cli --before -,abc",
            "reviewed --run R --step s1 --prs a#1,a#2 --heads -,abc --merged -,abc",
            "land --run R --step s1 --prs a#1,a#2 --heads -,abc",
        ] {
            Line::try_parse_from(std::iter::once("implement-epic").chain(line.split(' ')))
                .unwrap_or_else(|error| panic!("{line}: {error}"));
        }
    }

    /// #10524: protocol 3's owner gets its calls whole, that of the wait for CI too.
    #[test]
    fn the_calls_in_the_owners_brief_are_ones_that_larch_takes() {
        use clap::Parser;
        let brief = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../skills/implement-epic/references/v3/owner.md"
        );
        let brief = fs::read_to_string(brief).expect("the brief");
        let start = "\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" ";
        let of_epic = |line: &&str| line.starts_with("implement-epic ");
        let calls: Vec<String> = (brief.lines())
            .filter_map(|line| line.strip_prefix(start))
            .filter(of_epic)
            .map(|line| line.replace("<n>", "2"))
            // A placeholder is one word.
            .map(|line| line.replace(" commit>", "-commit>"))
            .collect();
        assert!(calls.iter().any(|call| call.contains(" owner-turn ")));
        for call in calls {
            Line::try_parse_from(call.split(' ')).unwrap_or_else(|error| panic!("{call}: {error}"));
        }
    }

    #[test]
    fn protocols_and_records_meet_on_github() {
        records_meet(ForgeKind::GitHub);
    }

    #[test]
    fn protocols_and_records_meet_on_gitlab() {
        records_meet(ForgeKind::GitLab);
    }
}
