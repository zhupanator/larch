#[cfg(test)]
mod review_engine_discussing_tests {
    use super::super::{
        discussing::{EVIDENCE, Held, Negotiated, Negotiator, Step, keep_evidence},
        driving::{Brought, Ledger, Out},
        keeping::{Keeper, Shown},
        keeping_tests::review_engine_keeping_tests::ledger,
        local_findings::Told,
        outages::Waits,
    };
    use larch_adapters::runtime::LarchRuntime;
    use larch_core::{
        VendorProgram,
        implement_epic::{
            cost::prices::Billing,
            forge::{ForgeKind, RunForge as _},
            sorting::Decision,
        },
        review_engine::{
            asking::REQUEST,
            call::{CallId, Duty},
            claims::{Claim, Group, Inventory, Outcome, Sorting},
            conversation::{Conversation, ConversationId, Launch, Ran, RunsOn, Spent},
            discussion::{Discussion, Seat},
            evidence::AnswerFile,
            panel::Setup,
            position::{Positions, PositionsId},
            posted::{Answer as _, ConversationFile, bundle_comments},
            record::{RecordRef, read, write},
            settled::{Settled, Settlement},
            subject::{
                Assignment, ClaimId, Commit, Digest, FindingRef, Party, Place, Revision, Severity,
                Unit,
            },
        },
    };
    use larch_test_support::{FakeRunForge, RunFolder};
    use std::{
        cell::RefCell,
        fs,
        path::{Path, PathBuf},
        sync::Mutex,
    };

    const ASTRA: &str = "child-generic";
    const STAND_IN: &str = "child-generic-substitute";
    const CONVERSED: &str = "7b/child-generic/whole";
    const TARGET: &str = "acme/widgets#12";

    fn party(id: &str) -> Party {
        Party::new(id).expect("party")
    }

    fn whole() -> Assignment {
        Assignment::new("whole").expect("assignment")
    }

    fn call(reviewer: &str, duty: Duty) -> CallId {
        CallId {
            place: Place {
                subject: "acme/widgets#7".to_owned(),
                unit: Unit::Child {
                    step: "7b".to_owned(),
                },
                round: 1,
            },
            reviewer: party(reviewer),
            stands_for: None,
            assignment: whole(),
            duty,
            part: 1,
            attempt: 1,
        }
    }

    /// `count` kept claims of Sonnet, each long enough to need a part of its own
    /// where a part is small.
    fn inventory(count: u32) -> Inventory {
        let search = call("child-proposer", Duty::Search);
        let id = |number: u32| ClaimId::new(&format!("B{number:03}")).expect("claim id");
        Inventory {
            place: search.place.clone(),
            revisions: vec![Revision {
                of: "acme/widgets#12".to_owned(),
                base: Commit::new(&"a".repeat(40)).expect("commit"),
                head: Commit::new(&"b".repeat(40)).expect("commit"),
            }],
            answered: vec![search.clone()],
            coverage: Vec::new(),
            claims: (1..=count)
                .map(|number| Claim {
                    id: id(number),
                    title: format!("title {number}"),
                    at: format!("src/a.rs:{number}"),
                    texts: vec![format!("failure {number}")],
                    from: vec![FindingRef {
                        place: search.place.clone(),
                        finder: search.reviewer.clone(),
                        assignment: whole(),
                        number,
                        record: Digest::of("the search"),
                    }],
                    older: None,
                    beside: None,
                    carried: std::collections::BTreeSet::new(),
                    unseen: None,
                    kept: false,
                })
                .collect(),
            known: Vec::new(),
            sorting: Sorting::Ended {
                calls: vec![call("child-judge", Duty::Sort)],
                groups: (1..=count)
                    .map(|number| Group {
                        claims: vec![id(number)],
                        outcome: Outcome::Decided {
                            decision: Decision::KeepHarm,
                            fact: "it loses the rest".to_owned(),
                        },
                    })
                    .collect(),
                maybe_same: Vec::new(),
                same: Vec::new(),
            },
        }
    }

    fn runs_on(model: &str) -> RunsOn {
        RunsOn {
            setup: Setup {
                cli: VendorProgram::Codex,
                model: model.to_owned(),
                effort: None,
            },
            account: "own".to_owned(),
            billing: Billing::Metered,
        }
    }

    /// A round's directory, the reviewer's conversation, and the calls made.
    struct Round {
        folder: RunFolder,
        inventory: Inventory,
        part_chars: usize,
        calls: RefCell<Vec<String>>,
        /// The batches that were let begin.
        begun: Mutex<Vec<String>>,
        /// Why calls of negotiators were made again.
        retried: Mutex<Vec<String>>,
    }

    impl Round {
        fn new(count: u32, part_chars: usize) -> Self {
            let folder = RunFolder::new();
            for dir in ["7b/discussion-1", CONVERSED] {
                fs::create_dir_all(folder.path().join(dir)).expect("directory");
            }
            Self {
                folder,
                inventory: inventory(count),
                part_chars,
                calls: RefCell::default(),
                begun: Mutex::default(),
                retried: Mutex::default(),
            }
        }

        fn dir(&self) -> std::path::PathBuf {
            self.folder.path().join("7b/discussion-1")
        }

        fn with<T>(&self, act: impl Fn(&Held<'_>) -> T) -> T {
            let claims = RecordRef::of(&self.inventory, &write(&self.inventory).expect("claims"));
            let seat = Seat {
                role: party(ASTRA),
                stand_in: Some(party(STAND_IN)),
            };
            let mut discussion =
                Discussion::new(claims, party("owner"), vec![seat]).expect("discussion");
            discussion.part_chars = self.part_chars;
            let dir = self.dir();
            act(&Held::open(&dir, discussion, &self.inventory).expect("open"))
        }

        fn next(&self) -> Result<Step, String> {
            #[expect(
                clippy::redundant_closure_for_method_calls,
                reason = "the method's path would fix one lifetime"
            )]
            self.with(|held| held.next())
        }

