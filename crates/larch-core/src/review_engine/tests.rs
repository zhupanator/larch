#[cfg(test)]
mod review_engine_tests {
    use super::super::{
        call::{CallId, Duty},
        checked::Verdict as Checks,
        claims::{Claim, Coverage, Examined, Group, Inventory, Outcome, Sorting},
        landing::{Accounted, Landing, LandingPr, Since},
        left::{Carried, Cause, Change, Gap, LastRepair, Left, Open, Touched},
        posted::public,
        record::{Fault, Record, RecordRef, read, write},
        remainder::remainder,
        repairs::{Due, Fix, Shown},
        settled::{Condition, Counts, Item, Said, Settled, Settlement},
        subject::{
            Assignment, ClaimId, ClaimRef, Commit, Digest, Evidence, EvidenceKind, FindingRef,
            ItemId, Obligation, Party, Place, Revision, Severity, Unit,
        },
        verdict::{EXCHANGES, Grade, Side, Verdict, Verdicts},
    };
    use crate::implement_epic::{
        epic_check::Subject,
        epic_snapshot::carried_from,
        going_on::{Repaired, check_place},
    };
    use std::{collections::BTreeSet, fmt::Debug};

    const EPIC: &str = "acme/widgets#7";
    const PR: &str = "acme/widgets#12";

    fn place(round: u8) -> Place {
        Place {
            subject: EPIC.to_owned(),
            unit: Unit::Child {
                step: "7b".to_owned(),
            },
            round,
        }
    }

    fn party(id: &str) -> Party {
        Party::new(id).expect("party")
    }

    fn whole() -> Assignment {
        Assignment::new("whole").expect("assignment")
    }

    fn claim_id(id: &str) -> ClaimId {
        ClaimId::new(id).expect("claim id")
    }

    fn item_id(id: &str) -> ItemId {
        ItemId::new(id).expect("item id")
    }

    fn commit(digit: char) -> Commit {
        Commit::new(&digit.to_string().repeat(40)).expect("commit")
    }

    fn call(reviewer: &str, duty: Duty) -> CallId {
        CallId {
            place: place(1),
            reviewer: party(reviewer),
            stands_for: None,
            assignment: whole(),
            duty,
            part: 1,
            attempt: 1,
        }
    }

    fn finding(finder: &str, number: u32) -> FindingRef {
        FindingRef {
            place: place(1),
            finder: party(finder),
            assignment: whole(),
            number,
            record: Digest::of(finder),
        }
    }

    fn claim(id: &str, from: Vec<FindingRef>) -> Claim {
        Claim {
            id: claim_id(id),
            title: "a cut file reads as empty".to_owned(),
            at: "src/a.rs:3".to_owned(),
            texts: vec!["`a` | \"b\"\nit loses the rest".to_owned()],
            from,
            older: None,
            beside: None,
            carried: std::collections::BTreeSet::new(),
            kept: false,
        }
    }

    fn covered(what: Obligation, result: Examined) -> Coverage {
        Coverage {
            what,
            reviewer: party("child-generic"),
            assignment: whole(),
            result,
        }
    }

    fn inventory() -> Inventory {
        Inventory {
            place: place(1),
            revisions: vec![Revision {
                of: PR.to_owned(),
                base: commit('a'),
                head: commit('b'),
            }],
            answered: vec![
                call("child-generic", Duty::Search),
                call("child-proposer", Duty::Search),
            ],
            coverage: vec![
                covered(
                    Obligation::Requirement("exit-1".to_owned()),
                    Examined::Yes {
                        evidence: evidence(),
                    },
                ),
                covered(
                    Obligation::Interface("review-claims".to_owned()),
                    Examined::No {
                        why: "its reader isn't there yet".to_owned(),
                    },
                ),
                covered(
                    Obligation::Carried(item_id("7b-2")),
                    Examined::Yes {
                        evidence: evidence(),
                    },
                ),
            ],
            claims: vec![
                claim("B001", vec![finding("child-generic", 1)]),
                claim("B002", vec![finding("child-proposer", 1)]),
                claim("B003", vec![finding("child-generic", 2)]),
            ],
            known: Vec::new(),
            sorting: Sorting::Ended {
                calls: vec![call("child-peer", Duty::Position)],
                groups: vec![
                    Group {
                        claims: vec![claim_id("B001"), claim_id("B003")],
                        outcome: Outcome::tested(Side::Repair),
                    },
                    Group {
                        claims: vec![claim_id("B002")],
                        outcome: Outcome::tested(Side::Leave),
                    },
                ],
            },
        }
    }

