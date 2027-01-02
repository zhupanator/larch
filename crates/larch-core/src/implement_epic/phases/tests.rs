#[cfg(test)]
pub mod phases_tests {
    use super::super::*;
    use crate::implement_epic::table::{epic_mark, same_mark};

    fn every() -> Vec<Position> {
        let mut all = Vec::new();
        for phase in Phase::ALL {
            for cycle in 0..=LIMIT + 1 {
                for round in 0..=LIMIT + 1 {
                    all.push(Position {
                        phase,
                        cycle,
                        round,
                    });
                }
            }
        }
        all
    }

    /// Every legal move, by its text: from each round of each cycle.
    fn legal() -> Vec<(String, String)> {
        let mut moves = vec![(
            "children cycle 0 round 0".to_owned(),
            "grand-review cycle 1 round 1".to_owned(),
        )];
        for cycle in 1..=3 {
            for round in 1..=3 {
                let at = |phase: &str| format!("{phase} cycle {cycle} round {round}");
                moves.push((at("grand-review"), at("repairs")));
                moves.push((at("grand-review"), at("resolution")));
                moves.push((at("repairs"), at("resolution")));
                moves.push((at("resolution"), at("closing")));
                if round < 3 {
                    let next = format!("grand-review cycle {cycle} round {}", round + 1);
                    moves.push((at("grand-review"), next));
                }
                if cycle < 3 {
                    let next = format!("grand-review cycle {} round 1", cycle + 1);
                    moves.push((at("repairs"), next));
                }
                if cycle == 2 {
                    moves.push((at("repairs"), "repairs cycle 3 round 1".to_owned()));
                }
            }
        }
        moves
    }

    #[test]
    fn every_legal_move_passes_and_every_other_pair_is_refused() {
        let legal = legal();
        let mut passed = 0;
        for from in every() {
            for to in every() {
                let pair = (from.to_string(), to.to_string());
                match from.may_become(to) {
                    Ok(()) => {
                        assert!(legal.contains(&pair), "{pair:?}");
                        passed += 1;
                    }
                    Err(why) => {
                        assert!(!legal.contains(&pair), "{why}");
                        assert!(why.contains(&pair.0) && why.contains(&pair.1), "{why}");
                    }
                }
            }
        }
        assert_eq!(passed, legal.len());
    }

    pub fn progress() -> Progress {
        Progress {
            review: 1,
            position: Position {
                phase: Phase::GrandReview,
                cycle: 2,
                round: 1,
            },
            outstanding: vec!["acme/widgets#31".to_owned(), "acme/gears!4".to_owned()],
            responsible: Responsible {
                run: "20260101T000000Z-ab12".to_owned(),
                machine: "m-0123456789abcdef".to_owned(),
            },
        }
    }

    /// Every goal is reached by legal moves, and none leads past it.
    #[test]
    fn the_way_to_a_goal_goes_by_legal_moves() {
        for goal in every().into_iter().filter(|it| it.exists()) {
            let mut at = Position::START;
            for _ in 0..20 {
                let Some(next) = at.towards(goal) else { break };
                assert!(at.next().contains(&next), "{at} {next}");
                at = next;
            }
            assert_eq!(at, goal);
            assert_eq!(goal.towards(Position::START), None);
        }
    }

    #[test]
    fn it_survives_writing_and_reading() {
        let start = Progress {
            review: 1,
            position: Position::START,
            outstanding: Vec::new(),
            ..progress()
        };
        let again = Progress {
            review: 3,
            ..progress()
        };
        for one in [progress(), start, again] {
            let text = one.render();
            let block = format!("Protocol: 3\n\n{text}\n```state.tsv\nPhase: x\n```\n");
            assert_eq!(Progress::parse(&block), Ok(one));
        }
    }

    #[test]
    fn a_damaged_one_is_never_a_new_epics() {
        let text = progress().render();
        let lines: Vec<&str> = text.lines().collect();
        for at in 0..lines.len() {
            let mut fewer = lines.clone();
            let gone = fewer.remove(at);
            assert!(Progress::parse(&fewer.join("\n")).is_err(), "no {gone}");
            let twice = format!("{text}{gone}\n");
            assert!(Progress::parse(&twice).is_err(), "twice {gone}");
        }
        for (good, bad) in [
            ("grand-review", "learning"),
            ("cycle 2", "cycle 4"),
            ("cycle 2", "cycle 02"),
            ("round 1", "round 0"),
            (" on ", " at "),
            ("m-0123456789abcdef", "m 0"),
            (", ", ",, "),
        ] {
            let bad = text.replacen(good, bad, 1);
            assert!(Progress::parse(&bad).is_err(), "{bad}");
        }
        let mut listed = progress();
        listed.outstanding.push("a, b".to_owned());
        assert!(listed.check().is_err());
    }