        fn settled(&self) -> Settlement {
            match self.next().expect("next") {
                Step::Settled(settled) => *settled,
                Step::Ask { .. } | Step::Choose(_) => panic!("something is still asked"),
            }
        }

        /// The exchange, and whether the lead and Astra are asked in it.
        fn asks(&self) -> (u8, bool, bool) {
            match self.next().expect("next") {
                Step::Ask {
                    exchange,
                    lead,
                    others,
                } => (exchange, lead.is_some(), !others.is_empty()),
                Step::Choose(_) | Step::Settled(_) => panic!("nothing is asked"),
            }
        }

        fn owner(&self, exchange: u8, items: &str) -> Result<(), String> {
            let file = self.dir().join(format!("request-{exchange}-lead.md"));
            let request = fs::read_to_string(file).expect("request");
            self.with(|held| held.lead_answers(exchange, &answer(&request, items)))
        }

        /// Call Astra, whose calls end as `ends` says of each.
        fn negotiate(
            &self,
            ends: &dyn Fn(&CallId, &Path, &str) -> Result<Brought, String>,
        ) -> Result<Negotiated, String> {
            let (own, other) = (runs_on("astra"), runs_on("opus"));
            self.negotiate_on((Ok(&own), Ok(&other)), ends)
        }

        /// The same, by what Astra and its stand-in run on.
        fn negotiate_on(
            &self,
            (own, other): (Result<&RunsOn, &Out>, Result<&RunsOn, &Out>),
            ends: &dyn Fn(&CallId, &Path, &str) -> Result<Brought, String>,
        ) -> Result<Negotiated, String> {
            let conversation = self.folder.path().join(CONVERSED);
            let begun = &self.begun;
            let told = &self.retried;
            let retries = |_: &CallId, why: &str| {
                told.lock().expect("retried").push(why.to_owned());
                Ok(())
            };
            let assignment = whole();
            let review = [("diff.patch".to_owned(), "the diff".to_owned())];
            self.with(|held| {
                held.negotiate(
                    &Negotiator {
                        role: &party(ASTRA),
                        conversation: &conversation,
                        assignment: &assignment,
                        runs_on: own,
                        stand_in: Some(other),
                        review: &review,
                        lost: None,
                        begin: Some(&|batch| {
                            let named = |it: &CallId| format!("{} {}", it.reviewer, it.part);
                            let named: Vec<_> = batch.iter().map(named).collect();
                            begun.lock().expect("begun").push(named.join(", "));
                            Ok(None)
                        }),
                        holds: &|_| Ok(true),
                        ledger: Ledger {
                            retries: &retries,
                            ..ledger()
                        },
                    },
                    &mut |call: &CallId, chosen: &Launch, stage: &Path| {
                        let request = fs::read_to_string(stage.join(REQUEST)).expect("request");
                        assert!(stage.join("review/diff.patch").is_file());
                        self.calls.borrow_mut().push(format!(
                            "{} {:?} {} {}",
                            call.reviewer,
                            call.duty,
                            call.part,
                            chosen.resume.as_deref().unwrap_or("new")
                        ));
                        ends(call, stage, &request)
                    },
                )
            })
        }

        fn keeper<T>(&self, act: impl FnOnce(&Keeper<'_>) -> T) -> T {
            act(&Keeper {
                root: self.folder.path(),
                subject: "acme/widgets#7",
                unit: &self.inventory.place.unit,
            })
        }

        /// Post the positions of each of `by` in exchange 1, with the conversation that
        /// gave them.
        fn posts(&self, forge: &FakeRunForge, by: &[(&str, Option<&str>)]) {
            let runtime = LarchRuntime::current_thread().expect("runtime");
            self.keeper(|keeper| {
                let posted = keeper.post_record(forge, TARGET, &self.inventory);
                runtime.block_on(posted).expect("the claims");
                for (by, role) in by {
                    let file = AnswerFile {
                        duty: Duty::Position,
                        round: 1,
                        part: 1,
                        reviewer: party(by),
                        assignment: whole(),
                        stands_for: role.map(party),
                    };
                    let conversation = ConversationFile {
                        role: party(role.unwrap_or(by)),
                        assignment: whole(),
                    };
                    let names = [conversation.to_string(), file.to_string()];
                    let mut files = keeper.files(self.folder.path()).expect("files");
                    files.retain(|it| names.contains(&it.name));
                    assert!(files.iter().any(|it| it.name == names[1]), "{names:?}");
                    let unit = &self.inventory.place.unit;
                    for body in bundle_comments(unit, &files).expect("comments") {
                        (runtime.block_on(forge.post_comment(TARGET, &body))).expect("posted");
                    }
                }
            });
        }

        /// The same round on a machine that has only what was posted.
        fn elsewhere(&self, forge: &FakeRunForge) -> Self {
            let there = Self {
                folder: RunFolder::new(),
                inventory: self.inventory.clone(),
                part_chars: self.part_chars,
                begun: Mutex::default(),
                retried: Mutex::default(),
                calls: RefCell::default(),
            };
            let runtime = LarchRuntime::current_thread().expect("runtime");
            there.keeper(|keeper| {
                let fetched = runtime.block_on(keeper.fetch(forge, TARGET));
                let lines = fetched.expect("fetched");
                assert!(!lines.iter().any(|line| line.starts_with("skipped")));
            });
            there
        }

        fn calls(&self) -> Vec<String> {
            self.calls.take()
        }
    }

    fn answer(request: &str, items: &str) -> String {
        let binding = request.lines().next().expect("binding");
        format!("<<<IMPLEMENT-EPIC-ANSWER\n{binding}\n{items}\nIMPLEMENT-EPIC-ANSWER>>>\n")
    }

    fn brought(answer: String) -> Brought {
        Brought {
            ran: Ran::Answered,
            answer,
            session: Some("s1".to_owned()),
            spent: Spent {
                whole: true,
                ..Spent::default()
            },
        }
    }