    /// An inventory of a round that found nothing.
    fn clean() -> Inventory {
        Inventory {
            claims: Vec::new(),
            known: Vec::new(),
            sorting: Sorting::Ended {
                calls: Vec::new(),
                groups: Vec::new(),
            },
            ..inventory()
        }
    }

    fn reference<T: Record>(record: &T) -> RecordRef {
        RecordRef::of(record, &write(record).expect("text"))
    }

    fn evidence() -> Vec<Evidence> {
        vec![Evidence {
            kind: EvidenceKind::Test,
            reference: "a_cut_file_is_refused".to_owned(),
            shows: "a cut file is taken as empty".to_owned(),
        }]
    }

    fn first_claim() -> Vec<ClaimRef> {
        vec![ClaimRef {
            place: place(1),
            claim: claim_id("B001"),
        }]
    }

    fn verdict(side: Side) -> Verdict {
        Verdict {
            claim: claim_id("B001"),
            side,
            grade: Grade::Severe,
            why: "the test shows the loss at src/a.rs:3".to_owned(),
            changed: None,
        }
    }

    fn verdicts() -> Verdicts {
        Verdicts {
            call: call("child-generic", Duty::Position),
            claims: reference(&inventory()),
            shown: Vec::new(),
            items: vec![verdict(Side::Repair)],
            same: Vec::new(),
            back: Vec::new(),
        }
    }

    /// Both voices' last words, which are apart.
    fn apart() -> Vec<Said> {
        let sides = [("child-generic", Side::Repair), ("child-peer", Side::Leave)];
        let said = |(by, side)| Said {
            by: party(by),
            exchange: EXCHANGES,
            verdict: verdict(side),
        };
        sides.map(said).into()
    }

    fn settlement() -> Settlement {
        Settlement {
            calls: Vec::new(),
            place: place(1),
            claims: reference(&inventory()),
            verdicts: vec![reference(&verdicts())],
            contest: None,
            counts: Counts {
                claims: 3,
                defects: 2,
                discussed: 1,
                apart: 1,
                ..Counts::default()
            },
            items: vec![Item {
                id: item_id("1"),
                claims: first_claim(),
                finders: vec![finding("child-generic", 1), finding("child-generic", 2)],
                outcome: repaired(),
                evidence: evidence(),
                said: apart(),
                apart: Some("one voice maintains that it is severe".to_owned()),
                known: None,
            }],
        }
    }

    fn repaired() -> Settled {
        Settled::Repair {
            severity: Severity::Critical,
            condition: Condition {
                failure: "a cut file is taken as empty".to_owned(),
                required: "a cut file is refused by name".to_owned(),
                cases: vec!["cut in the last line".to_owned()],
                proof: "a test that cuts at every byte".to_owned(),
                ways: vec!["refuse it".to_owned(), "ask again".to_owned()],
            },
        }
    }

    fn change(from: char, to: char) -> Change {
        Change {
            pr: PR.to_owned(),
            from: commit(from),
            to: commit(to),
            digest: Digest::of("the change"),
        }
    }

    /// Without its words, what is left names no place in the code either.
    #[test]
    fn what_is_left_without_words_names_no_path() {
        let whole = serde_json::to_string(&left()).expect("JSON");
        assert!(whole.contains("src/a.rs"), "{whole}");
        let silent = left().without_words();
        let told = serde_json::to_string(&silent).expect("JSON");
        assert!(!told.contains("src/a.rs"), "{told}");
        assert!(silent.lacks_words());
        assert_eq!(silent.repairs[0].changes[0].change, change('c', 'd'));
    }

    /// Nor does it name a job, and two of them stay two.
    #[test]
    fn what_is_left_without_words_numbers_its_jobs() {
        let mut whole = left();
        let mut other = whole.repairs[0].clone();
        whole.repairs[0].due.cause = Cause::Job("deploy-one".to_owned());
        other.due.cause = Cause::Job("deploy-two".to_owned());
        whole.repairs.push(other);
        let silent = whole.without_words();
        let text = remainder(&silent).expect("a file").concat();
        assert!(!text.contains("deploy-"), "{text}");
        assert!(
            text.contains("## Unchecked: job 1 kept private\n"),
            "{text}"
        );
        assert!(
            text.contains("## Unchecked: job 2 kept private\n"),
            "{text}"
        );
        assert!(silent.lacks_words());
    }

