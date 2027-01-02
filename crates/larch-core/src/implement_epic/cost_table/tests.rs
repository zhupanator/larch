#[cfg(test)]
mod cost_table_tests {
    use super::super::*;
    use std::collections::BTreeMap;

    /// A row keyed under session `key`, charged to `item` as `role`.
    fn row(key: &str, item: &str, role: &str, cost: u64, columns: &[(&str, &str)]) -> CostRow {
        let columns: BTreeMap<String, String> = columns
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        CostRow {
            key: key.to_owned(),
            item: item.to_owned(),
            role: role.to_owned(),
            cost: Amount::Known(cost.into()),
            description: format!("{item} {role}"),
            columns,
            ..CostRow::default()
        }
    }

    fn step(name: &str, lines: Option<u64>) -> StepInput {
        StepInput {
            name: name.to_owned(),
            state: StepState::Done,
            issue: Some(format!("o/widgets#{}", name.trim_start_matches('s'))),
            prs: vec![format!("o/widgets#1{}", name.trim_start_matches('s'))],
            kind: "-".to_owned(),
            lines,
            counts: [Some(1), Some(0), Some(0), Some(0), None],
        }
    }

    #[test]
    fn ratios_round_half_up_and_references_are_shortened() {
        assert_eq!(ratio(5, 10, 0), "1");
        assert_eq!(ratio(1, 8, 2), "0.13");
        assert_eq!(ratio(41_000, DOLLAR, 2), "4.10");
        assert_eq!(short_reference("g/sub/widgets!3"), "widgets!3");
        assert_eq!(short_reference("o/widgets#12"), "widgets#12");
        assert_eq!(thousands(1499), 1);
        assert_eq!(thousands(1500), 2);
    }

    #[test]
    fn an_even_median_is_the_mean_of_the_middle_two_in_numeric_order() {
        // 9.50 sorts before 10.53 by number, not by text.
        let mut values = vec![105_300, 95_000, 200_000, 10_000];
        let (mean, median) = mean_median(&mut values, DOLLAR).expect("figures");
        assert_eq!(median.show(2), "10.02");
        assert_eq!(mean.show(2), "10.26");
        assert!(mean_median(&mut [], DOLLAR).is_none());
    }

    #[test]
    fn columns_align_with_two_spaces_and_no_trailing_space() {
        let table = vec![
            vec!["a".to_owned(), "bb".to_owned(), "c".to_owned()],
            vec!["ddd".to_owned(), String::new(), String::new()],
        ];
        assert_eq!(align(&table), ["a    bb  c", "ddd"]);
    }

    #[test]
    fn a_session_table_counts_its_steps_and_its_shared_rows() {
        let key = "K";
        let rows = vec![
            row("K", "-", "loop", 10_000, &[]),
            row("K.1", "1", "session", 20_000, &[]),
            row(
                "K.1",
                "s1",
                "own",
                30_000,
                &[
                    ("peak", "151500"),
                    ("over_200k", "0"),
                    ("to_200k", "2"),
                    ("to_250k", "0"),
                    ("past_250k", "0"),
                ],
            ),
            row("K.1", "s1", "fix", 5_000, &[]),
            row("K.1", "-", "other", 1_000, &[]),
        ];
        let inputs = Inputs {
            own: key.to_owned(),
            sessions: vec![Charged {
                key: key.to_owned(),
                rows,
                ..Charged::default()
            }],
            started: vec!["s1".to_owned(), "s2".to_owned()],
            prices_read: Some("2026-12-01".to_owned()),
            steps: vec![step("s1", Some(100)), step("s2", None), step("s3", None)],
            ..Inputs::default()
        };
        let lines = render(&inputs);
        assert_eq!(
            lines[0],
            "Each step's cost, over session K; no cost recorded for step s2 (its dollars -) (dollars at list prices read 2026-12-01; k: thousands of tokens):"
        );
        let body = lines.join("\n");
        assert!(body.contains("\ns1  "), "{body}");
        assert!(!body.contains("\ns3  "), "{body}");
        let cells = |label: &str| -> Vec<String> {
            lines
                .iter()
                .find(|line| line.starts_with(&format!("{label}  ")))
                .expect(label)
                .split("  ")
                .filter(|cell| !cell.is_empty())
                .map(|cell| cell.trim().to_owned())
                .collect()
        };
        assert_eq!(
            cells("s1"),
            [
                "s1",
                "widgets#1",
                "widgets#11",
                "-",
                "100",
                "3.50",
                "3.00",
                "0.50",
                "0.00",
                "0.00",
                "0.00",
                "1",
                "0",
                "0",
                "0",
                "-",
                "152",
                "2",
                "0",
                "0",
                "-",
                "-",
                "-"
            ]
        );
        for (label, dollars) in [
            ("shared: the session agents", "2.00"),
            ("shared: the loop driver", "1.00"),
            ("shared: charged to no step", "0.10"),
            ("shared, in all", "3.10"),
            ("shared, a step", "1.55"),
            ("mean, the shared in", "5.05"),
            ("per 1,000 lines", "35.00"),
            ("per 1,000 lines, the shared in", "50.50"),
        ] {
            assert_eq!(cells(label), [label, dollars]);
        }
    }

