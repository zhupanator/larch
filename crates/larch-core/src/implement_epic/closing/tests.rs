#[cfg(test)]
mod closing_tests {
    use super::super::{
        super::{
            going_on::{Action, Course, Harm, check_place},
            resolution::{Account, LeftHarm},
            table::StepKind,
            timeline::parse_timeline,
        },
        *,
    };
    use crate::review_engine::subject::Place;

    const END: Position = Position {
        phase: Phase::Closing,
        cycle: 1,
        round: 1,
    };

    fn item(name: &str) -> ItemId {
        ItemId::new(name).expect("item")
    }

    fn harm(name: &str) -> Harm {
        Harm {
            unshown: false,
            due: None,
            defect: item(name),
            severity: Severity::Critical,
            findings: vec!["acme/app C1-R1-F1".parse().expect("reference")],
            private: false,
            why: "nobody has repaired it".to_owned(),
            prs: Vec::new(),
            older: false,
        }
    }

    fn round() -> Place {
        Place {
            subject: "acme/app#7".to_owned(),
            unit: Unit::Epic { cycle: 1 },
            round: 1,
        }
    }

    fn stays() -> LeftHarm {
        LeftHarm {
            name: "R1".to_owned(),
            project: "acme/app".to_owned(),
            severity: Severity::Blocking,
            private: false,
            regression: true,
            what: Some("the page is slow".to_owned()),
            told: vec!["acme/app#9".to_owned()],
            unmet: vec!["it loads in a second".to_owned()],
        }
    }

    /// A review that is over: one harm was found, and is settled.
    fn over() -> Review {
        Review {
            course: Course {
                position: END,
                due: vec![Action::Resolve(vec![harm("C1-R1-B001")])],
                decided: vec![
                    (round(), "round 1: C1 B0".to_owned()),
                    (
                        check_place("acme/app#7", 1),
                        "cycle 1: repairs 0, critical 0 = the last cycle".to_owned(),
                    ),
                ],
            },
            findings: vec!["acme/app C1-R1-F1 \"a slow page\": no repair".to_owned()],
            unfiled: vec!["a password is printed (a security matter)".to_owned()],
            unseen: vec!["requirement R3: nobody saw it".to_owned()],
            smaller: vec!["a.rs:3: a long log: it fills a page".to_owned()],
            private: vec!["steps/b1/private-C1-R1-F2.md".to_owned()],
            taken: BTreeSet::from([item("C1-R1-B001")]),
            resolution: Some(Account {
                frozen: true,
                settled: vec!["the page of settings is behind a flag".to_owned()],
                left: vec![stays()],
                ..Account::default()
            }),
            open: Vec::new(),
        }
    }

    #[test]
    fn each_action_that_is_due_is_named() {
        let due = |action: Action, want: &[&str]| {
            let mut review = over();
            review.course.due = vec![action];
            assert_eq!(missing(END, Ok(&review)), want);
        };
        due(
            Action::Freeze { cycle: 2 },
            &["missing review cycle 2: its snapshot"],
        );
        due(
            Action::Search { cycle: 1, round: 2 },
            &["missing review cycle 1 round 2"],
        );
        due(
            Action::Wait(vec!["b1".to_owned(), "b2".to_owned()]),
            &["missing repair b1", "missing repair b2"],
        );
        due(
            Action::Verify { cycle: 1 },
            &["missing check of the repairs of cycle 1"],
        );
        due(
            Action::CheckLate(vec!["acme/app!4".to_owned()]),
            &["missing check of late acme/app!4"],
        );
        let of = missing(
            END,
            Ok(&{
                let mut review = over();
                review.course.due = vec![Action::Repair(round())];
                review
            }),
        );
        assert!(of[0].starts_with("missing repairs of "), "{of:?}");
        // A harm that came after the resolution took up the others, or with none.
        due(
            Action::Resolve(vec![harm("C1-R1-B002")]),
            &["missing resolution of acme/app C1-R1-F1"],
        );
        // One that a child's review left has no finding.
        let mut left = harm("C1-R1-B002");
        left.findings.clear();
        due(
            Action::Resolve(vec![left]),
            &["missing resolution of C1-R1-B002"],
        );
    }

