//! A hold that comes while a landing is under way stops its merge (#10708), on both fake
//! forges: a row of the waiting list, the operator's hold, the merge queue, what can't be
//! read, and what comes too late.
#[cfg(test)]
mod holds_landing_tests {
    use super::super::{
        FakeWorkspace, World, block_on, check,
        landing_rules::landing_rules_tests::{agreed, landed},
        lifts_landing::lifts_landing_tests::at_call,
        names, reviewed_at,
        session_command::session_command_tests::Host,
    };
    use crate::implement_epic_commands::{
        landing::{MERGE_SENT, land, record_landing, set_test_stop},
        landing_left::leave_held,
        origins::add_word,
        waitlist::add_row,
    };
    use larch_core::implement_epic::{
        ci::Conclusion,
        forge::{ChangeState, Failure, FailureKind, ForgeKind, MergeResult, QueueRed},
        operator_answers::{Answered, lift_suffix, render_answered},
        origins::HOLD,
        table::{StepState, WaitingKind},
    };
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// What can hold the step.
    #[derive(Clone, Copy, Debug)]
    enum Hold {
        Row,
        Word,
    }

    /// Give the run a loop: its directory.
    fn in_loop(world: &World) -> PathBuf {
        let dir = world.scratch().join("loop");
        fs::create_dir_all(&dir).expect("loop");
        let text = format!("loop\t{}\nloop_id\tL1\n", dir.display());
        world.run.write("run.tsv", &text).expect("run.tsv");
        dir
    }

    impl Hold {
        /// Record it: how the landing names it.
        fn begin(self, run: &crate::implement_epic_commands::Run, dir: &Path) -> &'static str {
            match self {
                Self::Row => {
                    let holds = ["s1".to_owned()];
                    add_row(run, WaitingKind::Question, "q1", &holds, "Wait?").expect("a row");
                    "blocked it is held: q1"
                }
                Self::Word => {
                    add_word(dir, HOLD, "u1", "Stop, zebra-quartz.").expect("a word");
                    "blocked it is held: the session hasn't read the operator's hold w1"
                }
            }
        }