    /// The costs of a step and of the epic's review, with protocol 3's own names.
    fn rows_by_duty() -> Vec<CostRow> {
        let call = |item: &str, name: &str, attempt: u32, model: &str, cost, tokens: [&str; 3]| {
            let (answer, role) = name.split_once(' ').expect("two words");
            let columns = [
                ("model", model),
                ("input", tokens[0]),
                ("cache_read", tokens[1]),
                ("output", tokens[2]),
                ("billing", "metered"),
            ];
            let key = format!("cli:{item}:{answer}:{attempt}.1:r1");
            row(&key, item, role, cost, &columns)
        };
        let (astra, sonnet, opus) = ("gpt-6.3-astra", "claude-sonnet-5-6", "claude-opus-5-6");
        let judge = "sort-1-child-judge.sort-1-1 sort-child-judge";
        vec![
            row("K.1", "s1", "own", 30_000, &[("model", opus)]),
            row("K.1", "s1", "fix", 5_000, &[("model", opus)]),
            row("K.1", "s1", "reader", 200, &[("model", opus)]),
            call(
                "s1",
                "findings-1-child-generic search-child-generic",
                1,
                astra,
                0,
                ["42000", "300000", "2000"],
            ),
            call(
                "s1",
                "findings-1-child-proposer search-child-proposer",
                1,
                sonnet,
                4_000,
                ["68000", "50000", "12000"],
            ),
            call("s1", judge, 1, opus, 2_500, ["22000", "21000", "3000"]),
            call("s1", judge, 2, opus, 900, ["7000", "56000", "1000"]),
            call(
                "s1",
                "check-2-child-generic check-child-generic",
                1,
                astra,
                700,
                ["27000", "441000", "1000"],
            ),
            call(
                "@cycle-1",
                "position-1-epic-peer position-epic-peer",
                1,
                "a-new-model",
                1_100,
                ["5000", "6000", "7000"],
            ),
            row(
                "cli:@q6:review:1:codex:1:ok",
                "@q6",
                "review-codex",
                8_000,
                &[
                    ("model", astra),
                    ("input", "9000"),
                    ("cache_read", "8000"),
                    ("output", "7000"),
                ],
            ),
        ]
    }

