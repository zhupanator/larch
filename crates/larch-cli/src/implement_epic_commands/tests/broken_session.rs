//! What a session that broke off left unrecorded (#9791): its spending after
//! its last checkpoint, and which entries of its continuation took effect.
#[cfg(test)]
mod broken_session_tests {
    use super::super::{
        World, block_on, lines,
        loop_ledger::loop_ledger_tests::{Loop, value},
        names,
        recovering::recovering_tests::{Says, aged, agent, first, session},
    };
    use crate::implement_epic_commands::{
        ContinuationMarkArgs, FileArgs, RecoverArgs, Run, carrying,
        checkpoint::{CARRYING, checkpoint},
        instructions::{INSTRUCTIONS, mark},
        ledger::read_pairs,
        record_session::{self, Late, record},
        recovering::{RECOVERED, recover},
        steps::{continuation, next},
        watching::step_inputs,
        work,
    };
    use larch_core::implement_epic::{
        blocks::{comment_marker, write_block},
        cost::{AgentRow, Amount, CARRIED_FILE, CARRIED_PARTIAL_FILE, cli},
        forge::ForgeKind,
    };
    use serde_json::json;
    use std::{fs, io::Write as _, path::Path};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    fn id_of(run: &Run) -> String {
        read_pairs(&run.dir.join("run.tsv"))
            .remove("id")
            .expect("id")
    }

    /// Add a request of $0.50, sent now, to the agent `id`.
    fn spend(looped: &Loop, id: &str, request: &str) {
        let file = looped
            .transcript
            .with_extension("")
            .join(format!("subagents/agent-{id}.jsonl"));
        let line = json!({
            "type": "assistant",
            "timestamp": jiff::Timestamp::now().to_string(),
            "message": {
                "id": request,
                "model": "claude-haiku-5-5",
                "content": [],
                "usage": {"input_tokens": 0, "output_tokens": 1_000_000},
            },
        });
        let mut file = fs::File::options().append(true).open(file).expect("agent");
        writeln!(file, "{line}").expect("request");
    }

    /// A panel call for `s1` in the run `run`: $0.50.
    fn call(run: &Run, round: u32) {
        let now = jiff::Timestamp::now().strftime("%Y-%m-%dT%H:%M:%SZ");
        let row = format!(
            "s1\tcheck\t{round}\topus\t1\tclaude-haiku-5-5\t0\t0\t0\t1000000\t0\t1\t{now}\t{now}\tok\t0\tmetered\n"
        );
        fs::write(
            run.dir.join("steps/s1").join(cli::USAGE_FILE),
            format!("{}\n{row}", cli::USAGE_HEADER),
        )
        .expect("usage");
    }

    fn break_off(looped: &Loop) {
        assert!(looped.end()[0].contains("\tbroken\t"));
    }

    fn recovered(run: &Run) -> Vec<String> {
        lines(recover(&RecoverArgs {
            run: run.dir.clone(),
            confirmed: None,
        }))
    }

    /// Start the next session: its run, and what `start-run` said of costs.
    fn started(looped: &Loop, n: u32) -> (Run, Vec<String>) {
        let id = value(&looped.start(), "id").to_owned();
        let (dir, printed) = looped.run_limited(n, &id, None);
        let costs = printed
            .into_iter()
            .filter(|line| line.starts_with("recorded ") || line.starts_with("carried unread "))
            .collect();
        (Run { dir }, costs)
    }

    /// What the run carries for `s1`, in cents, and whether that is all.
    fn carried(run: &Run) -> (u64, bool) {
        let inputs = step_inputs(run);
        let cost: Amount = inputs
            .carried
            .iter()
            .filter(|row| row.item == "s1")
            .map(|row| row.cost)
            .sum();
        let Amount::Known(cost) = cost else {
            panic!("{cost:?}")
        };
        let cents = u64::try_from(cost / 10_000_000_000).expect("cents");
        (cents, !inputs.partial)
    }

    /// The costs comments of the session `id`.
    fn costs(world: &World, epic: &str, id: &str) -> Vec<String> {
        let marker = comment_marker("costs", id, 1);
        world.forge.state().issues[epic]
            .comments
            .iter()
            .filter(|comment| comment.body.lines().next() == Some(marker.as_str()))
            .map(|comment| comment.body.clone())
            .collect()
    }