    /// #9567: whoever checks a repair judges what its own review left, and what doesn't
    /// hold is a harm of the epic.
    #[test]
    fn the_check_of_a_repair_judges_what_its_review_left() {
        let items = carried_from(&left()).expect("items");
        let subject = Subject {
            leaves: Vec::new(),
            paths: std::collections::BTreeMap::new(),
            kept: false,
            only_repairs: false,
            described: std::collections::BTreeMap::new(),
            place: check_place(EPIC, 3),
            revisions: inventory().revisions,
            repairs: vec![Repaired {
                step: "7b".to_owned(),
                prs: vec![PR.to_owned()],
                boundaries: vec!["the format".to_owned()],
                private: false,
            }],
            owed: Vec::new(),
            prs: Vec::new(),
            left: items,
        };
        assert_eq!(subject.check(), Ok(()));
        let repairs = subject.repairs(&[]).expect("repairs");
        assert_eq!(repairs.check(), Ok(()));
        assert_eq!(repairs.due.len(), 4);
        assert_eq!(repairs.due[0].required, "it is refused by name");
        let verdict = |due: &Due| Checks {
            cause: due.cause.clone(),
            done: true,
            why: "the reader takes half".to_owned(),
            cases: Vec::new(),
        };
        let mut verdicts: Vec<Checks> = repairs.due.iter().map(verdict).collect();
        assert_eq!(subject.harms(&verdicts), Ok(Vec::new()));
        verdicts[0].done = false;
        let harms = subject.harms(&verdicts).expect("harms");
        assert_eq!(harms.len(), 1);
        assert_eq!(harms[0].severity, Severity::Critical);
        assert!(harms[0].why.contains("the reader takes half"));
        verdicts.pop();
        assert!(subject.harms(&verdicts).is_err(), "one that nobody judged");

        // Both last words of a split are told to whoever checks its repair, under its grade.
        let mut rest = nothing_left(place(1));
        rest.disagreements = left().disagreements;
        let subject = Subject {
            left: carried_from(&rest).expect("items"),
            ..subject
        };
        let repairs = subject.repairs(&[]).expect("repairs");
        let not_done = |due: &Due| Checks {
            done: false,
            ..verdict(due)
        };
        let verdicts: Vec<Checks> = repairs.due.iter().map(not_done).collect();
        let harms = subject.harms(&verdicts).expect("harms");
        assert_eq!(harms[0].severity, Severity::Critical);
        // What was left after the discussion is settled, and is told apart.
        rest.disagreements[0].outcome = Settled::Left;
        let items = carried_from(&rest).expect("items");
        assert!(items.len() == 1 && items[0].is_leave(), "{items:?}");
    }

    fn left() -> Left {
        Left {
            place: place(1),
            revisions: inventory().revisions,
            repairs: vec![LastRepair {
                due: Due {
                    cause: Cause::Item(item_id("1")),
                    severity: Severity::Critical,
                    failure: "a cut file reads as empty".to_owned(),
                    required: "it is refused by name".to_owned(),
                    cases: Vec::new(),
                    proof: "cut it".to_owned(),
                    evidence: evidence(),
                },
                fix: Fix {
                    commit: commit('d'),
                    change: "it asks for the length".to_owned(),
                    failed: Shown::By(evidence()),
                    cases: vec![evidence()],
                    nearby: Shown::Not {
                        why: "no other reader".to_owned(),
                    },
                    recovery: Shown::Not {
                        why: "it writes nothing".to_owned(),
                    },
                    elsewhere: "no other".to_owned(),
                    no_test: Some("it is a text".to_owned()),
                    left: None,
                },
                reviewed: inventory().revisions,
                changes: vec![Touched {
                    change: change('c', 'd'),
                    paths: vec!["src/a.rs".to_owned()],
                    equivalent: false,
                }],
            }],
            disagreements: vec![Carried {
                item: item_id("1"),
                about: vec!["src/a.rs:3: a cut file".to_owned()],
                outcome: repaired(),
                said: apart(),
                decided_by: "one voice maintains that it is severe".to_owned(),
            }],
            open: vec![Open {
                item: item_id("2"),
                severity: Severity::Critical,
                why: "no repair is possible here".to_owned(),
                changed: Vec::new(),
            }],
            gaps: vec![Gap {
                reviewer: party("child-proposer"),
                assignment: whole(),
                what: Some(Obligation::Interface("review-claims".to_owned())),
                why: "both attempts failed".to_owned(),
            }],
        }
    }