    fn failed(why: &str) -> Brought {
        Brought {
            ran: Ran::Failed {
                why: why.to_owned(),
            },
            ..brought(String::new())
        }
    }

    fn repair(item: u32) -> String {
        format!(
            "## R1-B{item:03}. repair blocking\nfailure: a loss\nrequired: refuse it\nproof: cut it\nevidence: code src/a.rs:3: it drops the tail\n"
        )
    }

    fn refuted(item: u32) -> String {
        format!(
            "## R1-B{item:03}. no defect\nrefuted: contract docs/a.md:7: a loss\njudgment: it is the promised result\n"
        )
    }

    /// The items a request asks about.
    fn asked(request: &str) -> Vec<u32> {
        let headings = request
            .lines()
            .filter_map(|line| line.strip_prefix("## R1-B"));
        headings
            .filter_map(|rest| rest.get(..3)?.parse().ok())
            .collect()
    }

    fn all_repairs(request: &str) -> Brought {
        let items: String = asked(&request[request.find("# The items").expect("items")..])
            .into_iter()
            .map(repair)
            .collect();
        brought(answer(request, &items))
    }

    /// Both are asked at once, and each request stays the same whoever answers
    /// first. A contract's text that the owner doesn't answer decides.
    #[test]
    fn what_the_contract_refutes_is_not_repaired() {
        for owner_first in [true, false] {
            let round = Round::new(2, 100_000);
            assert_eq!(round.asks(), (1, true, true));
            let before = fs::read_to_string(round.dir().join("request-1-lead.md")).expect("text");
            let owner = || round.owner(1, &(repair(1) + &repair(2))).expect("taken");
            let astra = || {
                let ended = round.negotiate(&|_, _, request| {
                    assert!(!request.contains("refuse it") && !request.contains("child-proposer"));
                    Ok(brought(answer(request, &(refuted(1) + &repair(2)))))
                });
                assert_eq!(ended, Ok(Negotiated::Answered));
            };
            if owner_first {
                owner();
                assert_eq!(round.asks(), (1, false, true));
                astra();
            } else {
                astra();
                assert_eq!(round.asks(), (1, true, false));
                let after = fs::read_to_string(round.dir().join("request-1-lead.md"));
                assert_eq!(after.expect("text"), before);
                owner();
            }
            assert_eq!(round.asks(), (2, true, true));
            round.owner(2, &repair(1)).expect("taken");
            let ended = round.negotiate(&|_, _, request| {
                assert_eq!(
                    asked(&request[request.find("# The items").expect("items")..]),
                    [1]
                );
                assert!(request.contains("> required: refuse it"));
                Ok(brought(answer(request, &refuted(1))))
            });
            assert_eq!(ended, Ok(Negotiated::Answered));
            let settled = round.settled();
            assert_eq!(settled.items[0].outcome, Settled::Refuted);
            assert!(settled.items[0].disagreement.is_some());
            assert!(matches!(
                settled.items[1].outcome,
                Settled::Repair {
                    severity: Severity::Blocking,
                    ..
                }
            ));
            assert_eq!(
                round.calls(),
                [
                    format!("{ASTRA} Position 1 new"),
                    format!("{ASTRA} Discuss 1 s1")
                ]
            );
            // Asked again, nothing is called and nothing changes.
            assert_eq!(
                round.negotiate(&|_, _, _| Err("called".to_owned())),
                Ok(Negotiated::Answered)
            );
            assert_eq!(round.settled(), settled);
            round.owner(2, &repair(1)).expect("the same answer again");
            let other = round
                .owner(2, &refuted(1).replace("a loss", "x"))
                .expect_err("another");
            assert!(other.contains("changed its mind"), "{other}");
        }
    }

    #[test]
    fn a_changed_request_or_settlement_is_refused() {
        let round = Round::new(2, 100_000);
        round.asks();
        let swap = |text: &str| {
            (text.replace("failure 1", "failure X"))
                .replace("failure 2", "failure 1")
                .replace("failure X", "failure 2")
        };
        let path = round.dir().join("request-1-lead.md");
        let text = fs::read_to_string(&path).expect("request");
        fs::write(&path, swap(&text)).expect("altered");
        let refused = round
            .owner(1, &(repair(1) + &repair(2)))
            .expect_err("altered");
        assert!(
            refused.contains("not the request that was made"),
            "{refused}"
        );
        let refused = round.next().expect_err("not put right unseen");
        assert!(refused.contains("not the request that was made"));
        fs::remove_file(&path).expect("removed");
        round.asks();
        round
            .owner(1, &(repair(1) + &repair(2)))
            .expect("the true request");

        // A reviewer's file altered during its call uses up that call.
        let ended = round.negotiate(&|call, stage, request| {
            if call.attempt == 1 && round.calls.borrow().len() == 1 {
                fs::write(stage.join(REQUEST), swap(request)).expect("altered");
            }
            Ok(all_repairs(request))
        });
        assert_eq!(ended, Ok(Negotiated::Answered));
        assert_eq!(round.calls().len(), 2);
        // #10705: a log is told so, and no path of this machine.
        assert_eq!(
            *round.retried.lock().expect("retried"),
            ["it gave no answer: its request was changed"]
        );
        let settled = round.settled();
        assert_eq!(settled.items.len(), 2);

        let path = round.dir().join("settlement.json");
        let text = fs::read_to_string(&path).expect("settlement");
        fs::write(&path, text.replacen("blocking", "critical", 1)).expect("altered");
        let refused = round.next().expect_err("altered");
        assert!(refused.contains("R1-B001 differs"), "{refused}");
    }

