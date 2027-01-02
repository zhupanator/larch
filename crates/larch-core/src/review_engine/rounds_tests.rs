#[cfg(test)]
pub mod review_engine_rounds_tests {
    use super::super::{
        call::{CallId, Duty},
        checked::{Checked, Dispute, Raised, Verdict},
        claims::{Group, Inventory, Outcome, Sorting},
        division::SINCE,
        gate::Agreed,
        left::{Cause, Change, Gap, Left, Touched},
        record::{Record, RecordRef, read, write},
        remainder::{any, file_name, in_form, is_of, read_parts, read_remainder, remainder},
        repairs::{Due, Push, Repairs, answered},
        rounds::{History, LAST_SEARCH, Next, Opens, Round},
        settled::{Condition, Contest, Contested, Counts, Item, Said, Settled, Settlement},
        subject::{
            Assignment, ClaimRef, Commit, Digest, Evidence, EvidenceKind, FindingRef, ItemId,
            Party, Place, Revision, Severity, Unit,
        },
        verdict::{EXCHANGES, Grade, Side, Verdict as Word},
    };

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
            required: "it is refused by name".to_owned(),
            cases: Vec::new(),
            proof: "cut it at every byte".to_owned(),
            ways: Vec::new(),
        }
    }

    fn said(by: &str, side: Side, exchange: u32) -> Said {
        Said {
            by: party(by),
            exchange,
            verdict: Word {
                claim: super::super::subject::ClaimId::new("B001").expect("claim"),
                side,
                grade: Grade::Severe,
                why: "the test\n## Record\n\nshows it".to_owned(),
                changed: None,
            },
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
    }

    /// What becomes of a claim that is repaired.
    pub const KEEP: Side = Side::Repair;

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
            of(&History {
                place: &place,
                rounds: &self.rounds,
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
            }
        }

        /// Both voices' `sides`, one for each claim. What they don't repair is settled
        /// with it, and a repair by [`Self::settled`].
        pub fn sorted(&mut self, sides: &[Side]) {
            let round = self.number();
            let claims = self.last().claims.as_mut().expect("claims");
            assert_eq!(claims.claims.len(), sides.len());
            let groups = claims.claims.iter().zip(sides);
            claims.sorting = Sorting::Ended {
                calls: vec![call(round, Duty::Position, "child-peer")],
                groups: groups
                    .map(|(claim, side)| Group {
                        claims: vec![claim.id.clone()],
                        outcome: Outcome::tested(*side),
                    })
                    .collect(),
            };
            if !sides.contains(&KEEP) {
                self.settle(Vec::new());
            }
        }

        /// Settle every claim that is to be repaired, or is left after all. The voices
        /// ended apart when `disputed`.
        pub fn settled(&mut self, repair: bool, disputed: bool) {
            let round = self.number();
            let claims = self.last().claims.as_mut().expect("claims");
            let Sorting::Ended { groups, .. } = &mut claims.sorting else {
                panic!("unsettled");
            };
            let mut items = Vec::new();
            for (group, claim) in groups.iter_mut().zip(&claims.claims) {
                if group.outcome.side != KEEP {
                    continue;
                }
                if !repair {
                    group.outcome = Outcome::tested(Side::Leave);
                }
                if !repair && !disputed {
                    continue;
                }
                items.push(Item {
                    id: ItemId::new(&format!("R{round}-{}", claim.id)).expect("item id"),
                    claims: vec![ClaimRef {
                        place: place(round),
                        claim: claim.id.clone(),
                    }],
                    finders: claim.from.clone(),
                    outcome: if repair {
                        Settled::Repair {
                            severity: Severity::Blocking,
                            condition: condition(),
                        }
                    } else {
                        Settled::Left
                    },
                    evidence: evidence(),
                    said: if disputed {
                        vec![
                            said("child-generic", Side::Repair, EXCHANGES),
                            said("child-peer", Side::Leave, EXCHANGES),
                        ]
                    } else {
                        vec![said("child-generic", KEEP, 0), said("child-peer", KEEP, 0)]
                    },
                    apart: disputed.then(|| "the test\n## Record\n\nshows it".to_owned()),
                    known: None,
                });
            }
            self.settle(items);
        }

        /// What the last round settled to repair is severe.
        pub fn severe(&mut self) {
            let settlement = self.last().settlement.as_mut().expect("a settlement");
            for item in &mut settlement.items {
                if let Settled::Repair { severity, .. } = &mut item.outcome {
                    *severity = Severity::Critical;
                }
            }
        }

        fn settle(&mut self, items: Vec<Item>) {
            let round = self.number();
            let claims = self.last().claims.clone().expect("claims");
            self.last().settlement = Some(Settlement {
                calls: Vec::new(),
                place: place(round),
                claims: name(&claims),
                verdicts: vec![RecordRef {
                    record: "review-verdicts".to_owned(),
                    place: place(round),
                    digest: Digest::of("the verdicts"),
                }],
                contest: None,
                counts: Counts {
                    claims: claims.claims.len(),
                    ..Counts::default()
                },
                items,
            });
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
            self.last().repairs.push(Push {
                repairs,
                changes,
                seen: Vec::new(),
            });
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
            let mut claims = check.inventory(&before).expect("claims");
            if round == LAST_SEARCH {
                let mut search = call(round, Duty::Search, "child-generic");
                search.assignment = Assignment::new(SINCE).expect("assignment");
                claims.answered.push(search);
            }
            self.rounds.push(Round {
                claims: Some(claims),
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
            reach: None,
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
                    cases: Vec::new(),
                })
                .collect(),
            raised,
            dispute: None,
        }
    }

    const fn agreed(round: u8) -> Next {
        Next::Agree { round }
    }

    /// Acceptance 1 and 3: the records alone give every next operation.
    #[test]
    fn a_review_ends_after_one_two_or_three_rounds() {
        assert_eq!(Child::default().next(), Ok(Next::Search));
        // One: what is filed or left is nothing to repair.
        let mut child = Child::searched('a', 2);
        assert_eq!(child.next(), Ok(Next::Settle { round: 1 }));
        child.sorted(&[Side::File, Side::Leave]);
        assert_eq!(child.next(), Ok(agreed(1)));
        // What both voices left goes to the final review with what each said last.
        let left = child.left().expect("left");
        assert_eq!(left.check(), Ok(()));
        let [one] = &left.disagreements[..] else {
            panic!("{left:?}");
        };
        assert_eq!(
            (one.item.as_str(), &one.outcome),
            ("R1-B002", &Settled::Left)
        );
        assert_eq!((one.about.len(), one.said.len()), (1, 2));
        assert!(!one.is_split());
        let text = remainder(&left).expect("its text").concat();
        assert!(text.contains("## Left: R1-B002\n"), "{text}");

        // Two: the repair is done.
        let mut child = Child::searched('a', 1);
        assert_eq!(child.next(), Ok(Next::Settle { round: 1 }));
        child.sorted(&[KEEP]);
        child.settled(true, false);
        child.repaired('b', &[]);
        assert_eq!(child.next(), Ok(Next::Check { round: 2 }));
        let mut ended = child.clone();
        ended.checked(true, 0);
        assert_eq!(ended.next(), Ok(agreed(2)));
        assert!(ended.left().expect("left").is_empty());

        // Three: it is severe and not done, and goes on under its own
        // condition, beside a new claim.
        child.rounds.truncate(1);
        child.last().repairs.clear();
        child.severe();
        child.repaired('b', &[]);
        child.checked(false, 1);
        assert_eq!(child.next(), Ok(Next::Settle { round: 2 }));
        child.sorted(&[KEEP]);
        child.settled(true, true);
        let Ok(Next::Repair { round: 2, due }) = child.next() else {
            panic!("{:?}", child.next());
        };
        let names: Vec<String> = due.iter().map(|due| due.cause.to_string()).collect();
        assert_eq!(names, ["R1-B001", "R2-B001"]);
        child.repaired('c', &[]);
        assert_eq!(child.next(), Ok(Next::Check { round: 3 }));
        let opened = child.history(|history| history.opened(3));
        assert_eq!(
            opened,
            Some(Opens::Incomplete(ItemId::new("R1-B001").expect("item")))
        );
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

    /// Only what is severe, or repairs a job or a conflict, opens the last round. All else
    /// that round 2 repairs is left to the epic's review (#10762).
    #[test]
    fn the_last_round_is_rare() {
        let repaired = |severe: bool, done: bool, new: usize| {
            let mut child = Child::searched('a', 1);
            child.sorted(&[KEEP]);
            child.settled(true, false);
            if severe {
                child.severe();
            }
            child.repaired('b', &[]);
            child.checked(done, new);
            if new > 0 {
                child.sorted(&[KEEP]);
                child.settled(true, false);
            }
            child
        };
        for (done, new, left) in [(false, 0, 1), (true, 1, 1), (false, 1, 2)] {
            let mut child = repaired(false, done, new);
            child.repaired('c', &[]);
            assert_eq!(child.next(), Ok(agreed(2)), "{done} {new}");
            let remains = child.left().expect("left");
            assert_eq!(remains.repairs.len(), left, "{done} {new}");
            assert_eq!(remains.repairs[0].reviewed, at('b'));
            let change = &remains.repairs[0].changes[0].change;
            assert_eq!((&change.from, &change.to), (&commit('b'), &commit('c')));
            // What repairs the red CI after that is checked, and the rest with it.
            child.repaired('d', &[due(job("CI/test"))]);
            assert_eq!(child.next(), Ok(Next::Check { round: 3 }));
        }
        let mut late = repaired(false, true, 1);
        late.severe();
        late.repaired('c', &[]);
        assert_eq!(late.next(), Ok(Next::Check { round: 3 }));
        let why = late.history(|history| history.opened(3)).expect("a cause");
        assert_eq!(
            why.to_string(),
            "the severe R2-B001 was found late and repaired"
        );
        // A severe one that was done, and something ordinary beside it.
        let mut done = repaired(true, true, 1);
        done.repaired('c', &[]);
        assert_eq!(done.next(), Ok(agreed(2)));
        // A merge of the target that changes nothing of the change.
        let mut merged = repaired(false, true, 0);
        merged.push(repairs(2, 'c', &[due(Cause::Conflict(commit('e')))]), true);
        assert_eq!(merged.next(), Ok(agreed(2)));
    }

    /// However many ordinary defects each check finds or finds again, they start no third
    /// round and hold nothing. A third round, once there, is the last whatever it finds.
    #[test]
    fn ordinary_defects_never_keep_a_review_going() {
        let mut child = Child::searched('a', 2);
        child.sorted(&[KEEP, KEEP]);
        child.settled(true, false);
        child.repaired('b', &[]);
        child.checked(false, 3);
        child.sorted(&[KEEP, KEEP, KEEP]);
        child.settled(true, false);
        child.repaired('c', &[]);
        assert_eq!(child.next(), Ok(agreed(2)));
        child.history(Agreed::of).expect("it lands");
        // A red job has the last round made, which finds as many again.
        child.repaired('d', &[due(job("CI/test"))]);
        child.checked(false, 3);
        child.sorted(&[KEEP, KEEP, KEEP]);
        child.settled(true, false);
        child.severe();
        let Ok(Next::Repair { round: 3, due }) = child.next() else {
            panic!("{:?}", child.next());
        };
        assert!(due.len() > 3);
        child.repaired('e', &[]);
        assert_eq!(child.next(), Ok(agreed(3)));
        child.history(Agreed::of).expect("it lands");
        assert_eq!(child.left().expect("left").repairs.len(), due.len() + 5);
    }

    /// A severe repair that the check calls incomplete holds the landing until it is made,
    /// or until the checker takes that back for what the owner shows it.
    #[test]
    fn a_disputed_check_is_looked_at_once() {
        let mut child = Child::searched('a', 1);
        child.sorted(&[KEEP]);
        child.settled(true, false);
        child.severe();
        child.repaired('b', &[]);
        child.checked(false, 0);
        assert!(matches!(child.next(), Ok(Next::Repair { round: 2, .. })));
        child.left().expect_err("it can't land");
        let first = child.last().checked.clone().expect("a check");
        let id = ItemId::new("R1-B001").expect("item");
        let dispute = Dispute {
            place: place(2),
            checked: name(&first),
            items: vec![Contested {
                item: id,
                fact: "src/a.rs:9 refuses it".to_owned(),
            }],
        };
        child.last().dispute = Some(dispute.clone());
        assert_eq!(child.next(), Ok(Next::Check { round: 2 }));
        for done in [false, true] {
            let mut second = first.clone();
            second.verdicts[0].done = done;
            second.verdicts[0].why = "line 9 doesn't see it".to_owned();
            let after = first.after(&dispute, &second).expect("a check");
            child.last().rechecked = Some(after);
            let next = child.next();
            if done {
                assert_eq!(next, Ok(agreed(2)));
                assert!(child.left().expect("left").is_empty());
            } else {
                assert!(
                    matches!(next, Ok(Next::Repair { round: 2, .. })),
                    "{next:?}"
                );
            }
        }
        child.last().dispute = None;
        child.next().expect_err("nobody disputed it");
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
        child.sorted(&[Side::File, Side::Leave]);
        assert_eq!(child.next(), Ok(agreed(2)));

        // Both voices leave it: no repair, no round.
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
            let mut claims = checked.inventory(&before[..1]).expect("claims");
            claims.answered.extend(before[1].answered.last().cloned());
            last.claims = Some(claims);
            child.next()
        };
        by(None).expect_err("nobody is out");
        assert_eq!(by(Some(party("child-generic"))), Ok(agreed(2)));
    }

    /// A check that finds a repair done and the same defect again.
    #[test]
    fn a_defect_that_comes_back_is_due_as_it_was_settled() {
        let mut child = Child::searched('a', 1);
        child.sorted(&[KEEP]);
        child.settled(true, false);
        child.severe();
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
        // What both voices left stays left.
        discarded.rounds[0].repairs.clear();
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

    /// What the owner contests is settled once more before anything is repaired.
    #[test]
    fn a_contest_reopens_the_settling_once() {
        let mut child = Child::searched('a', 1);
        child.sorted(&[KEEP]);
        child.settled(true, false);
        let settlement = child.last().settlement.clone().expect("settlement");
        let contest = Contest {
            place: place(1),
            settlement: name(&settlement),
            exchanges: vec![vec![Contested {
                item: settlement.items[0].id.clone(),
                fact: "src/a.rs:9 refuses it".to_owned(),
            }]],
        };
        child.last().contest = Some(contest.clone());
        assert_eq!(child.next(), Ok(Next::Settle { round: 1 }));
        let now = child.last().settlement.as_mut().expect("settlement");
        now.contest = Some(name(&contest));
        assert!(matches!(child.next(), Ok(Next::Repair { round: 1, .. })));
        let now = child.last().settlement.as_mut().expect("settlement");
        now.items[0].outcome = Settled::Left;
        assert_eq!(child.next(), Ok(agreed(1)));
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
        good.severe();
        good.repaired('b', &[]);
        good.checked(false, 0);
        good.repaired('c', &[]);
        good.next().expect("whole");
        let broken: [(&str, Break); 8] = [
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
        let mut divided = Child::searched('a', 0);
        let claims = divided.last().claims.as_mut().expect("claims");
        claims.answered[0].assignment = Assignment::new("part-1-of-2").expect("assignment");
        let fault = divided.next().expect_err("one part alone is no review");
        assert!(fault.contains("part 2"), "{fault}");
        let claims = divided.last().claims.as_mut().expect("claims");
        let mut second = claims.answered[0].clone();
        second.assignment = Assignment::new("part-2-of-2").expect("assignment");
        claims.answered.push(second);
        let fault = divided.next().expect_err("nobody was told of the parts");
        assert!(fault.contains("missed"), "{fault}");
    }

    /// Behavior 5: the file says all of it, and nothing changed is taken.
    #[test]
    fn a_remainder_reads_back_whole_or_not_at_all() {
        let mut child = Child::searched('a', 1);
        child.sorted(&[KEEP]);
        child.settled(true, true);
        child.severe();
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
            "### child-generic\n\nrepair, severe. the test\n",
            "### child-peer\n\nleave, severe. the test\n",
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

    /// A name that looks like a key stays in the record, which is the review's own only
    /// with it. The comment shows it in no text that the forge's adapter would change.
    #[test]
    fn a_remainder_keeps_the_names_of_its_review() {
        let mut left = Child::searched('a', 0).left().expect("left");
        let pr = "acme/flask-admin-dashboard-service#3";
        left.place = Place {
            subject: "acme/flask-admin-dashboard-service#1".to_owned(),
            unit: Unit::Child {
                step: "risk-assessment-platform-api".to_owned(),
            },
            round: 1,
        };
        pr.clone_into(&mut left.revisions[0].of);
        left.gaps = vec![gap("flask-admin-dashboard-service", "it ended")];
        let text = whole(&left);
        let shown = crate::redact_issue_text_outbound(&text).expect("redacted");
        assert_eq!(shown, text);
        let name = file_name(1, 1);
        assert_eq!(
            read_parts(&[(name.clone(), Some(text.clone()))], &left.place),
            Ok(left)
        );
        let step = ("risk-assessment-platform-api", &[pr.to_owned()][..]);
        assert!(is_of(step, (&name, 1), &text, &|_| None));

        // In parts too.
        let mut left = Child::searched('a', 0).left().expect("left");
        left.place.subject = "acme/flask-admin-dashboard-service#1".to_owned();
        left.gaps = vec![gap("long", &"l\u{f6}ng ".repeat(20_000))];
        let texts = remainder(&left).expect("a file").into_iter().map(Some);
        let parts: Vec<_> = (1..).map(|part| file_name(1, part)).zip(texts).collect();
        assert!(parts.len() > 1);
        assert_eq!(read_parts(&parts, &left.place), Ok(left));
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
