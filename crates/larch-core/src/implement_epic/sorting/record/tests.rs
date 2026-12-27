#[cfg(test)]
mod record_tests {
    use super::super::*;
    use crate::implement_epic::{checks, settle::check_triage};

    const RECORD: &str = "step: 6\nround: 4\nrole: review\nsort: required\npr: x\n";

    fn files(entries: &[(&str, &str)]) -> Files {
        entries
            .iter()
            .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
            .collect()
    }

    /// Two reviewers: one shared finding, and one of their own each.
    fn reviewed() -> Files {
        files(&[
            ("inputs-4.md", RECORD),
            (
                "findings-4-codex.md",
                "heads: h\n\n## 1. not blocking: Lost row\nsrc/a.rs:3\nIt drops it.\n\n## 2. blocking: Bad word\nsrc/b.rs:9\n",
            ),
            (
                "findings-4-sonnet.md",
                "heads: h\n\n## 1. blocking: Old leak\nsrc/c.rs:1\n\n## 2. blocking: lost row\nsrc/a.rs:3\nA row goes.\n",
            ),
        ])
    }

    fn save(files: &mut Files, call: (Cli, u8), result: Result<&str, &str>) {
        let result = result.map(str::to_owned).map_err(str::to_owned);
        let batch = Batch::of_round(files, 4).expect("read").expect("claims");
        let text = batch.call_text(("s", "e"), &result);
        files.insert(call_file(4, call), text);
    }

    fn finish(files: &mut Files) -> Sorted {
        let State::Ended(sorted) = state(files, 4).expect("a state") else {
            panic!("not ended");
        };
        files.insert(file(4), sorted.text.clone());
        sorted
    }

    const ANSWER: &str = "B001 | KEEP | harm | a.rs:3 drops it\nB002 | DISCARD | minor | b.rs:9 a word\nB003 | FILE | older | c.rs:1 leaks";

    fn titles(sorted: &Sorted, route: Route) -> Vec<&str> {
        sorted
            .routed(route)
            .map(|claim| claim.title.as_str())
            .collect()
    }

    #[test]
    fn a_sorted_round_leaves_only_what_was_kept_as_blocking() {
        let mut files = reviewed();
        save(&mut files, (Cli::Opus, 1), Ok(ANSWER));
        let sorted = finish(&mut files);
        assert_eq!(titles(&sorted, Route::Keep), ["Lost row"]);
        assert_eq!(titles(&sorted, Route::File), ["Old leak"]);
        assert_eq!(titles(&sorted, Route::Discard), ["Bad word"]);
        assert!(
            sorted
                .text
                .contains("sorted: claims 3 keep 1 file 1 discard 1 unfiltered 0\n")
        );
        assert!(sorted.text.contains("raised B001: codex-1, sonnet-2\n"));
        let triage = |raised: &str| {
            let mut files = files.clone();
            files.insert(
                "triage-4.md".to_owned(),
                format!(
                    "heads: h\nreviewers: codex sonnet\n## 1. accepted: x\nraised: {raised}\nseverity: blocking\nfix 1a ({raised}): x\nwhy: y\n"
                ),
            );
            check_triage(4, &files, false)
        };
        assert_eq!(triage("codex-1, sonnet-2"), Ok(()));
        let faults = triage("codex-1, codex-2, sonnet-2").expect_err("discarded");
        assert!(faults[0].contains("`codex-2`"), "{faults:?}");
    }

    #[test]
    fn a_round_with_nothing_kept_reads_clean() {
        let mut files = reviewed();
        save(
            &mut files,
            (Cli::Opus, 1),
            Ok(
                "B001 | DISCARD | false | x\nB002 | DISCARD | minor | x\nB003 | DISCARD | older | x",
            ),
        );
        finish(&mut files);
        let text = retained(&files, 4, "codex", &files["findings-4-codex.md"]).expect("read");
        assert_eq!(text, "heads: h\n\nresult: none\n");
    }

