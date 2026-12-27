#[cfg(test)]
mod measure_tests {
    use super::super::*;
    use crate::implement_epic::panel_pins::Cli;

    fn row(role: &str, reviewer: &str, cost: u128) -> CostRow {
        CostRow {
            key: format!("cli:s1:{role}:4:{reviewer}:1:ok"),
            item: "s1".to_owned(),
            role: format!("{role}-{reviewer}"),
            requests: 1,
            first: "-".to_owned(),
            last: "-".to_owned(),
            cost: Amount::Known(cost),
            description: String::new(),
            columns: BTreeMap::new(),
        }
    }

    /// A shared finding kept, one of Codex's discarded, one of Sonnet's filed.
    fn sorted_review(answer: Result<&str, &str>) -> Files {
        let mut files: Files = [
            ("inputs-4.md", "step: s1\nround: 4\nrole: review\nsort: required\n"),
            (
                "findings-4-codex.md",
                "heads: h\n\n## 1. blocking: Lost row\nsrc/a.rs:3\n\n## 2. blocking: Bad word\nsrc/b.rs:9\n",
            ),
            (
                "findings-4-sonnet.md",
                "heads: h\n\n## 1. blocking: Old leak\nsrc/c.rs:1\n\n## 2. blocking: lost row\nsrc/a.rs:3\n",
            ),
        ]
        .into_iter()
        .map(|(name, text)| (name.to_owned(), text.to_owned()))
        .collect();
        for call in [(Cli::Opus, 1), (Cli::Opus, 2), (Cli::Sonnet, 1)] {
            let result = answer.map(str::to_owned).map_err(str::to_owned);
            let batch = record::Batch::of_round(&files, 4)
                .expect("read")
                .expect("claims");
            let text = batch.call_text(("s", "e"), &result);
            files.insert(record::call_file(4, call), text);
            if answer.is_ok() {
                break;
            }
        }
        let record::State::Ended(sorted) = record::state(&files, 4).expect("a state") else {
            panic!("not ended");
        };
        files.insert(record::file(4), sorted.text);
        files
    }

    const ANSWER: &str = "B001 | KEEP | harm | a.rs:3 drops it\nB002 | DISCARD | minor | b.rs:9 a word\nB003 | FILE | older | c.rs:1 leaks";

    fn triaged(mut files: Files, raised: &str) -> Files {
        let text = format!(
            "heads: h\nreviewers: codex sonnet\n## 1. accepted: x\nraised: {raised}\nseverity: blocking\nfix 1a ({raised}): x\nwhy: y\n"
        );
        files.insert("triage-4.md".to_owned(), text);
        files
    }

    fn figures(files: &Files, rows: &[CostRow]) -> Vec<String> {
        let measured = rounds_of(files, false);
        let table = table(&[(&measured, rows.iter().collect())], false);
        table.iter().skip(1).map(|row| row.join(" ")).collect()
    }

    fn rows() -> Vec<CostRow> {
        vec![
            row("review", "codex", 10_000),
            row("review", "sonnet", 5_000),
            row("discuss", "codex", 70_000),
            row("sort", "opus", 3_000),
        ]
    }

    #[test]
    fn a_shared_survivor_is_each_finders_and_the_panels_once() {
        let files = triaged(sorted_review(Ok(ANSWER)), "codex-1, sonnet-2");
        assert_eq!(
            figures(&files, &rows()),
            [
                "review codex 2 1 0 1 0 1 0 0.50 1.00 0.15 1.15",
                "review sonnet 2 1 1 0 0 1 0 0.50 0.50 0.15 0.65",
                "review panel 3 1 1 1 0 1 0 0.33 1.50 0.30 1.80",
            ]
        );
    }

