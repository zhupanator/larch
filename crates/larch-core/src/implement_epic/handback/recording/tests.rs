#[cfg(test)]
mod recording_tests {
    use super::super::*;
    use crate::implement_epic::{
        handback::v2::{parse_owner_v2, prepare},
        table::{Step, StepKind},
    };

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
    const MERGED: &str = "c0ffee1c0ffee1c0ffee1c0ffee1c0ffee1c0ffe";

    /// A protocol-2 hand-back of `verdict` for step `7b` at PR `o/r#10`,
    /// `lines` replacing the form's lines of the same keys.
    fn parsed(verdict: &str, lines: &[(&str, &str)]) -> OwnerHandbackV2 {
        let mut fields = vec![
            ("step", "7b"),
            ("verdict", verdict),
            ("mr", "o/r#10"),
            ("head", HEAD),
            ("merged", "-"),
            ("landing", "-"),
            ("approvals", "none"),
            ("done_by", "-"),
            ("red_after", "1"),
            ("risk", "moderate the parser"),
            ("reviewers", "-"),
            ("contested", "0"),
            ("settled", "-"),
            ("rounds", "2"),
            ("blocking", "1"),
            ("other", "0"),
            ("capped", "0"),
            ("decided_alone", "0"),
            ("escalate", "none"),
            ("found", "none"),
            ("next", "-"),
            ("left", "none"),
        ];
        for (key, value) in lines {
            if let Some(field) = fields.iter_mut().find(|(k, _)| k == key) {
                field.1 = value;
            }
        }
        let mut text = String::new();
        for (key, value) in &fields {
            text.push_str(key);
            text.push_str(": ");
            text.push_str(value);
            text.push('\n');
        }
        parse_owner_v2(&text, "7b").expect("valid")
    }

    fn table(state: StepState) -> StateTable {
        let mut step = Step::new("7b", StepKind::Issue, Some("o/r#1"));
        step.state = state;
        step.red_after = 2;
        step.decided_alone = Some(0);
        if state != StepState::Doing {
            step.mr = vec!["o/r#10".to_owned()];
            step.head = vec![HEAD.to_owned()];
        }
        StateTable::new(vec![step])
    }

    fn lists() -> RunLists {
        RunLists {
            running: vec!["7b".to_owned()],
            ..RunLists::default()
        }
    }

    /// Walk every move of `handback` on `table`, the forge's as made, and
    /// say which were made.
    fn walk(table: &mut StateTable, handback: &OwnerHandbackV2) -> Vec<Move> {
        let prepared = prepare(table, handback).expect("prepared");
        let mut lists = lists();
        moves(&prepared, table.protocol)
            .into_iter()
            .filter(|next| make(table, &mut lists, &prepared, next).expect("made"))
            .collect()
    }

    #[test]
    fn each_verdict_has_its_moves_in_order() {
        let pr = "o/r#12".to_owned();
        for (handback, want) in [
            (
                parsed("merged", &[("merged", MERGED), ("landing", "merged")]),
                vec![Move::Fields, Move::Review, Move::Agreed, Move::Merged],
            ),
            (
                parsed(
                    "review-required",
                    &[("landing", "review-required o/r#10 needs a person")],
                ),
                vec![Move::Fields, Move::Review, Move::Agreed, Move::Approval],
            ),
            (
                parsed("more", &[("next", "first review"), ("blocking", "-")]),
                vec![Move::Fields],
            ),
            (
                parsed("more", &[("next", "round 1 triage")]),
                vec![Move::Fields, Move::Review],
            ),
            (
                parsed("escalate", &[("escalate", "infra ci down")]),
                vec![Move::Fields, Move::Review],
            ),
            (
                parsed(
                    "already-done",
                    &[
                        ("mr", "-"),
                        ("head", "-"),
                        ("blocking", "-"),
                        ("risk", "-"),
                        ("done_by", &pr),
                    ],
                ),
                vec![
                    Move::Fields,
                    Move::ReadMerged(pr.clone()),
                    Move::Note,
                    Move::Status,
                    Move::AlreadyDone(pr.clone()),
                ],
            ),
        ] {
            assert_eq!(moves(&handback, 2), want);
        }
        let more = parsed("more", &[("next", "first review"), ("blocking", "-")]);
        assert_eq!(moves(&more, 3), [Move::Fields, Move::Start]);
        assert!(Move::Note.calls_forge() && !Move::Agreed.calls_forge());
        assert_eq!(Move::ReadMerged(pr).describe(), "the read of o/r#12");
    }

