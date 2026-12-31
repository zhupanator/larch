#[cfg(test)]
pub mod review_engine_rounds_tests {
    use super::super::{
        call::{CallId, Duty},
        checked::{Checked, Raised, Verdict},
        claims::{Group, Inventory, Outcome, Sorting},
        left::{Cause, Change, Gap, Left, Touched},
        position::{Condition, Position, Positions, Required, View, Wording},
        record::{Fault, Record, RecordRef, read, write},
        remainder::{any, file_name, in_form, is_of, read_parts, read_remainder, remainder},
        repairs::{Due, Push, Repairs, answered},
        rounds::{History, Next, Round},
        settled::{Disagreement, Item, Settled, Settlement, Stand},
        subject::{
            Assignment, ClaimRef, Commit, Digest, Evidence, EvidenceKind, FindingRef, ItemId,
            Party, Place, Revision, Severity, Unit,
        },
    };
    use crate::review_engine::decision::Decision;

    use std::fmt::Write as _;

    const PR: &str = "acme/widgets#12";

    pub fn commit(digit: char) -> Commit {
        Commit::new(&digit.to_string().repeat(40)).expect("commit")
    }

    fn party(id: &str) -> Party {
        Party::new(id).expect("party")
    }

    pub fn place(round: u8) -> Place {
        Place {
            subject: "acme/widgets#7".to_owned(),
            unit: Unit::Child {
                step: "7b".to_owned(),
            },
            round,
        }
    }

    pub fn at(head: char) -> Vec<Revision> {
        vec![Revision {
            of: PR.to_owned(),
            base: commit('0'),
            head: commit(head),
        }]
    }

    fn call(round: u8, duty: Duty, reviewer: &str) -> CallId {
        CallId {
            place: place(round),
            reviewer: party(reviewer),
            stands_for: None,
            assignment: Assignment::new("whole").expect("assignment"),
            duty,
            part: 1,
            attempt: 1,
        }
    }

    fn name<T: Record>(record: &T) -> RecordRef {
        RecordRef::of(record, &write(record).expect("written"))
    }

    fn condition() -> Condition {
        Condition {
            failure: "a cut file reads as empty".to_owned(),
            required: Required::Text("it is refused by name".to_owned()),
            cases: Vec::new(),
            proof: "cut it at every byte".to_owned(),
            contract: None,
        }
    }

    fn stand(by: &str, view: View) -> Stand {
        Stand {
            by: party(by),
            view,
            evidence: evidence(),
            refutations: Vec::new(),
            against: Vec::new(),
            changed: None,
            same: Vec::new(),
        }
    }

    fn evidence() -> Vec<Evidence> {
        vec![Evidence {
            kind: EvidenceKind::Test,
            reference: "cut_file".to_owned(),
            shows: "the tail is gone".to_owned(),
        }]
    }

    /// A child's review by its records, as the parts of the review write them.
    #[derive(Clone, Default)]
    pub struct Child {
        pub rounds: Vec<Round>,
        pub positions: Vec<Positions>,
    }

    /// What the judge makes of a claim.
    pub const KEEP: Decision = Decision::KeepHarm;

    impl Child {
        fn claims(&self) -> Vec<Inventory> {
            let rounds = self.rounds.iter();
            rounds.filter_map(|round| round.claims.clone()).collect()
        }

        pub fn last(&mut self) -> &mut Round {
            self.rounds.last_mut().expect("a round")
        }