    /// Every charge of the round counts, whether its call gave an answer or not.
    #[test]
    fn a_reviewer_without_an_answer_is_charged_too() {
        let files = triaged(sorted_review(Ok(ANSWER)), "codex-1, sonnet-2");
        let mut rows = rows();
        for (attempt, cost) in [(1, Amount::Known(20_000)), (2, Amount::Known(10_000))] {
            let mut row = row("review", "fable", 0);
            row.key = format!("cli:s1:review:4:fable:{attempt}:failed");
            row.cost = cost;
            rows.push(row);
        }
        let shown = figures(&files, &rows);
        assert_eq!(shown[1], "review fable 0 0 0 0 0 0 0 - 3.00 0.00 -");
        assert_eq!(shown[3], "review panel 3 1 1 1 0 1 0 0.33 4.50 0.30 4.80");
        rows.last_mut().expect("a row").cost = Amount::Unknown;
        let shown = figures(&files, &rows);
        assert_eq!(shown[1], "review fable 0 0 0 0 0 0 0 - ≥ 2.00 0.00 -");
        assert!(shown[3].ends_with(" ≥ 3.50 0.30 ?"), "{shown:?}");
    }

    /// A review and a check that every reviewer and the stand-in failed count
    /// their charges beside an answered round; a record alone counts nothing.
    #[test]
    fn a_round_no_one_answered_is_charged_too() {
        let mut files = triaged(sorted_review(Ok(ANSWER)), "codex-1, sonnet-2");
        let record = |round: u32, role: &str| {
            format!("step: s1\nround: {round}\nrole: {role}\nsort: required\n")
        };
        for (round, role) in [(5, "review"), (6, "after"), (7, "review")] {
            files.insert(format!("inputs-{round}.md"), record(round, role));
        }
        let mut rows = rows();
        for (role, round, by) in [
            ("review", 5, "codex"),
            ("review", 5, "sonnet"),
            ("review", 5, "opus"),
            ("check", 6, "codex"),
        ] {
            for attempt in [1, 2] {
                let mut row = row(role, by, 10_000);
                row.key = format!("cli:s1:{role}:{round}:{by}:{attempt}:failed");
                rows.push(row);
            }
        }
        assert_eq!(
            figures(&files, &rows),
            [
                "review codex 2 1 0 1 0 1 0 0.50 3.00 0.15 3.15",
                "review opus 0 0 0 0 0 0 0 - 2.00 0.00 -",
                "review sonnet 2 1 1 0 0 1 0 0.50 2.50 0.15 2.65",
                "review panel 3 1 1 1 0 1 0 0.33 7.50 0.30 7.80",
                "check codex 0 0 0 0 0 0 0 - 2.00 0.00 -",
                "check panel 0 0 0 0 0 0 0 - 2.00 0.00 -",
            ]
        );
        // A failed call whose charge is nowhere leaves the sum a floor.
        let (name, text) = inputs::ended_call(
            &record(7, "review"),
            (7, "fable"),
            ("fable", 2),
            ("2026-01-01T00:00:05Z", "2026-01-01T00:00:06Z"),
            "failed",
        );
        files.insert(name, text);
        let shown = figures(&files, &rows);
        assert_eq!(shown[1], "review fable 0 0 0 0 0 0 0 - ? 0.00 -");
        assert!(shown[4].ends_with(" ≥ 7.50 0.30 ?"), "{shown:?}");
    }

    fn ended(record: &str, reviewer: &str, by: (&str, u8), result: &str) -> (String, String) {
        let at = ("2026-01-01T00:00:05Z", "2026-01-01T00:00:06Z");
        inputs::ended_call(record, (4, reviewer), by, at, result)
    }