    #[test]
    fn a_stand_in_goes_on_where_the_negotiator_failed() {
        let round = Round::new(2, 1);
        round.asks();
        round.owner(1, &(refuted(1) + &refuted(2))).expect("taken");
        let ended = round.negotiate(&|call, _, request| {
            if call.reviewer.as_str() == ASTRA && call.part == 2 {
                return Ok(failed("it printed /home/me"));
            }
            Ok(all_repairs(request))
        });
        assert_eq!(ended, Ok(Negotiated::Answered));
        assert_eq!(
            round.calls(),
            [
                format!("{ASTRA} Position 1 new"),
                format!("{ASTRA} Position 2 s1"),
                format!("{ASTRA} Position 2 s1"),
                format!("{STAND_IN} Position 2 new"),
            ]
        );
        // The batch of a takeover names who answers which parts.
        let begun = || std::mem::take(&mut *round.begun.lock().expect("begun"));
        assert_eq!(begun(), [format!("{STAND_IN} 2")]);
        let kept = fs::read_to_string(round.dir().join(format!("positions-1-{STAND_IN}.json")));
        let kept = kept.expect("kept");
        assert!(kept.contains("it gave no answer") && !kept.contains("printed"));
        // It answers the second exchange too, in its own conversation.
        assert_eq!(round.asks(), (2, true, true));
        round.owner(2, &(refuted(1) + &refuted(2))).expect("taken");
        let ended = round.negotiate(&|_, _, request| Ok(all_repairs(request)));
        assert_eq!(ended, Ok(Negotiated::Answered));
        assert_eq!(
            round.calls(),
            [
                format!("{STAND_IN} Discuss 1 s1"),
                format!("{STAND_IN} Discuss 2 s1")
            ]
        );
        assert_eq!(begun(), Vec::<String>::new());
        assert!(
            round
                .settled()
                .items
                .iter()
                .all(|it| it.outcome == Settled::Refuted)
        );
    }

    /// A takeover that a stop cut off still owes the parts without an answer
    /// alone, whoever answered the others.
    #[test]
    fn what_is_owed_has_no_answer_yet() {
        let round = Round::new(2, 1);
        round.asks();
        round.owner(1, &(refuted(1) + &refuted(2))).expect("taken");
        let owed = || {
            let conversation = round.folder.path().join(CONVERSED);
            let owed = round.with(|held| held.owed(&party(ASTRA), &conversation, &whole()));
            let named = |it: &CallId| format!("{} {}", it.reviewer, it.part);
            owed.expect("owed").iter().map(named).collect::<Vec<_>>()
        };
        assert_eq!(owed(), [format!("{ASTRA} 1"), format!("{ASTRA} 2")]);
        let ended = round.negotiate(&|call, _, request| {
            Ok(match (call.reviewer.as_str(), call.part) {
                (ASTRA, 1) => all_repairs(request),
                (ASTRA, _) => failed("out"),
                _ => Brought {
                    ran: Ran::Stopped,
                    ..brought(String::new())
                },
            })
        });
        assert_eq!(ended, Ok(Negotiated::Stopped));
        assert_eq!(owed(), [format!("{STAND_IN} 2")]);
        let ended = round.negotiate(&|_, _, request| Ok(all_repairs(request)));
        assert_eq!(ended, Ok(Negotiated::Answered));
        // Both positions are in, so the second exchange is due, by the stand-in.
        assert_eq!(owed(), [format!("{STAND_IN} 1"), format!("{STAND_IN} 2")]);
    }

    #[test]
    fn without_an_independent_negotiator_nothing_is_settled() {
        let round = Round::new(1, 100_000);
        round.asks();
        round.owner(1, &repair(1)).expect("taken");
        let ended = round.negotiate(&|_, _, _| Ok(failed("out")));
        assert_eq!(ended, Ok(Negotiated::Nobody("out".to_owned())));
        assert_eq!(round.calls().len(), 4, "two attempts each");
        assert_eq!(round.asks(), (1, false, true));
    }

    /// A missing login is that of the one who was to answer (#9563).
    #[test]
    fn a_stand_in_without_a_login_is_named() {
        let out = Out::Unavailable("no such program".to_owned());
        let nobody: &dyn Fn(&CallId, &Path, &str) -> Result<Brought, String> =
            &|call, _, _| panic!("{call}");
        for (own, named) in [(&out, STAND_IN), (&Out::SignedOut, ASTRA)] {
            let round = Round::new(1, 100_000);
            round.asks();
            // A later probe that finds nothing at all makes no failure of it.
            for other in [&Out::SignedOut, &out] {
                let own = if own == &out { own } else { other };
                let ended = round.negotiate_on((Err(own), Err(other)), nobody);
                assert_eq!(ended, Ok(Negotiated::SignedOut(party(named))));
            }
        }
    }

    /// In two parts no position is shown before both are in, and a stop between
    /// them repeats no answered call.
    #[test]
    fn two_parts_are_revealed_together_after_a_stop() {
        let round = Round::new(2, 1);
        round.asks();
        let ended = round.negotiate(&|call, _, request| {
            Ok(if call.part == 2 {
                Brought {
                    ran: Ran::Stopped,
                    ..brought(String::new())
                }
            } else {
                all_repairs(request)
            })
        });
        assert_eq!(ended, Ok(Negotiated::Stopped));
        let refused = round.negotiate(&|_, _, _| Err("no room".to_owned()));
        assert_eq!(refused, Ok(Negotiated::NotLaunched("no room".to_owned())));
        assert_eq!(round.asks(), (1, true, true));
        assert!(
            !round
                .dir()
                .join(format!("positions-1-{ASTRA}.json"))
                .exists()
        );
        round.owner(1, &(repair(1) + &repair(2))).expect("taken");
        round.calls();
        let ended = round.negotiate(&|_, _, request| Ok(all_repairs(request)));
        assert_eq!(ended, Ok(Negotiated::Answered));
        assert_eq!(round.calls(), [format!("{ASTRA} Position 2 s1")]);
        assert_eq!(round.settled().items.len(), 2);
    }