    #[test]
    fn failed_calls_are_followed_in_order_and_end_unfiltered() {
        let mut files = reviewed();
        assert_eq!(state(&files, 4), Ok(State::Due(Cli::Opus, 1)));
        save(&mut files, (Cli::Opus, 1), Err("timed out\nafter 5s"));
        assert_eq!(state(&files, 4), Ok(State::Due(Cli::Opus, 2)));
        // A fault anywhere fails the whole answer.
        save(&mut files, (Cli::Opus, 2), Ok("B001 | KEEP | harm | x"));
        assert_eq!(state(&files, 4), Ok(State::Due(Cli::Sonnet, 1)));
        let mut substituted = files.clone();
        save(&mut substituted, (Cli::Sonnet, 1), Ok(ANSWER));
        assert_eq!(titles(&finish(&mut substituted), Route::Keep).len(), 1);
        save(&mut files, (Cli::Sonnet, 1), Err("exited 1"));
        let sorted = finish(&mut files);
        assert_eq!(sorted.verdicts, None);
        assert_eq!(titles(&sorted, Route::Keep).len(), 3);
        assert!(
            sorted
                .text
                .contains("call: opus 1 failed timed out after 5s\n")
        );
        assert!(
            sorted
                .text
                .contains("keep 0 file 0 discard 0 unfiltered 3\n")
        );
    }

    #[test]
    fn missing_or_altered_evidence_never_reads_as_no_finding() {
        let unread = |files: &Files| {
            retained(files, 4, "codex", &files["findings-4-codex.md"]).expect_err("refused")
        };
        let mut files = reviewed();
        assert!(unread(&files).contains("are not sorted"));
        save(&mut files, (Cli::Opus, 1), Ok(ANSWER));
        assert!(unread(&files).contains("there is no sort-4.md"));
        finish(&mut files);
        let mut altered = files.clone();
        let text = altered[&file(4)].replace("DISCARD", "KEEP");
        altered.insert(file(4), text);
        assert!(unread(&altered).contains("is not what its calls' files make"));
        for (name, from, to) in [
            ("inputs-4.md", "role: review", "role: check"),
            ("findings-4-sonnet.md", "Old leak", "New leak"),
        ] {
            let mut moved = files.clone();
            let text = moved[name].replace(from, to);
            moved.insert(name.to_owned(), text);
            assert!(unread(&moved).contains("sorted other claims"), "{name}");
        }
    }

    /// A call that a later file shows was made is never due again.
    #[test]
    fn a_missing_earlier_attempt_is_refused_by_name() {
        let mut files = reviewed();
        save(&mut files, (Cli::Opus, 1), Err("timed out"));
        save(&mut files, (Cli::Opus, 2), Ok(ANSWER));
        finish(&mut files);
        for kept in [
            &["sort-4-opus-2.md", "sort-4.md"][..],
            &["sort-4.md"],
            &["sort-4-opus-2.md"],
        ] {
            let mut lost = files.clone();
            lost.retain(|name, _| !name.starts_with("sort-") || kept.contains(&name.as_str()));
            let why = state(&lost, 4).expect_err("not due");
            assert!(
                why.contains("sort-4-opus-1.md") && why.contains("is missing"),
                "{why}"
            );
            assert_eq!(read(&lost, 4).map(|_| ()), Err(why));
        }
    }

    /// The last claim gone after a completed sorting is no clean round.
    #[test]
    fn a_sorting_with_no_claim_left_is_refused() {
        let mut files = reviewed();
        save(&mut files, (Cli::Opus, 1), Ok(ANSWER));
        finish(&mut files);
        for name in ["findings-4-codex.md", "findings-4-sonnet.md"] {
            files.insert(name.to_owned(), "heads: h\n\nresult: none\n".to_owned());
        }
        for left in [
            &["sort-4-opus-1.md", "sort-4.md"][..],
            &["sort-4.md"],
            &["sort-4-opus-1.md"],
        ] {
            let mut files = files.clone();
            files.retain(|name, _| !name.starts_with("sort-") || left.contains(&name.as_str()));
            let why = state(&files, 4).expect_err("not clean");
            assert!(why.contains(left[0]), "{why}");
            assert_eq!(read(&files, 4).map(|_| ()), Err(why.clone()));
            let text = &files["findings-4-codex.md"];
            assert_eq!(retained(&files, 4, "codex", text).map(|_| ()), Err(why));
        }
    }

