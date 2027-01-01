//! A hold that comes while a landing is under way stops its merge (#10708), on both fake
//! forges: a row of the waiting list, the operator's hold, the merge queue, what can't be
//! read, and what comes too late.
#[cfg(test)]
mod holds_landing_tests {
    use super::super::{
        FakeWorkspace, World, block_on,
        landing_rules::landing_rules_tests::{agreed, landed},
        lifts_landing::lifts_landing_tests::at_call,
    };
    use crate::implement_epic_commands::{
        landing::{land, record_landing},
        origins::add_word,
        waitlist::add_row,
    };
    use larch_core::implement_epic::{
        forge::{ChangeState, Failure, FailureKind, ForgeKind, MergeResult},
        grants::hold_entry,
        operator_answers::{Answered, lift_suffix, render_answered},
        origins::HOLD,
        table::WaitingKind,
    };
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// What can hold the step.
    #[derive(Clone, Copy, Debug)]
    enum Hold {
        Row,
        Word,
        /// The operator's hold as it is kept between two sessions.
        Entry,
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
                Self::Entry => {
                    let text = hold_entry("u1", "Stop, zebra-quartz.");
                    fs::write(dir.join("answers.md"), text).expect("answers");
                    "blocked it is held: no session has read the operator's hold"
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
                Self::Entry => fs::remove_file(dir.join("answers.md")).expect("told"),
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
            for hold in [Hold::Row, Hold::Word, Hold::Entry] {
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
                        Hold::Entry => {
                            "blocked it is held: no session has read the operator's hold"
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
            for file in ["waiting.tsv", "words.tsv", "answers.md", "run.tsv", "loop"] {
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
                assert_eq!(told.len(), 1 + usize::from(refused), "{lines:?}");
                assert_eq!(
                    told[0].contains("but the forge keeps it in its merge queue: "),
                    refused,
                    "{lines:?}"
                );
                assert_eq!(told[0].contains("no right to"), refused);
                assert!(told[told.len() - 1].ends_with("its merge came first"));
            }
        }
    }
}
