//! The ledger of an epic's resolution (#9568).
#[cfg(test)]
mod resolution_tests {
    use super::super::{
        carrying::{Owing, found_late},
        *,
    };
    use crate::{
        implement_epic::{
            epic_check::Confirmed,
            epic_snapshot::{Carried, Handed, TreePath, kept_private, map::Kind},
            fell_short::{FellShort, said},
            grand_review::{Finding, Findings, Reference, Told},
        },
        review_engine::{
            checked::Verdict,
            ledger::Answer,
            left::Cause,
            localizing::Audience,
            record::{read, write},
            remedies::{Judgment, Leaving, Note, Opinion, Plan},
            repairs::Due as Owed,
            subject::{Commit, Party, Severity},
        },
    };

    const APP: &str = "acme/app";

    /// Everyone in `projects` can read all that the review was given.
    const fn open_to(projects: &[String]) -> Audience<'_> {
        Audience {
            projects,
            closed: &[],
        }
    }

    /// What a check says is told to a project only where all can read what it was given.
    #[test]
    fn a_late_defect_is_told_by_who_can_read_its_sources() {
        let harm = epic_harm("A", "the limit is 5");
        let (one, two) = ([APP.to_owned()], [APP, "acme/web"].map(str::to_owned));
        let closed = ["acme/app#4".to_owned()];
        for (projects, closed, unworded) in [
            (&one[..], &[][..], false),
            (&one[..], &closed[..], true),
            (&two[..], &[][..], true),
        ] {
            let audience = Audience { projects, closed };
            let all = found_late(&harm, &["acme/app#9".to_owned()], audience);
            assert_eq!(all.len(), 1);
            assert_eq!(all[0].unworded, unworded);
        }
    }

    fn epic_harm(name: &str, why: &str) -> crate::implement_epic::going_on::Harm {
        crate::implement_epic::going_on::Harm {
            prs: Vec::new(),
            unshown: false,
            due: None,
            defect: ItemId::new(name).expect("item"),
            severity: Severity::Critical,
            private: false,
            findings: Vec::new(),
            why: why.to_owned(),
            older: false,
        }
    }

    fn open(name: &str) -> Open {
        let defect = ItemId::new(name).expect("item");
        Open {
            project: APP.to_owned(),
            unworded: false,
            finding: Finding {
                number: 1,
                first: None,
                severity: Severity::Critical,
                private: false,
                told: Some(Box::new(Told {
                    title: format!("title of {name}"),
                    due: Owed {
                        cause: Cause::Item(defect.clone()),
                        severity: Severity::Critical,
                        failure: "it fails".to_owned(),
                        required: "it works".to_owned(),
                        cases: Vec::new(),
                        proof: "a test".to_owned(),
                        evidence: Vec::new(),
                    },
                    repair: "repair it".to_owned(),
                    fell_short: Vec::new(),
                })),
                defect,
            },
        }
    }

    fn harm(name: &str, touches: &[&str]) -> Harm {
        Harm {
            open: vec![open(name)],
            touches: touches.iter().map(|it| (*it).to_owned()).collect(),
        }
    }

    /// Three equal answers: `best` is better, and `others` are what is said of the rest.
    fn judged(options: &[Choice], best: Option<Choice>, others: Judgment) -> Vec<Weighed> {
        let opinion = |choice: &Choice| {
            let is_best = Some(*choice) == best;
            let plan = Plan {
                project: APP.to_owned(),
                title: "change it".to_owned(),
                what: "change it".to_owned(),
                changes: Vec::new(),
                reverts: if *choice == Choice::Revert {
                    vec!["acme/app#1".to_owned()]
                } else {
                    Vec::new()
                },
                needs: Vec::new(),
            };
            Opinion {
                choice: *choice,
                judgment: if is_best { Judgment::Better } else { others },
                why: "because".to_owned(),
                breaks: "nothing".to_owned(),
                stands: Vec::new(),
                plans: if is_best { vec![plan] } else { Vec::new() },
            }
        };
        let recovers = options.contains(&Choice::Undo);
        let leaving = Leaving {
            remains: "as it is".to_owned(),
            unmet: vec!["acme/app#7:exit:1".to_owned()],
            notes: vec![Note {
                project: APP.to_owned(),
                title: "left".to_owned(),
                effect: "it fails".to_owned(),
                mitigation: "none".to_owned(),
                changes: Vec::new(),
            }],
        };
        let of = |by: &str| Weighed {
            by: Party::new(by).expect("party"),
            opinions: options.iter().map(opinion).collect(),
            leaving: (!recovers).then(|| leaving.clone()),
        };
        ["driver", "epic-generic", "epic-peer"].map(of).to_vec()
    }

    struct Run(Resolution);

    impl Run {
        fn new(harms: &[Harm]) -> Self {
            let mut run = Self(Resolution::new("acme/app#7"));
            run.add(Event::Froze {
                harms: harms.to_vec(),
            });
            run
        }

        fn add(&mut self, event: Event) {
            self.0 = self.0.clone().with([event]).expect("it follows");
            // Every state survives a stop: it is read back whole.
            let text = write(&self.0).expect("written");
            let back = read("ledger", Some(&text), &self.0.place).expect("read");
            assert_eq!(back.as_ref(), Some(&self.0));
        }

        fn refused(&self, event: Event) -> String {
            self.0.clone().with([event]).expect_err("refused")
        }

        fn state(&self) -> State {
            self.0.state().expect("state")
        }

        fn series(&self, name: &str) -> Series {
            let all = self.state().series.expect("frozen");
            all.into_iter().find(|it| it.name == name).expect("series")
        }

        fn next(&self) -> u16 {
            let all = self.state().series.expect("frozen");
            let count = all.iter().map(|it| it.operations.len()).sum::<usize>();
            u16::try_from(count + 1).expect("few")
        }

        fn chose(&self, series: &str, best: Option<Choice>) -> Event {
            let state = self.state();
            let options = state.due().into_iter().find_map(|it| match it {
                Due::Ask {
                    series: own,
                    options,
                    ..
                } if own.name == series => Some(options),
                _ => None,
            });
            let options = options.expect("something is to be chosen");
            Event::Judged {
                series: series.to_owned(),
                weighed: judged(&options, best, Judgment::Worse),
                touches: self.series(series).harm.touches,
                read: Vec::new(),
            }
        }

        /// Choose, and give the operation's number.
        fn choose(&mut self, series: &str, best: Option<Choice>) -> u16 {
            let number = self.next();
            self.add(self.chose(series, best));
            number
        }

        fn check(&self, number: u16, done: bool, regressions: &[&str]) -> Event {
            let all = self.state().series.expect("frozen");
            let mut own = all.iter().flat_map(|it| &it.operations);
            let own = own.find(|it| it.number == number).expect("chosen");
            Event::Checked {
                number,
                prs: vec![format!("acme/app#{}", 100 + number)],
                conditions: (own.targets.iter())
                    .map(|it| Held {
                        untold: false,
                        defect: it.key().0.clone(),
                        project: it.project.clone(),
                        done,
                        why: "seen".to_owned(),
                        private: false,
                    })
                    .collect(),
                unmet: Vec::new(),
                regressions: regressions.iter().map(|it| open(it)).collect(),
            }
        }

        fn document(&mut self, series: &str) {
            let number = self.choose(series, None);
            self.add(Event::Documented {
                number,
                writes: [Means::Issue, Means::Docs]
                    .map(|means| Write {
                        project: APP.to_owned(),
                        means,
                        there: Ok(format!("acme/app#{}", 200 + number)),
                    })
                    .to_vec(),
            });
        }
    }

    #[test]
    fn each_remedy_can_end_a_harm_and_accounts_for_those_before_it() {
        for (at, remedy) in Choice::REMEDIES.into_iter().enumerate() {
            let mut run = Run::new(&[harm("H", &["a"])]);
            let number = run.choose("h1", Some(remedy));
            let spent = run.series("h1").spent;
            assert_eq!(spent.len(), at);
            assert!(spent.values().all(|it| it.contains("worse by epic-peer")));
            run.add(run.check(number, true, &[]));
            assert!(run.state().is_over());
            let account = run.state().account();
            assert!(account.frozen && account.open.is_empty() && account.left.is_empty());
            assert_eq!(account.settled.len(), usize::from(at > 0));
        }
    }

    #[test]
    fn a_harm_is_left_only_after_each_choice_was_judged() {
        let mut run = Run::new(&[harm("H", &["a"])]);
        let left = |options: &[Choice]| Event::Judged {
            series: "h1".to_owned(),
            weighed: judged(options, None, Judgment::Unavailable),
            touches: BTreeSet::new(),
            read: Vec::new(),
        };
        let why = run.refused(left(&Choice::REMEDIES[..3]));
        assert!(why.contains("has not judged what is left for h1"), "{why}");
        run.add(left(&Choice::REMEDIES));
        assert!(run.series("h1").history().contains("unavailable by driver"));
    }

    #[test]
    fn a_failed_repair_is_followed_by_the_next_choice_and_never_by_itself() {
        let mut run = Run::new(&[harm("H", &["a"])]);
        let number = run.choose("h1", Some(Choice::Repair));
        let checked = run.check(number, false, &[]);
        run.add(checked.clone());
        assert!(run.refused(checked).contains("has ended already"));
        // The first choice is no option any more, and none is skipped.
        assert_eq!(run.series("h1").options(), Choice::REMEDIES[1..]);
        let judged = |options: &[Choice], best| Event::Judged {
            series: "h1".to_owned(),
            weighed: judged(options, Some(best), Judgment::Worse),
            touches: BTreeSet::new(),
            read: Vec::new(),
        };
        for wrong in [
            judged(&Choice::REMEDIES, Choice::Repair),
            judged(&Choice::REMEDIES[2..], Choice::Off),
        ] {
            assert!(run.refused(wrong).contains("has not judged what is left"));
        }
        // Nobody freezes a second inventory, or takes the harm for a later one.
        let frozen = Event::Froze { harms: Vec::new() };
        assert!(run.refused(frozen).contains("frozen already"));
        let mut renamed = harm("NEW", &["a"]);
        renamed.open[0].finding.first = Some(ItemId::new("H").expect("item"));
        let found = Event::Found {
            of: None,
            harm: renamed,
            change: Some("acme/app#1".to_owned()),
        };
        assert!(run.refused(found).contains("H is a harm of h1 already"));
        let number = run.choose("h1", Some(Choice::Smaller));
        run.add(run.check(number, true, &[]));
        assert!(run.state().is_over());
        assert!(run.series("h1").history().contains("landed and failed"));
    }

    fn branches() -> Vec<Revision> {
        let commit = |it: &str| Commit::new(&it.repeat(40)).expect("commit");
        vec![Revision {
            of: "acme~app@main".to_owned(),
            base: commit("a"),
            head: commit("b"),
        }]
    }

    /// #10476: whoever makes the next remedy reads what the check of the last one said, and
    /// so does whoever chooses it.
    #[test]
    fn what_a_check_of_a_remedy_said_goes_to_the_next_one() {
        let word = |why: &str| {
            let mut run = Run::new(&[harm("H", &["a"])]);
            for choice in [Choice::Repair, Choice::Smaller] {
                let number = run.choose("h1", Some(choice));
                let mut checked = run.check(number, false, &[]);
                if let Event::Checked { conditions, .. } = &mut checked {
                    conditions[0].why = format!("{why} {number}");
                }
                run.add(checked);
            }
            run
        };
        let mut run = word("the page is still lost");
        let why = "The check of operation 2 of the resolution found it not met:\n\n> the page is still lost 2\n";
        let state = run.state();
        let [Due::Ask { open, .. }] = &state.due()[..] else {
            panic!("a choice is due");
        };
        let told = open[0].finding.told.as_ref().expect("its text");
        assert!(said(&told.fell_short).contains(why));
        run.choose("h1", Some(Choice::Off));
        let own = run.series("h1").operations.pop().expect("the third");
        let handed = own
            .children(&run.series("h1"), "acme/app#7", &branches())
            .expect("children");
        let handed = handed.expect("a change");
        let told = handed.findings[0].findings[0]
            .told
            .as_ref()
            .expect("its text");
        assert!(said(&told.fell_short).contains(why), "{told:?}");
        assert!(!handed.findings[0].findings[0].private);
    }

    /// #10476: a child of a remedy is told the cases that its condition covers.
    #[test]
    fn a_remedy_covers_the_cases_of_its_harm() {
        let mut one = harm("H", &["a"]);
        one.open.push(open("I"));
        let told = one.open[0].finding.told.as_mut().expect("its text");
        told.due.cases = vec!["a stop in the middle".to_owned()];
        for (best, want) in [
            (
                Some(Choice::Repair),
                &["a stop in the middle", "it fails"][..],
            ),
            (None, &[][..]),
        ] {
            let mut run = Run::new(std::slice::from_ref(&one));
            run.choose("h1", best);
            let own = run.series("h1").operations.pop().expect("the first");
            let handed = own
                .children(&run.series("h1"), "acme/app#7", &branches())
                .expect("children");
            let handed = handed.expect("a change");
            let told = handed.findings[0].findings[0]
                .told
                .as_ref()
                .expect("its text");
            assert_eq!(told.due.cases, want);
        }
    }

    #[test]
    fn a_remedy_that_nobody_approves_is_unavailable_at_once() {
        let mut run = Run::new(&[harm("H", &["a"])]);
        let number = run.choose("h1", Some(Choice::Repair));
        run.add(Event::Unlanded {
            number,
            why: "nobody approved it".to_owned(),
        });
        assert_eq!(run.series("h1").options(), Choice::REMEDIES[1..]);
        // The approval that comes now is for an operation that has ended.
        let late = run.refused(run.check(number, true, &[]));
        assert!(late.contains("has ended already"));
        let history = run.series("h1").history();
        assert!(history.contains("unavailable: nobody approved it"));
    }

    #[test]
    fn four_harmful_remedies_end_after_eight_checks() {
        let mut run = Run::new(&[harm("H", &["a"])]);
        for (at, remedy) in Choice::REMEDIES.into_iter().enumerate() {
            let number = run.choose("h1", Some(remedy));
            let broke = format!("R{at}");
            run.add(run.check(number, true, &[&broke]));
            let state = run.state();
            let [Due::Ask { open, options, .. }] = &state.due()[..] else {
                panic!("a recovery is to be chosen");
            };
            assert_eq!(*options, Choice::RECOVERIES);
            assert_eq!(open[0].key().0.as_str(), broke);
            let number = run.choose("h1", Some(Choice::Undo));
            run.add(run.check(number, true, &[]));
        }
        run.document("h1");
        assert!(run.state().is_over());
        assert_eq!(run.state().series.map(|it| it.len()), Some(1));
        let operations = run.series("h1").operations;
        let recoveries = operations.iter().filter(|it| it.choice.is_recovery());
        assert_eq!((operations.len(), recoveries.count()), (9, 4));
        let checks = run.0.events.iter();
        let checks = checks.filter(|it| matches!(it, Event::Checked { .. }));
        assert_eq!(checks.count(), 8);
        let account = run.state().account();
        assert_eq!(account.settled, ["h1 (H): `document`"]);
        let [left] = &account.left[..] else {
            panic!("one harm is left");
        };
        assert_eq!((&*left.name, left.regression), ("H", false));
        assert_eq!(left.told, ["acme/app#209", "acme/app#209"]);
        assert_eq!(left.unmet, ["acme/app#7:exit:1"]);
    }

    #[test]
    fn a_recovery_that_fails_or_is_barred_ends_the_series() {
        for barred in [false, true] {
            let mut run = Run::new(&[harm("H", &["a"])]);
            let number = run.choose("h1", Some(Choice::Repair));
            run.add(run.check(number, true, &["R"]));
            let number = run.choose("h1", Some(Choice::Undo));
            run.add(if barred {
                Event::Unlanded {
                    number,
                    why: "nobody approved it".to_owned(),
                }
            } else {
                run.check(number, true, &["S"])
            });
            assert_eq!(run.series("h1").options(), []);
            run.document("h1");
            assert!(run.state().is_over());
            let left = told(&run);
            // The remedy stays when nothing took it back, and then the harm is gone.
            let expected: &[&str] = if barred {
                &["regression R"]
            } else {
                &["harm H", "regression S"]
            };
            assert_eq!(left, expected);
        }
    }

    /// What is left, as the epic's end discloses it.
    fn told(run: &Run) -> Vec<String> {
        let left = run.state().account().left.into_iter();
        left.map(|it| {
            let what = if it.regression { "regression" } else { "harm" };
            format!("{what} {}", it.name)
        })
        .collect()
    }

    #[test]
    fn no_recovery_is_made_that_two_dont_want() {
        let mut run = Run::new(&[harm("H", &["a"])]);
        let number = run.choose("h1", Some(Choice::Repair));
        run.add(run.check(number, false, &["R"]));
        run.add(run.chose("h1", None));
        assert_eq!(run.series("h1").options(), []);
        run.document("h1");
        assert_eq!(told(&run), ["harm H", "regression R"]);
    }

    fn later(name: &str, change: Option<&str>) -> Event {
        Event::Found {
            of: None,
            harm: harm(name, &["a"]),
            change: change.map(str::to_owned),
        }
    }

    #[test]
    fn a_later_discovery_has_one_revert_for_its_change() {
        // An empty first inventory stays empty.
        let mut run = Run::new(&[]);
        assert!(run.state().is_over());
        run.add(later("L1", Some("acme/app#1")));
        run.add(later("L2", Some("acme/app#1")));
        assert_eq!(run.series("l1").options(), [Choice::Revert]);
        assert_eq!(run.series("l1").harm.open.len(), 2);
        let number = run.choose("l1", Some(Choice::Revert));
        run.add(run.check(number, true, &["R"]));
        // One more of the same change is told of, and brings no second revert. So is a
        // consequence of the revert itself.
        run.add(later("L3", Some("acme/app#1")));
        run.add(later("L4", Some(&format!("acme/app#{}", 100 + number))));
        let number = run.choose("l1", Some(Choice::Undo));
        run.add(run.check(number, true, &[]));
        assert_eq!(run.series("l1").options(), []);
        run.document("l1");
        run.add(later("L5", None));
        assert_eq!(run.series("l2").options(), []);
        run.document("l2");
        assert!(run.state().is_over());
        assert_eq!(
            told(&run),
            ["harm L1", "harm L2", "harm L3", "regression L4", "harm L5"]
        );
    }

    #[test]
    fn a_change_that_a_first_harm_had_reverted_has_no_revert_left() {
        let mut run = Run::new(&[harm("H", &["a"])]);
        let number = run.choose("h1", Some(Choice::Revert));
        run.add(run.check(number, true, &[]));
        run.add(later("L", Some("acme/app#1")));
        assert_eq!(run.series("l1").options(), []);
        // A harm that comes back after its remedy is told of, and has no new choice.
        run.add(later("H", None));
        assert_eq!(run.series("h1").options(), []);
        assert!(!run.state().is_over());
        // Found before that revert, it has none either once the revert begins.
        let mut run = Run::new(&[harm("H", &["a"])]);
        run.add(later("L", Some("acme/app#1")));
        assert_eq!(run.series("l1").options(), [Choice::Revert]);
        run.choose("h1", Some(Choice::Revert));
        assert_eq!(run.series("l1").options(), []);
    }

    /// The first harm's change is reverted, for a later one of it too, found before that
    /// choice or while it is carried out.
    fn shared(before: bool) -> (Run, u16) {
        let mut run = Run::new(&[harm("H", &["a"])]);
        if before {
            run.add(later("L", Some("acme/app#1")));
        }
        let number = run.choose("h1", Some(Choice::Revert));
        if !before {
            run.add(later("L", Some("acme/app#1")));
        }
        assert_eq!(run.series("l1").options(), []);
        let state = run.state();
        let [Due::Carry { operation, .. }] = &state.due()[..] else {
            panic!("only the revert is due");
        };
        assert_eq!(operation.targets.len(), 2);
        let open = state.account().open;
        assert_eq!(
            open[1],
            "l1 (L): operation 1, which reverts its change".to_owned()
        );
        (run, number)
    }

    #[test]
    fn a_revert_is_for_every_harm_of_its_change() {
        for before in [true, false] {
            let (mut run, number) = shared(before);
            run.add(run.check(number, true, &[]));
            assert!(run.state().is_over());
            assert_eq!(told(&run), Vec::<String>::new());
            let settled = run.state().account().settled;
            assert!(settled[1].starts_with("l1 (L): its change "));

            // It took only the other one away.
            let (mut run, number) = shared(before);
            let mut checked = run.check(number, true, &[]);
            if let Event::Checked { conditions, .. } = &mut checked {
                conditions[1].done = false;
            }
            run.add(checked);
            assert!(run.series("h1").is_over());
            run.document("l1");
            assert_eq!(told(&run), ["harm L"]);
        }
        // Nobody looked at one that was found when the check had begun. One that was
        // known at the choice has to be checked.
        let without = |run: &Run, number: u16| {
            let mut checked = run.check(number, true, &[]);
            if let Event::Checked { conditions, .. } = &mut checked {
                conditions.truncate(1);
            }
            checked
        };
        let (run, number) = shared(true);
        let why = run.refused(without(&run, number));
        assert_eq!(why, "nobody checked L in acme/app");
        let (mut run, number) = shared(false);
        run.add(without(&run, number));
        run.document("l1");
        assert_eq!(told(&run), ["harm L"]);
    }

    #[test]
    fn a_revert_that_is_taken_back_leaves_every_harm_of_its_change() {
        let (mut run, number) = shared(true);
        run.add(Event::Unlanded {
            number,
            why: "nobody approves it".to_owned(),
        });
        run.document("l1");
        let (mut run, number) = shared(true);
        run.add(run.check(number, true, &["R"]));
        // Nothing is told of it before the recovery is over.
        assert_eq!(run.state().due().len(), 1);
        let number = run.choose("h1", Some(Choice::Undo));
        assert_eq!(run.state().due().len(), 1);
        run.add(run.check(number, true, &[]));
        run.document("h1");
        run.document("l1");
        assert_eq!(told(&run), ["harm H", "harm L"]);
        // The revert stays when its harm is switched off, and so what it took away.
        let (mut run, number) = shared(true);
        run.add(run.check(number, true, &["R"]));
        let number = run.choose("h1", Some(Choice::Disable));
        run.add(run.check(number, true, &[]));
        assert!(run.series("l1").is_over());
        // So it does without a recovery.
        let (mut run, number) = shared(true);
        run.add(run.check(number, true, &["R"]));
        run.add(run.chose("h1", None));
        assert!(run.series("l1").is_over());
    }

    #[test]
    fn a_defect_that_is_private_once_stays_so_everywhere() {
        let secret = |project: &str| {
            let mut harm = harm("A", &["a"]);
            harm.open[0].finding.private = true;
            project.clone_into(&mut harm.open[0].project);
            Event::Found {
                of: None,
                harm,
                change: None,
            }
        };
        // It is back, and is about security now.
        let mut both = harm("A", &["a"]);
        both.open.push(open("B"));
        let mut run = Run::new(&[both]);
        let number = run.choose("h1", Some(Choice::Repair));
        let mut checked = run.check(number, true, &[]);
        if let Event::Checked { conditions, .. } = &mut checked {
            conditions[1].done = false;
        }
        run.add(checked);
        run.add(secret(APP));
        let number = run.choose("h1", Some(Choice::Smaller));
        run.add(run.check(number, false, &[]));
        let number = run.choose("h1", None);
        let write = |means| Write {
            project: APP.to_owned(),
            means,
            there: Ok("there".to_owned()),
        };
        let told = |all: &[Means]| Event::Documented {
            number,
            writes: all.iter().copied().map(write).collect(),
        };
        let why = run.refused(told(&[Means::Issue, Means::Docs]));
        assert!(why.contains("by its file alone"), "{why}");
        run.add(told(&[Means::Private]));
        let left = run.state().account().left;
        assert!(left.iter().all(|it| it.private && it.what.is_none()));

        // It is private in another project, when half of it is told here.
        let mut run = Run::new(&[harm("A", &["a"])]);
        let number = run.choose("h1", None);
        let half = |means: &[Means]| {
            let mut writes: Vec<Write> = vec![write(Means::Issue)];
            writes.extend(means.iter().copied().map(write));
            Event::Documented { number, writes }
        };
        let mut first = half(&[Means::Docs]);
        if let Event::Documented { writes, .. } = &mut first {
            writes[1].there = Err("later".to_owned());
        }
        run.add(first);
        run.add(secret("acme/web"));
        assert!(run.refused(half(&[Means::Docs])).contains("private"));
        let mut second = half(&[Means::Private]);
        if let Event::Documented { writes, .. } = &mut second {
            let mut other = write(Means::Issue);
            other.there = Ok("another".to_owned());
            writes.push(other);
        }
        assert!(run.refused(second).contains("private"));
        run.add(half(&[Means::Private]));
        assert!(run.state().account().left[0].private);
    }

    /// What was said of one defect of a series stays with it, also once that one is gone.
    #[test]
    fn each_reader_is_told_of_the_defects_that_are_left_alone() {
        for kept in [false, true] {
            let mut both = harm("H", &["a"]);
            both.open.push(open("K"));
            both.open[1].finding.private = kept;
            let mut run = Run::new(&[both]);
            let number = run.choose("h1", Some(Choice::Repair));
            let mut checked = run.check(number, false, &[]);
            if let Event::Checked { conditions, .. } = &mut checked {
                "the second page is open".clone_into(&mut conditions[1].why);
            }
            run.add(checked);
            let number = run.choose("h1", Some(Choice::Smaller));
            let mut checked = run.check(number, true, &[]);
            if let Event::Checked { conditions, .. } = &mut checked {
                conditions[0].done = false;
            }
            run.add(checked);
            let head = Commit::new(&"a".repeat(40)).expect("commit");
            let read = [Revision {
                of: "acme~app@main".to_owned(),
                base: head.clone(),
                head,
            }];
            let number = run.choose("h1", Some(Choice::Off));
            let series = run.series("h1");
            let one = series.operations.last().expect("chosen");
            let made = one.children(&series, "acme/app#7", &read);
            let made = made.expect("made").expect("some");
            assert_eq!(made.findings[0].findings[0].private, kept);
            let mut checked = run.check(number, true, &[]);
            if let Event::Checked { conditions, .. } = &mut checked {
                conditions[0].done = false;
            }
            run.add(checked);
            run.choose("h1", None);
            let series = run.series("h1");
            let one = series.operations.last().expect("chosen");
            assert_eq!(one.told_in(), [(APP.to_owned(), false)]);
            let own = ("acme/app#7", APP);
            let (_, text) = one.issue(&series, own, true, "it").expect("issue");
            for words in ["the second page is open", "What remains: as it is"] {
                assert_eq!(text.contains(words), !kept, "{words}: {text}");
            }
            assert!(text.contains("operation 1, `repair`") && text.contains("landed and failed"));
            let (_, text) = one.issue(&series, own, false, "it").expect("issue");
            assert!(!text.contains("the second page is open"), "{text}");
        }
    }

    /// A target that still fails becomes private in every project at once, and in its own
    /// series, also when it is what an earlier remedy did.
    #[test]
    fn a_target_that_still_fails_can_become_private() {
        let fails = |run: &Run, number| {
            let mut checked = run.check(number, false, &[]);
            if let Event::Checked { conditions, .. } = &mut checked {
                for one in conditions {
                    one.private = true;
                }
            }
            checked
        };
        let mut two = harm("H", &["a"]);
        two.open.push(Open {
            project: "acme/web".to_owned(),
            ..open("H")
        });
        let mut run = Run::new(&[two]);
        let number = run.choose("h1", Some(Choice::Repair));
        run.add(fails(&run, number));
        let own = run.series("h1");
        assert_eq!(own.left.len(), 2);
        let all = own.left.iter().chain(&own.harm.open);
        assert!(all.into_iter().all(|it| it.finding.private));

        let mut run = Run::new(&[harm("H", &["a"])]);
        let number = run.choose("h1", Some(Choice::Repair));
        run.add(run.check(number, true, &["R"]));
        let number = run.choose("h1", Some(Choice::Undo));
        run.add(fails(&run, number));
        assert_eq!(run.state().series.expect("frozen").len(), 1);
        let did = run.series("h1").did;
        assert!(did.len() == 1 && did[0].finding.private, "{did:?}");
    }

    #[test]
    fn a_later_harm_has_no_other_change_reverted() {
        let mut run = Run::new(&[]);
        run.add(later("L", Some("acme/app#5")));
        let other = run.refused(run.chose("l1", Some(Choice::Revert)));
        assert!(other.contains("l1 is of acme/app#5"), "{other}");
    }

    #[test]
    fn a_defect_of_the_note_in_the_docs_is_only_told_of() {
        let mut run = Run::new(&[harm("H", &["a"])]);
        run.document("h1");
        run.add(later("N", Some("acme/app#201")));
        assert_eq!(run.state().series.map(|it| it.len()), Some(1));
        run.document("h1");
        assert_eq!(told(&run), ["harm H", "regression N"]);
    }

    #[test]
    fn a_defect_has_one_series_in_all_projects() {
        let elsewhere = |name: &str| {
            let mut harm = harm(name, &["b"]);
            "acme/web".clone_into(&mut harm.open[0].project);
            harm
        };
        let twice = Event::Froze {
            harms: vec![harm("H", &["a"]), elsewhere("H")],
        };
        let twice = Resolution::new("acme/app#7").with([twice]);
        assert!(twice.expect_err("split").contains("a defect"));
        let mut run = Run::new(&[harm("H", &["a"])]);
        let number = run.choose("h1", Some(Choice::Repair));
        run.add(run.check(number, true, &[]));
        run.add(Event::Found {
            of: None,
            harm: elsewhere("H"),
            change: Some("acme/web#5".to_owned()),
        });
        assert_eq!(run.state().series.map(|it| it.len()), Some(1));
        assert_eq!(run.series("h1").options(), []);
        assert_eq!(run.series("h1").rest()[0].project, "acme/web");
    }

    #[test]
    fn one_of_two_harms_that_is_back_is_told_whatever_else_was_told() {
        for told_first in [false, true] {
            let mut both = harm("A", &["a"]);
            both.open.push(open("B"));
            let mut run = Run::new(&[both]);
            let number = run.choose("h1", Some(Choice::Repair));
            let mut checked = run.check(number, true, &[]);
            if let Event::Checked { conditions, .. } = &mut checked {
                conditions[1].done = false;
            }
            run.add(checked);
            assert!(run.refused(later("B", None)).contains("B is a harm of h1"));
            if told_first {
                run.document("h1");
                assert!(run.state().is_over());
            }
            run.add(later("A", None));
            run.document("h1");
            assert!(run.state().is_over());
            let mut left = told(&run);
            left.sort();
            assert_eq!(left, ["harm A", "harm B"]);
            for name in ["A", "B"] {
                assert!(run.refused(later(name, None)).contains("already"));
            }
        }
    }

    #[test]
    fn a_question_shows_all_that_is_left_in_every_project() {
        let mut run = Run::new(&[harm("H", &["a"])]);
        let number = run.choose("h1", Some(Choice::Repair));
        run.add(run.check(number, false, &[]));
        let mut other = harm("L", &["b"]);
        "acme/web".clone_into(&mut other.open[0].project);
        run.add(Event::Found {
            of: None,
            harm: other,
            change: Some(format!("acme/app#{}", 100 + number)),
        });
        let state = run.state();
        let [Due::Ask { open, also, .. }] = &state.due()[..] else {
            panic!("a choice is due");
        };
        let names =
            |all: &[Open]| -> Vec<String> { all.iter().map(|it| it.key().0.to_string()).collect() };
        assert_eq!(
            (names(open), names(also)),
            (vec!["H".to_owned()], vec!["L".to_owned()])
        );
        // Nobody said what the second project is told.
        let why = run.refused(run.chose("h1", None));
        assert!(why.contains("nobody said what acme/web is told"), "{why}");
    }

    #[test]
    fn the_account_names_the_criteria_that_the_last_check_missed() {
        let mut run = Run::new(&[harm("H", &["a"])]);
        let number = run.choose("h1", Some(Choice::Off));
        let mut checked = run.check(number, true, &[]);
        if let Event::Checked { unmet, .. } = &mut checked {
            unmet.push("acme/app#7:exit:2".to_owned());
        }
        run.add(checked);
        let settled = run.state().account().settled;
        assert_eq!(settled, ["h1 (H): `off`, unmet: acme/app#7:exit:2"]);
    }

    #[test]
    fn a_discovery_while_the_harm_is_told_is_told_too() {
        let mut run = Run::new(&[]);
        run.add(later("L1", Some("acme/app#1")));
        let number = run.choose("l1", None);
        run.add(later("L2", Some("acme/app#1")));
        let write = |means, there: bool| Write {
            project: APP.to_owned(),
            means,
            there: if there {
                Ok("acme/app#9".to_owned())
            } else {
                Err("the forge refused it, and the operator can allow it".to_owned())
            },
        };
        let telling = |writes: &[Write]| Event::Documented {
            number,
            writes: writes.to_vec(),
        };
        let half = telling(&[write(Means::Issue, true)]);
        assert!(run.refused(half).contains("not by [Issue]"));
        // What couldn't be written holds the end, by name, and is tried again.
        run.add(telling(&[
            write(Means::Issue, true),
            write(Means::Docs, false),
        ]));
        let open = run.state().account().open;
        assert_eq!(open.len(), 1);
        assert!(open[0].contains("its note in the docs in acme/app is outstanding: the forge"));
        let back = telling(&[write(Means::Issue, false), write(Means::Docs, true)]);
        assert!(run.refused(back).contains("takes back what was written"));
        run.add(telling(&[
            write(Means::Issue, true),
            write(Means::Docs, true),
        ]));
        assert!(!run.state().is_over());
        run.document("l1");
        assert!(run.state().is_over());
        assert_eq!(told(&run), ["harm L1", "harm L2"]);
    }

    #[test]
    fn a_private_harm_is_told_by_its_file_alone() {
        let mut private = harm("H", &["a"]);
        private.open[0].finding.private = true;
        let mut run = Run::new(&[private]);
        let number = run.choose("h1", None);
        let by = |means: &[Means]| Event::Documented {
            number,
            writes: (means.iter())
                .map(|means| Write {
                    project: APP.to_owned(),
                    means: *means,
                    there: Ok("there".to_owned()),
                })
                .collect(),
        };
        let public = run.refused(by(&[Means::Issue, Means::Docs]));
        assert!(public.contains("when it is private, by its file alone"));
        run.add(by(&[Means::Private]));
        let account = run.state().account();
        assert_eq!(
            (account.left[0].private, &account.left[0].what),
            (true, &None)
        );
        assert!(!format!("{account:?}").contains("title of H"));
    }

    fn names(run: &Run) -> Vec<String> {
        let state = run.state();
        let due = state.due().into_iter();
        due.map(|it| match it {
            Due::Ask { series, .. } | Due::Carry { series, .. } => series.name.clone(),
        })
        .collect()
    }

    #[test]
    fn harms_that_can_meet_wait_for_each_other_and_others_dont() {
        let path = |it: &str| TreePath::new(&format!("acme~app@main/{it}")).expect("path");
        let interface = Interface {
            name: "pages".to_owned(),
            kind: Kind::Command,
            producers: Answer::Found(vec![path("a")]),
            consumers: Answer::Found(vec![path("c")]),
            said: Vec::new(),
        };
        let at = |name: &str, of: &str| Harm {
            touches: touches([path(of).as_str()], std::slice::from_ref(&interface), &[]),
            ..harm(name, &[])
        };
        let mut run = Run::new(&[at("A", "a"), at("B", "b"), at("C", "c")]);
        assert_eq!(names(&run), ["h1", "h2"]);
        let first = run.choose("h1", Some(Choice::Repair));
        let second = run.choose("h2", Some(Choice::Repair));
        assert_eq!(names(&run), ["h1", "h2"]);
        // What one broke doesn't stop the other.
        run.add(run.check(first, true, &["R"]));
        assert_eq!(names(&run), ["h1", "h2"]);
        run.add(run.check(second, true, &[]));
        let undo = run.choose("h1", Some(Choice::Undo));
        run.add(run.check(undo, true, &[]));
        assert_eq!(names(&run), ["h1"]);
        // Once no code changes for the first any more, the third begins.
        run.choose("h1", None);
        assert_eq!(names(&run), ["h1", "h3"]);
        // One that changed `a` was built on by one that changed `b`.
        let change = |pr: &str, path: &str, below: &[&str]| {
            let landed = Landed {
                pr: pr.to_owned(),
                project: APP.to_owned(),
                step: pr.to_owned(),
                below: below.iter().map(|it| (*it).to_owned()).collect(),
            };
            (landed, Some(vec![path.to_owned()]))
        };
        let landed = [
            change("#1", "a", &["#2"]),
            change("#2", "b", &[]),
            change("#3", "c", &[]),
        ];
        let of = |path| touches([path], &[], &landed);
        assert!(meet(&of("a"), &of("b")) && !meet(&of("a"), &of("c")));
        // One whose paths nobody knows may connect any two.
        let mut dark = landed.clone();
        dark[1].1 = None;
        assert!(meet(&touches(["a"], &[], &dark), &of("c")));
        // Nobody can tell where a harm lies: it may meet all.
        let unknown = Run::new(&[harm("A", &["a"]), harm("B", &[]), harm("C", &["c"])]);
        assert_eq!(names(&unknown), ["h1"]);
    }

    #[test]
    fn a_plan_that_touches_more_than_its_harm_waits_for_an_earlier_one() {
        let mut run = Run::new(&[harm("A", &["a"]), harm("B", &["b"])]);
        let first = run.choose("h1", Some(Choice::Repair));
        let mut wide = run.chose("h2", Some(Choice::Repair));
        if let Event::Judged { touches, .. } = &mut wide {
            touches.insert("a".to_owned());
        }
        run.add(wide);
        assert_eq!(names(&run), ["h1"]);
        run.add(run.check(first, true, &[]));
        assert_eq!(names(&run), ["h2"]);
    }

    #[test]
    fn another_child_writes_only_the_notes_that_are_missing() {
        let mut two = harm("H", &[]);
        two.open.push(Open {
            project: "acme/web".to_owned(),
            ..open("H")
        });
        let mut run = Run::new(&[two]);
        let mut event = run.chose("h1", None);
        if let Event::Judged { weighed, .. } = &mut event {
            for one in weighed.iter_mut().filter_map(|it| it.leaving.as_mut()) {
                let mut other = one.notes[0].clone();
                other.project = "acme/web".to_owned();
                one.notes.push(other);
            }
        }
        run.add(event);
        let writes = |web: Result<String, String>| {
            let all = [
                (APP, Means::Issue, Ok("acme/app#9".to_owned())),
                (APP, Means::Docs, Ok("acme/app#8".to_owned())),
                ("acme/web", Means::Issue, Ok("acme/web#9".to_owned())),
                ("acme/web", Means::Docs, web),
            ];
            let all = all.map(|(project, means, there)| Write {
                project: project.to_owned(),
                means,
                there,
            });
            all.to_vec()
        };
        let head = Commit::new(&"a".repeat(40)).expect("commit");
        let read = ["acme~app@main", "acme~web@main"].map(|of| Revision {
            of: of.to_owned(),
            base: head.clone(),
            head: head.clone(),
        });
        run.refused(Event::Again { number: 1 });
        for number in 1..=3 {
            run.add(Event::Documented {
                number,
                writes: writes(Err("its child ended".to_owned())),
            });
            let series = run.series("h1");
            let made = series.operations[0]
                .children(&series, "acme/app#7", &read)
                .expect("made")
                .expect("some");
            assert_eq!(made.findings.len(), if number == 1 { 2 } else { 1 });
            let again = Event::Again { number };
            if number < 3 {
                run.add(again);
            } else {
                assert!(!series.operations[0].may_go_on());
                run.refused(again);
            }
        }
        run.add(Event::Documented {
            number: 3,
            writes: writes(Ok("acme/web#8".to_owned())),
        });
        assert!(run.state().is_over());
    }

    /// What the check of operation `number` reads, for one target and one thing that a
    /// child's review left.
    fn owing(number: u16) -> Owing {
        let left = Carried {
            id: ItemId::new("s1.no-remainder").expect("item"),
            step: Some("s1".to_owned()),
            prs: Vec::new(),
            what: Handed::Named("nobody knows".to_owned()),
            demands: None,
        };
        let head = Commit::new(&"a".repeat(40)).expect("commit");
        Owing {
            leaves: Vec::new(),
            described: std::collections::BTreeMap::new(),
            place: operation("acme/app#7", number),
            revisions: vec![Revision {
                of: "acme~app@main".to_owned(),
                base: head.clone(),
                head,
            }],
            prs: vec!["acme/app#101".to_owned()],
            targets: vec![open("H")],
            criteria: Vec::new(),
            left: vec![left],
            beside: vec!["acme/app#102".to_owned()],
            kept: false,
            disputed: vec!["> the page comes".to_owned()],
        }
    }

    /// Whatever a check reads of what is kept on this machine, and a target that still fails
    /// there.
    #[test]
    fn a_check_knows_what_is_kept_here() {
        let run = Run::new(&[harm("H", &["a"])]);
        let mut owing = owing(1);
        assert!(!owing.is_kept());
        let mut kept = owing.clone();
        kept.left[0].id = kept_private(&kept.left[0].id).expect("item");
        assert!(kept.is_kept());
        owing.targets[0].finding.private = true;
        assert!(owing.is_kept());
        owing.targets[0].finding.private = false;
        // So is a step that landed for it.
        owing.kept = true;
        assert!(owing.is_kept());
        owing.kept = false;
        let due = owing.repairs().expect("repairs").due;
        let verdict = |at: usize, done| Verdict {
            cause: due[at].cause.clone(),
            done,
            why: "seen".to_owned(),
            cases: Vec::new(),
        };
        // Why a target still fails can tell of what is kept here.
        for kept in [false, true] {
            owing.kept = kept;
            for (done, private) in [(false, kept), (true, false)] {
                let verdicts = [verdict(0, done), verdict(1, true)];
                let given = (&verdicts[..], &[][..], &[][..]);
                let events =
                    owing.events(1, given, &[], (&run.state(), open_to(&[APP.to_owned()])));
                let events = events.expect("events");
                let [Event::Checked { conditions, .. }] = &events[..] else {
                    panic!("{events:?}");
                };
                assert_eq!(conditions[0].private, private);
            }
        }
    }

    /// What one check keeps to this machine isn't told by way of a later one either.
    #[test]
    fn words_that_a_check_kept_stay_kept_after_the_next_one() {
        for untold in [false, true] {
            let mut own = harm("H", &["a"]);
            let told = own.open[0].finding.told.as_mut().expect("its text");
            told.fell_short = vec![FellShort {
                cycle: 1,
                operation: None,
                why: "the page is lost".to_owned(),
                untold,
            }];
            let mut owing = owing(1);
            owing.targets.clone_from(&own.open);
            let mut run = Run::new(&[own]);
            run.choose("h1", Some(Choice::Repair));
            let due = owing.repairs().expect("repairs").due;
            let verdict = |at: usize, done| Verdict {
                cause: due[at].cause.clone(),
                done,
                why: "the page is lost still".to_owned(),
                cases: Vec::new(),
            };
            let given = (&[verdict(0, false), verdict(1, true)][..], &[][..], &[][..]);
            let projects = [APP.to_owned()];
            let events = owing.events(1, given, &[], (&run.state(), open_to(&projects)));
            for event in events.expect("events") {
                run.add(event);
            }
            run.choose("h1", None);
            let series = run.series("h1");
            let told = series.harm.open[0].finding.told.as_ref().expect("its text");
            assert_eq!(told.fell_short[1].untold, untold);
            let one = series.operations.last().expect("chosen");
            let (_, text) = one
                .issue(&series, ("acme/app#7", APP), true, "it")
                .expect("issue");
            assert_eq!(text.contains("lost still"), !untold, "{text}");
        }
    }

    /// What a check says of a criterion counts for each target that still fails.
    #[test]
    fn a_criterion_that_fails_counts_for_how_a_target_is_told() {
        let run = Run::new(&[harm("H", &["a"])]);
        let mut owing = owing(1);
        owing.criteria = vec![("acme/app#7:exit:1".to_owned(), "It lists all".to_owned())];
        let due = owing.repairs().expect("repairs").due;
        for (why, done, private) in [
            ("a page is lost", false, false),
            ("an attacker gets the token", false, true),
            ("an attacker gets the token", true, false),
        ] {
            let verdict = |at: usize, done, why: &str| Verdict {
                cause: due[at].cause.clone(),
                done,
                why: why.to_owned(),
                cases: Vec::new(),
            };
            let verdicts = [
                verdict(0, false, "seen"),
                verdict(1, done, why),
                verdict(2, true, "seen"),
            ];
            let given = (&verdicts[..], &[][..], &[][..]);
            let projects = [APP.to_owned()];
            let events = owing.events(1, given, &[], (&run.state(), open_to(&projects)));
            let events = events.expect("events");
            let [Event::Checked { conditions, .. }] = &events[..] else {
                panic!("{events:?}");
            };
            assert_eq!(conditions[0].private, private, "{why}, {done}");
        }
    }

    /// A check names a defect that nobody worded anew, one that is open already, now in
    /// another project and private, and what the child's review left.
    #[test]
    fn a_check_accounts_for_everything_that_it_names() {
        let mut run = Run::new(&[harm("H", &["a"])]);
        let number = run.choose("h1", Some(Choice::Repair));
        let owing = owing(number);
        assert!(owing.note().contains("acme/app#102"));
        assert!(owing.note().contains("\n> the page comes\n"));
        let due = owing.repairs().expect("repairs").due;
        assert_eq!(due.len(), 2);
        assert!(owing.note().contains("`left-1`"), "{}", owing.note());
        let verdict = |it: &Owed, done| Verdict {
            cause: it.cause.clone(),
            done,
            why: "seen".to_owned(),
            cases: Vec::new(),
        };
        let verdicts = [verdict(&due[0], true), verdict(&due[1], false)];
        let confirmed = |name: &str, private| Confirmed {
            defect: ItemId::new(name).expect("item"),
            known: true,
            private,
            title: "it is back".to_owned(),
            due: due[0].clone(),
            older: false,
            at: Vec::new(),
        };
        let told = |project: &str, name: &str| Findings {
            review: None,
            place: operation("acme/app#7", number),
            project: project.to_owned(),
            revisions: Vec::new(),
            findings: vec![open(name).finding],
        };
        let projects = [APP, "acme/web"].map(str::to_owned);
        let events = owing.events(
            number,
            (
                &verdicts,
                &[
                    confirmed("H", true),
                    confirmed("R", false),
                    confirmed("N", false),
                ],
                &[told("acme/web", "H")],
            ),
            &[told("acme/web", "R")],
            (&run.state(), open_to(&projects)),
        );
        // What a checker saw go wrong is one, whatever the review left it as.
        let mut seen = verdicts;
        seen[1].why = "nobody can tell\nshown: the page is gone".to_owned();
        let shown = owing.events(
            number,
            (&seen, &[], &[]),
            &[],
            (&run.state(), open_to(&projects)),
        );
        let shown = shown.expect("events");
        let [Event::Checked { regressions, .. }] = &shown[..] else {
            panic!("{shown:?}");
        };
        assert_eq!(regressions[0].key().0.as_str(), "s1.no-remainder");
        let events = events.expect("events");
        let [
            Event::Found {
                harm, change: None, ..
            },
            Event::Checked { regressions, .. },
            Event::Found {
                harm: unknown,
                change: None,
                ..
            },
        ] = &events[..]
        else {
            panic!("{events:?}");
        };
        assert_eq!(harm.open[0].key().1, "acme/web");
        let keys: Vec<_> = regressions.iter().map(Open::key).collect();
        let keys: Vec<(&str, &str)> = keys.iter().map(|(it, of)| (it.as_str(), *of)).collect();
        assert_eq!(keys, [("R", "acme/web"), ("N", APP)]);
        // That nobody knows something is told of, and is no harm of the remedy.
        assert_eq!(unknown.open[0].key().0.as_str(), "s1.no-remainder");
        // No project is told the words that are for all of them.
        assert!(!regressions[0].unworded && regressions[1].unworded);
        for event in events {
            run.add(event);
        }
        let series = run.series("h1");
        assert!(series.harm.open.iter().all(|it| it.finding.private));
        assert_eq!(series.did.len(), 1, "in the other project");
        // The same again says nothing new, and less privacy doesn't either.
        assert_eq!(run.state().news(series.did), []);
    }

    /// What a check says of a target can name a project that the epic went into only after
    /// its operation was chosen.
    #[test]
    fn a_check_keeps_the_words_on_another_project_here() {
        let due = owing(1).repairs().expect("repairs").due;
        for (why, projects, private, untold) in [
            ("the page is lost", &[APP][..], false, false),
            ("the page is lost", &[APP, "acme/web"], false, true),
            ("acme/web loses the page", &[APP, "acme/web"], true, true),
            ("an attacker gets the token", &[APP], true, false),
        ] {
            let mut run = Run::new(&[harm("H", &["a"])]);
            let number = run.choose("h1", Some(Choice::Repair));
            let verdict = |at: usize, done| Verdict {
                cause: due[at].cause.clone(),
                done,
                why: why.to_owned(),
                cases: Vec::new(),
            };
            let projects: Vec<String> = projects.iter().map(ToString::to_string).collect();
            let given = (&[verdict(0, false), verdict(1, true)][..], &[][..], &[][..]);
            let events =
                owing(number).events(number, given, &[], (&run.state(), open_to(&projects)));
            for event in events.expect("events") {
                run.add(event);
            }
            let finding = run.series("h1").harm.open.remove(0).finding;
            assert_eq!(finding.private, private, "{why}");
            let told = finding.told.expect("its text");
            let [one] = &told.fell_short[..] else {
                panic!("{told:?}");
            };
            assert_eq!((one.why.as_str(), one.untold), (why, untold));
        }
    }

    #[test]
    fn an_open_harm_becomes_private_and_nothing_else() {
        let mut run = Run::new(&[harm("H", &["a"])]);
        run.choose("h1", Some(Choice::Repair));
        let mut found = harm("H", &[]);
        found.open[0].finding.private = true;
        let before = run.series("h1");
        run.add(Event::Found {
            of: None,
            harm: found.clone(),
            change: None,
        });
        let mut after = run.series("h1");
        assert!(after.operations[0].targets[0].finding.private);
        for one in after.defects() {
            one.finding.private = false;
        }
        assert_eq!(after, before);
        run.refused(Event::Found {
            of: None,
            harm: found,
            change: None,
        });
    }

    #[test]
    fn what_was_built_on_a_change_is_found_through_others() {
        let landed = [("#1", "a"), ("#2", "b"), ("#3", "c"), ("#4", "d")]
            .map(|(pr, step)| (pr.to_owned(), APP.to_owned(), step.to_owned()));
        let blocked = [("b", "a:agreed"), ("c", "b")];
        let blocked = blocked.map(|(step, by)| (step.to_owned(), vec![by.to_owned()]));
        let all = built_on(&landed, &blocked.into_iter().collect());
        assert_eq!(all[0].below, ["#2", "#3"]);
        assert_eq!(all[3].below, Vec::<String>::new());
    }

    #[test]
    fn an_operation_names_what_it_has_to_change() {
        let place = operation("acme/app#7", 12);
        let record = Findings {
            review: None,
            place,
            project: APP.to_owned(),
            revisions: Vec::new(),
            findings: vec![open("H").finding],
        };
        let name = record.reference(1);
        assert_eq!(name.to_string(), "acme/app X12-F1");
        assert_eq!(name.to_string().parse(), Ok(name));
        for wrong in ["X12", "X-F1", "X012-F1", "C4-R12-F1", "X1-R1-F1"] {
            let read = format!("acme/app {wrong}").parse::<Reference>();
            assert!(read.is_err(), "{wrong}");
        }
    }
}