    /// Acceptance 2: agents' and the panel's spending after the last
    /// checkpoint is in the successor's first snapshot, the checkpoint's lines
    /// stay, and a second recovery changes nothing.
    #[test]
    fn a_broken_sessions_late_spending_is_carried_once_on_both_forges() {
        for kind in KINDS {
            let (looped, run) = first(kind);
            let id = id_of(&run);
            agent(&looped, "a1", "session 1", None, Says::Ended);
            agent(&looped, "a2", "s1 own", Some("a1"), Says::Ended);
            spend(&looped, "a2", "m1");
            let forge = looped.world.dyn_forge();
            block_on(checkpoint(forge, &run, None, false, false)).expect("checkpoint");
            let points = |text: &str| {
                let row = format!("{id}.1\t");
                let table = text.split("table checkpoints\n").nth(1).expect("table");
                let mut lines = table.lines().filter(|line| line.starts_with(&row));
                lines.next().expect("a checkpoint").to_owned()
            };
            let before = points(&costs(&looped.world, looped.epic, &id)[0]);
            spend(&looped, "a2", "m2");
            call(&run, 1);
            break_off(&looped);

            let (second, said) = started(&looped, 2);
            assert_eq!(said, [format!("recorded {id} 1.50 {}", looped.epic)]);
            assert_eq!(carried(&second), (150, true));
            let recorded = costs(&looped.world, looped.epic, &id);
            assert_eq!(recorded.len(), 1);
            assert_eq!(points(&recorded[0]), before);
            assert!(recorded[0].contains("\nrecorded-late "), "{}", recorded[0]);

            let kept = fs::read_to_string(second.path(CARRIED_FILE)).expect("carried");
            recovered(&second);
            block_on(checkpoint(forge, &second, None, false, false)).expect("checkpoint");
            assert_eq!(
                fs::read_to_string(second.path(CARRIED_FILE)).expect("carried"),
                kept
            );
            assert_eq!(costs(&looped.world, looped.epic, &id), recorded);
        }
    }

    /// Acceptance 2: while an owner outlives its session, what is known of the
    /// costs is carried as incomplete and the other step goes on; its end adds
    /// the rest once.
    #[test]
    fn a_surviving_owners_spending_is_added_once_it_ends() {
        let kind = ForgeKind::GitHub;
        let (looped, run) = first(kind);
        let id = id_of(&run);
        agent(&looped, "a1", "session 1", None, Says::Ended);
        agent(&looped, "a2", "s1 own", Some("a1"), Says::Working);
        spend(&looped, "a2", "m1");
        let forge = looped.world.dyn_forge();
        block_on(checkpoint(forge, &run, None, false, false)).expect("checkpoint");
        break_off(&looped);

        let second = session(&looped, kind, 2);
        assert_eq!(carried(&second), (50, false));
        let mark = second.read("carried-partial");
        let waits = format!("carried unread session {id}: its work has not ended: ");
        assert!(mark.starts_with(&waits), "{mark}");
        recovered(&second);
        let printed = lines(next(&second));
        assert!(
            printed.contains(&"start s2 issue".to_owned()),
            "{printed:?}"
        );
        // Nothing is recorded while it works, whoever asks.
        block_on(checkpoint(forge, &second, None, false, false)).expect("checkpoint");
        assert_eq!(carried(&second), (50, false));

        spend(&looped, "a2", "m2");
        let meta = looped
            .transcript
            .with_extension("")
            .join("subagents/agent-a2.meta.json");
        let ended = json!({"description": "s1 own", "parentAgentId": "a1", "finished": true});
        fs::write(meta, ended.to_string()).expect("meta");
        let said = format!("recorded {id} 1.00 {}", looped.epic);
        assert!(recovered(&second).contains(&said));
        assert_eq!(carried(&second), (100, true));
        assert!(!recovered(&second).contains(&said));
        assert_eq!(carried(&second), (100, true));
    }

    /// The end that the checkpoint meets first is settled there. The calls of
    /// each run directory of the session count.
    #[test]
    fn a_checkpoint_adds_the_spending_of_an_owner_that_ended() {
        let kind = ForgeKind::GitHub;
        let (looped, run) = first(kind);
        let id = id_of(&run);
        call(&run, 1);
        let again = Run {
            dir: looped.run(1, &id),
        };
        assert_ne!(again.dir, run.dir);
        fs::create_dir_all(again.dir.join("steps/s1")).expect("step");
        call(&again, 2);
        agent(&looped, "a1", "session 1", None, Says::Working);
        break_off(&looped);
        let second = session(&looped, kind, 2);
        assert_eq!(carried(&second), (0, false));
        agent(&looped, "a1", "session 1", None, Says::Ended);
        let forge = looped.world.dyn_forge();
        let printed = lines(block_on(checkpoint(forge, &second, None, false, false)));
        let said = format!("recorded {id} 1.00 {}", looped.epic);
        assert!(printed.contains(&said), "{printed:?}");
        assert_eq!(carried(&second), (100, true));
    }