    /// #10705: under protocol 3 each row stands under its duty and its model, a step's
    /// dollars add up, and its tokens are those of the table by reviewer.
    #[test]
    fn named_reviewers_stand_under_their_duties() {
        let rows = rows_by_duty();
        assert!(rows[3..].iter().all(|row| costs::right(row).is_some()));
        let mut inputs = Inputs {
            own: "K".to_owned(),
            sessions: vec![Charged {
                key: "K".to_owned(),
                rows,
                ..Charged::default()
            }],
            steps: vec![step("s1", Some(100))],
            by_duty: true,
            ..Inputs::default()
        };
        let lines = render(&inputs);
        let cells = |label: &str| -> Vec<&str> {
            let line = lines.iter().find(|line| line.starts_with(label));
            let cells = line.expect(label).split("  ").map(str::trim);
            cells.filter(|cell| !cell.is_empty()).collect()
        };
        let header = cells("Step  ");
        assert_eq!(header[5..13], BY_DUTY);
        assert_eq!(
            header[22..],
            [
                "a-new-model k in/cached/out",
                "claude-opus-5-6 k in/cached/out",
                "claude-sonnet-5-6 k in/cached/out",
                "gpt-6.3-astra k in/cached/out",
            ]
        );
        let own = cells("s1  ");
        assert_eq!(
            own[5..13],
            [
                "4.33", "3.00", "0.50", "0.40", "0.34", "0.00", "0.07", "0.02"
            ]
        );
        assert_eq!(own[22..], ["-", "29/77/4", "68/50/12", "69/741/3"]);
        let epics = cells("@cycle-1  ");
        assert_eq!(
            epics[5..13],
            [
                "0.11", "0.00", "0.00", "0.00", "0.00", "0.11", "0.00", "0.00"
            ]
        );
        assert_eq!(epics[22..], ["5/6/7", "-", "-", "-"]);
        // Work that the operator ordered outside steps, by its own kind of key.
        let work = cells("@q6  ");
        assert_eq!(
            work[5..13],
            [
                "0.80", "0.00", "0.00", "0.80", "0.00", "0.00", "0.00", "0.00"
            ]
        );
        assert_eq!(work[22..], ["-", "-", "-", "9/8/7"]);
        // The judge's row of the other table is the sum of its two launches.
        assert_eq!(
            cells("child-judge  ")[3..9],
            ["2", "1", "0", "0", "29/77/4", "0.34"]
        );
        assert!(lines.contains(&SHARED_HAS.to_owned()));
        assert_eq!(
            lines.last().map(String::as_str),
            Some("Tried again: s1 sort-1-child-judge.sort-1-1.")
        );
        assert_eq!(cells("mean  ")[2], "4.33");

        // Protocol 2's table is as it was.
        inputs.by_duty = false;
        let lines = render(&inputs);
        let header = lines.iter().find(|line| line.starts_with("Step  "));
        assert!(header.is_some_and(|it| it.ends_with("Cursor k in/cached/out")));
        assert!(!lines.contains(&SHARED_HAS.to_owned()));
    }

    /// Work outside steps (#9184) gets its own row, `@<qref>`, after the
    /// steps, its agents and its CLI calls together; it is no step's and
    /// no shared cost.
    #[test]
    fn a_work_outside_steps_is_its_own_item() {
        let key = "K";
        let rows = vec![
            row("K.1", "s1", "own", 30_000, &[]),
            row("K.2", "@q6", "review", 12_000, &[]),
            row(
                "cli:@q6:review:1:codex:1:ok",
                "@q6",
                "review-codex",
                3_000,
                &[("input", "2000"), ("cache_read", "0"), ("output", "1000")],
            ),
            row("K.3", "-", "other", 1_000, &[]),
        ];
        let inputs = Inputs {
            own: key.to_owned(),
            sessions: vec![Charged {
                key: key.to_owned(),
                rows,
                ..Charged::default()
            }],
            started: vec!["s1".to_owned()],
            steps: vec![step("s1", Some(100)), step("q6", None)],
            ..Inputs::default()
        };
        let lines = render(&inputs);
        let cells = |label: &str| -> Vec<String> {
            lines
                .iter()
                .find(|line| line.starts_with(&format!("{label}  ")))
                .expect(label)
                .split("  ")
                .filter(|cell| !cell.is_empty())
                .map(|cell| cell.trim().to_owned())
                .collect()
        };
        let work = cells("@q6");
        assert_eq!(
            work[..6],
            ["@q6", "-", "-", "work", "-", "1.50"],
            "{work:?}"
        );
        assert_eq!(work.last().map(String::as_str), Some("-"));
        assert_eq!(work[work.len() - 3], "2/0/1");
        // The step named q6 is not charged the work's cost.
        assert!(
            !lines.iter().any(|line| line.starts_with("q6  ")),
            "{lines:?}"
        );
        assert_eq!(
            cells("shared: charged to no step"),
            ["shared: charged to no step", "0.10"]
        );
        // The mean is the steps' alone: s1's 3.00.
        assert_eq!(cells("mean")[2], "3.00");
    }