    /// A call that answered and whose answer is gone leaves what its reviewer
    /// and the panel found unknown, by its usage row or its ended-call file and
    /// beside another's answer too; its charge counts. One that failed found
    /// nothing.
    #[test]
    fn an_answer_that_is_gone_is_unknown_and_a_failed_call_is_none() {
        let record = "step: s1\nround: 4\nrole: review\nsort: required\n";
        let clean = ("findings-4-codex.md", "heads: h\nresult: none\n");
        let of = |files: &[(&str, &str)]| -> Files {
            let all = std::iter::once(("inputs-4.md", record)).chain(files.to_vec());
            all.map(|(name, text)| (name.to_owned(), text.to_owned()))
                .collect()
        };
        let codex = row("review", "codex", 10_000);
        let sonnet = row("review", "sonnet", 5_000);
        let mut failed = sonnet.clone();
        failed.key = "cli:s1:review:4:sonnet:2:failed".to_owned();
        let gone = "review sonnet ? ? ? ? ? ? ? ? 0.50 ? ?";
        assert_eq!(
            figures(&of(&[]), std::slice::from_ref(&sonnet)),
            [gone, "review panel ? ? ? ? ? ? ? ? 0.50 ? ?"]
        );
        assert_eq!(
            figures(&of(&[clean]), &[codex.clone(), sonnet.clone()]),
            [
                "review codex 0 0 0 0 0 0 0 - 1.00 0.00 -",
                gone,
                "review panel ? ? ? ? ? ? ? ? 1.50 ? ?"
            ]
        );
        assert_eq!(
            figures(&of(&[clean]), &[codex.clone(), sonnet, failed]),
            [
                "review codex 0 0 0 0 0 0 0 - 1.00 0.00 -",
                "review sonnet 0 0 0 0 0 0 0 - 1.00 0.00 -",
                "review panel 0 0 0 0 0 0 0 - 2.00 0.00 -"
            ]
        );
        // The ended-call file alone tells it too.
        for (result, shown) in [
            ("ok", "review sonnet ? ? ? ? ? ? ? ? ? ? ?"),
            ("failed", "review sonnet 0 0 0 0 0 0 0 - ? 0.00 -"),
        ] {
            let mut files = of(&[clean]);
            files.extend([ended(record, "sonnet", ("sonnet", 1), result)]);
            assert_eq!(figures(&files, std::slice::from_ref(&codex))[1], shown);
        }
    }

    /// In a check the part tells it, where the checker's own answer is there.
    #[test]
    fn a_substitutes_answer_that_is_gone_is_unknown() {
        let record = "step: s1\nround: 4\nrole: check\nsort: required\n";
        let clean = "heads: h\nsettled: 1\nlater: none\n".to_owned();
        let mut files: Files = [
            ("inputs-4.md".to_owned(), record.to_owned()),
            ("findings-4-opus.md".to_owned(), clean.clone()),
            ended(record, "opus", ("opus", 1), "ok"),
            ended(record, "codex", ("opus", 1), "ok"),
        ]
        .into_iter()
        .collect();
        let rows = [row("check", "opus", 10_000)];
        assert_eq!(
            figures(&files, &rows)[0],
            "check opus ? ? ? ? ? ? ? ? 1.00 ? ?"
        );
        let stood = clean.replace("settled:", "checked by: opus\nsettled:");
        files.insert("findings-4-codex.md".to_owned(), stood);
        assert_eq!(
            figures(&files, &rows)[0],
            "check opus 0 0 0 0 0 0 0 - 1.00 0.00 -"
        );
    }

    /// An ended call bound to another record of the same round is none of this
    /// one: it adds no reviewer and no charge.
    #[test]
    fn an_ended_call_of_another_record_is_not_measured() {
        let mut files = triaged(sorted_review(Ok(ANSWER)), "codex-1, sonnet-2");
        let whole = figures(&files, &rows());
        for result in ["failed", "ok"] {
            files.extend([ended("another record\n", "fable", ("fable", 2), result)]);
        }
        assert_eq!(figures(&files, &rows()), whole);
    }

    /// An ordinary review is its own reviewer's, whatever a line of it says.
    #[test]
    fn a_review_that_names_a_checker_is_its_own_reviewers() {
        let files = triaged(sorted_review(Ok(ANSWER)), "codex-1, sonnet-2");
        let whole = figures(&files, &rows());
        let mut named = files;
        let answer = named.get_mut("findings-4-codex.md").expect("an answer");
        *answer = answer.replacen("heads: h\n", "heads: h\nchecked by: fable\n", 1);
        assert_eq!(figures(&named, &rows()), whole);
    }