    /// #9551: the calls of each run directory of a session are in its own costs
    /// too, before it ends, and like calls of two runs are carried as two.
    #[test]
    fn a_live_session_prices_the_calls_of_every_run_it_made() {
        for kind in KINDS {
            let (looped, run) = first(kind);
            let id = id_of(&run);
            agent(&looped, "a1", "session 1", None, Says::Ended);
            call(&run, 1);
            let again = Run {
                dir: looped.run(1, &id),
            };
            assert_ne!(again.dir, run.dir);
            fs::create_dir_all(again.dir.join("steps/s1")).expect("step");
            // The same call by its key and its seconds, and twice as dear.
            let usage = |run: &Run| run.dir.join("steps/s1").join(cli::USAGE_FILE);
            let same = fs::read_to_string(usage(&run)).expect("usage");
            let dearer = same.replace("\t1000000\t", "\t2000000\t");
            fs::write(usage(&again), dearer).expect("usage");
            let forge = looped.world.dyn_forge();
            block_on(checkpoint(forge, &again, None, false, false)).expect("checkpoint");
            let text = costs(&looped.world, looped.epic, &id).concat();
            assert_eq!(text.matches("\ncli:s1:check:1:opus").count(), 2, "{text}");
            break_off(&looped);
            let (second, _) = started(&looped, 2);
            assert_eq!(carried(&second), (150, true));
        }
    }

    /// B002 of #10543: a checkpoint lets a work's next call go only when the call
    /// before it, in this very run directory, was priced.
    #[test]
    fn another_runs_calls_free_no_unpriced_one() {
        let kind = ForgeKind::GitHub;
        let (looped, run) = first(kind);
        agent(&looped, "a1", "session 1", None, Says::Ended);
        let again = Run {
            dir: looped.run(1, &id_of(&run)),
        };
        call(&run, 1);
        let text = fs::read_to_string(run.dir.join("steps/s1").join(cli::USAGE_FILE));
        let text = text.expect("usage").replace("\ns1\t", "\n@q6\t");
        let dirs = [&run, &again].map(|run| run.dir.join("steps/@q6"));
        for dir in &dirs {
            fs::create_dir_all(dir).expect("work");
            fs::write(dir.join(cli::USAGE_FILE), &text).expect("usage");
        }
        let priced = || work::priced(&again, &dirs[1]);
        assert!(priced().is_err());
        let forge = looped.world.dyn_forge();
        block_on(checkpoint(forge, &again, None, false, false)).expect("checkpoint");
        assert_eq!(priced(), Ok(()));
        let row = text
            .lines()
            .last()
            .expect("a row")
            .replace("\t1\topus", "\t2\topus");
        fs::write(dirs[1].join(cli::USAGE_FILE), format!("{text}{row}\n")).expect("usage");
        assert!(priced().is_err(), "the second call isn't priced");
    }

    /// B012 and B102 of #10543: of two rows of a launch the one from after its end
    /// stays, whichever the comment had.
    #[test]
    fn an_ended_launch_replaces_its_open_row() {
        let row = |key: &str, last: &str, cost: Amount| AgentRow {
            cli_key: Some(key.to_owned()),
            first: "2026-01-01T00:00:00Z".to_owned(),
            last: last.to_owned(),
            cost,
            ..AgentRow::default()
        };
        let launch = "cli:s1:findings-1-child-generic:1.1:run-1";
        let call = "cli:s1:check:1:opus:1:ok";
        let (start, end) = ("2026-01-01T00:00:00Z", "2026-01-01T00:05:00Z");
        let ended = row(launch, end, Amount::Known(5));
        let open = AgentRow {
            description: "s1 search 1 child-generic outstanding, usage incomplete".to_owned(),
            ..row(launch, start, Amount::Unknown)
        };
        let other = row(call, start, Amount::Known(5));
        for (old, new) in [(&open, &ended), (&ended, &open)] {
            let mut kept = vec![old.clone(), other.clone()];
            let mut calls = [new.clone(), row(call, end, Amount::Known(5))];
            record_session::give_way(&mut kept, &mut calls);
            assert_eq!(kept, std::slice::from_ref(&other), "another call");
            assert_eq!(calls[0], ended);
        }
    }

