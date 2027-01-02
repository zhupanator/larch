#[cfg(test)]
mod going_on_tests {
    use super::super::{
        Action, Condition, Course, Harm, Late, LateChecked, Repaired, Review, Round, Verified,
        boundaries, check_place,
    };
    use crate::{
        implement_epic::{
            epic_snapshot::{
                TreePath,
                map::{Interface, Kind},
            },
            grand_review::{Finding, Findings, New, Reference, Told, keep_open, operation},
            phases::{Phase, Position},
            repair_children::{Searched, noted},
            table::{StateTable, Step, StepKind, StepState},
        },
        review_engine::{
            ledger::Answer,
            left::Cause,
            record::Record,
            repairs::Due,
            subject::{Commit, ItemId, Place, Revision, Severity, Unit},
        },
    };
    use std::collections::BTreeSet;

    const APP: &str = "acme/app";
    const EPIC: &str = "acme/app#7";

    fn place(cycle: u8, round: u8) -> Place {
        Place {
            subject: EPIC.to_owned(),
            unit: Unit::Epic { cycle },
            round,
        }
    }

    fn revision() -> Revision {
        let commit = |of: &str| Commit::new(&of.repeat(40)).expect("commit");
        Revision {
            of: format!("{APP}@main"),
            base: commit("a"),
            head: commit("b"),
        }
    }

    fn name(it: &str) -> Reference {
        format!("{APP} {it}").parse().expect("name")
    }

    /// An epic's review, played step by step.
    #[derive(Clone, Default)]
    struct Played {
        cycle: u8,
        rounds: Vec<Round>,
        findings: Vec<Findings>,
        verified: Vec<Verified>,
        steps: Vec<Step>,
        moved: BTreeSet<Reference>,
        searched: Vec<(u8, String)>,
        late: Vec<Late>,
        late_checked: Vec<LateChecked>,
        ended: Option<Position>,
    }

    impl Played {
        fn new() -> Self {
            Self {
                cycle: 1,
                ..Self::default()
            }
        }

        /// The next round, with this many new defects.
        fn round(&mut self, critical: u32, blocking: u32) -> &mut Self {
            let done = self.rounds.iter();
            let done = done.filter(|it| it.place.unit == Unit::Epic { cycle: self.cycle });
            let round = u8::try_from(done.count()).expect("few") + 1;
            let at = place(self.cycle, round);
            self.found(&at, critical, blocking);
            self.rounds.push(Round {
                place: at,
                new: New { critical, blocking },
                back: BTreeSet::new(),
                answered: BTreeSet::new(),
            });
            self
        }

        fn found(&mut self, at: &Place, critical: u32, blocking: u32) {
            let of = |number: u32| {
                let severity = if number <= critical {
                    Severity::Critical
                } else {
                    Severity::Blocking
                };
                finding(at, number, severity)
            };
            self.findings.push(Findings {
                review: None,
                place: at.clone(),
                project: APP.to_owned(),
                revisions: vec![revision()],
                findings: (1..=critical + blocking).map(of).collect(),
            });
        }

        /// A child in `state` that repairs these findings.
        fn child(&mut self, step: &str, repairs: &[&str], state: StepState) -> &mut Self {
            let issue = format!("{APP}#{}", &step[1..]);
            let mut own = Step::new(step, StepKind::Issue, Some(&issue));
            let repairs: Vec<Reference> = repairs.iter().map(|it| name(it)).collect();
            own.note = noted("", &repairs);
            own.state = state;
            self.steps.push(own);
            self
        }

        fn finish(&mut self) -> &mut Self {
            for step in &mut self.steps {
                step.state = StepState::Done;
            }
            self
        }