    /// Whole-transcript loop rows fold by transcript: the same `first`, and
    /// the same `first_id` when both rows have one. Interval rows sum.
    #[test]
    fn whole_transcript_loop_rows_fold_by_transcript() {
        let looped = |key: &str, cost: u64, first: &str, last: &str, id: &str| {
            let mut row = row(key, "-", "loop", cost, &[("first_id", id)]);
            row.first = first.to_owned();
            row.last = last.to_owned();
            row
        };
        let session = |key: &str, row: CostRow, whole_loop: bool| Charged {
            key: key.to_owned(),
            rows: vec![row],
            whole_loop,
            ..Charged::default()
        };
        let t1 = "2026-01-01T00:00:00Z";
        let t2 = "2026-01-02T00:00:00Z";
        let inputs = Inputs {
            all: true,
            sessions: vec![
                // Transcript 1: a version-58 row with no id, then two with it.
                session(
                    "A",
                    looped("A", 10_000, t1, "2026-01-01T01:00:00Z", "-"),
                    true,
                ),
                session(
                    "B",
                    looped("B", 20_000, t1, "2026-01-01T02:00:00Z", "r1"),
                    true,
                ),
                session(
                    "C",
                    looped("C", 30_000, t1, "2026-01-01T03:00:00Z", "r1"),
                    true,
                ),
                // The same first time but another first request: transcript 2.
                session(
                    "D",
                    looped("D", 4_000, t1, "2026-01-01T04:00:00Z", "r9"),
                    true,
                ),
                // Transcript 3, alone: counted, named in no clause.
                session(
                    "E",
                    looped("E", 5_000, t2, "2026-01-02T01:00:00Z", "r2"),
                    true,
                ),
                // An interval row: summed.
                session(
                    "F",
                    looped("F", 600, t2, "2026-01-02T02:00:00Z", "r3"),
                    false,
                ),
            ],
            ..Inputs::default()
        };
        let (spend, clauses) = loop_spend(&inputs);
        assert_eq!(spend, Amount::Known(30_000 + 4_000 + 5_000 + 600));
        assert_eq!(
            clauses,
            [
                "the loop driver of the version-58 sessions A, B, C from its newest row (session C's)"
            ]
        );
    }

    fn charged(key: &str, rows: Vec<CostRow>, missing: &[&str]) -> Charged {
        Charged {
            key: key.to_owned(),
            rows,
            missing: missing.iter().map(|what| (*what).to_owned()).collect(),
            ..Charged::default()
        }
    }

    /// The dollars of the row `label`: the `Dollars` cell of a step or work,
    /// the only cell of a shared row.
    fn shown(inputs: &Inputs, label: &str) -> String {
        let lines = render(inputs);
        let line = lines
            .iter()
            .find(|line| line.starts_with(&format!("{label}  ")))
            .unwrap_or_else(|| panic!("no {label}: {lines:?}"));
        let cells: Vec<&str> = line
            .split("  ")
            .map(str::trim)
            .filter(|cell| !cell.is_empty())
            .collect();
        (*cells.get(DOLLARS).unwrap_or(&cells[1])).to_owned()
    }

    #[test]
    fn the_phases_add_up_to_what_the_table_shows() {
        let rows = vec![
            row("K", "-", "loop", 10_000, &[]),
            row("K.1", "1", "session", 20_000, &[]),
            row("K.1", "s1", "own", 30_000, &[]),
            row("K.1", "b1", "own", 5_000, &[]),
            row("K.1", "@cycle-1", "review-codex", 7_000, &[]),
            row("K.1", "@repairs-1.repairs", "review-codex", 600, &[]),
            row("K.1", "@resolution.x1", "own", 80, &[]),
            row("K.1", "@closing.late-1", "own", 9, &[]),
            row("K.1", "@q6", "own", 100_000, &[]),
        ];
        let all: u128 = 10_000 + 20_000 + 30_000 + 5_000 + 7_000 + 600 + 80 + 9 + 100_000;
        let mut inputs = Inputs {
            all: true,
            sessions: vec![charged("K", rows, &[])],
            steps: vec![step("s1", None), step("b1", None)],
            ..Inputs::default()
        };
        let phase_of = |name: &str| match name {
            "b1" => Phase::Repairs,
            _ => Phase::Children,
        };
        let known = |sums: [u128; 5]| sums.map(Amount::Known);
        let sums = spent(&inputs, phase_of);
        assert_eq!(sums.phases, known([30_000, 7_000, 5_600, 80, 9]));
        assert_eq!(sums.shared, Amount::Known(130_000));
        assert_eq!(sums.total(), Amount::Known(all));
        for (at, (_, amount)) in sums.issues.iter().enumerate() {
            let name = &inputs.steps[at].name;
            assert_eq!(amount.show(dollars), shown(&inputs, name));
        }
        let mut short = inputs.clone();
        short
            .sessions
            .push(charged("L", Vec::new(), &["a costs comment"]));
        short.sessions[0]
            .rows
            .retain(|row| !row.item.starts_with("@cycle"));
        let sums = spent(&short, phase_of);
        assert_eq!(sums.phases[Phase::GrandReview as usize], Amount::Unknown);
        // A step that is done and has no cost on record leaves a lower bound.
        inputs.steps.push(step("s2", None));
        assert_eq!(shown(&inputs, "s2"), "-");
        let sums = spent(&inputs, phase_of);
        assert_eq!(sums.phases[0], Amount::AtLeast(30_000));
        assert_eq!(sums.total(), Amount::AtLeast(all));
    }