    /// B303 and B304 of #10543: a launch that failed in its first second is ended
    /// all the same, and a comment's rounded cost replaces no exact one.
    #[test]
    fn the_better_row_of_a_launch_stays() {
        let row = |told: &str, input: u64, cost: Amount| AgentRow {
            cli_key: Some("cli:s1:findings-1-child-generic:1.1:run-1".to_owned()),
            description: format!("s1 search 1 child-generic {told}"),
            first: "2026-01-01T00:00:00Z".to_owned(),
            last: "2026-01-01T00:00:00Z".to_owned(),
            input,
            cost,
            ..AgentRow::default()
        };
        let open = row("outstanding, usage incomplete", 0, Amount::Unknown);
        let failed = row("failed, usage incomplete", 0, Amount::Unknown);
        let counted = row("failed, usage incomplete", 7, Amount::Unknown);
        let exact = row("answered", 7, Amount::Known(4_960_000_000));
        let rounded = row("answered", 7, Amount::Known(5_000_000_000));
        for (old, new, stays) in [
            (&open, &failed, &failed),
            (&failed, &open, &failed),
            (&open, &counted, &counted),
            (&counted, &open, &counted),
            (&rounded, &exact, &exact),
        ] {
            let mut calls = [new.clone()];
            record_session::give_way(&mut vec![old.clone()], &mut calls);
            assert_eq!(&calls[0], stays);
        }
    }

    /// #9551: a session that breaks off after it woke an earlier one's owner
    /// has what that owner spent for it recorded late, once.
    #[test]
    fn what_a_broken_session_woke_an_owner_for_is_recorded_late_once() {
        let kind = ForgeKind::GitHub;
        let (looped, run) = first(kind);
        let wake = |from: &str| {
            let file = looped.transcript.with_extension("");
            let file = file.join("subagents/agent-a2.jsonl");
            let line = json!({
                "type": "user", "isMeta": true,
                "timestamp": jiff::Timestamp::now().to_string(),
                "origin": {"kind": "peer", "from": from},
                "message": {"content": "go on"},
            });
            let mut file = fs::File::options().append(true).open(file).expect("agent");
            writeln!(file, "{line}").expect("wake");
        };
        agent(&looped, "a1", "session 1", None, Says::Ended);
        agent(&looped, "a2", "s1 own", Some("a1"), Says::Ended);
        spend(&looped, "a2", "m1");
        let forge = looped.world.dyn_forge();
        block_on(checkpoint(forge, &run, None, false, false)).expect("checkpoint");
        break_off(&looped);

        let second = session(&looped, kind, 2);
        assert_eq!(carried(&second), (50, true));
        agent(&looped, "b1", "session 2", None, Says::Ended);
        wake("b1");
        spend(&looped, "a2", "m2");
        block_on(checkpoint(forge, &second, None, false, false)).expect("checkpoint");
        let second_id = id_of(&second);
        let text = costs(&looped.world, looped.epic, &second_id).concat();
        assert!(text.contains("\ta2.2\ts1\town\t"), "{text}");
        spend(&looped, "a2", "m3");
        break_off(&looped);

        let (third, said) = started(&looped, 3);
        assert_eq!(said, [format!("recorded {second_id} 1.00 {}", looped.epic)]);
        assert_eq!(carried(&third), (150, true));
        agent(&looped, "c1", "session 3", None, Says::Ended);
        wake("c1");
        spend(&looped, "a2", "m4");
        block_on(checkpoint(forge, &third, None, false, false)).expect("checkpoint");
        let text = costs(&looped.world, looped.epic, &id_of(&third)).concat();
        assert!(text.contains("\ta2.5\ts1\town\t"), "{text}");
        assert_eq!(carried(&third), (150, true));
    }

