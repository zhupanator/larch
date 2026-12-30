use super::{
    call::{CallId, Duty},
    claims::{Claim, Group, Inventory, Outcome, Sorting},
    landing::{Accounted, Landing, LandingPr, Since},
    left::{Carried, Cause, Change, Gap, LastRepair, Left, Open},
    position::{Position, Positions, View},
    record::{Fault, Record, RecordRef, read, write},
    settled::{Condition, Disagreement, Item, Settled, Settlement, Wording},
    subject::{
        Assignment, ClaimId, ClaimRef, Commit, Digest, Evidence, EvidenceKind, FindingRef, ItemId,
        Party, Place, Revision, Severity, Unit,
    },
};
use crate::implement_epic::sorting::Decision;
use std::fmt::Debug;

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
        claims: vec![
            claim("B001", vec![finding("child-generic", 1)]),
            claim("B002", vec![finding("child-proposer", 1)]),
            claim("B003", vec![finding("child-generic", 2)]),
        ],
        sorting: Sorting::Ended {
            calls: vec![call("child-judge", Duty::Sort)],
            groups: vec![
                Group {
                    claims: vec![claim_id("B001"), claim_id("B003")],
                    outcome: Outcome::Decided {
                        decision: Decision::KeepHarm,
                        fact: "src/a.rs:3 drops the tail".to_owned(),
                    },
                },
                Group {
                    claims: vec![claim_id("B002")],
                    outcome: Outcome::Unfiltered,
                },
            ],
            maybe_same: vec![(claim_id("B001"), claim_id("B002"))],
        },
    }
}

