#[cfg(test)]
mod review_engine_sorting_tests {
    use super::super::{
        driving::{Brought, CONVERSATION, Out},
        keeping_tests::review_engine_keeping_tests::ledger,
        sorting::{Asked, Restored, Sorted, Trees, begin, sort},
    };
    use larch_core::implement_epic::cost::prices::Billing;
    use larch_core::review_engine::{
        call::{CallId, Duty},
        claims::{Inventory, Outcome, Proposal, Sorting},
        conversation::{Launch, Launched, Ran, RunsOn, Spent},
        decision::Decision,
        panel::{Panel, Reviewer},
        record::write,
        sorting::{Material, PART_TOKENS, Plan},
        subject::{Assignment, Commit, Digest, FindingRef, Party, Place, Revision, Unit},
    };
    use larch_test_support::{RunFolder, git};
    use std::{
        fs,
        path::Path,
        sync::{Condvar, Mutex},
        time::Duration,
    };

    const KEEP: &str = "KEEP | harm | src/a.rs:1 loses it";

    fn child() -> Unit {
        Unit::Child {
            step: "7b".to_owned(),
        }
    }

    /// What a judge's call brings, by its place in the list of answers.
    type Says<'a> = dyn Fn(&CallId, &str) -> Brought + Sync + 'a;

    fn says(answer: &str) -> Brought {
        Brought {
            ran: Ran::Answered,
            answer: answer.to_owned(),
            session: Some("s1".to_owned()),
            spent: Spent {
                whole: true,
                ..Spent::default()
            },
        }
    }

    fn ends(ran: Ran) -> Brought {
        Brought {
            ran,
            session: None,
            ..says("")
        }
    }

    fn fails() -> Brought {
        ends(Ran::Failed {
            why: "rate".to_owned(),
        })
    }

    /// The ids of the claims in a brief.
    fn ids(brief: &str) -> Vec<&str> {
        let claims = brief.split_once("# Claims\n").expect("claims").1;
        let heads = claims.lines().filter_map(|line| line.strip_prefix("## B"));
        heads.map(|line| &line[..3]).collect()
    }

    /// `decision` for each claim of the brief.
    fn all(brief: &str, decision: &str) -> Brought {
        let lines = ids(brief);
        let lines: Vec<String> = (lines.iter())
            .map(|id| format!("B{id} | {decision}"))
            .collect();
        says(&lines.join("\n"))
    }

    /// A round's claims, one a file, and the calls made for them.
    struct Round {
        folder: RunFolder,
        inventory: Inventory,
        limit: usize,
        material: Vec<(String, String)>,
        calls: Mutex<Vec<String>>,
        out: Vec<(&'static str, Out)>,
        lost: Vec<Launched>,
        restored: Option<(Plan, Option<Inventory>)>,
        /// The duty whose batches may not begin.
        refused: Option<Duty>,
        /// Whether the judge's stand-in may not begin.
        alone: bool,
    }

    impl Round {
        fn new(unit: Unit, count: u32) -> Self {
            let place = Place {
                subject: "acme/widgets#7".to_owned(),
                unit,
                round: 1,
            };
            let epic = !matches!(place.unit, Unit::Child { .. });
            let finder = if epic {
                "epic-generic"
            } else {
                "child-generic"
            };
            let whole = Assignment::new("whole").expect("assignment");
            let search = CallId {
                place: place.clone(),
                reviewer: Party::new(finder).expect("party"),
                stands_for: None,
                assignment: whole.clone(),
                duty: Duty::Search,
                part: 1,
                attempt: 1,
            };
            let places: Vec<String> = (1..=count).map(|it| format!("src/f{it}.rs:1")).collect();
            let proposals = (1..).zip(&places).map(|(number, at)| Proposal {
                from: FindingRef {
                    place: place.clone(),
                    finder: search.reviewer.clone(),
                    assignment: whole.clone(),
                    number,
                    record: Digest::of("the search"),
                },
                title: "it is lost",
                at,
                text: "Situation: a stop between two writes",
                older: None,
                beside: None,
                carried: std::collections::BTreeSet::new(),
                unseen: None,
                kept: false,
            });
            let revision = Revision {
                of: "acme/widgets#12".to_owned(),
                base: Commit::new(&"a".repeat(40)).expect("commit"),
                head: Commit::new(&"b".repeat(40)).expect("commit"),
            };
            let inventory = Inventory::collect(
                (&place, &[revision]),
                vec![search.clone()],
                Vec::new(),
                proposals.collect(),
                &[],
            );
            Self {
                folder: RunFolder::new(),
                inventory: inventory.expect("claims"),
                limit: PART_TOKENS,
                material: vec![(
                    "issue.md".to_owned(),
                    "It must keep every write.".to_owned(),
                )],
                calls: Mutex::default(),
                out: Vec::new(),
                lost: Vec::new(),
                restored: None,
                refused: None,
                alone: false,
            }
        }

