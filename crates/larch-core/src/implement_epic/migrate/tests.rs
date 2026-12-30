#[cfg(test)]
mod migrate_tests {
    use super::super::*;

    const A: &str = "abcdef0123456789abcdef0123456789abcdef01";

    #[test]
    fn short_heads_are_seven_to_thirty_nine_hex_digits() {
        assert!(is_short_head("abcdef0"));
        assert!(is_short_head(&A[..39]));
        assert!(!is_short_head("abcdef"));
        assert!(!is_short_head(A));
        assert!(!is_short_head("abcdefg"));
    }

    fn agreed(kind: StepKind) -> Step {
        let mut step = Step::new("s1", kind, Some("o/r#1"));
        step.state = StepState::Agreed;
        step.review = Review::Agreed;
        step.mr = vec!["#5".to_owned()];
        step.head = vec![A.to_owned()];
        step.rounds = 2;
        step
    }

    #[test]
    fn agreed_steps_move_by_kind() {
        assert_eq!(
            agreed_move(&agreed(StepKind::Issue), false),
            Some(AgreedMove::BackToReview)
        );
        assert_eq!(
            agreed_move(&agreed(StepKind::Issue), true),
            Some(AgreedMove::Keep)
        );
        assert_eq!(
            agreed_move(&agreed(StepKind::Reformat), false),
            Some(AgreedMove::Keep)
        );
        assert_eq!(
            agreed_move(&agreed(StepKind::Skill), false),
            Some(AgreedMove::Untouched)
        );
        assert_eq!(
            agreed_move(&agreed(StepKind::Chore), false),
            Some(AgreedMove::Untouched)
        );
        assert_eq!(
            agreed_move(&agreed(StepKind::Person), false),
            Some(AgreedMove::Untouched)
        );
    }

    #[test]
    fn a_disputed_or_unagreed_step_is_not_moved() {
        let mut disputed = agreed(StepKind::Issue);
        disputed.review = Review::Disputed;
        assert_eq!(agreed_move(&disputed, false), None);
        let mut merged = agreed(StepKind::Issue);
        merged.state = StepState::Merged;
        assert_eq!(agreed_move(&merged, false), None);
    }

    #[test]
    fn back_to_review_keeps_prs_heads_and_rounds() {
        let mut step = agreed(StepKind::Issue);
        send_back_to_review(&mut step);
        assert_eq!(step.state, StepState::Review);
        assert_eq!(step.review, Review::None);
        assert_eq!(step.mr, vec!["#5".to_owned()]);
        assert_eq!(step.head, vec![A.to_owned()]);
        assert_eq!(step.rounds, 2);
    }

    #[test]
    fn recorder_only_findings_files_count_no_round() {
        assert!(!counts_review_round(
            "# Findings\n\n## 1. blocking: CI failed after agreement\n\nred\n"
        ));
        assert!(!counts_review_round(
            "## 1. blocking: #12 conflicts at landing\n"
        ));
        assert!(!counts_review_round(
            "## 1. blocking: CI failed after agreement\n## 2. blocking: CI failed after agreement\n"
        ));
        assert!(counts_review_round(
            "## 1. blocking: CI failed after agreement\n## 2. blocking: off by one\n"
        ));
        assert!(counts_review_round("## 1. other: wording\n"));
        assert!(counts_review_round("no findings\n"));
    }

    #[test]
    fn version_58_rounds_are_findings_files_of_no_protocol_two_round() {
        let files: Vec<(&str, &str)> = vec![
            (
                "findings-1.md",
                "heads: abc\nread: a.rs\n## 1. blocking: off by one\n",
            ),
            ("answers-1.md", "## 1. fixed in abcdef1\n"),
            (
                "findings-2.md",
                "## 1. blocking: CI failed after agreement\nred\n",
            ),
            ("findings-3.md", "heads: abc\nread: a.rs\n"),
            ("findings-4-codex.md", "## 1. blocking: x\n"),
            ("findings-4.md", "heads: abc\n## 1. blocking: x\n"),
            ("findings-5.md", "settled: 1\nlater: none\n"),
            ("findings-6.md", "## 1. blocking: the job lint failed\n-\n"),
            // A version-58 reviewer's finding that only begins like a red job's.
            (
                "findings-11.md",
                "## 1. blocking: the job queue drops work\n",
            ),
            ("triage-7.md", "reviewers: codex\n"),
            ("findings-7.md", "heads: abc\n## 1. blocking: kept\n"),
            ("after-8.md", "after: 6\n"),
            ("findings-8.md", "## 1. blocking: y\n"),
            ("findings-9.md", "after: 6\n## 1. blocking: y\n"),
            (
                "findings-10.md",
                "## 1. blocking: a conflict with main at landing: a.rs\n",
            ),
        ];
        let names: Vec<String> = files.iter().map(|(name, _)| (*name).to_owned()).collect();
        let read = |name: &str| {
            files
                .iter()
                .find(|(file, _)| *file == name)
                .map(|(_, text)| (*text).to_owned())
        };
        assert_eq!(version_58_rounds(&names, read), [1, 3, 11]);
        assert_eq!(
            crate::implement_epic::rounds::cap_rounds(&names, read, false),
            [4, 5]
        );
        assert_eq!(
            crate::implement_epic::rounds::cap_rounds(&names, read, true),
            [1, 3, 4, 5, 11]
        );
    }

    #[test]
    fn the_migrated_line_names_steps_or_a_dash() {
        assert_eq!(
            migrated_line("2026-12-16T00:00:00Z", &["s1".to_owned(), "s2".to_owned()]),
            "Migrated from protocol 1 at 2026-12-16T00:00:00Z: s1 s2"
        );
        assert_eq!(
            migrated_line("2026-12-16T00:00:00Z", &[]),
            "Migrated from protocol 1 at 2026-12-16T00:00:00Z: -"
        );
    }

    #[test]
    fn lines_render_and_summarize() {
        let lines = vec![
            Line::Head {
                step: "s3".into(),
                pr: "#5".into(),
                short: "abcdef01".into(),
                full: A.into(),
            },
            Line::Review { step: "s3".into() },
            Line::Kept {
                step: "s5".into(),
                why: "disputed review".into(),
            },
            Line::Note("migration warning: a file".into()),
        ];
        let rendered: Vec<String> = lines.iter().map(Line::render).collect();
        assert_eq!(
            rendered,
            vec![
                format!("head s3 #5 abcdef01 {A}"),
                "review s3: agreed under protocol 1, no panel evidence".to_owned(),
                "kept s5 disputed review".to_owned(),
                "migration warning: a file".to_owned(),
            ]
        );
        assert_eq!(
            summary("/l/migration.md", &lines),
            "migration\t/l/migration.md\t0\t1\t0"
        );
    }
}