    /// A stand-in that was stopped goes on with its reason on record.
    #[test]
    fn a_stopped_stand_in_goes_on() {
        let round = Round::new(2, 1);
        round.asks();
        let ended = round.negotiate(&|call, _, request| {
            Ok(match (call.reviewer.as_str(), call.part) {
                (ASTRA, _) => failed("no answer"),
                (_, 1) => all_repairs(request),
                _ => Brought {
                    ran: Ran::Stopped,
                    ..brought(String::new())
                },
            })
        });
        assert_eq!(ended, Ok(Negotiated::Stopped));
        round.calls();
        let ended = round.negotiate(&|_, _, request| Ok(all_repairs(request)));
        assert_eq!(ended, Ok(Negotiated::Answered));
        assert_eq!(round.calls(), [format!("{STAND_IN} Position 2 s1")]);
        let kept = fs::read_to_string(round.dir().join(format!("positions-1-{STAND_IN}.json")));
        assert!(kept.expect("kept").contains("no answer"));
        round.owner(1, &(repair(1) + &repair(2))).expect("taken");
        assert_eq!(round.settled().items.len(), 2);
    }

    #[test]
    fn a_round_that_kept_nothing_asks_nobody() {
        let round = Round::new(0, 100_000);
        assert_eq!(round.settled().items, []);
        assert_eq!(
            round.negotiate(&|_, _, _| Err("called".to_owned())),
            Ok(Negotiated::Answered)
        );
        assert_eq!(round.calls(), Vec::<String>::new());
    }

    /// Two parts, the second one answered by the stand-in.
    fn split() -> Round {
        let round = Round::new(2, 1);
        round.asks();
        round.owner(1, &(refuted(1) + &refuted(2))).expect("taken");
        let ended = round.negotiate(&|call, _, request| {
            if call.reviewer.as_str() == ASTRA && call.part == 2 {
                return Ok(failed("no answer"));
            }
            Ok(all_repairs(request))
        });
        assert_eq!(ended, Ok(Negotiated::Answered));
        round
    }

    /// Elsewhere the stand-in goes on with the second exchange.
    #[test]
    fn a_takeover_comes_back_from_the_comments() {
        let round = split();
        let forge = FakeRunForge::new(ForgeKind::GitHub);
        forge.add_project("acme/widgets");
        forge.add_issue(TARGET, "The change", "");
        round.posts(
            &forge,
            &[("owner", None), (ASTRA, None), (STAND_IN, Some(ASTRA))],
        );
        let there = round.elsewhere(&forge);
        assert_eq!(there.asks(), (2, true, true));
        there.owner(2, &(refuted(1) + &refuted(2))).expect("taken");
        let ended = there.negotiate(&|_, _, request| Ok(all_repairs(request)));
        assert_eq!(ended, Ok(Negotiated::Answered));
        let calls = there.calls();
        assert_eq!(calls.len(), 2);
        assert!(
            calls.iter().all(|call| call.starts_with(STAND_IN)),
            "{calls:?}"
        );
        there.settled();
    }

    /// Only one part was posted: elsewhere the other one alone is asked for, and
    /// the answer that comes too late doesn't count.
    #[test]
    fn a_posted_part_is_not_asked_for_again() {
        let round = split();
        let forge = FakeRunForge::new(ForgeKind::GitLab);
        forge.add_project("acme/widgets");
        forge.add_issue(TARGET, "The change", "");
        round.posts(&forge, &[("owner", None), (ASTRA, None)]);
        let there = round.elsewhere(&forge);
        let ended = there.negotiate(&|_, _, request| {
            let items = repair(asked(&request[request.find("# The items").expect("items")..])[0]);
            Ok(brought(answer(
                request,
                &items.replace("a loss", "a late loss"),
            )))
        });
        assert_eq!(ended, Ok(Negotiated::Answered));
        assert_eq!(there.calls(), [format!("{STAND_IN} Position 2 s1")]);
        round.posts(&forge, &[(STAND_IN, Some(ASTRA))]);
        there.posts(&forge, &[(STAND_IN, Some(ASTRA))]);
        assert_eq!(there.asks(), (2, true, true));
    }

    /// Only the stand-in's part was posted. Elsewhere it takes the other one too,
    /// and both of its parts count, there and on the next machine.
    #[test]
    fn a_stand_in_that_takes_more_parts_keeps_them() {
        let round = split();
        let forge = FakeRunForge::new(ForgeKind::GitHub);
        forge.add_project("acme/widgets");
        forge.add_issue(TARGET, "The change", "");
        round.posts(&forge, &[("owner", None), (STAND_IN, Some(ASTRA))]);
        let there = round.elsewhere(&forge);
        let ended = there.negotiate(&|call, _, request| {
            Ok(if call.reviewer.as_str() == ASTRA {
                failed("no answer")
            } else {
                all_repairs(request)
            })
        });
        assert_eq!(ended, Ok(Negotiated::Answered));
        let calls = there.calls();
        assert_eq!(calls.last(), Some(&format!("{STAND_IN} Position 1 s1")));
        there.posts(&forge, &[(STAND_IN, Some(ASTRA))]);
        let next = round.elsewhere(&forge);
        assert_eq!(next.asks(), (2, true, true));

        // The first machine stayed behind, with a part that was replaced.
        let runtime = LarchRuntime::current_thread().expect("runtime");
        round.keeper(|keeper| {
            let posted = runtime.block_on(keeper.post_all(
                &forge,
                TARGET,
                round.folder.path(),
                Shown::ToReaders,
                &|_| Ok(()),
            ));
            posted.expect_err("behind");
            let fetched = runtime.block_on(keeper.fetch(&forge, TARGET));
            fetched.expect("fetched");
        });
        assert_eq!(round.asks(), (2, true, true));
    }

    /// B005 of #10523: a call's positions stand only while its conversation has
    /// them.
    #[test]
    fn positions_of_a_replaced_call_are_asked_for_again() {
        let round = split();
        assert_eq!(round.asks(), (2, true, true));
        let path = round
            .folder
            .path()
            .join(CONVERSED)
            .join("conversation.json");
        let text = fs::read_to_string(&path).expect("a conversation");
        let id = ConversationId::of(&call(ASTRA, Duty::Position));
        let kept: Option<Conversation> = read("it", Some(&text), &id).expect("read");
        let mut conversation = kept.expect("there");
        conversation.lose_answers(|call| call.part == 2);
        fs::write(path, write(&conversation).expect("written")).expect("changed");
        assert_eq!(round.asks(), (1, false, true));
    }