    /// A regression two checkers raised is one finding, with both their texts,
    /// whether the judge kept it or none answered.
    #[test]
    fn a_merged_new_claim_of_a_check_gets_one_number() {
        let record = Inputs {
            step: "6".to_owned(),
            round: 4,
            role: "check".to_owned(),
            source: Some(3),
            prs: vec![
                inputs::PrInput::parse("o/r#7\topen\th\tb\to/r\ts\tmain\t-\t-").expect("a PR"),
            ],
            ..Inputs::default()
        };
        let check = |own: u32, title: &str, why: &str| {
            format!(
                "heads: h\nsettled: {own}\nlater: none\n\n## 7. blocking: {title} (new)\nsrc/a.rs:1\n{why}\n"
            )
        };
        let (codex, sonnet) = (
            check(1, "Lost row", "It drops."),
            check(2, "lost row", "Gone."),
        );
        let apart = format!("{sonnet}\n## 8. blocking: Lost row (new)\nsrc/b.rs:1\n");
        let mut files = files(&[
            (
                "findings-3.md",
                "heads: g\n## 1. blocking: a\nraised by: codex\n## 2. blocking: b\nraised by: sonnet\n",
            ),
            ("inputs-4.md", &record.text()),
            ("findings-4-codex.md", &codex),
            ("findings-4-sonnet.md", &apart),
        ]);
        let panel = ["codex".to_owned(), "sonnet".to_owned()];
        let want = "heads: h\nsettled: 1,2\nlater: none\n## 3. blocking: Lost row (new)\nraised by: codex, sonnet\nsrc/a.rs:1\nIt drops.\n\nsrc/a.rs:1\nGone.\n## 4. blocking: Lost row (new)\nraised by: sonnet\nsrc/b.rs:1\n";
        let mut kept = files.clone();
        save(
            &mut kept,
            (Cli::Opus, 1),
            Ok("B001 | KEEP | harm | x\nB002 | KEEP | harm | x"),
        );
        finish(&mut kept);
        for call in CALLS {
            save(&mut files, call, Err("no answer"));
        }
        finish(&mut files);
        for files in [kept, files] {
            let merged = checks::merge(3, 4, &panel, &files).expect("merged");
            assert_eq!(merged.text, want);
            assert_eq!(merged.blocking, 2);
        }
    }

    #[test]
    fn a_check_sorts_its_new_findings_alone() {
        let mut files = files(&[
            (
                "inputs-4.md",
                &RECORD.replace("role: review", "role: check"),
            ),
            (
                "findings-4-codex.md",
                "heads: h\nsettled: none\nlater: none\n\n## 1. blocking: Still there (open after round 3)\nx\n\n## 7. not blocking: Regressed (new)\nsrc/a.rs:1\n\n## 8. blocking: Word (new)\nsrc/b.rs:1\n",
            ),
        ]);
        save(
            &mut files,
            (Cli::Opus, 1),
            Ok("B001 | KEEP | ordinary | x\nB002 | DISCARD | minor | x"),
        );
        finish(&mut files);
        let text = retained(&files, 4, "codex", &files["findings-4-codex.md"]).expect("read");
        assert_eq!(
            text,
            "heads: h\nsettled: none\nlater: none\n\n## 1. blocking: Still there (open after round 3)\nx\n\n## 7. blocking: Regressed (new)\nsrc/a.rs:1\n\n"
        );
        assert!(checks::check_in_form("codex", &text));
    }

    #[test]
    fn an_earlier_larchs_round_and_a_clean_one_need_no_record() {
        let mut old = reviewed();
        old.insert("inputs-4.md".to_owned(), "role: review\n".to_owned());
        let text = &old["findings-4-codex.md"];
        assert_eq!(
            retained(&old, 4, "codex", text).as_deref(),
            Ok(text.as_str())
        );
        let clean = files(&[
            ("inputs-4.md", RECORD),
            ("findings-4-codex.md", "heads: h\n\nresult: none\n"),
        ]);
        assert_eq!(state(&clean, 4), Ok(State::Empty));
        assert_eq!(read(&clean, 4), Ok(None));
    }
}
