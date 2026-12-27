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
            let text = record::call_text(&files, 4, ("s", "e"), &result).expect("a call");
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