    /// Acceptance 2: a session whose agents are said to have stopped and whose
    /// transcripts name none of it stays incomplete, with why; one that
    /// started nothing costs nothing.
    #[test]
    fn missing_attribution_stays_incomplete() {
        let (looped, run) = first(ForgeKind::GitHub);
        let id = id_of(&run);
        break_off(&looped);
        looped.start();
        break_off(&looped);
        let settled = format!("{id}\t-\tthe operator's word\n");
        fs::write(looped.dir().join(RECOVERED), settled).expect("settled");
        for n in [3, 4] {
            let (later, said) = started(&looped, n);
            // The third session's run is gone: what it spent is unknown too.
            assert_eq!(said.len(), n as usize - 2, "{said:?}");
            let why = format!("carried unread session {id}: no agent described `session 1`");
            assert!(said[0].starts_with(&why), "{said:?}");
            assert_eq!(carried(&later), (0, false));
            let settled = format!("{}\t-\tx\n", id_of(&later));
            let had = fs::read_to_string(looped.dir().join(RECOVERED)).expect("settled");
            fs::write(looped.dir().join(RECOVERED), had + &settled).expect("settled");
            fs::remove_dir_all(&later.dir).expect("its run");
            break_off(&looped);
        }
    }

    const FIRST: &str = "- Post the note on\n  the epic.\n- Start s2.";

    fn text_of(first: &str) -> String {
        format!(
            "#### Where the run stands\nUnder way.\n#### First\n{first}\n#### Instructions\nnone.\n"
        )
    }

    fn save(looped: &Loop, run: &Run) {
        let forge = looped.world.dyn_forge();
        block_on(checkpoint(forge, run, None, false, false)).expect("checkpoint");
    }

    fn on_epic(looped: &Loop, kind: ForgeKind, first: &str) {
        let text = text_of(first);
        let mut state = looped.world.forge.state();
        let body = &mut state.issues.get_mut(names(kind).epic).expect("epic").body;
        *body = write_block(body, "continuation", Some(&text)).expect("block");
        drop(state);
    }

    fn entries(run: &Run) -> Vec<String> {
        lines(carrying::read(&run.dir, None))
            .into_iter()
            .filter(|line| line.starts_with("entry "))
            .collect()
    }

    fn marked(run: &Run, entry: usize, done: Option<&str>) -> Result<Vec<String>, String> {
        mark(&ContinuationMarkArgs {
            run: run.dir.clone(),
            entry,
            begun: done.is_none(),
            done: done.map(str::to_owned),
        })
        .map(|outcome| outcome.lines)
    }

    /// Acceptance 1 and 3: the successor of a session that broke off before it
    /// wrote a continuation gets its hand-back, sees what is done and what may
    /// be, and reading completes nothing. An action begun is told apart.
    #[test]
    fn a_successor_skips_what_is_done_and_keeps_the_rest_on_both_forges() {
        for kind in KINDS {
            let (looped, run) = first(kind);
            on_epic(&looped, kind, FIRST);
            fs::write(run.dir.join("steps/s1/handback.md"), "no form\n").expect("hand-back");
            agent(&looped, "a1", "session 1", None, Says::Ended);
            looped.hand_back(1, "next", &run.dir, "none", "none");
            break_off(&looped);

            let second = session(&looped, kind, 2);
            let note = "Post the note on the epic.";
            assert_eq!(
                entries(&second),
                [
                    format!("entry 1 owed - {note}"),
                    "entry 2 owed - Start s2.".to_owned()
                ]
            );
            assert_eq!(marked(&second, 1, None).expect("begun"), ["entry 1 begun"]);
            assert_eq!(entries(&second)[0], format!("entry 1 begun - {note}"));
            fs::create_dir_all(second.dir.join("steps/s1")).expect("step");
            fs::write(second.dir.join("steps/s1/handback.md"), "newer\n").expect("hand-back");
            agent(&looped, "b1", "session 2", None, Says::Ended);
            break_off(&looped);

            let third = session(&looped, kind, 3);
            assert_eq!(
                entries(&third),
                [
                    format!("entry 1 begun - {note}"),
                    "entry 2 unsure - Start s2.".to_owned()
                ]
            );
            marked(&third, 1, Some("comment 12")).expect("done");
            let printed = recovered(&third);
            assert!(
                printed
                    .iter()
                    .any(|line| line.contains(" unrecorded handback.md: ")),
                "{printed:?}"
            );
            agent(&looped, "c1", "session 3", None, Says::Ended);
            save(&looped, &third);
            marked(&third, 2, Some("s2 is in this run's state")).expect("done");
            assert!(entries(&third)[1].starts_with("entry 2 done "));
            break_off(&looped);

            let fourth = session(&looped, kind, 4);
            let kept = [
                format!("entry 1 done - {note}"),
                "entry 2 unsure - Start s2.".to_owned(),
            ];
            assert_eq!(entries(&fourth), kept);
            let refused = marked(&fourth, 1, None).expect_err("done");
            assert_eq!(refused, "entry 1 is done already");
            // A line that says nothing in form makes no entry done.
            let path = looped.dir().join(INSTRUCTIONS);
            let marks = fs::read_to_string(&path).expect("marks");
            fs::write(&path, marks + "x\t2\tdone\n").expect("marks");
            assert_eq!(entries(&fourth), kept);
        }
    }