    /// What a review that leaves nothing hands on.
    fn nothing_left(place: Place) -> Left {
        Left {
            place,
            revisions: inventory().revisions,
            repairs: Vec::new(),
            disagreements: Vec::new(),
            open: Vec::new(),
            gaps: Vec::new(),
        }
    }

    fn landing() -> Landing {
        Landing {
            place: place(1),
            claims: vec![reference(&inventory())],
            settlements: vec![reference(&settlement())],
            left: reference(&left()),
            prs: vec![LandingPr {
                pr: PR.to_owned(),
                reviewed: commit('b'),
                lands: commit('d'),
                since: vec![
                    Since {
                        change: change('b', 'c'),
                        by: Accounted::Equivalent { onto: commit('e') },
                    },
                    Since {
                        change: change('c', 'd'),
                        by: Accounted::LastRepair,
                    },
                ],
            }],
        }
    }

    /// Every kind of place that is not `place(1)`.
    fn elsewhere() -> Vec<Place> {
        let mut units = vec![
            Unit::Child {
                step: "8".to_owned(),
            },
            Unit::Epic { cycle: 1 },
        ];
        // Four remedies in turn, more than a search has rounds.
        for check in ["repair", "smaller", "off", "revert"] {
            let check = check.to_owned();
            units.push(Unit::Repairs {
                cycle: 1,
                check: check.clone(),
            });
            units.push(Unit::Resolution {
                check: check.clone(),
            });
            units.push(Unit::Closing { check });
        }
        let mut places: Vec<_> = units
            .into_iter()
            .map(|unit| Place { unit, ..place(1) })
            .collect();
        places.push(place(2));
        places.push(Place {
            subject: "acme/widgets#8".to_owned(),
            ..place(1)
        });
        places
    }

    /// Write and read `record`, and refuse it by name in every way it can be
    /// damaged or one of `others`.
    fn holds<T>(record: &T, others: &[T::Id])
    where
        T: Record + Clone + Debug + PartialEq,
    {
        let text = write(record).expect("text");
        let at = &record.id();
        let name = "record.json";
        assert_eq!(read::<T>(name, None, at), Ok(None), "absent");
        assert_eq!(read::<T>(name, Some(&text), at), Ok(Some(record.clone())));
        assert_eq!(write(record).expect("again"), text, "one text");

        // Only the last newline may go.
        for end in (0..text.len() - 1).filter(|end| text.is_char_boundary(*end)) {
            let cut = read::<T>(name, Some(&text[..end]), at).expect_err("cut");
            assert!(matches!(&cut, Fault::Unreadable { .. }), "{end}: {cut}");
            assert!(cut.to_string().starts_with("record.json "), "{cut}");
        }
        let newer = text.replacen(
            &format!("\"version\": {}", T::VERSION),
            &format!("\"version\": {}", T::VERSION + 1),
            1,
        );
        let fault = read::<T>(name, Some(&newer), at).expect_err("newer");
        assert!(matches!(fault, Fault::Unknown { .. }), "{fault}");
        let kind = text.replacen(T::KIND, "review-other", 1);
        let fault = read::<T>(name, Some(&kind), at).expect_err("kind");
        assert!(matches!(fault, Fault::Foreign { .. }), "{fault}");
        let more = text.replacen("\"body\": {", "\"body\": {\n\"later\": 1,", 1);
        let fault = read::<T>(name, Some(&more), at).expect_err("field");
        assert!(fault.to_string().contains("later"), "{fault}");
        let twice = format!("{text}{text}");
        assert!(read::<T>(name, Some(&twice), at).is_err(), "two records");

        for other in others {
            let fault = read::<T>(name, Some(&text), other).expect_err("foreign");
            assert!(matches!(fault, Fault::Foreign { .. }), "{fault}");
        }
    }

