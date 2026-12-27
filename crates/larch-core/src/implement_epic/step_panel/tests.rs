#[cfg(test)]
mod step_panel_tests {
    use super::super::*;

    fn names(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    /// Acceptance 1 of #9990, from the pins the skill ships.
    #[test]
    fn every_step_gets_codex_and_sonnet_and_each_added_reviewer_once() {
        let pins = PanelPins::shipped().expect("the shipped pins");
        let added = reviewers(&names(&["fable", "fable"]), &pins).expect("fable");
        assert_eq!(panel(None, &[]), ORDINARY);
        let with_fable = panel(None, &added);
        assert_eq!(panel_line(&with_fable), "panel codex sonnet fable");
        assert_eq!(panel(Some(with_fable.clone()), &[]), with_fable);
        assert_eq!(panel(Some(with_fable.clone()), &added), with_fable);
    }

    #[test]
    fn opus_is_owed_only_where_no_ordinary_reviewer_gave_the_review() {
        let given = ["codex", "sonnet", "fable"];
        assert_eq!(
            unread_ordinary(&given, |name| name == "fable"),
            Some(vec!["codex", "sonnet"])
        );
        assert_eq!(unread_ordinary(&given, |name| name == "sonnet"), None);
        let earlier = unread_ordinary(&["cursor", "codex"], |_| false);
        assert_eq!(earlier, Some(vec!["codex", "cursor"]));
        assert_eq!(unread_ordinary(&["fable"], |_| false), None);
    }

    #[test]
    fn an_added_reviewer_is_one_the_pins_list() {
        let pins = PanelPins::shipped().expect("the shipped pins");
        for name in ["gemini", "cursor"] {
            assert_eq!(
                reviewers(&names(&[name]), &pins),
                Err(format!(
                    "unknown reviewer `{name}`: reviewers.tsv lists codex sonnet opus fable"
                ))
            );
        }
    }

    #[test]
    fn only_a_panel_note_tells_the_panel() {
        let risky = "- 2026-01-01T00:01:00Z risk: risky it lands\n";
        assert_eq!(last_panel(risky), None);
        let noted = format!(
            "{risky}- 2026-01-01T00:02:00Z note: {}\n",
            panel_note(&[Cli::Codex, Cli::Cursor])
        );
        assert_eq!(last_panel(&noted), Some(vec![Cli::Codex, Cli::Cursor]));
    }
}