    /// A mark is of one reading: the same words after a session that ended in
    /// order are asked anew. The new continuation is told what it leaves out.
    #[test]
    fn a_mark_is_of_one_asking() {
        let kind = ForgeKind::GitHub;
        let (looped, run) = first(kind);
        assert!(marked(&run, 1, None).is_err(), "nothing read");
        on_epic(&looped, kind, FIRST);
        break_off(&looped);
        let run = session(&looped, kind, 2);
        entries(&run);
        assert!(marked(&run, 0, None).is_err());
        assert!(marked(&run, 3, None).is_err());
        assert!(marked(&run, 1, Some(" ")).is_err());
        marked(&run, 1, Some("comment 12")).expect("done");
        let file = run.dir.join("new.md");
        let keep = |first: &str| {
            fs::write(&file, text_of(first)).expect("file");
            lines(continuation(&FileArgs {
                run: run.dir.clone(),
                file: file.clone(),
            }))
        };
        assert_eq!(
            keep("Wait."),
            ["continuation ok", "left 2 owed - Start s2."]
        );
        // A name that begins with the other's is another step's.
        let others = [
            "Start s20.",
            "Start s2.1.",
            "Start s2-rest.",
            "Restart s2.",
            "lib-Start s2.",
            "Start s2.--rest",
        ];
        for other in others {
            let other = format!("- {other}");
            let left = ["continuation ok", "left 2 owed - Start s2."];
            assert_eq!(keep(&other), left, "{other}");
        }
        assert_eq!(keep("- Wait. Start s2. Then s3."), ["continuation ok"]);
        assert_eq!(keep("- Wait.\n- Start s2."), ["continuation ok"]);
        looped.hand_back(2, "next", &run.dir, "none", "none");
        end_in_order(&looped);
        let run = session(&looped, kind, 3);
        assert!(entries(&run)[0].starts_with("entry 1 owed "));
    }

    /// An entry that may have been done stays so in the continuation the
    /// session writes, when it breaks off after its checkpoint and when it ends
    /// in order. The same words asked later are asked anew. An entry's whole
    /// text is shown.
    #[test]
    fn an_unsure_entry_stays_unsure_in_the_next_continuation() {
        let kind = ForgeKind::GitHub;
        let whole = format!("Start s2 {}unless s1 is red.", "with care, ".repeat(20));
        let next = format!("- Wait.\n- {whole}");
        for ends in [false, true] {
            let (looped, _) = first(kind);
            on_epic(&looped, kind, &format!("- {whole}"));
            end_in_order(&looped);
            let run = session(&looped, kind, 2);
            assert_eq!(entries(&run), [format!("entry 1 owed - {whole}")]);
            marked(&run, 1, None).expect("begun");
            // The checkpoint publishes the path in another form.
            let text = text_of(&next).replace("Under way.", "In /Users/someone/repo/x.");
            let file = run.dir.join("new.md");
            fs::write(&file, text).expect("file");
            let printed = lines(continuation(&FileArgs {
                run: run.dir.clone(),
                file,
            }));
            assert_eq!(printed, ["continuation ok"]);
            agent(&looped, "b1", "session 2", None, Says::Ended);
            save(&looped, &run);
            let published = looped.world.forge.state().issues[looped.epic].body.clone();
            assert!(published.contains("- Wait.") && !published.contains("/Users/"));
            if ends {
                end_in_order(&looped);
            } else {
                break_off(&looped);
            }
            let run = session(&looped, kind, 3);
            let kept = [
                "entry 1 owed - Wait.".to_owned(),
                format!("entry 2 unsure - {whole}"),
            ];
            assert_eq!(entries(&run), kept);
            end_in_order(&looped);
            session(&looped, kind, 4);
            end_in_order(&looped);
            for entry in entries(&session(&looped, kind, 5)) {
                assert!(entry.contains(" owed "), "{entry}");
            }
        }
    }