    #[test]
    fn each_piece_that_is_missing_is_named() {
        assert_eq!(missing(END, Ok(&over())), [""; 0]);
        let case = |change: &dyn Fn(&mut Review), want: &[&str]| {
            let mut review = over();
            change(&mut review);
            assert_eq!(missing(END, Ok(&review)), want);
        };
        // Nothing serious is left, and no record says so.
        case(
            &|review| {
                review.course.due = vec![Action::Resolve(Vec::new())];
                review.resolution = None;
            },
            &["missing resolution: nothing says that all was looked at"],
        );
        case(
            &|review| review.taken.clear(),
            &["missing resolution of acme/app C1-R1-F1"],
        );
        case(
            &|review| review.resolution = None,
            &["missing resolution of acme/app C1-R1-F1"],
        );
        // The remedies are used up, and the last one's recovery has no outcome.
        case(
            &|review| {
                let resolved = review.resolution.as_mut().expect("resolved");
                resolved.open = vec!["recovery of the last remedy of R1".to_owned()];
            },
            &["missing recovery of the last remedy of R1"],
        );
        case(
            &|review| {
                let resolved = review.resolution.as_mut().expect("resolved");
                resolved.left[0].told.clear();
            },
            &["missing disclosure of the regression R1 that stays in acme/app"],
        );
        case(
            &|review| review.open = vec!["issue for acme/app C1-R1-F2".to_owned()],
            &["missing issue for acme/app C1-R1-F2"],
        );
        // The record ends before the round that the epic says was the last.
        let round_two = Position { round: 2, ..END };
        assert_eq!(
            missing(round_two, Ok(&over())),
            ["missing review cycle 1 round 2: it isn't the last on record"]
        );
        // The last cycle has no round of its own, and follows the second one's.
        let third = Position { cycle: 3, ..END };
        assert_eq!(
            missing(third, Ok(&over())),
            ["missing review cycle 3 round 1: it isn't the last on record"]
        );
        let mut searched = over();
        searched.course.decided[0].0.unit = Unit::Epic { cycle: 2 };
        assert_eq!(missing(third, Ok(&searched)), [""; 0]);
        case(
            &|review| review.course.decided.clear(),
            &["missing review cycle 1 round 1: it isn't the last on record"],
        );
        let early = Position {
            phase: Phase::Resolution,
            ..END
        };
        assert_eq!(
            missing(early, Err("no such file")),
            [
                "missing phase closing: the epic is at resolution cycle 1 round 1",
                "missing the final review's records: no such file",
            ]
        );
    }

    #[test]
    fn a_step_belongs_to_the_phase_that_made_it() {
        let of = |note: &str| {
            let mut step = Step::new("s1", StepKind::Issue, Some("acme/app#2"));
            step.note = note.to_owned();
            phase_of(&step)
        };
        assert_eq!(of(""), Phase::Children);
        assert_eq!(of("repairs C1-R1-F1"), Phase::Repairs);
        assert_eq!(of("repairs X2-F1"), Phase::Resolution);
    }

    #[test]
    fn the_logs_tell_the_time_of_each_phase() {
        let at = |phase, cycle, round| Position {
            phase,
            cycle,
            round,
        };
        let moves = [
            (1, at(Phase::GrandReview, 1, 1)),
            (3, at(Phase::Repairs, 1, 1)),
            (4, at(Phase::GrandReview, 2, 1)),
            (6, at(Phase::Resolution, 2, 1)),
            // The session that told it broke off before a checkpoint kept it.
            (7, at(Phase::Resolution, 2, 1)),
            (9, at(Phase::Closing, 2, 1)),
        ];
        let log = |skip: usize| {
            let mut log = "### s1\n- 2026-01-01T00:00:00Z start: x\n### run\n".to_owned();
            for (hour, to) in &moves[skip..] {
                let _ = writeln!(log, "- 2026-01-01T0{hour}:00:00Z note: {}", moved(*to));
            }
            parse_timeline(&log).0
        };
        let now = super::super::super::parse_utc("2026-01-01T09:30:00Z").expect("time");
        let hour = 3600;
        assert_eq!(
            times(&log(0), now),
            Some([hour, 5 * hour, hour, 2 * hour, hour / 2])
        );
        assert_eq!(times(&log(1), now), None, "the first move is not told");
        assert_eq!(times(&log(moves.len()), now), None);
        let mut lacking = log(0);
        lacking.retain(|entry| !entry.text.contains("resolution"));
        assert_eq!(times(&lacking, now), None, "one between is not told");
    }

    /// #10696: with a session whose last costs are lost, the sum says from which on.
    #[test]
    fn the_sum_names_the_first_session_with_lost_costs() {
        let spent = Spent {
            phases: [Amount::AtLeast(200_000); 5],
            shared: Amount::Known(10_000),
            issues: Vec::new(),
            since: Some("20260101T000000Z".to_owned()),
        };
        let figures = Figures {
            times: None,
            spent: Ok(&spent),
        };
        let text = summary(None, &over(), figures);
        let sum = "\n- in all: ≥ 101.00, incomplete from session 20260101T000000Z on";
        assert!(text.contains(sum), "{text}");
    }