    /// B003 of #10523: a negotiator's positions name their calls, or stay here.
    #[test]
    fn positions_without_a_call_do_not_count() {
        let round = split();
        let path = round.dir().join(format!("positions-1-{ASTRA}.json"));
        let text = fs::read_to_string(&path).expect("positions");
        let id = PositionsId {
            place: round.inventory.place.clone(),
            exchange: 1,
            by: party(ASTRA),
        };
        let kept: Option<Positions> = read("it", Some(&text), &id).expect("read");
        let mut positions = kept.expect("there");
        positions.calls.clear();
        fs::write(path, write(&positions).expect("written")).expect("changed");
        let forge = FakeRunForge::new(ForgeKind::GitHub);
        forge.add_project("acme/widgets");
        forge.add_issue(TARGET, "The change", "");
        let runtime = LarchRuntime::current_thread().expect("runtime");
        round.keeper(|keeper| {
            let claims = keeper.post_record(&forge, TARGET, &round.inventory);
            runtime.block_on(claims).expect("the claims");
            let keep = |_: &str| Ok(());
            let dir = round.folder.path();
            let posted = keeper.post_all(&forge, TARGET, dir, Shown::ToReaders, &keep);
            let why = runtime.block_on(posted).expect_err("no call");
            assert!(
                why.contains(&format!("{} was posted", positions.file())),
                "{why}"
            );
        });
    }

    /// A round of an epic's discussion on disk.
    struct Grand {
        folder: RunFolder,
        dir: PathBuf,
        inventory: Inventory,
        roles: [Party; 2],
    }

    impl Grand {
        /// One kept claim on the trees `of`.
        fn new(of: &[&str]) -> Self {
            let folder = RunFolder::new();
            let mut inventory = inventory(1);
            let place = Place {
                unit: Unit::Epic { cycle: 1 },
                ..inventory.place.clone()
            };
            inventory.answered[0].place = place.clone();
            inventory.claims[0].from[0].place = place.clone();
            if let Sorting::Ended { calls, .. } = &mut inventory.sorting {
                calls[0].place = place.clone();
            }
            let revision = inventory.revisions[0].clone();
            let on = |of: &&str| Revision {
                of: (*of).to_owned(),
                ..revision.clone()
            };
            inventory.revisions = of.iter().map(on).collect();
            let dir = Self::keeper(&folder, &place.unit).discussion(1);
            fs::create_dir_all(&dir).expect("directory");
            inventory.place = place;
            Self {
                folder,
                dir,
                inventory,
                roles: [party("epic-generic"), party("epic-peer")],
            }
        }

        fn keeper<'a>(folder: &'a RunFolder, unit: &'a Unit) -> Keeper<'a> {
            Keeper {
                root: folder.path(),
                subject: "acme/widgets#7",
                unit,
            }
        }

        fn open(&self) -> Held<'_> {
            let text = write(&self.inventory).expect("claims");
            let claims = RecordRef::of(&self.inventory, &text);
            let seats = self.roles.clone().map(|role| Seat {
                role,
                stand_in: None,
            });
            let discussion = Discussion::new(claims, party("driver"), seats.into());
            Held::open(&self.dir, discussion.expect("discussion"), &self.inventory).expect("open")
        }

        /// The answer to `request` that wants the repair `way`.
        fn says(request: &str, way: &str) -> String {
            let item = "## C1-R1-B001. repair blocking\nfailure: a loss\nrequired: refuse it\nproof: cut it\nevidence: code src/a.rs:3: it drops the tail\n";
            answer(request, &format!("{item}repair: way {way}\n"))
        }

        /// `role`, which has no stand-in, answers by what it runs on.
        fn negotiates(
            &self,
            role: &Party,
            runs_on: Result<&RunsOn, &Out>,
            way: &str,
        ) -> Result<Negotiated, String> {
            let keeper = Self::keeper(&self.folder, &self.inventory.place.unit);
            let conversation = keeper.conversation(role, &whole());
            fs::create_dir_all(&conversation).expect("directory");
            self.open().negotiate(
                &Negotiator {
                    role,
                    conversation: &conversation,
                    assignment: &whole(),
                    runs_on,
                    stand_in: None,
                    review: &[],
                    lost: None,
                    begin: None,
                    holds: &|_| Ok(true),
                    ledger: ledger(),
                },
                &mut |_, _, stage| {
                    let request = fs::read_to_string(stage.join(REQUEST)).expect("request");
                    Ok(brought(Self::says(&request, way)))
                },
            )
        }