    /// Nothing tells what a session did whose run is gone: what it read may
    /// have been done, but for what it said was before a checkpoint.
    #[test]
    fn a_lost_run_makes_what_it_read_unsure() {
        let kind = ForgeKind::GitHub;
        let (looped, _) = first(kind);
        on_epic(&looped, kind, FIRST);
        end_in_order(&looped);
        let run = session(&looped, kind, 2);
        let states = |run: &Run| -> Vec<String> {
            let state = |line: &String| line.split(' ').nth(2).expect("state").to_owned();
            entries(run).iter().map(state).collect()
        };
        assert_eq!(states(&run), ["owed", "owed"]);
        marked(&run, 1, Some("comment 12")).expect("done");
        agent(&looped, "b1", "session 2", None, Says::Ended);
        save(&looped, &run);
        fs::remove_dir_all(&run.dir).expect("its run");
        break_off(&looped);
        assert_eq!(states(&session(&looped, kind, 3)), ["done", "unsure"]);
    }

    /// Behavior 6: the calls of a run that is gone are unknown, and those the
    /// comment had stay.
    #[test]
    fn a_lost_run_leaves_the_costs_incomplete() {
        let kind = ForgeKind::GitHub;
        let (looped, run) = first(kind);
        let id = id_of(&run);
        agent(&looped, "a1", "session 1", None, Says::Ended);
        call(&run, 1);
        save(&looped, &run);
        let again = Run {
            dir: looped.run(1, &id),
        };
        fs::create_dir_all(again.dir.join("steps/s1")).expect("step");
        call(&again, 2);
        fs::remove_dir_all(&run.dir).expect("its run");
        break_off(&looped);
        let second = session(&looped, kind, 2);
        assert_eq!(carried(&second), (100, false));
        let mark = second.read("carried-partial");
        assert!(
            mark.contains("a run directory of the session is gone"),
            "{mark}"
        );
        // Recorded once more by hand, it says the same.
        let printed = by_hand(&looped, &id, again);
        let said = format!("recorded {id} ≥ 1.00 {}", looped.epic);
        assert!(printed.contains(&said), "{printed:?}");
    }

    /// Two calls that agree in all but what they used are two, each in a run
    /// directory of its own.
    #[test]
    fn like_calls_of_two_runs_both_count() {
        let kind = ForgeKind::GitHub;
        let (looped, run) = first(kind);
        let id = id_of(&run);
        agent(&looped, "a1", "session 1", None, Says::Ended);
        call(&run, 1);
        let again = Run {
            dir: looped.run(1, &id),
        };
        let step = again.dir.join("steps/s1");
        fs::create_dir_all(&step).expect("step");
        let usage = fs::read_to_string(run.dir.join("steps/s1").join(cli::USAGE_FILE));
        let usage = usage.expect("usage").replace("\t1000000\t", "\t2000000\t");
        fs::write(step.join(cli::USAGE_FILE), usage).expect("usage");
        break_off(&looped);
        let (_, said) = started(&looped, 2);
        assert_eq!(said, [format!("recorded {id} 1.50 {}", looped.epic)]);
        // The one whose run is gone stays beside the other.
        fs::remove_dir_all(&again.dir).expect("its run");
        let printed = by_hand(&looped, &id, run);
        let said = format!("recorded {id} ≥ 1.50 {}", looped.epic);
        assert!(printed.contains(&said), "{printed:?}");
    }

    /// Record the first session again by hand, with its run directory `run`.
    fn by_hand(looped: &Loop, id: &str, run: Run) -> Vec<String> {
        let late = Late {
            epic: looped.epic.to_owned(),
            session: 1,
            key: id.to_owned(),
            run: Some(run),
            loop_dir: None,
            transcript: None,
            note: "broke off".to_owned(),
            keeps_note: false,
            is_lost: false,
            review: 1,
        };
        let now = jiff::Timestamp::now().as_millisecond();
        lines(block_on(record(looped.world.dyn_forge(), now, &late)))
    }

