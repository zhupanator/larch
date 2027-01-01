#[cfg(test)]
mod sorting_tests {
    use super::super::*;

    fn raised(finder: &str, number: u32, title: &str, text: &str) -> Raised {
        Raised {
            finder: finder.to_owned(),
            number,
            title: title.to_owned(),
            text: text.to_owned(),
        }
    }

    fn inventory() -> Inventory {
        Inventory::collect(&[
            raised("codex", 1, "The lock leaks", "a.rs:3\nIt is never freed."),
            raised("codex", 2, "The count is off", "a.rs:3\nIt starts at 1."),
            raised("sonnet", 4, " the  lock leaks", "a.rs:3\nNo path frees it."),
        ])
    }

    /// #10119: an older larch's answer with a key is shown without it, and
    /// every claim stays.
    #[test]
    fn claims_are_shown_without_a_private_key() {
        let mark = format!("-----BEGIN PRIVATE KEY{}", "-".repeat(5));
        let whole = Inventory::collect(&[
            raised("codex", 1, "A key", &format!("a.rs:3\n{mark}\nMADE-UP-KEY")),
            raised("codex", 2, &format!("See {mark}"), "a.rs:4\nMADE-UP-KEY"),
        ]);
        let shown = whole.shown().blinded();
        assert!(!shown.contains("MADE-UP-KEY"), "{shown}");
        assert!(!shown.contains(&mark), "{shown}");
        assert!(
            shown.contains("## B001 A key\n\na.rs:3\n(cut at"),
            "{shown}"
        );
        assert!(shown.contains("## B002 (cut at"), "{shown}");
        assert_eq!(inventory().shown(), inventory());
    }

    #[test]
    fn equal_findings_merge_and_keep_every_finder() {
        let claims = inventory().claims;
        assert_eq!(
            claims.len(),
            2,
            "another mechanism at one place stays apart"
        );
        assert_eq!(
            claims[0].from,
            [("codex".to_owned(), 1), ("sonnet".to_owned(), 4)]
        );
        assert_eq!(claims[0].texts.len(), 2);
        assert_eq!(claims[1].id, "B002");
    }

    /// Two guards at one place that differ only in an operator are two defects.
    #[test]
    fn titles_that_differ_in_an_operator_stay_apart() {
        let claims = Inventory::collect(&[
            raised("codex", 1, "`x < 0` accepted", "a.rs:3\nThe lower guard."),
            raised("sonnet", 1, "`x > 0` accepted", "a.rs:3\nThe upper guard."),
            raised("fable", 1, "`X < 0`  Accepted", "a.rs:3\nNo lower guard."),
        ])
        .claims;
        let from: Vec<&[(String, u32)]> = claims.iter().map(|claim| &claim.from[..]).collect();
        assert_eq!(
            from,
            [
                &[("codex".to_owned(), 1), ("fable".to_owned(), 1)][..],
                &[("sonnet".to_owned(), 1)][..]
            ]
        );
    }

    #[test]
    fn the_judge_sees_no_finder() {
        let text = inventory().blinded();
        assert!(text.contains("## B001 The lock leaks"), "{text}");
        assert!(text.contains("No path frees it."), "{text}");
        assert!(
            !text.contains("codex") && !text.contains("sonnet"),
            "{text}"
        );
    }

    #[test]
    fn every_permitted_pair_reads_and_no_other() {
        let one = Inventory::collect(&[raised("codex", 1, "x", "a.rs:1")]);
        for decision in ["KEEP", "FILE", "DISCARD"] {
            for reason in ["requirement", "harm", "ordinary", "older", "false", "minor"] {
                let line = format!("B001 | {decision} | {reason} | a.rs:1 | shows it");
                let known = Decision::ALL
                    .into_iter()
                    .find(|known| known.words() == (decision, reason));
                let read = read_answer(&one, Subject::Change, &line);
                assert_eq!(read.is_ok(), known.is_some(), "{line}");
                if let Ok(verdicts) = read {
                    assert_eq!(verdicts[0].line(), line);
                }
                let existing = read_answer(&one, Subject::Existing, &line).is_ok();
                let kept = decision == "KEEP" && matches!(reason, "harm" | "ordinary");
                let dropped = decision == "DISCARD" && matches!(reason, "false" | "minor");
                assert_eq!(existing, kept || dropped, "{line}");
            }
        }
        let routes = Decision::ALL.map(Decision::route);
        let count = |route| routes.iter().filter(|given| **given == route).count();
        assert_eq!(
            [Route::Keep, Route::File, Route::Discard].map(count),
            [3, 1, 3]
        );
    }

    #[test]
    fn a_faulty_answer_decides_nothing() {
        let good = "B001 | KEEP | harm | a.rs:3\n\nB002 | DISCARD | false | a.rs:9";
        assert_eq!(
            read_answer(&inventory(), Subject::Change, good).map(|given| given.len()),
            Ok(2)
        );
        for (answer, fault) in [
            ("", "B001 is not decided; B002 is not decided".to_owned()),
            ("B001 | KEEP | harm | x", "B002 is not decided".to_owned()),
            (
                &format!("{good}\nB002 | FILE | older | x"),
                "B002 is decided twice".to_owned(),
            ),
            (
                &format!("{good}\nB003 | KEEP | harm | x"),
                "line 4 decides a claim it was not given".to_owned(),
            ),
            (
                &format!("The first one matters: KEEP.\n{good}"),
                "line 1 is no `<id> | <decision> | <reason> | <evidence>` with a permitted pair"
                    .to_owned(),
            ),
            (
                "B001 | KEEP | harm | x\nB002 | KEEP | harm | ",
                "line 2 is no `<id> | <decision> | <reason> | <evidence>` with a permitted pair; B002 is not decided"
                    .to_owned(),
            ),
        ] {
            assert_eq!(
                read_answer(&inventory(), Subject::Change, answer),
                Err(fault),
                "{answer}"
            );
        }
    }

    /// #9990 acceptance 12: none of these is an answer on a round's one claim.
    #[test]
    fn a_faulty_answer_on_one_claim_decides_nothing() {
        let one = Inventory::collect(&[raised("codex", 1, "wrong", "src/a.rs:1")]);
        let no_line = |number: u32| {
            format!(
                "line {number} is no `<id> | <decision> | <reason> | <evidence>` with a permitted pair"
            )
        };
        let undecided = "B001 is not decided";
        for (answer, fault) in [
            ("", undecided.to_owned()),
            ("Nothing to keep.", format!("{}; {undecided}", no_line(1))),
            (
                "B001 | KEEP | minor | a",
                format!("{}; {undecided}", no_line(1)),
            ),
            (
                "B001 | KEEP | harm |",
                format!("{}; {undecided}", no_line(1)),
            ),
            (
                "B001 | KEEP | harm | a\nB001 | KEEP | harm | a",
                "B001 is decided twice".to_owned(),
            ),
            (
                "B001 | KEEP | harm | a\nB002 | KEEP | harm | a",
                "line 2 decides a claim it was not given".to_owned(),
            ),
            ("B001 is real:\nB001 | KEEP | harm | a", no_line(1)),
        ] {
            assert_eq!(
                read_answer(&one, Subject::Change, answer),
                Err(fault),
                "{answer}"
            );
        }
    }
}