/// An inventory of a round that found nothing.
fn clean() -> Inventory {
    Inventory {
        claims: Vec::new(),
        sorting: Sorting::Ended {
            calls: Vec::new(),
            groups: Vec::new(),
            maybe_same: Vec::new(),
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

fn repair_view() -> View {
    View::Repair {
        severity: Severity::Blocking,
        condition: "a cut file is refused by name".to_owned(),
    }
}

fn positions() -> Positions {
    Positions {
        place: place(1),
        exchange: 1,
        by: party("child-generic"),
        stands_for: None,
        claims: reference(&inventory()),
        items: vec![Position {
            item: item_id("1"),
            claims: first_claim(),
            regrouped: None,
            view: repair_view(),
            evidence: evidence(),
        }],
    }
}

fn apart() -> Disagreement {
    Disagreement {
        views: vec![
            (party("owner"), View::NoDefect),
            (party("child-generic"), repair_view()),
        ],
        decided_by: "the test shows the loss".to_owned(),
    }
}

fn settlement() -> Settlement {
    Settlement {
        place: place(1),
        claims: reference(&inventory()),
        positions: vec![reference(&positions())],
        items: vec![Item {
            id: item_id("1"),
            claims: first_claim(),
            finders: vec![finding("child-generic", 1), finding("child-generic", 2)],
            outcome: Settled::Repair {
                severity: Severity::Critical,
                condition: Box::new(Condition {
                    failure: "a cut file is taken as empty".to_owned(),
                    required: Wording::Position {
                        record: reference(&positions()),
                        item: item_id("1"),
                    },
                    cases: vec!["cut in the last line".to_owned()],
                    proof: "a test that cuts at every byte".to_owned(),
                }),
            },
            evidence: evidence(),
            disagreement: Some(apart()),
        }],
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

fn left() -> Left {
    Left {
        place: place(1),
        repairs: vec![LastRepair {
            cause: Cause::Item(item_id("1")),
            change: change('c', 'd'),
            evidence: evidence(),
        }],
        disagreements: vec![Carried {
            item: item_id("1"),
            disagreement: apart(),
        }],
        open: vec![Open {
            item: item_id("2"),
            severity: Severity::Critical,
            why: "no repair is possible here".to_owned(),
        }],
        gaps: vec![Gap {
            reviewer: party("child-proposer"),
            assignment: whole(),
            why: "both attempts failed".to_owned(),
        }],
    }
}

/// What a review that leaves nothing hands on.
const fn nothing_left(place: Place) -> Left {
    Left {
        place,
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

/// Write and read `record`, and refuse it by name in every way it can be
/// another's or damaged.
fn holds<T: Record + Clone + Debug + PartialEq>(record: &T) {
    let text = write(record).expect("text");
    let at = record.place();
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

    let elsewhere = [
        Place {
            subject: "acme/widgets#8".to_owned(),
            ..at.clone()
        },
        Place {
            unit: Unit::Epic { cycle: 1 },
            ..at.clone()
        },
        place(2),
    ];
    for other in elsewhere {
        let fault = read::<T>(name, Some(&text), &other).expect_err("foreign");
        assert!(matches!(fault, Fault::Foreign { .. }), "{fault}");
    }
}

#[test]
fn every_record_survives_and_no_damaged_one_is_taken() {
    holds(&call("child-generic", Duty::Search));
    holds(&inventory());
    holds(&clean());
    holds(&Inventory {
        sorting: Sorting::Pending,
        ..inventory()
    });
    holds(&positions());
    holds(&settlement());
    holds(&left());
    holds(&nothing_left(place(1)));
    holds(&landing());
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

#[test]
fn every_decision_of_a_judge_keeps_its_words() {
    for decision in Decision::ALL {
        let mut record = inventory();
        if let Sorting::Ended { groups, .. } = &mut record.sorting {
            groups[1].outcome = Outcome::Decided {
                decision,
                fact: "a fact".to_owned(),
            };
        }
        let text = write(&record).expect("text");
        assert_eq!(read("claims", Some(&text), &place(1)), Ok(Some(record)));
        let bad = text.replace("KEEP harm", "KEEP false");
        assert!(read::<Inventory>("claims", Some(&bad), &place(1)).is_err());
    }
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
    let sorts = |it: &mut Inventory| it.answered[0].duty = Duty::Sort;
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
                outcome: Outcome::Unfiltered,
            });
        });
    };
    refused(inventory(), hollow, "holds no claim");
    let pair = |it: &mut Inventory| {
        if let Sorting::Ended { maybe_same, .. } = &mut it.sorting {
            maybe_same[0].1 = claim_id("B003");
        }
    };
    refused(inventory(), pair, "no two groups");
}

#[test]
fn a_position_names_its_claims_and_evidence() {
    refused(positions(), |it| it.exchange = 3, "no exchange 3");
    refused(
        positions(),
        |it| it.items[0].evidence.clear(),
        "no evidence",
    );
    refused(positions(), |it| it.items[0].claims.clear(), "no claim");
    let blank = |it: &mut Positions| it.items[0].evidence[0].shows.clear();
    refused(positions(), blank, "blank");
    let twice = |it: &mut Positions| it.items.push(it.items[0].clone());
    refused(positions(), twice, "an item is named twice");
    let other = |it: &mut Positions| it.claims = reference(&nothing_left(place(1)));
    refused(positions(), other, "no inventory");
    let itself = |it: &mut Positions| it.stands_for = Some(it.by.clone());
    refused(positions(), itself, "stands for itself");
}

#[test]
fn a_settled_item_holds_what_its_readers_need() {
    refused(settlement(), |it| it.items[0].finders.clear(), "no finder");
    refused(
        settlement(),
        |it| it.items[0].evidence.clear(),
        "no evidence",
    );
    refused(
        settlement(),
        |it| it.positions.clear(),
        "without a position",
    );
    let round = |it: &mut Settlement| it.positions[0].place.round = 2;
    refused(settlement(), round, "another round");
    let alone = |it: &mut Settlement| {
        it.items[0].disagreement = Some(Disagreement {
            views: vec![(party("owner"), View::NoDefect)],
            decided_by: "x".to_owned(),
        });
    };
    refused(settlement(), alone, "no disagreement");
    let vague = |it: &mut Settlement| {
        if let Settled::Repair { condition, .. } = &mut it.items[0].outcome {
            condition.required = Wording::Text(" ".to_owned());
        }
    };
    refused(settlement(), vague, "required result is blank");
}

#[test]
fn what_is_left_names_each_thing_once() {
    refused(left(), |it| it.repairs[0].evidence.clear(), "no evidence");
    let still = |it: &mut Left| it.repairs[0].change.to = commit('c');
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
    holds(&unchanged);
}