    #[test]
    fn another_run_or_machine_does_not_answer() {
        let own = progress().responsible;
        assert_eq!(own.answers(&own), Ok(()));
        let mut other = own.clone();
        other.run = "20260102T000000Z-ab12".to_owned();
        let why = own.answers(&other).expect_err("another run");
        assert!(why.contains(&own.run) && why.contains(&other.run), "{why}");
        let mut other = own.clone();
        other.machine = "m-ffff".to_owned();
        let why = own.answers(&other).expect_err("another machine");
        assert!(
            why.contains(&own.machine)
                && why.contains("m-ffff")
                && why.contains("no command takes"),
            "{why}"
        );
    }

    /// Only the loss of its records begins another review, with the children, and no count
    /// ends that.
    #[test]
    fn another_review_begins_at_the_start_alone() {
        let mut written = progress();
        for review in 2..6 {
            let mut next = progress();
            next.review = review;
            let why = next.follows(Some(&written)).expect_err("in its middle");
            assert!(why.contains(&format!("review {review}")), "{why}");
            next.position = Position::START;
            assert_eq!(next.follows(Some(&written)), Ok(()));
            written.position = Position::START;
            assert!(next.follows(Some(&written)).is_err(), "nothing was lost");
            next.review += 1;
            written.position = progress().position;
            assert!(next.follows(Some(&written)).is_err(), "one was left out");
            written.review = review;
        }
        let text = written.render();
        for bad in [
            "Review: 1",
            "Review: 0",
            "Review: x",
            "Review: 5\nReview: 5",
        ] {
            let bad = text.replace("Review: 5", bad);
            assert!(Progress::parse(&bad).is_err(), "{bad}");
        }
        assert!(is_progress_line("Review: 2"));
        assert_eq!(in_review("a/b#1", 1), "a/b#1");
        assert_eq!(in_review("a/b#1", 2), "a/b#1, review 2");
        for review in [1, 2, 12] {
            let mark = format!("<!-- it in {} -->", in_review("a/b#1", review));
            assert_eq!(mark_of(&mark, "a/b#1"), Some(("<!-- it", review)));
            assert_eq!(mark_of(&mark, "a/b#2"), None);
            assert!(tells_of_loss(&lost(review)));
        }
        assert_eq!(mark_of("<!-- it in a/b#1, review x -->", "a/b#1"), None);
        assert!(!tells_of_loss(&lost(2).replace("its", "secret")));
    }

    /// In another project a mark has the epic's digest.
    #[test]
    fn a_mark_counts_in_both_forms() {
        for epic in ["a/b#1", "a&1"] {
            for review in [1, 2] {
                let named = in_review(epic, review);
                assert_eq!(epic_mark("a/b#1", "a/b"), "a/b#1");
                let short = epic_mark(&named, "c/d");
                assert!(!short.contains(epic), "{short}");
                let [old, new] = [&named, &short]
                    .map(|it| format!("<!-- implement-epic:repairs C1-R1-F1 in {it} -->"));
                let (what, of) = mark_of(&new, epic).expect("its mark");
                assert!(what.ends_with(" C1-R1-F1") && of == review);
                assert_eq!(mark_of(&new, "a/b#2"), None);
                assert!(same_mark(&old, &new) && same_mark(&new, &old));
                let other = |it: &str| it.replace("implement-epic:", "larch:epic-left ");
                assert!(same_mark(&other(&old), &other(&new)));
                assert!(!same_mark(&old.replace("F1", "F2"), &new));
                assert!(!same_mark(&old.replace('1', "3"), &new));
            }
        }
    }

    #[test]
    fn a_checkpoint_keeps_the_position_or_moves_it_one_step() {
        let written = progress();
        assert_eq!(written.follows(Some(&written)), Ok(()));
        let mut next = progress();
        next.position.round = 2;
        assert_eq!(next.follows(Some(&written)), Ok(()));
        assert!(written.follows(Some(&next)).is_err(), "back");
        next.responsible.run = "20260102T000000Z-ab12".to_owned();
        assert!(next.follows(Some(&written)).is_err(), "another run");
        let mut first = progress();
        assert!(
            first.follows(None).is_err(),
            "a first checkpoint in a review"
        );
        first.position = Position::START;
        assert_eq!(first.follows(None), Ok(()));
    }
}