        fn child(count: u32) -> Self {
            Self::new(child(), count)
        }

        /// One claim a part.
        fn split(count: u32) -> Self {
            Self {
                limit: 1,
                ..Self::child(count)
            }
        }

        fn sort(&self, says: &Says<'_>) -> Result<Sorted, String> {
            self.with(|asked| {
                sort(asked, &|call: &CallId, chosen: &Launch, stage: &Path| {
                    let brief = fs::read_to_string(stage.join("brief.md")).expect("brief");
                    assert!(stage.join("issue.md").is_file());
                    self.calls.lock().expect("calls").push(format!(
                        "{} {} {}",
                        call.reviewer,
                        call.assignment,
                        chosen.resume.as_deref().unwrap_or("new")
                    ));
                    Ok(says(call, &brief))
                })
            })
        }

        fn begun(&self) -> Result<Option<Plan>, String> {
            self.with(begin)
        }

        fn with<T>(&self, go: impl FnOnce(&Asked<'_>) -> T) -> T {
            let root = self.folder.path();
            let panel = Panel::shipped().expect("panel");
            let runs_on = |one: &Reviewer| {
                if let Some((_, out)) = self.out.iter().find(|(id, _)| *id == one.role.id) {
                    return Err(out.clone());
                }
                Ok(RunsOn {
                    setup: one.setup.clone(),
                    account: "own".to_owned(),
                    billing: Billing::Metered,
                })
            };
            let asked = Asked {
                dir: &root.join("round-1"),
                conversation: &|assignment: &Assignment| root.join(assignment.as_str()),
                inventory: &self.inventory,
                panel: &panel,
                runs_on: &runs_on,
                holds: &|_| Ok(true),
                ledger: ledger(),
                material: &Material {
                    scope: "`issue.md` is the issue.",
                    files: &self.material,
                    spec: &["issue.md"],
                    known_as: &[],
                },
                lines: &|name| Ok(usize::from(name == "src/a.rs")),
                limit: self.limit,
                lost: &self.lost,
                begin: Some(&|batch| {
                    let refused = batch.iter().any(|it| {
                        Some(it.duty) == self.refused || self.alone && it.stands_for.is_some()
                    });
                    Ok(refused.then(|| "the tripwire".to_owned()))
                }),
                restored: (self.restored.as_ref()).map(|(plan, sorted)| Restored {
                    plan,
                    sorted: sorted.as_ref(),
                }),
            };
            go(&asked)
        }

        fn done(&self, says: &Says<'_>) -> Inventory {
            match self.sort(says).expect("sorted") {
                Sorted::Done(inventory) => *inventory,
                other => panic!("{other:?}"),
            }
        }

        fn calls(&self) -> Vec<String> {
            let mut calls = std::mem::take(&mut *self.calls.lock().expect("calls"));
            calls.sort();
            calls
        }
    }

    fn unfiltered(inventory: &Inventory) -> usize {
        let Sorting::Ended { groups, .. } = &inventory.sorting else {
            panic!("not ended");
        };
        let undecided = |outcome: &Outcome| *outcome == Outcome::Unfiltered;
        groups.iter().filter(|it| undecided(&it.outcome)).count()
    }

    fn nobody(_: &CallId, _: &str) -> Brought {
        panic!("a call")
    }