        fn end(self, world: &World, dir: &Path) {
            match self {
                Self::Row => world.run.save_waiting(&[]).expect("no row"),
                Self::Word => {
                    let file = dir.join("words.tsv");
                    let text = fs::read_to_string(&file).expect("words");
                    let read = text.replace("\thold\t-\t", "\thold\t20270101T000000Z\t");
                    assert_ne!(text, read);
                    fs::write(file, read).expect("read");
                }
            }
        }
    }

    /// Record `hold` at the forge's call `operation` after `skip` others: whether that came.
    fn at(
        world: &World,
        (operation, skip): (&'static str, u32),
        hold: impl FnOnce() + Send + 'static,
    ) -> Arc<AtomicBool> {
        let came = Arc::new(AtomicBool::new(false));
        let flag = came.clone();
        let act = move || {
            hold();
            flag.store(true, Ordering::SeqCst);
        };
        at_call(&world.forge, operation, skip, Box::new(act));
        came
    }

    fn sent(world: &World) -> bool {
        let calls = world.forge.state().calls.clone();
        calls.iter().any(|call| call.starts_with("merge "))
    }

    /// Acceptance 1 and 2, whichever read of the PR it comes at: nothing merges, no words
    /// of the operator are told, and the step lands once the hold has ended.
    #[test]
    fn a_hold_at_any_read_stops_the_merge_until_it_ends() {
        for kind in KINDS {
            for hold in [Hold::Row, Hold::Word] {
                let mut stopped = 0;
                for skip in 0.. {
                    let (world, pr) = agreed(kind, "held");
                    let dir = in_loop(&world);
                    let (run, own) = (world.run.clone(), dir.clone());
                    let came = at(&world, ("read_change", skip), move || {
                        hold.begin(&run, &own);
                    });
                    let lines = landed(&world);
                    if !came.load(Ordering::SeqCst) || sent(&world) {
                        // It came after the merge, or not at all.
                        assert_eq!(lines.last().map(String::as_str), Some("merged s1"));
                        break;
                    }
                    stopped += 1;
                    let named = match hold {
                        Hold::Row => "blocked it is held: q1",
                        Hold::Word => {
                            "blocked it is held: the session hasn't read the operator's hold w1"
                        }
                    };
                    assert_eq!(lines.last().map(String::as_str), Some(named), "{hold:?}");
                    let output = lines.join("\n");
                    let record = record_landing(world.dyn_forge(), &world.run, "s1", &output);
                    let recorded = block_on(record).expect("recorded");
                    assert_eq!(recorded, [named.replace("blocked", "blocked s1")]);
                    assert_eq!(world.forge.state().changes[&pr].state, ChangeState::Open);

                    hold.end(&world, &dir);
                    let lines = landed(&world);
                    assert_eq!(lines.last().map(String::as_str), Some("merged s1"));
                    assert!(!lines.iter().any(|line| line.starts_with("too-late ")));
                }
                // Before the lock, at each pass and just before the merge.
                assert!(stopped >= 3, "{kind:?} {hold:?}: {stopped}");
            }
        }
    }

    /// Behavior 5: what comes while the forge merges is said.
    #[test]
    fn a_hold_after_the_merge_was_sent_is_told() {
        for kind in KINDS {
            for hold in [Hold::Row, Hold::Word] {
                let (world, pr) = agreed(kind, "late");
                let dir = in_loop(&world);
                let run = world.run.clone();
                let came = at(&world, ("merge", 0), move || {
                    hold.begin(&run, &dir);
                });
                let lines = landed(&world);
                assert!(came.load(Ordering::SeqCst));
                assert_eq!(lines.last().map(String::as_str), Some("merged s1"));
                let told = format!("too-late {pr}: it is held: ");
                let told = lines.iter().find(|line| line.starts_with(&told));
                let told = told.expect("told");
                assert!(told.ends_with(", but its merge came first"));
                let output = lines.join("\n");
                let record = record_landing(world.dyn_forge(), &world.run, "s1", &output);
                assert!(block_on(record).expect("recorded").contains(told));
            }
        }
    }

    /// Behavior 2: what the landing asked about its own PR doesn't block it, until the
    /// operator answers "hold". The same of another PR does.
    #[test]
    fn a_landings_own_question_does_not_block_it() {
        for kind in KINDS {
            for (own, held) in [(true, false), (true, true), (false, false)] {
                let (world, pr) = agreed(kind, "own");
                let dir = in_loop(&world);
                let holds = ["s1".to_owned()];
                let of = if own { pr.clone() } else { format!("{pr}0") };
                let why = format!("Lift it?{}", lift_suffix(&of, &"a".repeat(40)));
                add_row(&world.run, WaitingKind::Approval, &of, &holds, "owed").expect("row");
                add_row(&world.run, WaitingKind::Question, "q1", &holds, &why).expect("row");
                if held {
                    let run = world.run.dir.display().to_string();
                    let mut answer = Answered::new(&run, "q1", "no", &why);
                    HOLD.clone_into(&mut answer.grant);
                    answer.pr.clone_from(&pr);
                    answer.head = "a".repeat(40);
                    let text = render_answered(&[answer]);
                    fs::write(dir.join("answered.tsv"), text).expect("answered");
                }
                let lines = landed(&world);
                let last = match (own, held) {
                    (true, false) => "merged s1".to_owned(),
                    (true, true) => "blocked it is held: q1".to_owned(),
                    _ => format!("blocked it is held: {of}, q1"),
                };
                assert_eq!(lines.last(), Some(&last));
                assert_eq!(sent(&world), last == "merged s1");
            }
        }
    }

    /// Behavior 6: nobody knows whether a list that can't be read holds the step.
    #[test]
    fn what_can_not_be_read_stops_the_merge() {
        for kind in KINDS {
            for file in ["waiting.tsv", "words.tsv", "run.tsv", "loop"] {
                let (world, _) = agreed(kind, "unread");
                let dir = in_loop(&world);
                let (run, file) = (world.run.dir.clone(), file.to_owned());
                // The last read before the merge.
                let damage = move || match file.as_str() {
                    "waiting.tsv" | "run.tsv" => {
                        fs::write(run.join(file), "no list\n").expect("damaged");
                    }
                    "loop" => fs::remove_dir(&dir).expect("gone"),
                    _ => fs::create_dir(dir.join(file)).expect("a folder in its place"),
                };
                let came = at(&world, ("read_change", 1), damage);
                let lines = block_on(land(
                    world.dyn_forge(),
                    &world.pace,
                    &world.run,
                    &FakeWorkspace::default(),
                    "s1",
                ));
                assert!(came.load(Ordering::SeqCst));
                assert!(lines.is_err(), "{lines:?}");
                assert!(!sent(&world));
            }
        }
    }

    /// A PR that the forge's queue has taken, with `then` at its second look.
    fn queued(kind: ForgeKind) -> (World, String, PathBuf) {
        let (world, pr) = agreed(kind, "queue");
        let dir = in_loop(&world);
        let mut state = world.forge.state();
        state.changes.get_mut(&pr).expect("pr").queue = true;
        state
            .merges
            .insert(pr.clone(), [MergeResult::Queued].into());
        state.queued.insert(pr.clone());
        drop(state);
        (world, pr, dir)
    }

    /// Behavior 4: a PR in the merge queue is taken out of it, and goes in again once the
    /// hold has ended.
    #[test]
    fn a_hold_takes_the_pr_out_of_the_merge_queue() {
        for kind in KINDS {
            for hold in [Hold::Row, Hold::Word] {
                let (world, pr, dir) = queued(kind);
                let (run, own) = (world.run.clone(), dir.clone());
                at(&world, ("merge", 0), move || {
                    hold.begin(&run, &own);
                });
                let lines = landed(&world);
                let last = lines.last().expect("a line");
                assert!(last.starts_with("blocked it is held: "), "{lines:?}");
                let mut state = world.forge.state();
                assert!(state.calls.contains(&format!("dequeue {pr}")));
                assert!(!state.queued.contains(&pr));
                state.calls.clear();
                drop(state);

                hold.end(&world, &dir);
                let lines = landed(&world);
                assert_eq!(lines.last().map(String::as_str), Some("merged s1"));
                let calls = world.forge.state().calls.clone();
                assert!(calls.contains(&format!("enqueue {pr}")), "{calls:?}");
            }
        }
    }

    /// The same of one that somebody else put there, whatever the landing waits for.
    #[test]
    fn a_held_landing_takes_out_what_others_put_in_the_queue() {
        for kind in KINDS {
            for hold in [Hold::Row, Hold::Word] {
                let (world, pr) = agreed(kind, "theirs");
                let dir = in_loop(&world);
                world.forge.state().queued.insert(pr.clone());
                let run = world.run.clone();
                at(&world, ("read_change", 1), move || {
                    hold.begin(&run, &dir);
                });
                let lines = landed(&world);
                let last = lines.last().expect("a line");
                assert!(last.starts_with("blocked it is held: "), "{lines:?}");
                assert!(!world.forge.state().queued.contains(&pr));
                assert!(!sent(&world));
            }
        }
    }

    /// A read that fails is made again, and a landing that stops watching the queue takes
    /// its PR out: no hold would.
    #[test]
    fn a_landing_leaves_no_pr_in_the_queue() {
        for kind in KINDS {
            for failures in [4, 5, 0] {
                let (world, pr, _) = queued(kind);
                let forge = world.forge.clone();
                at(&world, ("merge", 0), move || {
                    let failure = Failure::new(FailureKind::Timeout, "no answer");
                    let all = std::iter::repeat_n(failure, failures).collect();
                    let refusals = &mut forge.state().refusals;
                    refusals.insert("read_change".to_owned(), all);
                });
                let clones = FakeWorkspace::default();
                let landing = land(world.dyn_forge(), &world.pace, &world.run, &clones, "s1");
                let lines = block_on(landing).expect("landed");
                let end = if failures == 5 {
                    format!("blocked {pr} can't be read: ")
                } else {
                    format!("red {pr} timeout")
                };
                assert!(lines.last().expect("a line").starts_with(&end), "{lines:?}");
                assert!(!world.forge.state().queued.contains(&pr));
            }
        }
    }

    /// One that the forge keeps, and that can't be read either, is named, and the next
    /// landing goes on from it.
    #[test]
    fn a_kept_pr_that_cannot_be_read_is_named() {
        for kind in KINDS {
            let (world, pr, dir) = queued(kind);
            let (run, forge) = (world.run.clone(), world.forge.clone());
            at(&world, ("merge", 0), move || {
                Hold::Word.begin(&run, &dir);
                let failure = Failure::new(FailureKind::Timeout, "no answer");
                let mut state = forge.state();
                for (operation, times) in [("dequeue", 9), ("read_change", 5)] {
                    let all = std::iter::repeat_n(failure.clone(), times).collect();
                    state.refusals.insert(operation.to_owned(), all);
                }
                drop(state);
            });
            let lines = landed(&world);
            let told = format!("too-late {pr}: it is held: ");
            assert!(
                lines.iter().any(|line| line.starts_with(&told)),
                "{lines:?}"
            );
            let sent = world
                .run
                .step_dir("s1")
                .expect("dir")
                .join("merge-sent.tsv");
            assert!(sent.exists());

            world.forge.state().refusals.clear();
            landed(&world);
            assert!(!world.forge.state().queued.contains(&pr));
        }
    }

    /// Cut off while the queue has its PR, a landing leaves a record of that, and the session
    /// takes the PR out at a hold. What the forge doesn't do is told in one line, by the last
    /// reason, until the PR is out.
    #[test]
    fn what_a_lost_landing_left_in_the_queue_is_taken_out_at_a_hold() {
        for kind in KINDS {
            for hold in [Hold::Row, Hold::Word] {
                let (world, pr, dir) = queued(kind);
                let forge = world.forge.clone();
                // It breaks off at its next look: its repository moved.
                at(&world, ("merge", 0), move || {
                    let mut state = forge.state();
                    for operation in ["read_change", "dequeue", "queued"] {
                        let moved = Failure::new(FailureKind::Moved, "moved");
                        state.refusals.insert(operation.to_owned(), [moved].into());
                    }
                });
                let clones = FakeWorkspace::default();
                let landing = land(world.dyn_forge(), &world.pace, &world.run, &clones, "s1");
                assert!(block_on(landing).is_err());
                assert!(world.forge.state().queued.contains(&pr));
                world.forge.state().refusals.clear();

                let leave = || {
                    let table = world.run.table().expect("table");
                    let step = table.get("s1").expect("step");
                    leave_held(&world.run, &table, step).expect("looked");
                    world.forge.state().queued.contains(&pr)
                };
                assert!(leave(), "nothing holds it");
                hold.begin(&world.run, &dir);
                let refusals = ["no right to", "still no right to"]
                    .map(|why| Failure::new(FailureKind::Denied, why));
                let mut state = world.forge.state();
                state.refusals.insert("dequeue".to_owned(), refusals.into());
                drop(state);
                let told = || {
                    let told = told(&world);
                    let of_pr = told.lines().filter(|it| it.contains(&pr));
                    of_pr.map(str::to_owned).collect::<Vec<_>>()
                };
                for why in [": no right to", ": still no right to"] {
                    assert!(leave(), "refused");
                    let told = told();
                    assert_eq!(told.len(), 1, "{told:?}");
                    assert!(told[0].starts_with(&format!("too-late {pr}: it is held: ")));
                    assert!(told[0].ends_with(why), "{told:?}");
                }
                assert!(!leave());
                assert_eq!(told(), [] as [String; 0]);
                assert!(!leave());

                // The next landing knows that it is out, and doesn't wait for its merge.
                hold.end(&world, &dir);
                let lines = landed(&world);
                assert_eq!(lines.last().map(String::as_str), Some("merged s1"));
            }
        }
    }

    /// A landing under a hold couldn't take out a PR that others had put in the queue, of which
    /// it has no record of its own: the session tries each such PR again.
    #[test]
    fn a_withdrawal_that_failed_is_made_again_by_the_session() {
        for kind in KINDS {
            for merges in [false, true] {
                let (world, pr, dir) = queued(kind);
                let other = format!("{pr}0");
                world.forge.add_change(&other, "other", &"b".repeat(40));
                let mut table = world.run.table().expect("table");
                table.steps[0].mr.push(other.clone());
                table.steps[0].head.push("b".repeat(40));
                world.run.save_table(&table).expect("table");
                let heads = format!("{},{}", table.steps[0].head[0], "b".repeat(40));
                reviewed_at(&world.run.step_dir("s1").expect("dir"), &heads);
                world.forge.state().queued.insert(other.clone());
                let (run, forge) = (world.run.clone(), world.forge.clone());
                at(&world, ("read_change", 1), move || {
                    Hold::Word.begin(&run, &dir);
                    let out = Failure::new(FailureKind::Timeout, "no answer");
                    let refusals = &mut forge.state().refusals;
                    refusals.insert("dequeue".to_owned(), vec![out; 2].into());
                });
                landed(&world);
                let queue = || world.forge.state().queued.clone();
                assert!(queue().contains(&pr) && queue().contains(&other));
                let sent = world.run.step_dir("s1").expect("dir").join(MERGE_SENT);
                assert!(!sent.exists());

                if merges {
                    let mut state = world.forge.state();
                    state.queued.remove(&other);
                    state.changes.get_mut(&other).expect("pr").state = ChangeState::Merged;
                }
                let leave = || {
                    let table = world.run.table().expect("table");
                    let step = table.get("s1").expect("step");
                    leave_held(&world.run, &table, step).expect("looked");
                };
                // One that fails again keeps the other one from nothing.
                let refused = Failure::new(FailureKind::Denied, "no right to");
                let refusals = [("dequeue".to_owned(), [refused].into())];
                world.forge.state().refusals.extend(refusals);
                leave();
                assert!(queue().contains(&pr) && !queue().contains(&other));
                assert!(told(&world).contains(": no right to"), "{}", told(&world));
                leave();
                assert!(!queue().contains(&pr));
                let told = told(&world);
                if merges {
                    assert!(told.starts_with(&format!("too-late {other}: ")), "{told}");
                    assert!(told.ends_with("but it had merged\n"), "{told}");
                } else {
                    assert_eq!(told, "");
                }
                let calls = world.forge.state().calls.len();
                leave();
                assert_eq!(world.forge.state().calls.len(), calls, "nothing is left");

                // Where that record can't be read, nobody knows what is left.
                fs::write(world.run.path("alone"), [0xff, 0xfe]).expect("damaged");
                let table = world.run.table().expect("table");
                let step = table.get("s1").expect("step");
                leave_held(&world.run, &table, step).expect_err("unread");
            }
        }
    }

    /// One that merged before the session took it out is told so, and one whose record can't
    /// be read is no PR that was never sent.
    #[test]
    fn what_a_hold_found_too_late_is_told() {
        let (world, pr, dir) = queued(ForgeKind::GitHub);
        let file = world.run.step_dir("s1").expect("dir").join(MERGE_SENT);
        let head = world.forge.state().changes[&pr].head.clone();
        let sent = format!("{pr}\t{head}\t{head}\tqueued\t5\n");
        fs::write(&file, &sent).expect("sent");
        world.forge.state().queued.insert(pr.clone());
        Hold::Word.begin(&world.run, &dir);
        let (forge, of) = (world.forge.clone(), pr.clone());
        at(&world, ("dequeue", 0), move || {
            let mut state = forge.state();
            state.queued.remove(&of);
            state.changes.get_mut(&of).expect("pr").state = ChangeState::Merged;
        });
        let leave = || {
            let table = world.run.table().expect("table");
            leave_held(&world.run, &table, table.get("s1").expect("step"))
        };
        leave().expect("looked");
        let told = told(&world);
        assert!(told.contains(&format!("too-late {pr}: it is held: ")));
        assert!(told.contains("but it had merged"), "{told}");
        fs::write(&file, &sent[..9]).expect("damaged");
        let why = leave().expect_err("nobody knows what was sent");
        assert!(why.contains("not a sent merge"), "{why}");
    }

    /// What was told of a PR that the forge kept is taken back once it is out, by the
    /// landing itself too.
    #[test]
    fn a_pr_that_is_out_at_last_is_not_told() {
        for kind in KINDS {
            let (world, pr, dir) = queued(kind);
            let before = format!(
                "too-late {pr}: it is held, but it may still be in the forge's merge queue: x\n"
            );
            world.run.write("alone", &before).expect("told before");
            let (run, forge) = (world.run.clone(), world.forge.clone());
            at(&world, ("merge", 0), move || {
                Hold::Word.begin(&run, &dir);
                let refused = Failure::new(FailureKind::Denied, "no right to");
                let mut state = forge.state();
                state
                    .refusals
                    .insert("dequeue".to_owned(), [refused].into());
            });
            let lines = landed(&world);
            assert!(!world.forge.state().queued.contains(&pr));
            assert!(
                !lines.iter().any(|it| it.starts_with("too-late ")),
                "{lines:?}"
            );
            assert_eq!(told(&world), "");
        }
    }

    /// The session takes it out though nothing else of it can be read, and keeps what was
    /// told of a request that the forge may still take.
    #[test]
    fn the_session_takes_it_out_first() {
        for kind in KINDS {
            let (world, pr, dir) = queued(kind);
            let file = world.run.step_dir("s1").expect("dir").join(MERGE_SENT);
            let head = world.forge.state().changes[&pr].head.clone();
            let sent = |how| format!("{pr}\t{head}\t{head}\t{how}\t5\n");
            fs::write(&file, sent("queued")).expect("sent");
            Hold::Word.begin(&world.run, &dir);
            let leave = || {
                let table = world.run.table().expect("table");
                leave_held(&world.run, &table, table.get("s1").expect("step")).expect("looked");
            };
            let mut state = world.forge.state();
            state.queued.insert(pr.clone());
            let refused = Failure::new(FailureKind::Denied, "no right to read");
            state
                .refusals
                .insert("read_change".to_owned(), [refused].into());
            drop(state);
            leave();
            assert!(!world.forge.state().queued.contains(&pr));
            leave();
            assert_eq!(told(&world), "");

            fs::write(&file, sent("queue")).expect("sent");
            let before = format!("too-late {pr}: it is held, but a merge of it had been sent\n");
            world.run.write("alone", &before).expect("told before");
            leave();
            assert_eq!(told(&world), before);
        }
    }

    /// An operator's hold that the session hasn't read keeps the scheduler back, and takes
    /// the PR out of the queue all the same.
    #[test]
    fn a_hold_that_is_not_read_yet_empties_the_queue() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", ""), ("b", "")]).begun();
            let forge = host.looped.world.forge.clone();
            let (pr, head) = (
                format!("{}{}9", names(kind).app, names(kind).change),
                "1".repeat(40),
            );
            forge.add_change(&pr, "9-x", &head);
            forge.state().queued.insert(pr.clone());
            host.row("b", |row| {
                row.state = StepState::Agreed;
                row.mr = vec![pr.clone()];
                row.head = vec![head.clone()];
            });
            let sent = format!("{pr}\t{head}\t{head}\tqueued\t5\n");
            for step in ["a", "b"] {
                fs::create_dir_all(host.step_dir(step)).expect("dir");
            }
            fs::write(host.step_dir("b").join(MERGE_SENT), sent).expect("sent");
            // What can't be read of one step keeps the other one's PR nowhere.
            fs::write(host.step_dir("a").join(MERGE_SENT), "?\n").expect("damaged");
            add_word(&host.looped.dir(), HOLD, "u1", "Wait.").expect("a word");
            let next = host.next();
            assert!(!forge.state().queued.contains(&pr), "{next}");
        }
    }

    /// What can't be read of one step keeps no other one from its start, whatever the name of
    /// that one: `inbox` is also the name of what bars the whole session.
    #[test]
    fn a_damaged_record_bars_no_other_step() {
        let host = Host::new(ForgeKind::GitHub, &[("inbox", ""), ("b", "")]).begun();
        let why = "which way?";
        let holds = ["inbox".to_owned()];
        add_row(&host.run, WaitingKind::Question, "", &holds, why).expect("a question");
        fs::create_dir_all(host.step_dir("inbox")).expect("dir");
        fs::write(host.step_dir("inbox").join(MERGE_SENT), "?\n").expect("damaged");
        let lines = host.call(&[]).join("\n");
        assert!(lines.contains("not a sent merge"), "{lines}");
        assert!(host.next().starts_with("start b"));
    }

    /// A stop signal under a hold lets go of each PR too.
    #[test]
    fn a_stopped_landing_leaves_no_pr_in_the_queue() {
        let (world, pr, dir) = queued(ForgeKind::GitHub);
        let (head, other) = ("b".repeat(40), format!("{pr}0"));
        world.forge.add_change(&other, "other", &head);
        world.forge.state().queued.insert(other.clone());
        let mut table = world.run.table().expect("table");
        table.steps[0].mr.push(other.clone());
        table.steps[0].head.push(head);
        world.run.save_table(&table).expect("table");
        reviewed_at(
            &world.run.step_dir("s1").expect("dir"),
            &table.steps[0].head.join(","),
        );
        let stop = Arc::new(Mutex::new(None));
        set_test_stop(Some(stop.clone()));
        let (run, forge, of) = (world.run.clone(), world.forge.clone(), other.clone());
        at(&world, ("merge", 0), move || {
            Hold::Word.begin(&run, &dir);
            *stop.lock().expect("held") = Some("TERM");
            let refused = Failure::new(FailureKind::Denied, "no right to");
            let mut state = forge.state();
            assert!(state.queued.contains(&of));
            state
                .refusals
                .insert("dequeue".to_owned(), [refused.clone(), refused].into());
        });
        let clones = FakeWorkspace::default();
        let landing = land(world.dyn_forge(), &world.pace, &world.run, &clones, "s1");
        let ended = block_on(landing);
        set_test_stop(None);
        let why = ended.expect_err("stopped");
        assert!(why.contains("stopped by TERM"), "{why}");
        assert!(!world.forge.state().queued.contains(&other));
        let told = told(&world);
        assert!(told.contains(&format!("too-late {pr}: ")), "{told}");
    }

    /// What the queue's own checks failed on ends the landing at once, each job named, also
    /// for a landing that finds the PR out of the queue that an earlier one left it in.
    #[test]
    fn a_red_merge_queue_names_its_failed_jobs() {
        for lost in [false, true] {
            let (world, pr, _) = queued(ForgeKind::GitHub);
            let (forge, of) = (world.forge.clone(), pr.clone());
            let fails = move || {
                let mut state = forge.state();
                state.queued.remove(&of);
                let red = QueueRed {
                    url: "https://ci/test".to_owned(),
                    checks: vec![check("test", Conclusion::Failure)],
                };
                state.queue_reds.insert(of, red);
            };
            if lost {
                let forge = world.forge.clone();
                at(&world, ("merge", 0), move || {
                    let moved = Failure::new(FailureKind::Moved, "moved");
                    let refusals = &mut forge.state().refusals;
                    refusals.insert("read_change".to_owned(), [moved].into());
                });
                let clones = FakeWorkspace::default();
                let landing = land(world.dyn_forge(), &world.pace, &world.run, &clones, "s1");
                assert!(block_on(landing).is_err());
                // The target was brought into the head that it sent.
                let mut state = world.forge.state();
                let change = state.changes.get_mut(&pr).expect("pr");
                let (agreed, head) = (change.head.clone(), "c".repeat(40));
                change.head.clone_from(&head);
                drop(state);
                let dir = world.run.step_dir("s1").expect("dir");
                let sent = fs::read_to_string(dir.join(MERGE_SENT)).expect("sent");
                let sent = sent.replacen(&agreed, &head, 1);
                fs::write(dir.join(MERGE_SENT), sent).expect("sent");
                fails();
            } else {
                at(&world, ("queued", 1), fails);
            }
            let began = world.pace.now();
            let lines = landed(&world);
            assert_eq!(
                lines.last(),
                Some(&format!("red {pr} failed https://ci/test"))
            );
            let failed = lines.iter().find(|line| line.starts_with("failed "));
            let failed = failed.expect("the job");
            assert!(failed.contains("test failure"), "{failed}");
            assert!(world.pace.now() - began < 600, "it waited");
            // It is of the head that the queue had.
            let head = world.forge.state().changes[&pr].head.clone();
            assert!(lines.contains(&format!("head {pr} {head} -")), "{lines:?}");
            let sent = world
                .run
                .step_dir("s1")
                .expect("dir")
                .join("merge-sent.tsv");
            assert!(!sent.exists());
        }
    }

    /// What the run tells the operator at its hand-back.
    fn told(world: &World) -> String {
        world.run.read_kept("alone").expect("told")
    }

    /// One of several PRs that fails keeps no other one in the queue, and a landing that
    /// breaks off tells what it could not stop.
    #[test]
    fn one_failure_leaves_no_other_pr_in_the_queue() {
        for kind in KINDS {
            for breaks in [false, true] {
                let (world, pr, dir) = queued(kind);
                let other = format!("{pr}0");
                world.forge.add_change(&other, "other", &"b".repeat(40));
                let mut table = world.run.table().expect("table");
                table.steps[0].mr.push(other.clone());
                table.steps[0].head.push("b".repeat(40));
                world.run.save_table(&table).expect("table");
                let heads = format!("{},{}", table.steps[0].head[0], "b".repeat(40));
                reviewed_at(&world.run.step_dir("s1").expect("dir"), &heads);
                world.forge.state().queued.insert(other.clone());
                let (run, forge) = (world.run.clone(), world.forge.clone());
                at(&world, ("read_change", 1), move || {
                    if breaks {
                        fs::write(run.dir.join("waiting.tsv"), "no list\n").expect("damaged");
                    } else {
                        Hold::Word.begin(&run, &dir);
                    }
                    let moved = Failure::new(FailureKind::Moved, "its repository moved");
                    let mut state = forge.state();
                    state.refusals.insert("queued".to_owned(), [moved].into());
                });
                let clones = FakeWorkspace::default();
                let landing = land(world.dyn_forge(), &world.pace, &world.run, &clones, "s1");
                let (lines, text) = block_on(landing)
                    .map_or_else(|_| (false, told(&world)), |lines| (true, lines.join("\n")));
                assert_eq!(lines, !breaks, "{text}");
                assert!(!world.forge.state().queued.contains(&other), "{text}");
                let late: Vec<_> = (text.lines())
                    .filter(|line| line.starts_with(&format!("too-late {pr}: ")))
                    .collect();
                assert_eq!(late.len(), 1, "{text}");
                assert!(late[0].contains("its merge isn't known to be stopped: "));
            }
        }
    }

    /// Behavior 5: a landing under a hold says what became of the merge sent before.
    #[test]
    fn a_merge_sent_before_the_hold_is_told() {
        for kind in KINDS {
            for known in [true, false] {
                let (world, pr) = agreed(kind, "before");
                let dir = in_loop(&world);
                let unknown = MergeResult::Unknown("no answer".to_owned());
                let sent = [unknown.clone(), unknown].into();
                world.forge.state().merges.insert(pr.clone(), sent);
                let lines = landed(&world);
                let last = lines.last().expect("a line");
                assert!(last.starts_with("blocked merge outcome unknown"), "{last}");

                Hold::Word.begin(&world.run, &dir);
                if known {
                    let mut state = world.forge.state();
                    let change = state.changes.get_mut(&pr).expect("pr");
                    change.state = ChangeState::Merged;
                    change.merge_commit = Some("c".repeat(40));
                    drop(state);
                }
                let lines = landed(&world);
                let told = format!("too-late {pr}: it is held: ");
                let told: Vec<_> = lines.iter().filter(|it| it.starts_with(&told)).collect();
                assert_eq!(told.len(), 1, "{lines:?}");
                let what = if known {
                    "but its merge came first"
                } else {
                    "but a merge of it had been sent"
                };
                assert!(told[0].ends_with(what), "{told:?}");
                assert_eq!(
                    lines.last().is_some_and(|it| it.ends_with("merged s1")),
                    known
                );
            }
        }
    }

    /// A landing that ends before its first PR, since its step changed while it waited for the
    /// lock, takes out what others put in the queue too.
    #[test]
    fn a_landing_that_never_began_leaves_no_pr_in_the_queue() {
        for kind in KINDS {
            let (world, pr, _) = queued(kind);
            world.forge.state().queued.insert(pr.clone());
            let run = world.run.clone();
            at(&world, ("read_change", 0), move || {
                let mut table = run.table().expect("table");
                table.steps[0].state = StepState::Doing;
                run.save_table(&table).expect("table");
            });
            let lines = landed(&world);
            let last = lines.last().expect("a line");
            assert!(last.ends_with("the step changed"), "{lines:?}");
            assert!(!world.forge.state().queued.contains(&pr), "{lines:?}");
        }
    }

    /// As above, where the PR merges while it is taken out: that is told, and its record
    /// stays for the next landing.
    #[test]
    fn a_merge_that_beats_an_early_end_is_told() {
        for kind in KINDS {
            let (world, pr, _) = queued(kind);
            let file = world.run.step_dir("s1").expect("dir").join(MERGE_SENT);
            let mut state = world.forge.state();
            state.queued.insert(pr.clone());
            let head = state.changes[&pr].head.clone();
            drop(state);
            fs::write(&file, format!("{pr}\t{head}\t{head}\tqueued\t5\n")).expect("sent");
            let run = world.run.clone();
            at(&world, ("read_change", 0), move || {
                let mut table = run.table().expect("table");
                table.steps[0].state = StepState::Doing;
                run.save_table(&table).expect("table");
            });
            let (forge, of) = (world.forge.clone(), pr.clone());
            at(&world, ("dequeue", 0), move || {
                let mut state = forge.state();
                state.changes.get_mut(&of).expect("pr").state = ChangeState::Merged;
            });
            let lines = landed(&world);
            let late = format!("too-late {pr}: the step changed, but it had merged");
            assert!(lines.contains(&late), "{lines:?}");
            assert!(file.exists());
        }
    }

    /// The session asks for nothing of a PR that has merged, and a later landing keeps what
    /// was told of that merge.
    #[test]
    fn a_merged_pr_is_not_asked_to_leave() {
        for kind in KINDS {
            let (world, pr, dir) = queued(kind);
            let file = world.run.step_dir("s1").expect("dir").join(MERGE_SENT);
            let mut state = world.forge.state();
            let change = state.changes.get_mut(&pr).expect("pr");
            change.state = ChangeState::Merged;
            change.merge_commit = Some("c".repeat(40));
            let head = change.head.clone();
            let unread = Failure::new(FailureKind::Other, "no answer");
            state.refusals.insert("queued".to_owned(), [unread].into());
            drop(state);
            fs::write(&file, format!("{pr}\t{head}\t{head}\tqueued\t5\n")).expect("sent");
            Hold::Word.begin(&world.run, &dir);
            let table = world.run.table().expect("table");
            leave_held(&world.run, &table, table.get("s1").expect("step")).expect("looked");
            let calls = world.forge.state().calls.clone();
            assert!(
                !calls.iter().any(|it| it.starts_with("dequeue")),
                "{calls:?}"
            );
            let before = told(&world);
            assert!(before.contains("but it had merged"), "{before}");
            // That is final: a later look that can read nothing says nothing else.
            for operation in ["queued", "read_change"] {
                let unread = Failure::new(FailureKind::Other, "no answer");
                let mut state = world.forge.state();
                state.refusals.insert(operation.to_owned(), [unread].into());
            }
            leave_held(&world.run, &table, table.get("s1").expect("step")).expect("looked");
            assert_eq!(told(&world), before);
            world.forge.state().refusals.clear();
            Hold::Word.end(&world, &dir);
            let lines = landed(&world);
            assert_eq!(lines.last().map(String::as_str), Some("already-merged s1"));
            assert_eq!(told(&world), before);
        }
    }

    /// A list that can't be read takes it out too.
    #[test]
    fn an_unread_list_takes_the_pr_out_of_the_merge_queue() {
        for kind in KINDS {
            let (world, pr, _) = queued(kind);
            let file = world.run.dir.join("waiting.tsv");
            at(&world, ("merge", 0), move || {
                fs::write(file, "no list\n").expect("damaged");
            });
            let lines = block_on(land(
                world.dyn_forge(),
                &world.pace,
                &world.run,
                &FakeWorkspace::default(),
                "s1",
            ));
            assert!(lines.is_err(), "{lines:?}");
            assert!(!world.forge.state().queued.contains(&pr));
        }
    }

    /// Where the forge keeps it, or has merged it already, that is said, and the landing
    /// still learns what became of the PR.
    #[test]
    fn a_queue_that_keeps_the_pr_is_named() {
        for kind in KINDS {
            for refused in [true, false] {
                let (world, pr, dir) = queued(kind);
                let run = world.run.clone();
                at(&world, ("merge", 0), move || {
                    Hold::Word.begin(&run, &dir);
                });
                if refused {
                    let refusal = Failure::new(FailureKind::Denied, "no right to");
                    let mut state = world.forge.state();
                    state
                        .refusals
                        .insert("dequeue".to_owned(), [refusal.clone(), refusal].into());
                }
                let (forge, of) = (world.forge.clone(), pr.clone());
                // At its second try, or while it is taken out.
                let skip = u32::from(refused);
                at(&world, ("queued", skip), move || {
                    let mut state = forge.state();
                    state.queued.remove(&of);
                    let change = state.changes.get_mut(&of).expect("pr");
                    change.state = ChangeState::Merged;
                    change.merge_commit = Some("c".repeat(40));
                    drop(state);
                });
                let lines = landed(&world);
                assert_eq!(lines.last().map(String::as_str), Some("merged s1"));
                let told: Vec<_> = lines
                    .iter()
                    .filter(|line| line.starts_with(&format!("too-late {pr}: it is held: ")))
                    .collect();
                // What was said of the queue before is over.
                assert_eq!(told.len(), 1, "{lines:?}");
                assert!(told[0].ends_with("its merge came first"), "{told:?}");
                assert!(!told[0].contains("no right to"), "{told:?}");
            }
        }
    }
}