        /// The check of the cycle's repairs, in which the `failed` ones don't hold.
        fn verify(&mut self, failed: &[&str], change: impl FnOnce(&mut Verified)) -> &mut Self {
            let place = check_place(EPIC, self.cycle);
            let read = |step: &&Step| {
                let mut all = self.verified.iter().flat_map(|it| &it.repairs);
                !all.any(|it| it.step == step.name)
            };
            let steps: Vec<&Step> = self.steps.iter().filter(read).collect();
            let failed: Vec<Reference> = failed.iter().map(|it| name(it)).collect();
            let conditions = steps.iter().flat_map(|step| {
                let all = super::super::repaired_by(step).into_iter();
                all.map(|finding| Condition {
                    done: !failed.contains(&finding),
                    finding,
                    step: step.name.clone(),
                    why: "the test says so".to_owned(),
                })
            });
            let mut verified = Verified {
                place: place.clone(),
                revisions: vec![revision()],
                conditions: conditions.collect(),
                repairs: (steps.iter())
                    .map(|step| Repaired {
                        step: step.name.clone(),
                        prs: vec![format!("{APP}!{}", step.name)],
                        boundaries: Vec::new(),
                        private: false,
                    })
                    .collect(),
                new: New::default(),
                left: Vec::new(),
                noted: Vec::new(),
            };
            change(&mut verified);
            assert_eq!(verified.check(), Ok(()));
            let kept = (1..).zip(&failed).map(|(number, it)| Finding {
                number,
                ..super::super::named(&self.findings, it)
                    .expect("there")
                    .clone()
            });
            self.findings.push(Findings {
                review: None,
                place,
                project: APP.to_owned(),
                revisions: vec![revision()],
                findings: kept.collect(),
            });
            self.verified.push(verified);
            self
        }

        fn freeze(&mut self) -> &mut Self {
            self.cycle += 1;
            self.late.clear();
            self
        }

        fn lands(&mut self, step: &str) -> &mut Self {
            self.late.push(Late {
                pr: format!("{APP}!{step}"),
                step: step.to_owned(),
            });
            self
        }