    /// Acceptance 8 and 11 at both levels: one call decides the whole inventory,
    /// and the same command again calls nobody.
    #[test]
    fn one_call_decides_a_round_once() {
        for (unit, judge) in [
            (child(), "child-judge"),
            (Unit::Epic { cycle: 1 }, "epic-judge"),
        ] {
            let round = Round::new(unit, 3);
            let mixed = "B001 | KEEP | harm | it is lost\nB002 | FILE | older | a.rs:1\nB003 | DISCARD | false | the issue says \"must keep every ... write\"";
            let sorted = round.done(&|_, _| says(mixed));
            assert_eq!(round.calls(), [format!("{judge} sort-1-1 new")]);
            let routed = sorted.routed().expect("routed");
            let count = [&routed.kept, &routed.file, &routed.held, &routed.discarded];
            assert_eq!(count.map(Vec::len), [1, 1, 0, 1]);
            assert_eq!(round.done(&nobody), sorted);
        }
    }

    #[test]
    fn an_empty_inventory_calls_nobody() {
        let round = Round::child(0);
        let sorted = round.done(&nobody);
        assert_eq!(sorted.needs_discussion(), Ok(false));
        assert!(!round.folder.path().join("round-1/plan.json").exists());

        // No claim can go or come once the round is begun.
        for (from, to) in [(0, 1), (1, 0)] {
            let mut round = Round::child(from);
            round.sort(&|_, _| ends(Ran::Stopped)).expect("begun");
            round.inventory = Round::child(to).inventory;
            let why = round.sort(&nobody).expect_err("other claims");
            assert!(why.contains("other claims"), "{why}");
        }
    }

    /// A saved result counts only when the judges' answers give it.
    #[test]
    fn an_altered_result_is_refused_without_a_call() {
        let round = Round::split(2);
        let sorted = round.done(&|call, brief| {
            if call.duty == Duty::Join {
                says("none")
            } else {
                all(brief, KEEP)
            }
        });
        round.calls();
        let path = round.folder.path().join("round-1/sorted.json");
        let good = fs::read_to_string(&path).expect("the result");
        let mut other = sorted.clone();
        let Sorting::Ended { groups, .. } = &mut other.sorting else {
            panic!("not ended");
        };
        groups[0].outcome = Outcome::Decided {
            decision: Decision::DiscardMinor,
            fact: "a rerun gets past it".to_owned(),
        };
        fs::write(&path, write(&other).expect("written")).expect("altered");
        let why = round.sort(&nobody).expect_err("another decision");
        assert!(why.contains("the judges' answers"), "{why}");
        fs::write(&path, &good).expect("restored");
        assert_eq!(round.done(&nobody), sorted);

        // The claims gone, no other round can take the place.
        let claims = round.folder.path().join("round-1/claims.json");
        let kept = fs::read_to_string(&claims).expect("the claims");
        fs::remove_file(&claims).expect("gone");
        let empty = Round {
            folder: round.folder,
            ..Round::child(0)
        };
        let why = empty.sort(&nobody).expect_err("a begun round");
        assert!(why.contains("is gone"), "{why}");
        fs::write(&claims, kept).expect("restored");
        let round = Round {
            folder: empty.folder,
            ..Round::split(2)
        };
        fs::remove_dir_all(round.folder.path().join("sort-1-1")).expect("no answer");
        assert!(round.sort(&nobody).is_err(), "nothing shows the decision");
    }