        pub fn history<T>(&self, of: impl FnOnce(&History<'_>) -> T) -> T {
            let place = place(1);
            let positions = |record: &RecordRef| {
                let own = self.positions.iter().find(|it| name(*it) == *record);
                own.cloned().ok_or_else(|| Fault::Unreadable {
                    name: "positions".to_owned(),
                    why: "gone".to_owned(),
                })
            };
            of(&History {
                place: &place,
                rounds: &self.rounds,
                positions: &positions,
            })
        }

        pub fn next(&self) -> Result<Next, String> {
            self.next_with(&[])
        }

        fn next_with(&self, outside: &[Due]) -> Result<Next, String> {
            self.history(|history| history.next(outside))
        }

        fn number(&self) -> u8 {
            u8::try_from(self.rounds.len()).expect("few rounds")
        }

        /// The first round at `head`, `count` claims raised by both reviewers.
        pub fn searched(head: char, count: usize) -> Self {
            let raised = raised(1, count);
            let mut claims = checked(1, &repairs(1, head, &[due(job("x"))]), head, raised)
                .inventory(&[])
                .expect("claims");
            claims.answered = ["child-generic", "child-proposer"]
                .map(|by| call(1, Duty::Search, by))
                .to_vec();
            for (number, claim) in (1..).zip(&mut claims.claims) {
                claim.from = vec![FindingRef {
                    place: place(1),
                    finder: party("child-proposer"),
                    assignment: Assignment::new("whole").expect("assignment"),
                    number,
                    record: Digest::of("findings"),
                }];
            }
            Self {
                rounds: vec![Round {
                    claims: Some(claims),
                    ..Round::default()
                }],
                positions: Vec::new(),
            }
        }

        /// The judge's `decisions`, one for each claim.
        pub fn sorted(&mut self, decisions: &[Decision]) {
            let round = self.number();
            let claims = self.last().claims.as_mut().expect("claims");
            assert_eq!(claims.claims.len(), decisions.len());
            let groups = claims.claims.iter().zip(decisions);
            claims.sorting = Sorting::Ended {
                calls: vec![call(round, Duty::Sort, "child-judge")],
                groups: groups
                    .map(|(claim, decision)| Group {
                        claims: vec![claim.id.clone()],
                        outcome: Outcome::Decided {
                            decision: *decision,
                            fact: "it does".to_owned(),
                        },
                    })
                    .collect(),
                maybe_same: Vec::new(),
                same: Vec::new(),
            };
        }

        /// Settle every kept claim with `outcome`, the negotiators apart when
        /// `disputed`.
        pub fn settled(&mut self, repair: bool, disputed: bool) {
            let round = self.number();
            let claims = self.last().claims.clone().expect("claims");
            let Sorting::Ended { groups, .. } = &claims.sorting else {
                panic!("unsorted");
            };
            let kept: Vec<_> = (groups.iter().zip(&claims.claims))
                .filter(|(group, _)| {
                    matches!(&group.outcome, Outcome::Decided { decision, .. } if *decision == KEEP)
                })
                .map(|(_, claim)| claim)
                .collect();
            let id = |claim: &super::super::claims::Claim| {
                ItemId::new(&format!("R{round}-{}", claim.id)).expect("item id")
            };
            let of = |claim: &super::super::claims::Claim| {
                vec![ClaimRef {
                    place: place(round),
                    claim: claim.id.clone(),
                }]
            };
            let condition = condition();
            let positions = Positions {
                place: place(round),
                exchange: 1,
                by: party("child-generic"),
                calls: Vec::new(),
                stands_for: None,
                claims: name(&claims),
                shown: Vec::new(),
                items: (kept.iter())
                    .map(|claim| Position {
                        item: id(claim),
                        claims: of(claim),
                        regrouped: None,
                        view: View::Repair {
                            severity: Severity::Blocking,
                            condition: Wording::Text(Box::new(condition.clone())),
                        },
                        repairs: Vec::new(),
                        evidence: evidence(),
                        refutations: Vec::new(),
                        against: Vec::new(),
                        changed: None,
                        same: Vec::new(),
                        known: None,
                    })
                    .collect(),
            };
            let items = kept.iter().map(|claim| {
                let words = Wording::Position {
                    record: name(&positions),
                    item: id(claim),
                };
                Item {
                    id: id(claim),
                    claims: of(claim),
                    finders: claim.from.clone(),
                    outcome: if repair {
                        Settled::Repair {
                            severity: Severity::Blocking,
                            condition: words.clone(),
                            choice: None,
                        }
                    } else {
                        Settled::Refuted
                    },
                    evidence: evidence(),
                    unfiltered: false,
                    beside: Vec::new(),
                    disagreement: disputed.then(|| Disagreement {
                        views: vec![
                            stand("owner", View::NoDefect),
                            stand(
                                "child-generic",
                                View::Repair {
                                    severity: Severity::Blocking,
                                    condition: words,
                                },
                            ),
                        ],
                        decided_by: "the test\n## Record\n\nshows it".to_owned(),
                        refuted_by: Vec::new(),
                    }),
                    known: None,
                }
            });
            self.last().settlement = Some(Settlement {
                place: place(round),
                claims: name(&claims),
                positions: vec![name(&positions)],
                choices: None,
                items: items.collect(),
            });
            self.positions.push(positions);
        }

        /// Repair what is due, `outside` too, in a push to `head`.
        pub fn repaired(&mut self, head: char, outside: &[Due]) {
            let Ok(Next::Repair { round, due }) = self.next_with(outside) else {
                panic!("nothing to repair: {:?}", self.next_with(outside));
            };
            self.push(repairs(round, head, &due), false);
        }

        /// Keep `repairs` with what their push changed since the one before.
        pub fn push(&mut self, repairs: Repairs, equivalent: bool) {
            let before = self.history(|history| history.revisions().map(<[Revision]>::to_vec));
            let pairs = before.expect("revisions").into_iter();
            let changes = (pairs.zip(&repairs.revisions))
                .filter_map(|(from, to)| touched(&from, to))
                .map(|change| Touched {
                    equivalent,
                    paths: if equivalent { Vec::new() } else { change.paths },
                    ..change
                })
                .collect();
            self.last().repairs.push(Push { repairs, changes });
        }

        /// The check of the last repairs, which are `done` or not, with `new`
        /// claims.
        pub fn checked(&mut self, done: bool, new: usize) {
            self.checked_with(done, raised(self.number() + 1, new));
        }

        fn checked_with(&mut self, done: bool, raised: Vec<Raised>) {
            let repairs = self.last().repairs.last().expect("repairs");
            let repairs = repairs.repairs.clone();
            let round = self.number() + 1;
            let head = repairs.revisions[0].head.as_str().chars().next();
            let mut check = checked(round, &repairs, head.expect("head"), raised);
            for verdict in &mut check.verdicts {
                verdict.done = done;
            }
            let before = self.claims();
            self.rounds.push(Round {
                claims: Some(check.inventory(&before).expect("claims")),
                checked: Some(check),
                ..Round::default()
            });
        }

        #[expect(
            clippy::redundant_closure_for_method_calls,
            reason = "the method alone is not general over the lifetime of the history"
        )]
        pub fn left(&self) -> Result<Left, String> {
            self.history(|history| history.left())
        }
    }

    pub fn touched(from: &Revision, to: &Revision) -> Option<Touched> {
        (from.head != to.head).then(|| Touched {
            change: Change {
                pr: to.of.clone(),
                from: from.head.clone(),
                to: to.head.clone(),
                digest: Digest::of("the change"),
            },
            paths: vec!["src/a.rs".to_owned()],
            equivalent: false,
        })
    }

    /// Claims at `count` places that no other round's claims have.
    fn raised(round: u8, count: usize) -> Vec<Raised> {
        let at = |line: usize| Raised {
            title: "a cut file".to_owned(),
            at: format!("src/{round}.rs:{line}"),
            text: "it reads as empty".to_owned(),
            older: None,
        };
        (1..=count).map(at).collect()
    }

    pub fn job(name: &str) -> Cause {
        Cause::Job(name.to_owned())
    }

    pub fn due(cause: Cause) -> Due {
        Due {
            cause,
            severity: Severity::Blocking,
            failure: "it fails".to_owned(),
            required: "it passes".to_owned(),
            cases: Vec::new(),
            proof: "it runs".to_owned(),
            evidence: Vec::new(),
        }
    }

    pub fn repairs(round: u8, head: char, due: &[Due]) -> Repairs {
        let mut text = String::new();
        for due in due {
            let _ = write!(
                text,
                "## {}. fixed in {}\nchange: it asks for the length\nfailed: run crash: it fails\ncase 1: test cut_file: refused\nnearby: none: no other reader\nrecovery: none: it writes nothing\nelsewhere: no other\n",
                due.cause,
                commit(head)
            );
        }
        answered((&place(round), &at(head)), due, &text, &|_| true).expect("answers")
    }

    fn checked(round: u8, repairs: &Repairs, head: char, raised: Vec<Raised>) -> Checked {
        Checked {
            call: call(round, Duty::Check, "child-generic"),
            repairs: name(repairs),
            revisions: at(head),
            verdicts: (repairs.due.iter())
                .map(|due| Verdict {
                    cause: due.cause.clone(),
                    done: true,
                    why: "the test shows it".to_owned(),
                })
                .collect(),
            raised,
        }
    }

    const fn agreed(round: u8) -> Next {
        Next::Agree { round }
    }

    /// Acceptance 1 and 3: the records alone give every next operation.
    #[test]
    fn a_review_ends_after_one_two_or_three_rounds() {
        assert_eq!(Child::default().next(), Ok(Next::Search));
        // One: what is filed or discarded is nothing to repair.
        let mut child = Child::searched('a', 2);
        assert_eq!(child.next(), Ok(Next::Sort { round: 1 }));
        child.sorted(&[Decision::FileOlder, Decision::DiscardMinor]);
        assert_eq!(child.next(), Ok(agreed(1)));
        assert!(child.left().expect("left").is_empty());

        // Two: the repair is done.
        let mut child = Child::searched('a', 1);
        child.sorted(&[KEEP]);
        assert_eq!(child.next(), Ok(Next::Settle { round: 1 }));
        child.settled(true, false);
        child.repaired('b', &[]);
        assert_eq!(child.next(), Ok(Next::Check { round: 2 }));
        let mut ended = child.clone();
        ended.checked(true, 0);
        assert_eq!(ended.next(), Ok(agreed(2)));
        assert!(ended.left().expect("left").is_empty());

        // Three: it is not done, and goes on without the judge, under its own
        // condition, beside a new claim.
        child.checked(false, 1);
        assert_eq!(child.next(), Ok(Next::Sort { round: 2 }));
        child.sorted(&[KEEP]);
        child.settled(true, true);
        let Ok(Next::Repair { round: 2, due }) = child.next() else {
            panic!("{:?}", child.next());
        };
        let names: Vec<String> = due.iter().map(|due| due.cause.to_string()).collect();
        assert_eq!(names, ["R1-B001", "R2-B001"]);
        child.repaired('c', &[]);
        assert_eq!(child.next(), Ok(Next::Check { round: 3 }));
        child.checked(true, 1);
        child.sorted(&[KEEP]);
        child.settled(true, false);
        child.left().expect_err("it goes on");
        child.repaired('d', &[]);
        assert_eq!(child.next(), Ok(agreed(3)));
        let left = child.left().expect("left");
        assert_eq!(left.place, place(3));
        let [last] = &left.repairs[..] else {
            panic!("{left:?}");
        };
        assert_eq!(last.due.cause.to_string(), "R3-B001");
        assert_eq!(last.due.required, "it is refused by name");
        let change = &last.changes[0].change;
        assert_eq!((&change.from, &change.to), (&commit('c'), &commit('d')));
        assert_eq!(left.disagreements.len(), 1);
        assert_eq!(left.disagreements[0].item.as_str(), "R2-B001");
    }

    /// Acceptance 2 and 6: what opens a round, and what doesn't count as one.
    #[test]
    fn only_a_repair_opens_the_next_round_and_none_a_fourth() {
        let mut child = Child::searched('a', 1);
        child.sorted(&[KEEP]);
        child.settled(true, false);
        // A red job met while the round is open goes with its findings.
        let red = [due(job("CI/test"))];
        child.repaired('b', &red);
        assert_eq!(child.last().repairs[0].repairs.due.len(), 2);
        assert_eq!(child.next_with(&red), Ok(Next::Check { round: 2 }));
        child.checked(true, 2);
        child.sorted(&[Decision::FileOlder, Decision::DiscardFalse]);
        assert_eq!(child.next(), Ok(agreed(2)));

        // Refuted by the negotiators: no repair, no round.
        let mut refuted = Child::searched('a', 1);
        refuted.sorted(&[KEEP]);
        refuted.settled(false, false);
        assert_eq!(refuted.next(), Ok(agreed(1)));

        // A job that is left opens none, and one that is repaired does. So does
        // a conflict.
        let mut left = child.clone();
        let text = "## job CI/test. left: infrastructure: the runner was lost\n";
        let answer = answered((&place(2), &at('b')), &red, text, &|_| true).expect("left");
        left.push(answer, false);
        assert_eq!(left.next(), Ok(agreed(2)));
        for cause in [job("CI/test"), Cause::Conflict(commit('e'))] {
            let mut third = child.clone();
            third.repaired('c', &[due(cause.clone())]);
            assert_eq!(third.next(), Ok(Next::Check { round: 3 }), "{cause}");
            third.checked(false, 0);
            third.repaired('d', &[]);
            assert_eq!(third.next(), Ok(agreed(3)));
            // Red once more after the last round: repaired, and unchecked.
            third.repaired('e', &red);
            assert_eq!(third.next(), Ok(agreed(3)));
            let left = third.left().expect("left");
            let from: Vec<&Commit> = left
                .repairs
                .iter()
                .map(|it| &it.changes[0].change.from)
                .collect();
            assert_eq!(from, [&commit('c'), &commit('d')]);
            // Both name what was read last, not each other.
            for repair in &left.repairs {
                assert_eq!(repair.reviewed, at('c'));
            }
            // There is no fourth, whoever writes one.
            for duty in [Duty::Check, Duty::Position, Duty::Sort] {
                let more = call(4, duty, "child-generic");
                third
                    .next()
                    .expect("agreed")
                    .admit(&more)
                    .expect_err("a fourth round");
            }
            third.rounds.push(Round::default());
            third.next().expect_err("a fourth round");
        }
    }

    /// The substitute's word counts only where it stands for the reviewer that
    /// is out.
    #[test]
    fn a_substitute_checks_only_as_a_stand_in() {
        let mut child = Child::searched('a', 0);
        child.repaired('b', &[due(job("CI/test"))]);
        child.checked(true, 0);
        assert_eq!(child.next(), Ok(agreed(2)));
        let mut by = |stands_for: Option<Party>| {
            let before = child.claims();
            let last = child.last();
            let checked = last.checked.as_mut().expect("check");
            checked.call.reviewer = party("child-generic-substitute");
            checked.call.stands_for = stands_for;
            last.claims = Some(checked.inventory(&before[..1]).expect("claims"));
            child.next()
        };
        by(None).expect_err("nobody is out");
        assert_eq!(by(Some(party("child-generic"))), Ok(agreed(2)));
    }

    /// The calls of the operation that is due, and no other.
    #[test]
    fn a_call_is_admitted_only_where_it_is_due() {
        let duties = [
            Duty::Search,
            Duty::Sort,
            Duty::Join,
            Duty::Position,
            Duty::Discuss,
            Duty::Check,
        ];
        for (next, round, own) in [
            (Next::Search, 1, &[Duty::Search][..]),
            (Next::Check { round: 3 }, 3, &[Duty::Check]),
            (Next::Sort { round: 2 }, 2, &[Duty::Sort, Duty::Join]),
            (
                Next::Settle { round: 3 },
                3,
                &[Duty::Position, Duty::Discuss],
            ),
            (Next::Agree { round: 2 }, 2, &[]),
        ] {
            for duty in duties {
                let admitted = next.admit(&call(round, duty, "child-generic"));
                assert_eq!(admitted.is_ok(), own.contains(&duty), "{next:?} {duty:?}");
                let other = next.admit(&call(round % 3 + 1, duty, "child-generic"));
                other.expect_err("another round");
            }
        }
    }

    /// A check that finds a repair done and the same defect again.
    #[test]
    fn a_defect_that_comes_back_is_due_as_it_was_settled() {
        let mut child = Child::searched('a', 1);
        child.sorted(&[KEEP]);
        child.settled(true, false);
        child.repaired('b', &[]);
        let mut discarded = child.clone();
        for done in [true, false] {
            let mut child = child.clone();
            child.checked_with(done, raised(1, 1));
            let Ok(Next::Repair { round: 2, due }) = child.next() else {
                panic!("{:?}", child.next());
            };
            assert_eq!(due.len(), 1, "once, done or not");
            assert_eq!(due[0], child.rounds[0].repairs[0].repairs.due[0]);
            child.repaired('c', &[]);
            assert_eq!(child.next(), Ok(Next::Check { round: 3 }));
        }
        // What the negotiators refuted stays refuted.
        discarded.rounds[0].repairs.clear();
        discarded.positions.clear();
        discarded.settled(false, false);
        discarded.repaired('b', &[due(job("CI/test"))]);
        discarded.checked_with(true, raised(1, 1));
        assert_eq!(discarded.next(), Ok(agreed(2)));
    }

    /// What isn't done and red as well is asked for once, as it was settled.
    #[test]
    fn a_job_that_stays_red_is_due_once() {
        let red = due(job("CI/test"));
        let mut child = Child::searched('a', 0);
        child.repaired('b', std::slice::from_ref(&red));
        child.checked(false, 0);
        let again = Due {
            failure: "it fails otherwise".to_owned(),
            ..red.clone()
        };
        let other = due(job("CI/lint"));
        let next = child.next_with(&[again, other.clone()]);
        let asked = vec![red, other];
        assert_eq!(
            next,
            Ok(Next::Repair {
                round: 2,
                due: asked
            })
        );
    }

    /// The judge's one claim may be two items.
    #[test]
    fn every_part_of_a_split_claim_comes_back() {
        let mut child = Child::searched('a', 1);
        child.sorted(&[KEEP]);
        child.settled(true, false);
        let settlement = child.last().settlement.as_mut().expect("settlement");
        let mut refuted = settlement.items[0].clone();
        refuted.id = ItemId::new("R1-B001a").expect("item id");
        refuted.outcome = Settled::Refuted;
        let mut second = settlement.items[0].clone();
        second.id = ItemId::new("R1-B001b").expect("item id");
        settlement.items.insert(0, refuted);
        settlement.items.push(second);
        child.repaired('b', &[]);
        for done in [true, false] {
            let mut child = child.clone();
            child.checked_with(done, raised(1, 1));
            let Ok(Next::Repair { round: 2, due }) = child.next() else {
                panic!("{:?}", child.next());
            };
            let names: Vec<String> = due.iter().map(|due| due.cause.to_string()).collect();
            assert_eq!(names, ["R1-B001", "R1-B001b"], "{done}");
        }
    }

    /// Contract 11 and 12: a push opens a round by what it changed.
    #[test]
    fn a_push_counts_for_what_it_changed() {
        let red = [due(job("CI/test"))];
        let text = "## job CI/test. left: unrepaired: nobody knows why\n";
        let answer = |head| answered((&place(1), &at(head)), &red, text, &|_| true);
        let start = Child::searched('a', 0);
        for (head, equivalent, stands) in
            [('a', false, true), ('b', true, true), ('b', false, false)]
        {
            let mut child = start.clone();
            child.push(answer(head).expect("left"), equivalent);
            assert_eq!(child.next().is_ok(), stands, "{head} {equivalent}");
        }

        // Nor may a record say both.
        let mut both = start.clone();
        both.push(answer('b').expect("left"), true);
        both.last().repairs[0].changes[0].paths = vec!["src/a.rs".to_owned()];
        both.next().expect_err("the same, and changed");

        // A repair that leaves the PR's change as it was keeps the review.
        let mut child = start.clone();
        let conflict = [due(Cause::Conflict(commit('e')))];
        child.push(repairs(1, 'b', &conflict), true);
        assert_eq!(child.next(), Ok(agreed(1)));
        let left = child.left().expect("left");
        assert!(left.is_empty());
        assert_eq!(left.revisions, at('b'));

        // A repair that nothing was pushed for, and one that failed before.
        let mut still = start;
        still.push(repairs(1, 'a', &red), false);
        still.next().expect_err("no push");
        let mut twice = Child::searched('a', 0);
        for head in ['b', 'c'] {
            twice.repaired(head, &red);
            twice.checked(true, 0);
        }
        twice.repaired('d', &red);
        let mut again = repairs(3, 'd', &red);
        again.revisions = at('e');
        twice.push(again, false);
        twice.next().expect_err("the commit that failed");
    }

    type Break = fn(&mut Child);

    /// Records that don't follow from each other decide nothing.
    #[test]
    fn a_broken_history_is_refused() {
        let mut good = Child::searched('a', 1);
        good.sorted(&[KEEP]);
        good.settled(true, false);
        good.repaired('b', &[]);
        good.checked(false, 0);
        good.repaired('c', &[]);
        good.next().expect("whole");
        let broken: [(&str, Break); 9] = [
            ("another round's claims", |child| {
                child.rounds[0].claims.as_mut().expect("claims").place.round = 2;
            }),
            ("claims changed after the settlement", |child| {
                child.rounds[0].claims.as_mut().expect("claims").claims[0].title = "x".to_owned();
            }),
            ("a check of other repairs", |child| {
                let checked = child.rounds[1].checked.as_mut().expect("check");
                checked.repairs.digest = Digest::of("others");
            }),
            ("a check by one without the right", |child| {
                let checked = child.rounds[1].checked.as_mut().expect("check");
                checked.call.reviewer = party("child-proposer");
            }),
            ("a repair that leaves out what isn't done", |child| {
                let repairs = repairs(2, 'c', &[due(job("x"))]);
                child.rounds[1].repairs.clear();
                child.push(repairs, false);
            }),
            ("a round without a repair before it", |child| {
                child.rounds[0].repairs.clear();
            }),
            ("a repair before the settlement", |child| {
                child.rounds[0].settlement = None;
            }),
            ("two repairs without a check", |child| {
                let more = repairs(2, 'd', &[due(job("x"))]);
                child.push(more, false);
            }),
            ("no positions for a condition", |child| {
                child.positions.clear();
            }),
        ];
        for (what, breaks) in broken {
            let mut child = good.clone();
            breaks(&mut child);
            assert!(child.next().is_err(), "{what}: {:?}", child.next());
        }
        let mut alone = Child::searched('a', 0);
        let claims = alone.last().claims.as_mut().expect("claims");
        claims.answered.remove(0);
        alone.next().expect_err("the proposer alone is no review");
    }

    /// Behavior 5: the file says all of it, and nothing changed is taken.
    #[test]
    fn a_remainder_reads_back_whole_or_not_at_all() {
        let mut child = Child::searched('a', 1);
        child.sorted(&[KEEP]);
        child.settled(true, true);
        child.repaired('b', &[]);
        child.checked(false, 0);
        child.repaired('c', &[]);
        child.checked(false, 0);
        child.repaired('d', &[]);
        child.rounds[0].gaps = vec![gap("whole", "both attempts failed")];
        let left = child.left().expect("left");
        let text = whole(&left);
        for told in [
            "No one reviewed this repair.",
            &format!(
                "{PR}: reviewed last at {0}, changed by this repair's push from {0} to {1}",
                commit('c'),
                commit('d')
            ),
            "- src/a.rs\n",
            "required: it is refused by name\n",
            "case 1: test cut_file: refused\n",
            "- src/1.rs:1: a cut file\n",
            "### owner\n\nview: no defect\n",
            "### child-generic\n\nview: a repair is needed, blocking\n",
            "## Missing: child-proposer",
        ] {
            assert!(text.contains(told), "{told}: {text}");
        }
        assert!(!text.contains("\nnone:"), "{text}");
        let (name, place) = (file_name(3, 1), place(3));
        let read = |text: Option<&str>| read_remainder(&name, text, &place);
        assert_eq!(read(Some(&text)), Ok(Some(left)));
        assert_eq!(read(None), Ok(None));
        for changed in [
            String::new(),
            text.replace("No one reviewed", "Someone reviewed"),
            text.replacen("it is refused by name", "it is taken", 1),
            text[..text.len() - 3].to_owned(),
            format!("{text}\n"),
        ] {
            assert!(read(Some(&changed)).is_err(), "{changed}");
            assert_eq!(any(&changed), None);
        }
        let prs = [PR.to_owned()];
        let of = |step: &str, prs: &[String], round: u32| {
            is_of((step, prs), (&file_name(round, 1), round), &text, &|_| None)
        };
        assert!(of("7b", &prs, 3));
        assert!(!of("7c", &prs, 3) && !of("7b", &prs, 2));
        assert!(!of("7b", &[], 3));

        let mut clean = Child::searched('a', 0);
        clean.last();
        let left = clean.left().expect("left");
        let text = whole(&left);
        assert!(text.contains("\nnone: "), "{text}");
        assert_eq!(any(&text), Some(left));
    }

    fn whole(left: &Left) -> String {
        let mut parts = remainder(left).expect("a file");
        assert_eq!(parts.len(), 1);
        parts.remove(0)
    }

    fn gap(assignment: &str, why: &str) -> Gap {
        Gap {
            reviewer: party("child-proposer"),
            assignment: Assignment::new(assignment).expect("assignment"),
            what: None,
            why: why.to_owned(),
        }
    }

    /// A comment has a limit, and a review's end must not depend on it: one
    /// thing alone may be longer.
    #[test]
    fn a_long_remainder_is_told_in_parts_and_none_may_miss() {
        let mut left = Child::searched('a', 0).left().expect("left");
        left.gaps = vec![
            gap("long", &format!("{} end", "l\u{f6}ng ".repeat(20_000))),
            gap("fences", &format!("{} end", "`".repeat(50_000))),
        ];
        let texts = remainder(&left).expect("a file");
        assert!(texts.len() > 2);
        for text in &texts {
            let run = crate::implement_epic::rounds::longest_backtick_run(text);
            assert!(text.chars().count() + 2 * run <= 64_000);
            assert!(in_form(text) && any(text).is_none());
        }
        let names = (1..).map(|part| file_name(1, part));
        let mut parts: Vec<_> = names.zip(texts.into_iter().map(Some)).collect();
        assert_eq!(read_parts(&parts, &place(1)), Ok(left));

        let prs = [PR.to_owned()];
        let posted = |parts: &[(String, Option<String>)], at: usize| {
            let file = |name: &str| parts.iter().find(|it| it.0 == name)?.1.clone();
            let (name, text) = &parts[at];
            is_of(
                ("7b", &prs),
                (name, 1),
                text.as_deref().expect("text"),
                &file,
            )
        };
        assert!((0..parts.len()).all(|at| posted(&parts, at)));
        let mut swapped = parts.clone();
        swapped.swap(0, 1);
        read_parts(&swapped, &place(1)).expect_err("out of order");
        read_parts(&parts[..2], &place(1)).expect_err("cut");
        let changed = parts[1].1.as_ref().map(|it| it.replacen("ng", "nk", 1));
        for other in [None, changed] {
            parts[1].1 = other;
            read_parts(&parts, &place(1)).expect_err("a part is missing or changed");
            assert!(!posted(&parts, 0));
        }
        read_parts(&[], &place(1)).expect_err("no part");
    }

    /// A key's mark anywhere in a text neither shows a key nor stops the end.
    #[test]
    fn a_key_in_a_record_is_taken_out_and_the_review_ends() {
        let mark = |edge: &str| ["-----", edge, " RSA PRIVATE", " KEY-----"].concat();
        let (begin, end) = (mark("BEGIN"), mark("END"));
        for why in [
            format!("it said {begin} and stopped"),
            format!("it said {begin}\nc2VjcmV0\n{end}\nand stopped"),
            format!("-----BEGIN X----- {begin}\nc2VjcmV0"),
        ] {
            let mut left = Child::searched('a', 0).left().expect("left");
            left.gaps.push(gap("whole", &why));
            let text = whole(&left);
            assert!(
                !text.contains("c2VjcmV0") && !text.contains(&begin),
                "{text}"
            );
            assert_eq!(any(&text).expect("a record").gaps.len(), 1);
        }

        // Everywhere else too, also where a line must stay one, and in the
        // name of a job.
        let mut child = Child::searched('a', 1);
        child.sorted(&[KEEP]);
        child.settled(true, true);
        due(Cause::Job(begin.clone())).check().expect_err("no name");
        let named = [
            due(Cause::job(&begin)),
            due(Cause::job(&format!("{begin} 2"))),
        ];
        child.repaired('b', &named);
        child.checked(true, 0);
        child.repaired('c', &named);
        child.checked(true, 0);
        child.repaired('d', &named);
        let mut left = child.left().expect("left");
        assert_eq!(left.repairs.len(), 2);
        left.repairs[0].changes[0].paths = vec![format!("src/{begin}")];
        left.repairs[0].fix.cases[0][0].reference = format!("test {begin}");
        left.disagreements[0].about = vec![format!("src/a.rs:3: {begin}")];
        let text = whole(&left);
        assert!(!text.contains(&begin), "{text}");
        assert_eq!(any(&text).expect("a record").repairs.len(), 2);
        let text = format!("## job x. left: infrastructure: it said {begin}\n");
        let asked = [due(job("x"))];
        let faults = answered((&place(1), &at('a')), &asked, &text, &|_| true);
        assert!(faults.expect_err("a key").concat().contains("line 1"));
    }

    /// A secret is in neither the text nor the record of the file.
    #[test]
    fn a_remainder_holds_no_secret() {
        let token = ["ghp_", &"a1B2".repeat(9)].concat();
        let mut left = Child::searched('a', 0).left().expect("left");
        left.gaps.push(Gap {
            reviewer: party("child-proposer"),
            assignment: Assignment::new("whole").expect("assignment"),
            what: None,
            why: format!("it said {token}"),
        });
        let text = whole(&left);
        assert!(!text.contains(&token));
        assert!(any(&text).is_some());
        let written = write(&left).expect("written");
        assert!(read::<Left>("left", Some(&written), &place(1)).is_ok());
    }
}