    #[test]
    fn every_record_survives_and_no_damaged_one_is_taken() {
        let own = call("child-generic", Duty::Search);
        let mut calls = vec![
            call("child-proposer", Duty::Search),
            call("child-generic", Duty::Check),
        ];
        let changes: [fn(&mut CallId); 4] = [
            |it| it.assignment = Assignment::new("storage").expect("assignment"),
            |it| it.stands_for = Some(party("child-proposer")),
            |it| it.part = 2,
            |it| it.attempt = 2,
        ];
        for change in changes {
            let mut other = own.clone();
            change(&mut other);
            calls.push(other);
        }
        calls.extend(elsewhere().into_iter().map(|place| CallId {
            place,
            ..own.clone()
        }));
        holds(&own, &calls);

        let own = verdicts().call;
        let mut others = vec![
            call("child-peer", Duty::Position),
            call("child-generic", Duty::Discuss),
        ];
        others.extend(elsewhere().into_iter().map(|place| CallId {
            place,
            ..own.clone()
        }));
        holds(&verdicts(), &others);

        holds(&inventory(), &elsewhere());
        holds(&clean(), &elsewhere());
        let pending = Inventory {
            sorting: Sorting::Pending,
            ..inventory()
        };
        holds(&pending, &elsewhere());
        holds(&settlement(), &elsewhere());
        holds(&left(), &elsewhere());
        holds(&nothing_left(place(1)), &elsewhere());
        holds(&landing(), &elsewhere());
    }

    /// The claim `B001` of each activity is another claim, and a record of each
    /// is read as its own alone.
    #[test]
    fn a_check_after_the_searches_has_a_place_of_its_own() {
        let mut places = elsewhere();
        places.push(place(1));
        for at in &places {
            let record = nothing_left(at.clone());
            let text = write(&record).expect("text");
            for other in &places {
                let found = read::<Left>("left", Some(&text), other);
                assert_eq!(found.is_ok(), at == other, "{at} as {other}");
            }
        }
        let claims: BTreeSet<_> = places
            .iter()
            .map(|at| ClaimRef {
                place: at.clone(),
                claim: claim_id("B001"),
            })
            .collect();
        assert_eq!(claims.len(), places.len());
        let mut late = nothing_left(place(1));
        late.place.unit = Unit::Repairs {
            cycle: 4,
            check: "repair".to_owned(),
        };
        assert!(write(&late).expect_err("cycle").contains("cycle 4"));
        late.place.unit = Unit::Resolution {
            check: String::new(),
        };
        assert!(write(&late).expect_err("name").contains("no check's name"));
    }

    #[test]
    fn a_clean_round_says_who_examined_what() {
        let text = write(&clean()).expect("text");
        let mut other = clean();
        other.coverage[0].result = Examined::No {
            why: "the test is missing".to_owned(),
        };
        assert_ne!(write(&other).expect("text"), text);
        refused(
            clean(),
            |it| it.coverage.push(it.coverage[0].clone()),
            "named twice",
        );
        let nobody = |it: &mut Inventory| it.coverage[0].reviewer = party("epic-data");
        refused(clean(), nobody, "no answered call");
        let bare = |it: &mut Inventory| {
            it.coverage[0].result = Examined::Yes {
                evidence: Vec::new(),
            };
        };
        refused(clean(), bare, "no evidence");
        let blank = |it: &mut Inventory| it.coverage[0].what = Obligation::Interface(String::new());
        refused(clean(), blank, "interface is blank");
        let silent =
            |it: &mut Inventory| it.coverage[0].result = Examined::No { why: String::new() };
        refused(clean(), silent, "reason is blank");
    }

    #[test]
    fn a_record_of_an_epics_review_names_its_cycle() {
        let at = Place {
            unit: Unit::Epic { cycle: 2 },
            ..place(1)
        };
        let text = write(&nothing_left(at.clone())).expect("text");
        let read = read::<Left>("left.json", Some(&text), &at).expect("read");
        assert!(read.expect("there").is_empty());
        assert_eq!(at.to_string(), "cycle 2 of acme/widgets#7, round 1");
        assert!(!left().is_empty());
    }

    #[test]
    fn a_reference_takes_only_the_record_it_was_made_of() {
        let text = write(&inventory()).expect("text");
        let named = RecordRef::of(&inventory(), &text);
        assert_eq!(named.resolve("claims", Some(&text)), Ok(inventory()));
        let other = write(&clean()).expect("text");
        for bad in [None, Some(other.as_str()), Some("")] {
            assert!(
                named.resolve::<Inventory>("claims", bad).is_err(),
                "{bad:?}"
            );
        }
        assert!(named.resolve::<Left>("claims", Some(&text)).is_err());
    }