        fn review<'a>(&'a self, table: &'a StateTable, searched: &'a Searched) -> Review<'a> {
            Review {
                cycle: self.cycle,
                rounds: &self.rounds,
                findings: &self.findings,
                verified: &self.verified,
                table,
                moved: &self.moved,
                searched,
                late: &self.late,
                late_checked: &self.late_checked,
                ended: self.ended,
            }
        }

        fn try_course(&self) -> Result<Course, String> {
            let table = StateTable::new(self.steps.clone());
            let searched = self.searched.iter().cloned().collect();
            self.review(&table, &searched).course()
        }

        fn course(&self) -> Course {
            self.try_course().expect("a course")
        }

        fn due(&self) -> Vec<Action> {
            self.course().due
        }

        fn last(&self) -> String {
            self.course().decided.pop().expect("a decision").1
        }

        /// What is left, whatever is due.
        fn harms_left(&self) -> Vec<Harm> {
            let table = StateTable::new(self.steps.clone());
            let searched = self.searched.iter().cloned().collect();
            self.review(&table, &searched).harms()
        }

        fn harms(&self) -> Vec<Harm> {
            match self.due().pop() {
                Some(Action::Resolve(harms)) => harms,
                other => panic!("no resolution: {other:?}"),
            }
        }
    }

    fn finding(at: &Place, number: u32, severity: Severity) -> Finding {
        let Unit::Epic { cycle } = at.unit else {
            panic!("no round")
        };
        let defect = format!("C{cycle}-R{}-B{number:03}", at.round);
        let defect = ItemId::new(&defect).expect("item");
        Finding {
            number,
            first: None,
            severity,
            private: false,
            told: Some(Box::new(Told {
                title: format!("defect {number}"),
                due: Due {
                    cause: Cause::Item(defect.clone()),
                    severity,
                    failure: format!("page {number} is lost"),
                    required: "every page comes".to_owned(),
                    cases: vec!["an empty page".to_owned()],
                    proof: "count them".to_owned(),
                    evidence: Vec::new(),
                },
                repair: "read on".to_owned(),
                fell_short: Vec::new(),
            })),
            defect,
        }
    }

    fn quiet(cycle: u8, round: u8) -> Round {
        Round {
            place: place(cycle, round),
            new: New::default(),
            back: BTreeSet::new(),
            answered: BTreeSet::new(),
        }
    }

    const fn search(cycle: u8, round: u8) -> Action {
        Action::Search { cycle, round }
    }

    fn wait(steps: &[&str]) -> Action {
        Action::Wait(steps.iter().map(|it| (*it).to_owned()).collect())
    }

    /// #10655: however much its first round finds, a cycle has no second one.
    #[test]
    fn a_cycle_searches_the_epic_once() {
        let mut played = Played::new();
        assert_eq!(played.due(), [search(1, 1)]);
        played.round(3, 0);
        assert_eq!(played.last(), "round 1: C3 B0");
        assert_eq!(played.due(), [Action::Repair(place(1, 1))]);
        assert_eq!(played.course().position.phase, Phase::Repairs);
    }

    /// The rounds that an earlier larch made count, and the review goes on behind them.
    #[test]
    fn the_rounds_of_an_earlier_larch_count() {
        let mut played = Played::new();
        played.round(0, 2).round(0, 1);
        assert_eq!(played.last(), "round 2: C0 B1");
        let due = [Action::Repair(place(1, 1)), Action::Repair(place(1, 2))];
        assert_eq!(played.due(), due);
        played.child("b1", &["C1-R1-F1", "C1-R1-F2"], StepState::Done);
        played.child("b2", &["C1-R2-F1"], StepState::Done);
        assert_eq!(played.due(), [Action::Verify { cycle: 1 }]);
        played.round(0, 0);
        assert_eq!(played.due(), [Action::Verify { cycle: 1 }]);
        played.rounds.push(quiet(1, 4));
        assert!(played.try_course().is_err(), "a fourth one");
    }

    #[test]
    fn a_round_of_known_defects_has_none_that_is_new() {
        let mut played = Played::new();
        played.round(0, 2);
        let at = place(1, 2);
        played.found(&at, 0, 2);
        played.rounds.push(quiet(1, 2));
        let refused = played.try_course().expect_err("two that are new");
        assert!(
            refused.contains("C0 B0, and its findings have C0 B2"),
            "{refused}"
        );
        for number in [0, 1] {
            let first = played.findings[0].findings[number].defect.clone();
            played.findings[1].findings[number].first = Some(first);
        }
        assert_eq!(played.last(), "round 2: C0 B0");
        // One that a finder raised in the same words has no finding of its own.
        let back = &mut played.rounds[1].back;
        back.insert(ItemId::new("C1-R1-B001").expect("item"));
        assert!(played.try_course().is_ok());
    }

    #[test]
    fn the_check_waits_for_all_repairs() {
        let mut played = Played::new();
        played.round(0, 2);
        played.child("b1", &["C1-R1-F1"], StepState::Merged);
        assert_eq!(played.due(), [Action::Repair(place(1, 1)), wait(&["b1"])]);
        played.child("b2", &["C1-R1-F2"], StepState::Todo);
        assert_eq!(played.due(), [wait(&["b1", "b2"])]);
        played.finish();
        assert_eq!(played.due(), [Action::Verify { cycle: 1 }]);
        assert_eq!(played.course().position.phase, Phase::Repairs);
    }

    /// A repair that left a part of its issue to another step is whole with that one.
    #[test]
    fn the_check_waits_for_the_rest_of_a_repair() {
        let mut played = Played::new();
        played.round(0, 1);
        played.child("b1", &["C1-R1-F1"], StepState::Done);
        let mut rest = Step::new("b1-rest", StepKind::Issue, played.steps[0].issue.as_deref());
        rest.state = StepState::Todo;
        played.steps.push(rest);
        assert_eq!(played.due(), [wait(&["b1-rest"])]);
        played.finish();
        assert_eq!(played.due(), [Action::Verify { cycle: 1 }]);
    }

    #[test]
    fn a_quiet_cycle_ends_the_loop() {
        let mut none = Played::new();
        none.round(0, 0);
        assert_eq!(none.harms(), []);
        assert_eq!(none.last(), "cycle 1: repairs 0, critical 0 = enough");
        let mut two = Played::new();
        two.round(0, 2).round(0, 0);
        two.child("b1", &["C1-R1-F1"], StepState::Done);
        two.child("b2", &["C1-R1-F2"], StepState::Done);
        two.verify(&[], |_| ());
        assert_eq!(two.harms(), []);
        assert_eq!(two.course().position.phase, Phase::Resolution);
        assert_eq!(
            two.last(),
            "cycle 1: repairs 2, critical 0, boundaries changed by 0, conditions not met 0, new C0 B0 = enough"
        );
    }

    #[test]
    fn what_asks_for_another_cycle() {
        let next = [Action::Freeze { cycle: 2 }];
        // One child with three defects is one repair.
        let mut one = Played::new();
        one.round(0, 3).round(0, 0);
        one.child("b1", &["C1-R1-F1", "C1-R1-F2", "C1-R1-F3"], StepState::Done);
        one.verify(&[], |_| ());
        assert_eq!(one.harms(), []);
        let mut three = Played::new();
        three.round(0, 3).round(0, 0);
        for (step, finding) in [("b1", "C1-R1-F1"), ("b2", "C1-R1-F2"), ("b3", "C1-R1-F3")] {
            three.child(step, &[finding], StepState::Done);
        }
        three.verify(&[], |_| ());
        assert_eq!(three.due(), next);
        assert!(
            three
                .last()
                .ends_with("= another cycle: 3 repairs were completed")
        );
        let mut critical = Played::new();
        critical.round(1, 0).round(0, 0);
        critical.child("b1", &["C1-R1-F1"], StepState::Done);
        critical.verify(&[], |_| ());
        assert_eq!(critical.due(), next);
        let small = || {
            let mut own = Played::new();
            own.round(0, 1);
            own.child("b1", &["C1-R1-F1"], StepState::Done);
            own
        };
        let mut format = small();
        format.verify(&[], |it| {
            it.repairs[0].boundaries = vec!["the ledger's file".to_owned()];
        });
        assert_eq!(format.due(), next);
        assert!(format.last().ends_with("b1 changed a shared boundary"));
        let mut new = small();
        new.verify(&[], |it| it.new.blocking = 1);
        let refused = new.try_course().expect_err("no finding has it");
        assert!(
            refused.contains("C0 B1, and its findings have C0 B0"),
            "{refused}"
        );
        let mut found = finding(&place(1, 3), 1, Severity::Blocking);
        found.number = 1;
        new.findings[1].findings.push(found);
        assert_eq!(new.due(), next);
        let mut work = small();
        work.verify(&[], |_| ()).lands("b1");
        assert_eq!(work.harms(), [], "the check read this repair");
        work.lands("s4");
        assert_eq!(work.due(), next);
        assert!(work.last().ends_with("new work: acme/app!s4"));
        // Once the resolution has begun, it is checked and no cycle follows.
        for phase in [Phase::Resolution, Phase::Closing] {
            let ended = Position {
                phase,
                cycle: 1,
                round: 1,
            };
            work.ended = Some(ended);
            let late = vec![format!("{APP}!s4")];
            assert_eq!(work.due(), [Action::CheckLate(late)]);
            assert_eq!(work.course().position, ended, "it never moves back");
        }
    }

    #[test]
    fn a_repaired_defect_that_is_back_is_repaired_again() {
        let mut played = Played::new();
        played.round(1, 0).round(0, 0);
        played.child("b1", &["C1-R1-F1"], StepState::Done);
        played.verify(&[], |_| ()).freeze().round(0, 0);
        let defect = played.findings[0].findings[0].defect.clone();
        played.rounds[2].back.insert(defect.clone());
        let refused = played.try_course().expect_err("nothing has it");
        assert!(
            refused.contains("is back and no finding has it"),
            "{refused}"
        );
        let (before, own) = played.findings.split_at_mut(3);
        keep_open(own, before, |it, _| (*it == defect).then_some(false));
        assert_eq!(
            played.due(),
            [Action::Repair(place(2, 1))],
            "it is no new one"
        );
        played.child("b2", &["C2-R1-F1"], StepState::Done);
        assert_eq!(played.due(), [Action::Verify { cycle: 2 }]);
    }

    /// #10687: the check of cycle 1 left a defect, and cycle 2 finds it again in code that
    /// has its repair.
    #[test]
    fn a_cycle_holds_until_a_repair_that_did_not_hold_has_a_new_one() {
        let mut played = Played::new();
        played.round(0, 1);
        played.child("b1", &["C1-R1-F1"], StepState::Done);
        played.verify(&["C1-R1-F1"], |_| ());
        played.child("b2", &["C1-V-F1"], StepState::Done);
        played.steps[1].mr = vec![format!("{APP}!b2")];
        played.freeze().round(0, 0);
        let was = played.findings[0].findings[0].clone();
        let mut again = finding(&place(2, 1), 1, Severity::Blocking);
        again.first = Some(was.defect);
        played.findings[2].findings = vec![again];

        // It landed after the freeze: the check of the cycle judges this very finding.
        let mut late = played.clone();
        assert_eq!(late.due(), [Action::Repair(place(2, 1))]);
        late.steps[1].note = noted("", &["C1-V-F1", "C2-R1-F1"].map(name));
        assert_eq!(late.due(), [Action::Verify { cycle: 2 }]);
        late.verify(&["C2-R1-F1"], |_| ());
        assert_eq!(late.harms_left().len(), 1);

        // The code of the round has it.
        played.searched.push((2, format!("{APP}!b2")));
        assert_eq!(played.due(), [Action::Repair(place(2, 1))]);
        // As `add_step` does it: before the older ones.
        played.child("b3", &["C2-R1-F1"], StepState::Doing);
        let newest = played.steps.pop().expect("b3");
        played.steps.insert(0, newest);
        assert_eq!(played.due(), [wait(&["b3"])]);
        played.finish();
        played.verify(&[], |_| ());
        assert_eq!(played.harms(), [], "the newest repair holds");
    }

    #[test]
    fn a_position_can_always_be_written() {
        let mut played = Played::new();
        let mut at = played.course().position;
        let mut move_on = |played: &Played| {
            let next = played.course().position;
            if next != at {
                assert_eq!(at.may_become(next), Ok(()));
                at = next;
            }
            next.phase
        };
        assert_eq!(move_on(played.round(1, 0)), Phase::Repairs);
        move_on(played.child("b1", &["C1-R1-F1"], StepState::Done));
        assert_eq!(move_on(played.verify(&[], |_| ())), Phase::Repairs);
        assert_eq!(move_on(played.freeze()), Phase::GrandReview);
        let mut quiet = played.clone();
        move_on(played.round(0, 1));
        move_on(played.child("b2", &["C2-R1-F1"], StepState::Done));
        move_on(played.verify(&["C2-R1-F1"], |_| ()));
        assert_eq!(move_on(played.freeze()), Phase::Repairs, "of the third");
        move_on(played.child("b3", &["C2-V-F1"], StepState::Done));
        assert_eq!(move_on(played.verify(&[], |_| ())), Phase::Resolution);
        quiet.round(0, 0);
        assert_eq!(
            quiet.course().position.phase,
            Phase::Resolution,
            "a quiet cycle has no repairs"
        );
    }

    #[test]
    fn a_boundary_is_told_by_the_map_and_the_paths() {
        let path = |it: &str| TreePath::new(&format!("acme~app@main/{it}")).expect("path");
        let of = |it: &str| Answer::Found(vec![path(it)]);
        let ledger = Interface {
            name: "the ledger's file".to_owned(),
            kind: Kind::FileFormat,
            producers: of("write.rs"),
            consumers: of("read.rs"),
            said: Vec::new(),
        };
        let (one, other) = (path("read.rs"), path("page.rs"));
        let all = [ledger];
        let told = |paths: &[&TreePath], saw: &[String]| {
            let paths = paths.iter().map(|it| (*it, 1)).collect();
            boundaries(&all, Ok(&paths), saw)
        };
        assert_eq!(told(&[&one], &[]), ["the ledger's file"]);
        assert_eq!(told(&[&other], &[]).len(), 0);
        let saw = ["who may read a page".to_owned()];
        assert_eq!(told(&[&other], &saw), saw);
        let unknown = boundaries(&all, Err("nobody read them"), &[]);
        assert_eq!(unknown.len(), 1, "what nobody can tell counts");
    }

    #[test]
    fn a_failed_repair_stays_open_and_gets_a_new_child() {
        let mut played = Played::new();
        played.round(0, 1);
        played.child("b1", &["C1-R1-F1"], StepState::Done);
        played.verify(&["C1-R1-F1"], |_| ());
        assert_eq!(played.due(), [Action::Freeze { cycle: 2 }]);
        assert!(played.last().contains("conditions not met 1"));
        played.freeze();
        let kept = check_place(EPIC, 1);
        assert_eq!(played.due(), [Action::Repair(kept), search(2, 1)]);
        played.child("b2", &["C1-V-F1"], StepState::Doing);
        played.round(0, 0);
        assert_eq!(played.due(), [wait(&["b2"])]);
        played.finish();
        assert_eq!(played.due(), [Action::Verify { cycle: 2 }]);
        played.verify(&[], |_| ());
        assert_eq!(played.harms(), []);
        // A failure that nobody keeps would be lost.
        played
            .findings
            .retain(|it| it.place != check_place(EPIC, 1));
        assert!(played.try_course().is_err());
    }

    /// What was settled anew as the same defect replaces neither the condition nor
    /// the repair of the one that failed.
    #[test]
    fn a_failed_repair_keeps_its_own_condition() {
        let mut played = Played::new();
        played.round(0, 1);
        played.child("b1", &["C1-R1-F1"], StepState::Done);
        played.verify(&["C1-R1-F1"], |_| ());
        let was = played.findings[0].findings[0].clone();
        let mut anew = finding(&place(2, 1), 1, Severity::Critical);
        anew.first = Some(was.defect.clone());
        anew.private = true;
        let told = anew.told.as_mut().expect("told");
        told.due.required = "some pages come".to_owned();
        told.due.cases = vec!["the last page".to_owned()];
        told.repair = "read less".to_owned();
        played.findings[1].findings[0] = anew.clone();
        let refused = played.try_course().expect_err("another condition");
        assert!(refused.contains("kept nowhere"), "{refused}");

        // A second failed condition of the defect stands beside the first.
        let mut other = was.clone();
        let told = other.told.as_mut().expect("told");
        told.due.required = "in their order".to_owned();
        anew.go_on_as(&[&was, &other]);
        assert!(anew.goes_on_as(&was) && anew.goes_on_as(&other));
        assert_eq!((anew.severity, anew.private), (Severity::Critical, true));
        let told = anew.told.as_ref().expect("told");
        assert_eq!(told.repair, "read on");
        assert_eq!(told.due.required, "every page comes\n\nin their order");
        assert_eq!(told.due.cases, ["an empty page", "the last page"]);
        assert_eq!(told.due.cause.item(), Some(&anew.defect));
        played.findings[1].findings[0] = anew;
        assert_eq!(played.due(), [Action::Freeze { cycle: 2 }]);
    }

    /// The finding may be told, and what a checker says of its repair not.
    #[test]
    fn a_reason_about_security_makes_the_harm_private() {
        for (why, private) in [
            ("the test says so", false),
            (
                "anybody reads the access token without authentication",
                true,
            ),
        ] {
            let mut played = Played::new();
            played.round(0, 1);
            played.child("b1", &["C1-R1-F1"], StepState::Done);
            played.verify(&["C1-R1-F1"], |it| it.conditions[0].why = why.to_owned());
            played.ended = Some(Position {
                phase: Phase::Resolution,
                cycle: 1,
                round: 1,
            });
            assert_eq!(played.harms()[0].private, private, "{why}");
        }
    }

    /// What a check says of the repair of a private finding tells of that one.
    #[test]
    fn the_harm_of_a_private_repair_is_private() {
        for private in [false, true] {
            let mut played = Played::new();
            played.round(0, 1);
            played.child("b1", &["C1-R1-F1"], StepState::Done);
            played.verify(&["C1-R1-F1"], |it| it.repairs[0].private = private);
            played.ended = Some(Position {
                phase: Phase::Resolution,
                cycle: 1,
                round: 1,
            });
            assert_eq!(played.harms()[0].private, private);
        }
    }

    /// Two cycles that searched the epic, the second with one defect, whose check is
    /// what comes next.
    fn searched_twice() -> Played {
        let mut played = Played::new();
        played.round(1, 0);
        played.child("b1", &["C1-R1-F1"], StepState::Done);
        played.verify(&[], |_| ()).freeze().round(1, 0);
        played.child("b2", &["C2-R1-F1"], StepState::Done);
        assert_eq!(played.due(), [Action::Verify { cycle: 2 }]);
        played
    }

    /// The third cycle begins with the repair of what the check before it left. It
    /// freezes and searches nothing.
    #[test]
    fn the_last_cycle_searches_nothing() {
        let mut played = searched_twice();
        played.verify(&["C2-R1-F1"], |_| ());
        let third = Position {
            phase: Phase::Repairs,
            cycle: 3,
            round: 1,
        };
        let begins = played.course();
        assert_eq!(begins.position, third);
        assert_eq!(begins.due, [Action::Repair(check_place(EPIC, 2))]);
        assert!(
            played.last().contains("conditions not met 1")
                && played
                    .last()
                    .ends_with("= another cycle: serious and still open: 1")
        );
        played.freeze();
        assert_eq!(played.course().position, third);
        assert_eq!(played.due(), begins.due, "the same once it is there");
        played.child("b3", &["C2-V-F1"], StepState::Doing);
        assert_eq!(played.due(), [wait(&["b3"])]);
        played.finish();
        assert_eq!(played.due(), [Action::Verify { cycle: 3 }]);
        let mut held = played.clone();
        held.verify(&[], |_| ());
        assert_eq!(held.harms(), []);
        assert!(held.last().ends_with("= enough"), "{}", held.last());

        played.verify(&["C2-V-F1"], |_| ());
        let harms = played.harms();
        assert_eq!(harms.len(), 1);
        assert_eq!(harms[0].severity, Severity::Critical);
        assert_eq!(harms[0].findings, [name("C3-V-F1")]);
        assert_eq!(
            harms[0].why,
            "its repair by b3 doesn't hold: the test says so"
        );
        assert_eq!(
            played.last(),
            "cycle 3: repairs 1, critical 1, boundaries changed by 0, conditions not met 1, new C0 B0 = the last cycle: serious and still open: 1"
        );
        // What the resolution does about it changes no figure and no harm.
        let mut remedy = played.findings.last().expect("the check's").clone();
        remedy.place = operation(EPIC, 1);
        played.findings.push(remedy);
        assert_eq!(played.harms(), harms);
        assert_eq!(played.course().decided.len(), 5);
        played.cycle = 4;
        assert!(played.try_course().is_err());
    }

    /// What asks for a search brings no cycle when none is left: the check has read
    /// those repairs already.
    #[test]
    fn nothing_to_repair_brings_no_third_cycle() {
        let mut played = searched_twice();
        played.verify(&[], |it| {
            it.repairs[0].boundaries = vec!["the ledger's file".to_owned()];
        });
        assert_eq!(played.harms(), []);
        assert_eq!(played.course().position.phase, Phase::Resolution);
        assert!(played.last().ends_with("= enough"), "{}", played.last());
        // What landed since gets its own check.
        played.lands("s4");
        assert_eq!(played.due(), [Action::CheckLate(vec![format!("{APP}!s4")])]);
        // A child's review left something: no finding has it, so no child repairs it.
        let harm = left("b2.repair.1");
        let mut played = searched_twice();
        played.verify(&[], |it| it.left.push(harm.clone()));
        assert_eq!(played.harms(), [harm]);
    }

    fn left(defect: &str) -> Harm {
        Harm {
            unshown: false,
            due: None,
            private: false,
            defect: ItemId::new(defect).expect("item"),
            severity: Severity::Blocking,
            findings: Vec::new(),
            why: "nobody checked it".to_owned(),
            prs: Vec::new(),
            older: false,
        }
    }

    /// No search reads what the check of the second cycle left, so the third keeps it.
    #[test]
    fn what_a_repair_left_outlives_the_last_cycle() {
        let (one, two) = (left("b2.repair.1"), left("b3.repair.1"));
        let mut played = searched_twice();
        played.verify(&["C2-R1-F1"], |it| it.left.push(one.clone()));
        played.freeze();
        played.child("b3", &["C2-V-F1"], StepState::Done);
        played.verify(&[], |it| it.left.push(two.clone()));
        assert_eq!(played.harms(), [one, two]);
    }

    /// A third search that an earlier larch made counts like the others.
    #[test]
    fn a_third_search_of_an_earlier_larch_counts() {
        let mut played = searched_twice();
        played.verify(&[], |_| ()).freeze().round(1, 0);
        assert_eq!(played.due(), [Action::Repair(place(3, 1))]);
        played.child("b3", &["C3-R1-F1"], StepState::Done);
        assert_eq!(played.due(), [Action::Verify { cycle: 3 }]);
        played.verify(&["C3-R1-F1"], |_| ());
        assert_eq!(played.harms()[0].findings, [name("C3-V-F1")]);
    }

    #[test]
    fn late_work_is_checked_before_the_end() {
        let mut played = Played::new();
        played.round(1, 0).round(0, 0);
        played.child("b1", &["C1-R1-F1"], StepState::Done);
        played.verify(&[], |_| ()).freeze();
        played.round(1, 0);
        played.child("b2", &["C2-R1-F1"], StepState::Done);
        played.verify(&["C2-R1-F1"], |_| ()).freeze();
        played.child("b3", &["C2-V-F1"], StepState::Done);
        played.lands("b3").lands("s4");
        let late =
            |all: &[&str]| Action::CheckLate(all.iter().map(|it| format!("{APP}!{it}")).collect());
        // Both checks of the last cycle run at the same time.
        assert_eq!(played.due(), [Action::Verify { cycle: 3 }, late(&["s4"])]);
        played.verify(&[], |_| ());
        // A repair of a repair, after the check.
        played.lands("b9");
        assert_eq!(played.due(), [late(&["s4", "b9"])]);
        let harm = Harm {
            unshown: false,
            due: None,
            private: false,
            defect: ItemId::new("late-1").expect("item"),
            severity: Severity::Blocking,
            findings: Vec::new(),
            why: "it loses a page".to_owned(),
            prs: Vec::new(),
            older: false,
        };
        let checked = LateChecked {
            place: Place {
                subject: EPIC.to_owned(),
                unit: Unit::Closing {
                    check: "late-1".to_owned(),
                },
                round: 1,
            },
            revisions: vec![revision()],
            prs: vec![format!("{APP}!s4"), format!("{APP}!b9")],
            harms: vec![harm.clone()],
        };
        assert_eq!(checked.check(), Ok(()));
        played.late_checked.push(checked);
        assert_eq!(played.harms(), [harm]);
    }

    #[test]
    fn what_a_repair_left_goes_to_the_next_cycle_or_the_resolution() {
        let harm = left("b1.repair.1");
        let mut played = Played::new();
        played.round(0, 1);
        played.child("b1", &["C1-R1-F1"], StepState::Done);
        played.verify(&[], |it| it.left.push(harm.clone()));
        assert_eq!(played.due(), [Action::Freeze { cycle: 2 }]);
        assert!(
            played
                .last()
                .ends_with("another cycle: serious and still open: 1")
        );
        // The search of that cycle has it from its snapshot.
        played.freeze().round(0, 1);
        played.child("b2", &["C2-R1-F1"], StepState::Done);
        played.verify(&[], |it| it.new = New::default());
        // Nobody could look at it there. It was shown to fail, and is still open.
        assert_eq!(played.harms(), std::slice::from_ref(&harm));
        // That a check couldn't tell either is no more than a gap.
        let mut untold = played.clone();
        untold.verified[0].left[0].unshown = true;
        assert_eq!(untold.harms(), []);
        // By the name that the cycle handed it on with, and by its own.
        for name in ["cycle-1.open.b1.repair.1", "kept-private.b1.repair.1"] {
            let mut seen = played.clone();
            let item = ItemId::new(name).expect("item");
            seen.rounds[1].answered.insert(item);
            assert_eq!(seen.harms(), []);
        }
        let item = harm.defect.clone();
        played.rounds[1].answered.insert(item);
        assert_eq!(played.harms(), []);
        played.ended = Some(played.course().position);
        played.verified[1].left.push(harm.clone());
        assert_eq!(played.harms(), [harm]);
    }

    #[test]
    fn a_defect_that_nobody_repaired_is_named_at_the_end() {
        let mut played = Played::new();
        played.round(0, 1);
        assert_eq!(played.harms_left()[0].why, "nobody has repaired it");
        // The operator took it out of the epic, however often it is found.
        let mut again = played.findings[0].findings[0].clone();
        again.first = Some(again.defect.clone());
        again.defect = ItemId::new("C2-R1-B002").expect("item");
        played.findings[0].findings.push(again);
        played.moved.insert(name("C1-R1-F1"));
        assert_eq!(played.harms_left(), []);
    }

    #[test]
    fn a_check_that_says_too_much_is_refused() {
        let mut played = Played::new();
        played.round(0, 1);
        played.child("b1", &["C1-R1-F1"], StepState::Done);
        played.verify(&[], |_| ());
        let mut good = played.verified[0].clone();
        // Another change repaired it, so its child was done without a PR.
        good.repairs[0].prs.clear();
        assert_eq!(good.check(), Ok(()));
        let refused = |change: &dyn Fn(&mut Verified)| {
            let mut own = good.clone();
            change(&mut own);
            own.check().expect_err("refused")
        };
        refused(&|it| it.repairs.clear());
        refused(&|it| it.revisions.clear());
        refused(&|it| it.place = place(1, 1));
        refused(&|it| it.conditions[0].why.clear());
    }
}