    /// Another machine has the posted claims and conversations, but no reply. A
    /// posted result stands, and an answer from before it is not asked for again.
    #[test]
    fn a_sorting_goes_on_where_the_replies_are_not() {
        let round = Round::split(2);
        let stopped = round.sort(&|_, brief| {
            if ids(brief) == ["001"] {
                all(brief, KEEP)
            } else {
                ends(Ran::Stopped)
            }
        });
        assert_eq!(stopped, Ok(Sorted::Stopped));
        let plan = round.begun().expect("begun").expect("a plan");
        let mut there = Round::split(2);
        for part in ["sort-1-1", "sort-1-2"] {
            let to = there.folder.path().join(part);
            fs::create_dir_all(&to).expect("directory");
            let from = round.folder.path().join(part).join(CONVERSATION);
            fs::copy(from, to.join(CONVERSATION)).expect("restored");
        }
        let why = there.sort(&nobody).expect_err("no plan");
        assert!(why.contains("about which claims"), "{why}");
        let mut whole = Round::child(2);
        whole.folder = there.folder;
        fs::remove_dir_all(whole.folder.path().join("sort-1-1")).expect("only the second");
        assert!(whole.sort(&nobody).is_err(), "today's one part isn't its");
        there.folder = whole.folder;
        let first = there.folder.path().join("sort-1-1");
        fs::create_dir_all(&first).expect("directory");
        let from = round.folder.path().join("sort-1-1").join(CONVERSATION);
        fs::copy(from, first.join(CONVERSATION)).expect("restored");
        // The parts are those of the plan, whatever the limit is here.
        there.limit = PART_TOKENS;
        there.restored = Some((plan.clone(), None));
        let sorted = there.done(&|call, brief| {
            if call.duty == Duty::Join {
                return says("none");
            }
            assert_eq!(ids(brief), ["002"], "the first part was answered");
            all(brief, KEEP)
        });
        assert_eq!(unfiltered(&sorted), 1);

        let back = |sorted: &Inventory| Some((plan.clone(), Some(sorted.clone())));
        there.restored = back(&sorted);
        assert_eq!(there.done(&nobody), sorted);
        let mut third = Round::split(2);
        third.restored = back(&third.inventory);
        assert!(third.sort(&nobody).is_err(), "it isn't sorted");
        assert!(!third.folder.path().join("round-1/claims.json").exists());
        third.restored = back(&sorted);
        assert_eq!(third.done(&nobody), sorted);
        for count in [0, 1] {
            let mut other = Round::split(count);
            other.restored = back(&sorted);
            let why = other.sort(&nobody).expect_err("other claims");
            assert!(why.contains("other claims"), "{why}");
            assert!(!other.folder.path().join("round-1/claims.json").exists());
        }
        let mut other = Round::split(2);
        other.restored = back(&sorted);
        other.material[0].1.push_str(" And more.");
        let why = other.sort(&nobody).expect_err("another issue text");
        assert!(why.contains("another judge, brief or material"), "{why}");
    }

    /// The comparison of the parts is a batch of its own, and is let begin only
    /// once they are answered (#9563).
    #[test]
    fn each_batch_is_let_begin_when_it_is_due() {
        let mut round = Round::split(2);
        let refused = Ok(Sorted::Refused("the tripwire".to_owned()));
        round.refused = Some(Duty::Sort);
        assert_eq!(round.sort(&nobody), refused);
        round.refused = Some(Duty::Join);
        let parts = round.sort(&|call, brief| {
            assert_eq!(call.duty, Duty::Sort);
            all(brief, KEEP)
        });
        assert_eq!((parts, round.calls().len()), (refused, 2));
        round.refused = None;
        let sorted = round.done(&|call, _| {
            assert_eq!(call.duty, Duty::Join);
            says("none")
        });
        // What is only read again asks for nothing.
        round.refused = Some(Duty::Sort);
        assert_eq!(round.done(&nobody), sorted);
    }

    /// A second command finds the round taken, and changes nothing.
    #[test]
    fn one_command_at_a_time_sorts_a_round() {
        let round = Round::child(1);
        round.done(&|_, brief| {
            let why = round.sort(&nobody).expect_err("the round is taken");
            assert!(why.contains("another review is running"), "{why}");
            all(brief, KEEP)
        });
    }

    /// Acceptance 10: a judge that was replaced stays so, and a part that failed
    /// to the end is not judged again, so that the last call goes on.
    #[test]
    fn a_failed_part_stays_failed_when_its_judge_is_back() {
        let mut round = Round::split(2);
        round.out = vec![("child-judge", Out::Unavailable("not installed".to_owned()))];
        let stopped = round.sort(&|call, brief| match (call.duty, &ids(brief)[..]) {
            (Duty::Join, _) => ends(Ran::Stopped),
            (_, ["001"]) => all(brief, KEEP),
            _ => fails(),
        });
        assert_eq!(stopped, Ok(Sorted::Stopped));
        round.calls();
        round.out = Vec::new();
        let sorted = round.done(&|call, _| {
            assert_eq!(call.duty, Duty::Join, "no part is judged again");
            says("none")
        });
        assert_eq!(unfiltered(&sorted), 1);
        assert_eq!(round.calls().len(), 1);
    }