    #[test]
    fn names_have_one_form() {
        for good in ["owner", "child-generic", "epic-data2"] {
            assert!(Party::new(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "Codex",
            "child--generic",
            "-a",
            "a-",
            "2a",
            "a_b",
            "a b",
        ] {
            assert!(Party::new(bad).is_err(), "{bad}");
        }
        assert!(ClaimId::new("B1000").is_ok());
        for bad in ["B1", "B000", "C001", "B00x", "b001"] {
            assert!(ClaimId::new(bad).is_err(), "{bad}");
        }
        for bad in ["abc", &"A".repeat(40), &"g".repeat(40)] {
            assert!(Commit::new(bad).is_err(), "{bad}");
        }
        assert!(Severity::Critical > Severity::Blocking);
    }

    /// `record` changed by `change` is not written, for a reason naming `why`.
    fn refused<T: Record>(mut record: T, change: impl FnOnce(&mut T), why: &str) {
        change(&mut record);
        let error = write(&record).expect_err(why);
        assert!(error.contains(why), "`{error}` does not say `{why}`");
    }

    fn with_groups(record: &mut Inventory, change: impl FnOnce(&mut Vec<Group>)) {
        if let Sorting::Ended { groups, .. } = &mut record.sorting {
            change(groups);
        }
    }

    #[test]
    fn a_call_has_one_identity() {
        let first = || call("child-generic", Duty::Check);
        refused(first(), |it| it.attempt = 0, "count from 1");
        refused(first(), |it| it.part = 0, "count from 1");
        refused(first(), |it| it.place.round = 4, "round 4");
        refused(first(), |it| it.place.round = 0, "round 0");
        refused(
            first(),
            |it| it.place.subject = " ".to_owned(),
            "no subject",
        );
        let itself = |it: &mut CallId| it.stands_for = Some(party("child-generic"));
        refused(first(), itself, "stands for itself");
        let cycle = |it: &mut CallId| it.place.unit = Unit::Epic { cycle: 4 };
        refused(first(), cycle, "cycle 4");
        let step = |it: &mut CallId| {
            it.place.unit = Unit::Child {
                step: "../x".to_owned(),
            };
        };
        refused(first(), step, "no step's name");
    }

    #[test]
    fn an_inventory_accounts_for_every_claim_once() {
        refused(inventory(), |it| it.revisions.clear(), "no revision");
        refused(inventory(), |it| it.answered.clear(), "no call");
        refused(clean(), |it| it.answered.clear(), "no call");
        let sorts = |it: &mut Inventory| it.answered[0].duty = Duty::Position;
        refused(inventory(), sorts, "is none of");
        let unsorted = |it: &mut Inventory| {
            if let Sorting::Ended { calls, .. } = &mut it.sorting {
                calls.clear();
            }
        };
        refused(inventory(), unsorted, "no call");
        refused(inventory(), |it| it.claims[1].from.clear(), "no finder");
        refused(inventory(), |it| it.claims[1].at.clear(), "place is blank");
        let raised = |it: &mut Inventory| it.claims[1].from = it.claims[0].from.clone();
        refused(inventory(), raised, "a finding is named twice");
        let foreign = |it: &mut Inventory| it.claims[1].from[0].place.round = 2;
        refused(inventory(), foreign, "another round");
        let same = |it: &mut Inventory| it.claims[1].id = claim_id("B001");
        refused(inventory(), same, "a claim is named twice");
        let missing = |it: &mut Inventory| with_groups(it, |groups| drop(groups.pop()));
        refused(inventory(), missing, "exactly the claims");
        let twice = |it: &mut Inventory| {
            with_groups(it, |groups| groups[1].claims.push(claim_id("B001")));
        };
        refused(inventory(), twice, "named twice");
        let hollow = |it: &mut Inventory| {
            with_groups(it, |groups| {
                groups.push(Group {
                    claims: Vec::new(),
                    outcome: Outcome::tested(Side::Leave),
                });
            });
        };
        refused(inventory(), hollow, "holds no claim");
        let silent = |it: &mut Inventory| {
            with_groups(it, |groups| groups[1].outcome.said.clear());
        };
        refused(inventory(), silent, "no voice judged it");
    }

    #[test]
    fn a_verdict_is_of_a_call_and_of_its_rounds_claims() {
        let searches = |it: &mut Verdicts| it.call.duty = Duty::Search;
        refused(verdicts(), searches, "gives no verdict");
        let other = |it: &mut Verdicts| it.claims = reference(&nothing_left(place(1)));
        refused(verdicts(), other, "no inventory");
        let shown = |it: &mut Verdicts| it.shown = vec![reference(&verdicts())];
        refused(verdicts(), shown, "was shown another one");
        let unshown = |it: &mut Verdicts| it.call.duty = Duty::Discuss;
        refused(verdicts(), unshown, "an exchange none");
        let twice = |it: &mut Verdicts| it.items.push(it.items[0].clone());
        refused(verdicts(), twice, "a verdict is named twice");
        refused(verdicts(), |it| it.items[0].why.clear(), "is blank");
        let hollow = |it: &mut Verdicts| it.items[0].changed = Some(" ".to_owned());
        refused(verdicts(), hollow, "changed its side is blank");
    }

    #[test]
    fn a_settled_item_holds_what_its_readers_need() {
        refused(settlement(), |it| it.items[0].finders.clear(), "no finder");
        refused(settlement(), |it| it.items[0].said.clear(), "no verdict");
        refused(
            settlement(),
            |it| it.verdicts.clear(),
            "doesn't name its verdicts",
        );
        let others = |it: &mut Settlement| it.verdicts = vec![it.claims.clone()];
        refused(settlement(), others, "doesn't name its verdicts");
        let round = |it: &mut Settlement| it.claims.place.round = 2;
        refused(settlement(), round, "no inventory of its round");
        let vague = |it: &mut Settlement| {
            if let Settled::Repair { condition, .. } = &mut it.items[0].outcome {
                condition.required = " ".to_owned();
            }
        };
        refused(settlement(), vague, "required result is blank");
        refused(
            settlement(),
            |it| it.items[0].apart = Some(String::new()),
            "reason that decided is blank",
        );
    }

    /// Records of the earlier rule are refused by their number, and never read as these.
    #[test]
    fn a_settlement_of_the_earlier_rule_is_refused() {
        let text = write(&settlement()).expect("text");
        let older = text.replacen("\"version\": 3", "\"version\": 2", 1);
        let fault = read::<Settlement>("settlement.json", Some(&older), &place(1));
        let fault = fault.expect_err("older").to_string();
        assert!(fault.contains("version 2"), "{fault}");
    }

    #[test]
    fn what_is_left_names_each_thing_once() {
        refused(
            left(),
            |it| it.repairs[0].changes.clear(),
            "changed nothing",
        );
        refused(left(), |it| it.revisions.clear(), "no PR");
        let still = |it: &mut Left| it.repairs[0].changes[0].change.to = commit('c');
        refused(left(), still, "to itself");
        let twice = |it: &mut Left| it.repairs.push(it.repairs[0].clone());
        refused(left(), twice, "named twice");
        refused(left(), |it| it.gaps[0].why.clear(), "blank");
        refused(left(), |it| it.open[0].why.clear(), "blank");
    }

    #[test]
    fn a_landing_accounts_for_every_change_since_the_review() {
        let unknown = |it: &mut Landing| drop(it.prs[0].since.pop());
        refused(landing(), unknown, "nothing accounts for");
        let jump = |it: &mut Landing| drop(it.prs[0].since.remove(0));
        refused(landing(), jump, "does not follow");
        let round = |it: &mut Landing| it.prs[0].since[0].by = Accounted::Checked { round: 2 };
        refused(landing(), round, "no round 2");
        refused(landing(), |it| it.claims.clear(), "not named");
        refused(landing(), |it| it.prs.clear(), "no PR");
        let left = |it: &mut Landing| it.left = it.claims[0].clone();
        refused(landing(), left, "last round left");
        let other = |it: &mut Landing| {
            it.settlements[0].place.unit = Unit::Epic { cycle: 1 };
        };
        refused(landing(), other, "another review");

        let mut unchanged = landing();
        unchanged.prs[0].lands = commit('b');
        unchanged.prs[0].since.clear();
        holds(&unchanged, &elsewhere());
    }

    /// B017 of #10523: an item is named by its step or check.
    #[test]
    fn an_items_name_is_no_secret() {
        let mut one = settlement();
        one.items[0].id = item_id("flask-admin-dashboard-service-1");
        assert_eq!(public(&one), Ok(one));
    }
}