    #[test]
    fn a_move_the_state_has_is_skipped() {
        let merged = parsed("merged", &[("merged", MERGED), ("landing", "merged")]);
        // From doing every move is made; from agreed only the last.
        let mut doing = table(StepState::Doing);
        assert_eq!(
            walk(&mut doing, &merged),
            [Move::Fields, Move::Review, Move::Agreed, Move::Merged]
        );
        assert_eq!(doing.get("7b").expect("step").state, StepState::Merged);
        let mut agreed = table(StepState::Agreed);
        assert_eq!(walk(&mut agreed, &merged), [Move::Fields, Move::Merged]);
        // An agreed hand-back on an agreed step moves nothing.
        let mut again = table(StepState::Agreed);
        assert_eq!(walk(&mut again, &parsed("agreed", &[])), [Move::Fields]);
        // A step past the verdict's way is refused, as before.
        let mut past = table(StepState::Merged);
        let prepared = prepare(&past, &parsed("agreed", &[])).expect("prepared");
        assert!(make(&mut past, &mut lists(), &prepared, &Move::Review).is_err());
        // An escalate moves to review only a step doing with a PR.
        let escalate = parsed("escalate", &[("escalate", "infra ci down")]);
        let mut doing = table(StepState::Doing);
        assert_eq!(walk(&mut doing, &escalate), [Move::Fields, Move::Review]);
        let mut review = table(StepState::Review);
        assert_eq!(walk(&mut review, &escalate), [Move::Fields]);
    }

    #[test]
    fn a_step_that_the_epic_holds_as_not_begun_is_started() {
        let first = parsed("more", &[("next", "first review"), ("blocking", "-")]);
        let later = parsed("more", &[("next", "round 1 triage")]);
        for (handback, protocol, want) in [
            (&first, 2, StepState::Todo),
            (&later, 2, StepState::Todo),
            (&first, 3, StepState::Doing),
            (&later, 3, StepState::Review),
        ] {
            let mut table = table(StepState::Todo);
            table.protocol = protocol;
            walk(&mut table, handback);
            assert_eq!(table.get("7b").expect("step").state, want);
        }
        // No other state goes back.
        for state in [StepState::Doing, StepState::Review, StepState::Agreed] {
            let mut table = table(state);
            table.protocol = 3;
            assert_eq!(walk(&mut table, &first), [Move::Fields]);
            assert_eq!(table.get("7b").expect("step").state, state);
        }
    }

    #[test]
    fn the_fields_never_add_red_after_and_finish_adds_it_once() {
        let merged = parsed("merged", &[("merged", MERGED), ("landing", "merged")]);
        let mut table = table(StepState::Doing);
        walk(&mut table, &merged);
        assert_eq!(table.get("7b").expect("step").red_after, 2);
        let mut lists = lists();
        let lines = finish(&mut table, &mut lists, &merged).expect("finished");
        assert_eq!(
            lines,
            [
                "landed o/r c0ffee1c0ffee1c0ffee1c0ffee1c0ffee1c0ffe",
                "next merged"
            ]
        );
        assert_eq!(table.get("7b").expect("step").red_after, 3);
        assert_eq!(lists.running, Vec::<String>::new());
        let blocked = parsed("agreed", &[("landing", "blocked tries 5")]);
        let lines = finish(&mut table, &mut lists, &blocked).expect("finished");
        assert_eq!(lines, ["landing blocked tries 5", "next agreed"]);
        // #9398: a review-required names its PR, as `land-record` does.
        let required = parsed(
            "review-required",
            &[("landing", "review-required o/r#10 needs a person")],
        );
        let lines = finish(&mut table, &mut lists, &required).expect("finished");
        assert_eq!(lines, ["approval o/r#10", "next review-required"]);
        // A withdrawn lift keeps its row and asks no lift question again.
        let withdrawn = parsed(
            "review-required",
            &[(
                "landing",
                "review-required o/r#10 lift withdrawn: the grant ended",
            )],
        );
        let lines = finish(&mut table, &mut lists, &withdrawn).expect("finished");
        assert_eq!(lines, ["next review-required"]);
    }