    #[test]
    fn the_summary_has_the_records_figures_and_the_public_copy_no_text() {
        let known = |dollars: u128| Amount::Known(dollars * 10_000);
        let spent = Spent {
            phases: [known(10), known(4), known(3), known(2), known(0)],
            shared: known(1),
            issues: vec![
                ("acme/app#2".to_owned(), known(6)),
                ("acme/app#3".to_owned(), known(4)),
                ("acme/app#2".to_owned(), known(3)),
            ],
            since: None,
        };
        let figures = Figures {
            times: Some([7200, 3660, 0, 60, 0]),
            spent: Ok(&spent),
        };
        let text = summary(Some("Shipped the settings.\n"), &over(), figures);
        let want = "Shipped the settings.

The final review: 1 cycle, 1 round.
- cycle 1, round 1: C1 B0
- cycle 1: repairs 0, critical 0 = the last cycle

What became of each finding, for you alone:
- acme/app C1-R1-F1 \"a slow page\": no repair

Nobody could examine 1 obligation of the epic, so nothing shows that it is met. For you alone:
- requirement R3: nobody saw it

The checks of repairs saw 1 smaller defect beside them, which nobody repaired. For you alone:
- a.rs:3: a long log: it fills a page

The next lines are for you alone: they tell of findings, which other readers may not see.

Settled other than by a whole repair (1):
- the page of settings is behind a flag

Still there at the end:
- R1 in acme/app, blocking, brought by a remedy: the page is slow; told in acme/app#9; exit criteria not met: it loads in a second

Older defects that went to no tracker, for you alone:
- a password is printed (a security matter)

The private records, on this machine:
- steps/b1/private-C1-R1-F2.md

Time and dollars by phase, up to the closing:
- the epic's own steps: 2 h 0 min, 10.00
- the final review's rounds: 1 h 1 min, 4.00
- its repairs and their checks: 0 h 0 min, 3.00
- its resolution: 0 h 1 min, 2.00
- the closing: 0 h 0 min, 0.00
- the sessions, the loop and what no step owns, without what the closing still costs: 1.00
- in all: 20.00

Dollars of each finished issue, repairs too: app#2 9.00, app#3 4.00. On average 6.50, and 10.00 with a share of all else.";
        assert_eq!(text, want);
        let public = summary(None, &over(), figures);
        for private in [
            "Shipped",
            "behind a flag",
            "a slow page",
            "the page is slow",
            "loads in a second",
            "password",
            "nobody saw it",
            "a long log",
            "C1-R1-F2",
        ] {
            assert!(!public.contains(private), "{public}");
        }
        assert!(public.contains("- R1 in acme/app, blocking"), "{public}");
        assert!(
            public.contains(
                "Nobody could examine 1 obligation of the epic, so nothing shows that it is met.\n"
            ),
            "{public}"
        );
        assert!(
            public.contains("can read more: 2 private records."),
            "{public}"
        );
        let mut hidden = over();
        let resolved = hidden.resolution.as_mut().expect("resolved");
        resolved.left[0].private = true;
        let public = summary(None, &hidden, figures);
        assert!(!public.contains("R1 in"), "{public}");
        assert!(public.contains("a private record tells of"), "{public}");
        // Two projects of one last name, and a mean of 1.00495 that is rounded once.
        let two = Spent {
            issues: vec![
                ("acme/app#2".to_owned(), Amount::Known(10_049)),
                ("other/app#2".to_owned(), Amount::Known(10_050)),
            ],
            ..Spent::default()
        };
        let figures = Figures {
            spent: Ok(&two),
            ..figures
        };
        let text = summary(None, &over(), figures);
        assert!(
            text.contains("acme/app#2 1.00, other/app#2 1.01. On average 1.00,"),
            "{text}"
        );
    }

    #[test]
    fn a_cost_that_cannot_be_read_says_why_to_the_operator_alone() {
        let unread = Figures {
            times: None,
            spent: Err("a comment is damaged"),
        };
        let text = summary(None, &over(), unread);
        assert!(text.contains("steps: time unknown, ?"), "{text}");
        assert!(text.ends_with("- the cost can't be read"), "{text}");
        let own = summary(Some("Done."), &over(), unread);
        assert!(own.ends_with("- the cost can't be read: a comment is damaged"));
    }
}