    /// Two texts that the forge would show alike are two: what was done of one
    /// is not done of the other. One given by name needs no run of an earlier
    /// session that ended in order, nor the epic's copy.
    #[test]
    fn a_text_given_by_name_stands_for_itself() {
        let (looped, run) = first(ForgeKind::GitHub);
        end_in_order(&looped);
        let broken = session(&looped, ForgeKind::GitHub, 2);
        break_off(&looped);
        fs::remove_dir_all(&broken.dir).expect("its run");
        let own = session(&looped, ForgeKind::GitHub, 3);
        let file = own.dir.join("given.md");
        let read = |path: &str| {
            fs::write(&file, text_of(&format!("Sort {path}."))).expect("file");
            lines(carrying::read(&own.dir, Some(&file))).pop()
        };
        read("/Users/someone/a");
        marked(&own, 1, Some("sorted")).expect("done");
        let unreadable = |path: &Path| {
            let _ = fs::remove_file(path);
            fs::create_dir(path).expect("directory");
        };
        unreadable(&run.path("run.tsv"));
        unreadable(&own.path("continuation-epic.md"));
        let said = |state: &str, path: &str| Some(format!("entry 1 {state} Sort {path}."));
        let (a, b) = ("/Users/someone/a", "/Users/someone/b");
        assert_eq!(read(b), said("unsure", b));
        assert_eq!(read(a), said("done", a));
    }

    /// Behavior 5: a recording that failed is tried again in the same run, and
    /// says nothing while it fails the same way.
    #[test]
    fn a_failed_recording_is_tried_again() {
        let kind = ForgeKind::GitHub;
        let (looped, run) = first(kind);
        let id = id_of(&run);
        call(&run, 1);
        break_off(&looped);
        let settled = format!("{id}\t-\tthe operator's word\n");
        fs::write(looped.dir().join(RECOVERED), settled).expect("settled");
        let (second, said) = started(&looped, 2);
        assert!(said[0].contains("no agent described"), "{said:?}");
        let late = |line: &String| line.starts_with("recorded ") || line.contains("unread");
        assert!(!recovered(&second).iter().any(late));
        fs::write(second.path("carried-partial"), [0xff, b'\n']).expect("damaged");
        agent(&looped, "a1", "session 1", None, Says::Ended);
        let line = format!("recorded {id} 0.50 {}", looped.epic);
        assert!(recovered(&second).contains(&line));
        assert_eq!(carried(&second), (50, true));
    }

    /// A recorded session is never looked at again, so a carry that was cut short after the
    /// recording is known by its mark, and made anew.
    #[test]
    fn a_carry_cut_short_is_made_anew() {
        let kind = ForgeKind::GitHub;
        let (looped, run) = first(kind);
        agent(&looped, "a1", "session 1", None, Says::Ended);
        call(&run, 1);
        save(&looped, &run);
        break_off(&looped);
        let (second, _) = started(&looped, 2);
        assert_eq!(carried(&second), (50, true));
        fs::remove_file(second.path(CARRIED_FILE)).expect("not carried");
        second.write(CARRIED_PARTIAL_FILE, CARRYING).expect("mark");
        // Rows that can't be kept leave the mark, so each command tries again and says so.
        fs::create_dir(second.path(CARRIED_FILE)).expect("in the way");
        for _ in 0..2 {
            let printed = recovered(&second);
            let fails = |it: &String| it.starts_with("carried unread ");
            assert!(printed.iter().any(fails), "{printed:?}");
            let mark = second.read(CARRIED_PARTIAL_FILE);
            assert!(mark.starts_with(CARRYING), "{mark}");
        }
        fs::remove_dir(second.path(CARRIED_FILE)).expect("out of the way");
        recovered(&second);
        assert_eq!(carried(&second), (50, true));
        // A mark that can be neither read nor written ends the command.
        fs::remove_file(second.path(CARRIED_PARTIAL_FILE)).expect("no mark");
        fs::create_dir(second.path(CARRIED_PARTIAL_FILE)).expect("in the way");
        let ended = recover(&RecoverArgs {
            run: second.dir,
            confirmed: None,
        });
        let why = ended.map(|it| it.lines).expect_err("no mark, no carry");
        assert!(why.contains(CARRIED_PARTIAL_FILE), "{why}");
    }

    /// End the session under way as one that ended in order.
    fn end_in_order(looped: &Loop) {
        looped.end();
        let path: &Path = &looped.dir().join("sessions.tsv");
        let text = fs::read_to_string(path).expect("ledger");
        let (rows, last) = text.trim_end().rsplit_once('\n').expect("rows");
        let last = last.replace("\tbroken\t", "\tnext\t");
        fs::write(path, format!("{rows}\n{last}\n")).expect("ledger");
        aged(path, 0);
    }
}