    #[test]
    fn a_work_beside_an_incomplete_session_is_at_least_what_is_shown() {
        let work = || vec![row("A.1", "@q6", "own", 12_000, &[])];
        let inputs = |second: Charged| Inputs {
            sessions: vec![charged("A", work(), &[]), second],
            ..Inputs::default()
        };
        let whole = inputs(charged("B", Vec::new(), &[]));
        assert_eq!(shown(&whole, "@q6"), "1.20");
        let short = inputs(charged("B", Vec::new(), &["a costs comment"]));
        assert_eq!(shown(&short, "@q6"), "≥ 1.20");
    }

    #[test]
    fn an_unpriced_own_session_leaves_the_shared_rows_lacking() {
        let mut inputs = Inputs {
            own: "B".to_owned(),
            own_unpriced: true,
            started: vec!["s1".to_owned()],
            steps: vec![step("s1", None)],
            ..Inputs::default()
        };
        let labels = [
            "shared: the session agents",
            "shared, in all",
            "shared, a step",
        ];
        for label in labels {
            assert_eq!(shown(&inputs, label), "?", "{label}");
        }
        let rows = vec![row("A.1", "1", "session", 20_000, &[])];
        inputs.sessions = vec![charged("A", rows, &[])];
        for label in labels {
            assert_eq!(shown(&inputs, label), "≥ 2.00", "{label}");
        }
        // What an earlier session charged the step stays known in the sums.
        let earlier = vec![row("A.1", "s1", "own", 10_000, &[])];
        inputs.sessions.push(charged("A2", earlier, &[]));
        let sums = spent(&inputs, |_| Phase::Children);
        let at_least = Amount::AtLeast(10_000);
        assert_eq!(sums.phases[Phase::Children as usize], at_least);
        assert!(sums.issues.iter().all(|(_, it)| *it == at_least));
        assert_eq!(sums.since.as_deref(), Some("B"));
    }

    #[test]
    fn what_two_sessions_recorded_counts_once() {
        let own = |key: &str, agent: &str, first_id: &str, cost: u64| {
            let ids = [
                ("agent", agent),
                ("first_id", first_id),
                ("last_id", "msg_9"),
            ];
            CostRow {
                first: "2026-01-01T00:01:00Z".to_owned(),
                last: "2026-01-01T00:02:00Z".to_owned(),
                ..row(key, "s1", "own", cost, &ids)
            }
        };
        let two = |one: CostRow, other: CostRow| Inputs {
            all: true,
            sessions: vec![charged("A", vec![one], &[]), charged("B", vec![other], &[])],
            steps: vec![step("s1", None)],
            ..Inputs::default()
        };
        let first = || own("A.1", "a", "msg_1", 20_000);
        for (other, dollars) in [
            (own("B.2", "a", "msg_1", 20_000), "2.00"),
            (own("B.2", "a", "msg_1", 10_000), "≥ 2.00"),
            (own("B.2", "b", "msg_1", 20_000), "2.00"),
            (own("B.2", "b", "msg_1", 30_000), "≥ 3.00"),
            (own("B.2", "b", "msg_2", 30_000), "5.00"),
            // An older record that names no agent.
            (own("B.2", "-", "-", 30_000), "≥ 3.00"),
        ] {
            let table = two(first(), other.clone());
            assert_eq!(shown(&table, "s1"), dollars, "{other:?}");
        }
        // Charged to two steps it is neither's, and counts once beside them.
        let other = CostRow {
            item: "s2".to_owned(),
            ..own("B.2", "a", "msg_1", 30_000)
        };
        let mut table = two(first(), other);
        table.steps.push(step("s2", None));
        for step in ["s1", "s2"] {
            assert_eq!(shown(&table, step), "?");
        }
        assert_eq!(shown(&table, "shared, in all"), "3.00");
    }
}