        /// Everyone answers `exchange`, each wanting its own of the repairs `ways`.
        fn exchange(&self, exchange: u8, ways: [&str; 3]) {
            let Ok(Step::Ask {
                lead: Some(file), ..
            }) = self.open().next()
            else {
                panic!("the driver is asked");
            };
            let request = fs::read_to_string(file).expect("request");
            let taken = (self.open()).lead_answers(exchange, &Self::says(&request, ways[0]));
            taken.expect("taken");
            for (role, way) in self.roles.iter().zip(&ways[1..]) {
                let ended = self.negotiates(role, Ok(&runs_on("opus")), way);
                assert_eq!(ended, Ok(Negotiated::Answered));
            }
        }
    }

    /// #10608: a negotiator and its stand-in are out for two looks. The negotiator, back,
    /// goes on in the same exchange, also where its stand-in had answered before.
    #[test]
    fn a_negotiator_goes_on_after_an_outage() {
        let round = Round::new(2, 1);
        round.asks();
        round.owner(1, &(refuted(1) + &refuted(2))).expect("taken");
        // The stand-in has the first part, and nobody the second one.
        let out = |call: &CallId, request: &str| {
            Ok(if (call.reviewer.as_str(), call.part) == (STAND_IN, 1) {
                all_repairs(request)
            } else {
                failed("out")
            })
        };
        let looks = RefCell::new(0);
        let now = RefCell::new(0);
        let conversation = round.folder.path().join(CONVERSED);
        let waits = Waits {
            run: "run-1",
            conversations: &|| {
                let is_there = conversation.join("conversation.json").exists();
                Ok(is_there.then(|| conversation.clone()).into_iter().collect())
            },
            holds: &|_| true,
            now: &|| *now.borrow(),
            sleep: &|_| *now.borrow_mut() += 5,
            stops: &|| false,
            stirs: &|| Ok(false),
            tell: &|who, _| {
                assert_eq!(who, [party(ASTRA), party(STAND_IN)]);
                Ok(())
            },
        };
        let is_out = |it: &Negotiated| matches!(it, Negotiated::Nobody(_));
        let ended = waits.through(is_out, || {
            *looks.borrow_mut() += 1;
            if *looks.borrow() < 3 {
                round.negotiate(&|call, _, request| out(call, request))
            } else {
                round.negotiate(&|_, _, request| Ok(all_repairs(request)))
            }
        });
        assert_eq!(ended, Ok((Negotiated::Answered, false)));
        let calls = round.calls();
        let of = |who: &str| calls.iter().filter(|it| it.starts_with(who)).count();
        // Of the stand-in: the first part once, and two looks at the second.
        assert_eq!(
            (of(&format!("{STAND_IN} ")), calls.len()),
            (5, 2 + 5 + 2 + 1)
        );
        assert!(
            calls
                .last()
                .expect("one")
                .starts_with(&format!("{ASTRA} Position 2"))
        );
        assert_eq!(round.asks().0, 2);
        round.owner(2, &(refuted(1) + &refuted(2))).expect("taken");
        let ended = round.negotiate(&|_, _, request| Ok(all_repairs(request)));
        assert_eq!(ended, Ok(Negotiated::Answered));
        round.settled();
    }

    /// #10657: a negotiator and its stand-in give only answers that are refused, also
    /// where the stand-in had the role's part before. Each has one more set of attempts,
    /// without a wait, and then nobody asks. Another job goes on.
    #[test]
    fn refused_positions_are_not_asked_for_again_and_again() {
        let round = Round::new(2, 1);
        round.asks();
        round.owner(1, &(refuted(1) + &refuted(2))).expect("taken");
        let conversation = round.folder.path().join(CONVERSED);
        let waits = Waits {
            run: "run-1",
            conversations: &|| {
                let is_there = conversation.join("conversation.json").exists();
                Ok(is_there.then(|| conversation.clone()).into_iter().collect())
            },
            holds: &|_| true,
            now: &|| 0,
            sleep: &|_| panic!("nobody is out"),
            stops: &|| false,
            stirs: &|| Ok(false),
            tell: &|_, _| panic!("nobody is out"),
        };
        let is_out = |it: &Negotiated| matches!(it, Negotiated::Nobody(_));
        // The stand-in answers the first part, and nobody the second one.
        let ended = waits.through(is_out, || {
            round.negotiate(&|call, _, request| {
                Ok(if (call.reviewer.as_str(), call.part) == (STAND_IN, 1) {
                    all_repairs(request)
                } else {
                    brought("no position".to_owned())
                })
            })
        });
        assert!(matches!(ended, Ok((Negotiated::Nobody(_), false))));
        // The role at the first part, both parts of the stand-in, and the new attempts.
        assert_eq!(round.calls().len(), 2 + 3 + 4);
        let again = |waits: &Waits<'_>| {
            waits.through(is_out, || {
                round.negotiate(&|_, _, request| Ok(all_repairs(request)))
            })
        };
        assert!(matches!(again(&waits), Ok((Negotiated::Nobody(_), false))));
        assert_eq!(round.calls().len(), 0);
        let waits = Waits {
            run: "run-2",
            ..waits
        };
        assert_eq!(again(&waits), Ok((Negotiated::Answered, false)));
        assert_eq!(round.calls().len(), 1);
    }

    /// Without a stand-in an outage is told, and leaves nothing behind (#9563).
    #[test]
    fn a_negotiator_that_is_back_answers() {
        let grand = Grand::new(&["acme~widgets@main"]);
        let out = Out::Unavailable("no such program".to_owned());
        let peer = &grand.roles[1];
        let ended = grand.negotiates(peer, Err(&out), "a");
        assert_eq!(ended, Ok(Negotiated::Nobody("no such program".to_owned())));
        let ended = grand.negotiates(peer, Ok(&runs_on("opus")), "a");
        assert_eq!(ended, Ok(Negotiated::Answered));
    }

    /// The driver's choice is asked for once, frozen, and kept over a stop.
    #[test]
    fn the_driver_is_asked_for_a_repair_that_no_two_want() {
        let grand = Grand::new(&["acme~widgets@main"]);
        for exchange in [1, 2] {
            grand.exchange(exchange, ["a", "b", "c"]);
        }
        let Ok(Step::Choose(file)) = grand.open().next() else {
            panic!("a choice is asked for");
        };
        let request = fs::read_to_string(&file).expect("request");
        let choice = answer(&request, "## C1-R1-B001. as 2\n");
        fs::write(&file, "changed").expect("changed");
        assert!(grand.open().next().is_err() && grand.open().lead_chooses(&choice).is_err());
        fs::write(&file, &request).expect("restored");
        let chosen = grand.open().lead_chooses(&choice).expect("chosen");
        assert_eq!(grand.open().lead_chooses(&choice).as_ref(), Ok(&chosen));
        let other = answer(&request, "## C1-R1-B001. as 1\n");
        assert!(grand.open().lead_chooses(&other).is_err(), "chosen once");
        let Ok(Step::Settled(settled)) = grand.open().next() else {
            panic!("settled");
        };
        assert!(settled.choices.is_some());
        // Another machine takes it back beside the positions.
        fs::remove_file(grand.dir.join("choices.json")).expect("lost");
        fs::remove_file(grand.dir.join("settlement.json")).expect("lost");
        grand.open().keep_choices(&chosen).expect("restored");
        assert_eq!(grand.open().next(), Ok(Step::Settled(settled)));
    }
    /// Behavior 6 and 7 of #10626: the driver has the architecture files and the PRs' own
    /// words beside its request, and rules a repair out only by an entry that is there.
    #[test]
    fn the_driver_rules_a_repair_out_by_an_entry_that_is_there() {
        let grand = Grand::new(&["acme~widgets@main"]);
        for exchange in [1, 2] {
            grand.exchange(exchange, ["a", "b", "c"]);
        }
        let Ok(Step::Choose(file)) = grand.open().next() else {
            panic!("a choice is asked for");
        };
        let request = fs::read_to_string(&file).expect("request");
        let by = |entry: &str| {
            let line = |number| format!("breaks: {number} {entry}: it loses one\n");
            let lines = [1, 2, 3].map(line).concat();
            let own = format!("## C1-R1-B001. infeasible: no way\n{lines}");
            grand.open().lead_chooses(&answer(&request, &own))
        };
        let entry = "acme~widgets@main/ARCHITECTURAL_INVARIANTS.md:3";
        assert!(by(entry).is_err(), "there are no architecture files");
        let texts = [
            (
                "rules/acme~widgets@main/ARCHITECTURAL_INVARIANTS.md",
                "# I\n\n### I-1\n",
            ),
            ("epic/changes/a.md", "# A PR\n"),
            ("epic/changes.md", "the index"),
        ];
        let texts = texts.map(|(name, text)| (name.to_owned(), text.to_owned()));
        keep_evidence(&grand.dir, &texts).expect("kept");
        let beside_of = |name: &str| file.with_file_name(EVIDENCE).join(name);
        let beside = |name: &str| fs::read_to_string(beside_of(name));
        assert_eq!(beside(&texts[0].0).ok().as_ref(), Some(&texts[0].1));
        assert_eq!(beside(&texts[1].0).ok().as_ref(), Some(&texts[1].1));
        assert!(beside(&texts[2].0).is_err());
        for other in [
            "ARCHITECTURAL_INVARIANTS.md:3",
            "acme~widgets@main/ARCHITECTURAL_GUIDELINES.md:3",
            "x/../acme~widgets@main/ARCHITECTURAL_INVARIANTS.md:3",
            "acme~widgets@main/ARCHITECTURAL_INVARIANTS.md:2",
            "acme~widgets@main/ARCHITECTURAL_INVARIANTS.md:4",
        ] {
            let why = by(other).expect_err(other);
            assert!(why.contains("is no entry of an architecture file"), "{why}");
        }
        by(entry).expect("ruled out");
        assert!(matches!(grand.open().next(), Ok(Step::Settled(_))));
        // What is on record counts only while the entry is there.
        fs::write(beside_of(&texts[0].0), "# I\n").expect("cut");
        let why = grand.open().next().expect_err("no such line");
        assert!(why.contains("is no entry of an architecture file"), "{why}");
    }

    /// Acceptance 6 of #9565 on this side: a settled round has its findings on
    /// disk, and the driver words them where the epic landed in two projects.
    #[test]
    fn a_settled_epic_has_its_findings_for_each_project() {
        let one = Grand::new(&["acme~widgets@main"]);
        assert!(one.open().told().is_err(), "not settled");
        one.exchange(1, ["a", "a", "a"]);
        let Ok(Told::Findings(all)) = one.open().told() else {
            panic!("one project needs no words");
        };
        assert_eq!((all.len(), all[0].findings.len()), (1, 1));
        assert!(one.open().lead_words("").is_err(), "nothing was asked");

        let two = Grand::new(&["acme~widgets@main", "acme~store@main"]);
        two.exchange(1, ["a", "a", "a"]);
        let Ok(Told::Word(file)) = two.open().told() else {
            panic!("the driver words them");
        };
        assert_eq!(two.open().told(), Ok(Told::Word(file.clone())));
        let request = fs::read_to_string(&file).expect("request");
        let of = |project: &str, failure: &str| {
            let tree = project.replace('/', "~");
            format!(
                "## C1-R1-B001 in {project}\ntitle: It is lost\nfailure: {failure}\nrequired: it is kept\nproof: cut it\nevidence: code {tree}@main/src/a.rs:3: it drops it\nrepair: keep it\n"
            )
        };
        let both = of("acme/widgets", "it forgets") + &of("acme/store", "it is late");
        let words = answer(&request, &both);
        fs::write(&file, "changed").expect("changed");
        assert!(two.open().lead_words(&words).is_err());
        fs::write(&file, &request).expect("restored");
        let crossed = both.replace("it is late", "acme/widgets is late");
        assert!((two.open().lead_words(&answer(&request, &crossed))).is_err());
        let locals = two.open().lead_words(&words).expect("worded");
        assert_eq!(two.open().lead_words(&words), Ok(locals));
        let other = answer(&request, &of("acme/store", "it is late"));
        assert!(two.open().lead_words(&other).is_err(), "worded once");
        let told = two.open().told().expect("findings");
        assert_eq!(two.open().told().as_ref(), Ok(&told), "the same again");
        let Told::Findings(all) = told else {
            panic!("worded");
        };
        assert_eq!(all.len(), 2);
        let kept = two.dir.join("findings-acme~store.json");
        let text = fs::read_to_string(&kept).expect("on disk");
        assert!(text.contains("it is late") && !text.contains("it forgets"));
        fs::write(&kept, text.replace("it is late", "it is slow")).expect("changed");
        assert!(
            two.open()
                .told()
                .expect_err("changed")
                .contains("aren't what")
        );
    }
}