    /// Two kept claims of one title at two places, one fixed and the other
    /// withdrawn: one survivor, its own finder's.
    #[test]
    fn claims_of_one_title_are_settled_each_by_its_own_number() {
        let sha = "a".repeat(40);
        let mut files: Files = [
            ("inputs-4.md", "step: s1\nround: 4\nrole: check\nsort: required\n"),
            (
                "findings-4-codex.md",
                "heads: h\nsettled: 1\nlater: none\n## 7. blocking: Lost row (new)\nsrc/a.rs:3\n",
            ),
            (
                "findings-4-sonnet.md",
                "heads: h\nsettled: 2\nlater: none\n## 7. blocking: Lost row (new)\nsrc/b.rs:9\n",
            ),
            (
                "findings-4.md",
                "heads: h\nsettled: 1,2\nlater: none\n## 3. blocking: Lost row (new)\nraised by: codex\nsrc/a.rs:3\n## 4. blocking: Lost row (new)\nraised by: sonnet\nsrc/b.rs:9\n",
            ),
            ("findings-5.md", "heads: i\nsettled: 3,4\nlater: none\n"),
        ]
        .into_iter()
        .map(|(name, text)| (name.to_owned(), text.to_owned()))
        .collect();
        files.insert(
            "answers-4.md".to_owned(),
            format!("## 3. fixed in {sha}\nx\n## 4. disputed: no\nx\n"),
        );
        let batch = record::Batch::of_round(&files, 4)
            .expect("read")
            .expect("claims");
        let answer = "B001 | KEEP | harm | x\nB002 | KEEP | harm | x".to_owned();
        let text = batch.call_text(("s", "e"), &Ok(answer));
        files.insert(record::call_file(4, record::CALLS[0]), text);
        let record::State::Ended(sorted) = record::state(&files, 4).expect("a state") else {
            panic!("not ended");
        };
        files.insert(record::file(4), sorted.text);
        let survivors: Vec<Vec<String>> = rounds_of(&files, false)[0]
            .confirmed
            .iter()
            .map(|one| one.finders.iter().cloned().collect())
            .collect();
        assert_eq!(survivors, [["codex"]]);
    }

    #[test]
    fn what_no_record_or_charge_tells_stays_unknown() {
        let unsettled = figures(&sorted_review(Ok(ANSWER)), &rows()[..1]);
        assert_eq!(
            unsettled,
            [
                "review codex 2 1 0 1 0 ? ? ? 1.00 ? ?",
                "review sonnet 2 1 1 0 0 ? ? ? ? ? ?",
                "review panel 3 1 1 1 0 ? ? ? ≥ 1.00 ? ?",
            ]
        );
    }

    #[test]
    fn unfiltered_claims_are_no_survivors_and_leave_the_cost_shown() {
        let files = triaged(
            sorted_review(Err("no answer")),
            "codex-1, codex-2, sonnet-1, sonnet-2",
        );
        assert_eq!(
            figures(&files, &rows())[2],
            "review panel 3 0 0 0 3 0 1 0.00 1.50 0.30 -"
        );
    }

    #[test]
    fn an_earlier_round_that_nothing_sorted_is_not_measured() {
        let mut files = sorted_review(Ok(ANSWER));
        files.insert("inputs-4.md".to_owned(), "step: s1\nround: 4\n".to_owned());
        assert_eq!(figures(&files, &rows()), Vec::<String>::new());
    }

    #[test]
    fn a_checks_new_finding_survives_once_an_answer_fixes_it() {
        let files = |list: &[(&str, &str)]| -> Files {
            list.iter()
                .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
                .collect()
        };
        let list = "settled: 1\nlater: none\n## 3. blocking: Lost row (new)\nraised by: codex\n";
        let sha = "a".repeat(40);
        let fixed = format!("## 3. fixed in {sha}: x\n");
        let mut had = files(&[("findings-4.md", list)]);
        assert_eq!(fixed_after(&had, 4, 3), None);
        had.insert("answers-4.md".to_owned(), "## 3. disputed: no\n".to_owned());
        assert_eq!(fixed_after(&had, 4, 3), None);
        let settled = "settled: 3\nlater: none\n".to_owned();
        had.insert("findings-5.md".to_owned(), settled);
        assert_eq!(fixed_after(&had, 4, 3), Some(false));
        had.insert("answers-4.md".to_owned(), fixed);
        assert_eq!(fixed_after(&had, 4, 3), Some(true));
    }
}