    /// A lost launch is counted whoever made it, in a part and in the last call.
    #[test]
    fn a_lost_launch_of_the_substitute_is_counted() {
        for lost in [Duty::Sort, Duty::Join] {
            let mut round = Round::split(2);
            let answers = |call: &CallId, brief: &str| {
                if call.duty == Duty::Join {
                    says("none")
                } else {
                    all(brief, KEEP)
                }
            };
            let killed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                round.sort(&|call, brief| {
                    if call.duty != lost || (lost == Duty::Sort && ids(brief) == ["002"]) {
                        return answers(call, brief);
                    }
                    assert!(call.stands_for.is_none(), "killed");
                    fails()
                })
            }));
            assert!(!matches!(killed, Ok(Ok(_))));
            let Ok(Sorted::Uncertain(open)) = round.sort(&answers) else {
                panic!("nobody knows how it ended");
            };
            assert!(open[0].call.stands_for.is_some());
            round.lost = open;
            let sorted = round.done(&answers);
            assert_eq!(unfiltered(&sorted), usize::from(lost == Duty::Sort));
        }
    }

    /// Acceptance 8 and 10: an answer that fails is asked for again with the
    /// reason, then the substitute has one attempt, then the claims go on
    /// undecided.
    #[test]
    fn the_judge_retries_once_and_its_substitute_never() {
        for bad in ["Not run", "src/gone.rs:1 shows it", "src/a.rs:2 shows it"] {
            let round = Round::child(1);
            let sorted = round.done(&|_, brief| {
                if brief.contains("It could not be taken: B001: `false` names no file") {
                    // #10722: in its conversation it gets the fault, not the work again.
                    assert!(!brief.contains("# Claims") && !brief.contains("# Subject"));
                    says("B001 | DISCARD | false | src/a.rs:1 guards it")
                } else {
                    all(brief, &format!("DISCARD | false | {bad}"))
                }
            });
            let own = "child-judge sort-1-1";
            assert_eq!(round.calls(), [format!("{own} new"), format!("{own} s1")]);
            assert_eq!(unfiltered(&sorted), 0);
        }

        // The substitute's is the last answer: it leaves open only what it shows nothing for.
        let round = Round::child(2);
        let sorted = round.done(&|call, _| {
            if call.stands_for.is_none() {
                return fails();
            }
            says("B001 | DISCARD | false | Not run\nB002 | KEEP | harm | x")
        });
        assert_eq!(round.calls().len(), 3);
        assert_eq!(unfiltered(&sorted), 1);
        assert_eq!(round.done(&nobody), sorted);

        let round = Round::child(2);
        let sorted = round.done(&|call, brief| {
            if call.stands_for.is_some() {
                all(brief, KEEP)
            } else {
                fails()
            }
        });
        let three = [
            "child-judge sort-1-1 new",
            "child-judge sort-1-1 new",
            "child-judge-substitute sort-1-1 new",
        ];
        assert_eq!(round.calls(), three);
        assert_eq!(unfiltered(&sorted), 0);

        let round = Round::child(2);
        let sorted = round.done(&|_, _| says("I found nothing."));
        assert_eq!(round.calls().len(), 3);
        assert_eq!(unfiltered(&sorted), 2);
        assert_eq!(sorted.needs_discussion(), Ok(true));
        let Sorting::Ended { calls, .. } = &sorted.sorting else {
            panic!("not ended");
        };
        assert_eq!(calls.len(), 3, "every failed call is on record");
        assert_eq!(round.done(&nobody), sorted);
    }

    /// The substitute is a batch of its own: what the judge used counts first.
    #[test]
    fn a_substitute_is_let_begin_by_itself() {
        let refused = Ok(Sorted::Refused("the tripwire".to_owned()));
        let mut round = Round::child(1);
        round.alone = true;
        assert_eq!(round.sort(&|_, _| fails()), refused);
        assert_eq!(round.calls().len(), 2);
        round.alone = false;
        round.done(&|_, brief| all(brief, KEEP));
        assert_eq!(round.calls(), ["child-judge-substitute sort-1-1 new"]);

        let mut round = Round::child(1);
        round.alone = true;
        let gone = Out::Unavailable("not installed".to_owned());
        round.out = vec![("child-judge", gone)];
        assert_eq!(round.sort(&nobody), refused);
    }

    /// Without a program the attempts are used up at once, and without a login
    /// they wait.
    #[test]
    fn a_judge_that_is_out_is_replaced_and_one_signed_out_is_waited_for() {
        let gone = || Out::Unavailable("not installed".to_owned());
        let mut round = Round::child(1);
        round.out = vec![("child-judge", gone())];
        round.done(&|_, brief| all(brief, KEEP));
        assert_eq!(round.calls(), ["child-judge-substitute sort-1-1 new"]);

        let mut round = Round::child(1);
        round.out = vec![("child-judge", gone()), ("child-judge-substitute", gone())];
        assert_eq!(unfiltered(&round.done(&nobody)), 1);

        let mut round = Round::child(1);
        round.out = vec![("child-judge", Out::SignedOut)];
        let judge = Party::new("child-judge").expect("party");
        assert_eq!(round.sort(&nobody), Ok(Sorted::SignedOut(judge.clone())));
        round.out = vec![("child-judge", gone())];
        assert_eq!(round.sort(&nobody), Ok(Sorted::SignedOut(judge)));
        round.out = Vec::new();
        assert_eq!(round.sort(&|_, _| ends(Ran::Stopped)), Ok(Sorted::Stopped));
        round.done(&|_, brief| all(brief, KEEP));
        assert_eq!(round.calls().len(), 2, "a stop spends no attempt");
    }

    /// A launch whose end nobody knows is made again only once it is counted.
    #[test]
    fn a_lost_launch_holds_the_sorting_until_it_is_counted() {
        let mut round = Round::child(1);
        let killed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            round.sort(&|_, _| panic!("killed"))
        }));
        assert!(killed.is_ok_and(|ended| ended.is_err()));
        let Ok(Sorted::Uncertain(open)) = round.sort(&nobody) else {
            panic!("nobody knows how it ended");
        };
        round.lost = open;
        round.done(&|_, brief| all(brief, KEEP));
        assert_eq!(round.calls().len(), 2);
    }

    /// Acceptance 10: the parts are judged at the same time, and one that fails
    /// to the end leaves the others decided.
    #[test]
    fn parts_run_at_once_and_fail_alone() {
        let round = Round::split(3);
        let (begun, more) = (Mutex::new(0), Condvar::new());
        let sorted = round.done(&|call, brief| {
            if call.duty == Duty::Join {
                assert_eq!(ids(brief), ["001", "002"], "the discarded one is out");
                return says("none");
            }
            if call.stands_for.is_none() {
                // Every part's first call waits here for the others'.
                *begun.lock().expect("begun") += 1;
                more.notify_all();
                let limit = Duration::from_secs(30);
                let all =
                    more.wait_timeout_while(begun.lock().expect("begun"), limit, |it| *it < 3);
                assert!(all.is_ok_and(|(all, _)| *all >= 3), "not at once");
            }
            match ids(brief)[..] {
                ["001"] => all(brief, KEEP),
                ["002"] => fails(),
                _ => all(brief, "DISCARD | minor | a rerun gets past it"),
            }
        });
        assert_eq!(unfiltered(&sorted), 1);
        let routed = sorted.routed().expect("routed");
        assert_eq!((routed.kept.len(), routed.discarded.len()), (2, 1));
        assert_eq!(
            round.calls().len(),
            6,
            "2 and 3 for the parts, 1 for the join"
        );
    }

    /// Acceptance 12: while the last call fails, a part to be filed waits beside
    /// what is kept; when it answers, one defect has one outcome.
    #[test]
    fn one_defect_in_two_parts_has_one_outcome() {
        let first = |call: &CallId, brief: &str, join: Brought| {
            if call.duty == Duty::Join {
                join
            } else if ids(brief) == ["001"] {
                all(brief, KEEP)
            } else {
                all(brief, "FILE | older | src/a.rs:1 had it")
            }
        };
        let round = Round::split(2);
        let held = round.done(&|call, brief| first(call, brief, fails()));
        let routed = held.routed().expect("routed");
        assert_eq!((routed.held.len(), routed.file.len()), (1, 0));
        assert_eq!(round.calls().len(), 5);

        let round = Round::split(2);
        let joined = says("B002 | SAME | B001 | one write");
        let one = round.done(&|call, brief| first(call, brief, joined.clone()));
        let routed = one.routed().expect("routed");
        assert_eq!((routed.kept.len(), routed.held.len()), (1, 0));
        assert_eq!(routed.kept[0].claims.len(), 2);
    }

    /// Acceptance 11: a stale or altered inventory is refused, and a restart goes
    /// on with the parts it began with.
    #[test]
    fn a_begun_sorting_takes_no_other_claims() {
        let mut round = Round::split(2);
        let stopped = round.sort(&|_, brief| {
            if ids(brief) == ["001"] {
                all(brief, KEEP)
            } else {
                ends(Ran::Stopped)
            }
        });
        assert_eq!(stopped, Ok(Sorted::Stopped));
        round.calls();
        round.limit = PART_TOKENS;
        round.done(&|_, brief| {
            assert_eq!(ids(brief), ["002"], "the first part has its answer");
            all(brief, "DISCARD | minor | x")
        });
        assert_eq!(round.calls(), ["child-judge sort-1-2 new"]);

        let of =
            |round: &mut Round, text: &str| text.clone_into(&mut round.inventory.claims[0].title);
        of(&mut round, "another failure");
        assert!(
            round
                .sort(&nobody)
                .is_err_and(|why| why.contains("other claims"))
        );
        of(&mut round, "it is lost");
        let sorted = round.folder.path().join("round-1/sorted.json");
        let text = fs::read_to_string(&sorted).expect("the result");
        // A finding that the round never raised.
        fs::write(&sorted, text.replacen("\"number\": 1", "\"number\": 7", 1)).expect("altered");
        assert!(round.sort(&nobody).is_err());
        fs::write(&sorted, &text).expect("restored");
        round.material[0].1.push_str(" And more.");
        let why = round.sort(&nobody).expect_err("another issue text");
        assert!(why.contains("another judge, brief or material"), "{why}");
    }

    /// The files of both revisions are looked in, by any end of their path.
    #[test]
    fn a_false_is_looked_up_in_both_revisions() {
        let folder = RunFolder::new();
        let dir = folder.path();
        git(dir, &["init", "-q", "-b", "main"]);
        fs::create_dir_all(dir.join("src")).expect("directory");
        let commit = |name: &str, text: &str| {
            fs::write(dir.join(name), text).expect("written");
            git(dir, &["add", "-A"]);
            git(dir, &["commit", "-q", "-m", name]);
            Commit::new(&git(dir, &["rev-parse", "HEAD"])).expect("commit")
        };
        let base = commit("src/a.rs", "1\n2\n3\n");
        let head = commit("src/a.rs", "1\n2");
        let revision = Revision {
            of: "acme/widgets#12".to_owned(),
            base,
            head,
        };
        let trees = Trees::new(&[(dir, &revision)]).expect("trees");
        let whole = format!("{}/src/a.rs", dir.display());
        for (name, lines) in [
            ("src/a.rs", 3),
            ("a.rs", 3),
            (whole.as_str(), 3),
            (".rs", 0),
            ("rc/a.rs", 0),
            ("lib/src/a.rs", 0),
            ("b.rs", 0),
        ] {
            assert_eq!(trees.lines(name), Ok(lines), "{name}");
        }
        let gone = Revision {
            head: Commit::new(&"c".repeat(40)).expect("commit"),
            ..revision
        };
        assert!(Trees::new(&[(dir, &gone)]).is_err());
    }
}