    #[test]
    fn the_closing_effect_changes_nothing_and_refuses_a_step_with_a_pr() {
        let done = parsed(
            "already-done",
            &[
                ("mr", "-"),
                ("head", "-"),
                ("blocking", "-"),
                ("risk", "-"),
                ("done_by", "nothing to change"),
            ],
        );
        let table = table(StepState::Doing);
        let effect = closing_effect(&table, &lists(), &done).expect("effect");
        assert_eq!(
            effect.child.map(|(issue, _)| issue).as_deref(),
            Some("o/r#1")
        );
        assert_eq!(table.get("7b").expect("step").state, StepState::Doing);
        let mut with_pr = table;
        with_pr.get_mut("7b").expect("step").mr = vec!["o/r#10".to_owned()];
        assert!(closing_effect(&with_pr, &lists(), &done).is_err());
    }

    #[test]
    fn a_record_line_tells_a_replay_from_a_successor() {
        let when: jiff::Timestamp = "2026-12-15T09:17:48.000000123Z".parse().expect("time");
        assert_eq!(utc_nanos(when), "2026-12-15T09:17:48.000000123Z");
        let digest = digest(b"step: 7b\n");
        assert!(digest.ends_with("/9") && digest.len() == 64 + 2);
        let line = RecordLine {
            digest: digest.clone(),
            path: "/run/steps/7b/handback.md".to_owned(),
            verdict: "agreed".to_owned(),
            when,
            written: None,
        };
        let text = format!("garbage\n{}", line.render());
        assert_eq!(last_record(&text), Some(line.clone()));
        assert!(line.replays(&digest, when));
        // Written a nanosecond after the record: a successor's.
        let later = when
            .checked_add(jiff::SignedDuration::from_nanos(1))
            .expect("later");
        assert!(!line.replays(&digest, later));
        assert!(!line.replays(&super::super::digest(b"step: 7c\n"), when));
        assert_eq!(last_record("garbage\n"), None);
    }

    /// A line that has the file's time goes by it alone (#10710).
    #[test]
    fn a_record_line_goes_by_the_files_own_time() {
        let at = |text: &str| -> jiff::Timestamp { text.parse().expect("time") };
        let written = at("2026-12-15T09:17:48.1Z");
        let line = RecordLine {
            digest: digest(b"step: 7b\n"),
            path: "/run/steps/7b/handback.md".to_owned(),
            verdict: "more".to_owned(),
            when: at("2026-12-15T09:17:48.2Z"),
            written: Some(written),
        };
        assert_eq!(last_record(&line.render()), Some(line.clone()));
        assert!(line.replays(&line.digest, written));
        // Written again after the record, by a clock some milliseconds behind.
        assert!(!line.replays(&line.digest, at("2026-12-15T09:17:48.197Z")));
        assert!(!line.replays(&line.digest, at("2026-12-15T09:17:48.3Z")));
        // A file time ahead of the clock changes nothing.
        let ahead = RecordLine {
            when: at("2026-12-15T09:17:48Z"),
            ..line
        };
        assert!(ahead.replays(&ahead.digest, written));
    }

    /// A larch before #10710 reads only lines of four fields: it still finds each
    /// receipt, and the last line is one. A time goes with the receipt right after it.
    #[test]
    fn the_files_time_hides_no_receipt_from_an_earlier_larch() {
        let time: jiff::Timestamp = "2026-12-15T09:17:48.1Z".parse().expect("time");
        let line = |verdict: &str, written| RecordLine {
            digest: digest(verdict.as_bytes()),
            path: "/h".to_owned(),
            verdict: verdict.to_owned(),
            when: time,
            written,
        };
        let (more, agreed) = (line("more", Some(time)), line("agreed", None));
        let text = more.render() + &agreed.render();
        assert_eq!(records(&text), [more.clone(), agreed.clone()]);
        let earlier: Vec<_> = text.lines().filter_map(RecordLine::parse).collect();
        assert_eq!(earlier, [line("more", None), agreed.clone()]);
        let last = more.render();
        let last = last.lines().last().and_then(RecordLine::parse);
        assert_eq!(last, Some(line("more", None)));
        // A receipt cut off gives its time to no other.
        let cut = format!(
            "{}cut\toff\n{}",
            "written\t2026-12-15T09:17:48Z\n",
            agreed.render()
        );
        assert_eq!(records(&cut), [agreed]);
        assert_eq!(last_record(&more.render()), Some(more));
        assert_eq!(last_record("written\t2026-12-15T09:17:48Z\n"), None);
    }
}
