//! Protocol 3's panel at a start (#9549): each setup is probed once, and a
//! session is told of the reviewers that are out by their ids.
#[cfg(test)]
mod panel_by_role_tests {
    use super::super::{
        super::{
            loop_ledger::loop_ledger_tests::{Loop, value},
            panel as answers,
        },
        panel::{FakePanel, Mode},
    };
    use crate::implement_epic_commands::bindings::{TEST_NEWEST_PROTOCOL, set_test_var};
    use larch_core::{
        implement_epic::forge::ForgeKind,
        review_engine::panel::{Panel, Setup},
    };

    #[test]
    fn a_shared_setup_is_asked_once_and_its_failure_is_everyones() {
        let root = tempfile::tempdir().expect("root"); // lint-tempfile-dir: ok a disposable panel per test
        let fake = FakePanel::new(root.path());
        let panel = Panel::shipped().expect("panel");
        let found = fake.probe_setups(&panel.setups()).expect("probed");
        let mut calls = fake.calls();
        calls.sort();
        assert_eq!(
            calls,
            [
                "claude auth status",
                "codex debug models",
                "codex login status"
            ]
        );
        let lines = panel.report(&found);
        assert!(
            lines.contains(&"reviewer epic-data ok claude claude-sonnet-5-6 high".to_owned()),
            "{lines:?}"
        );
        assert!(
            lines.contains(&"billing codex gpt-6.3-astra high subscription".to_owned()),
            "{lines:?}"
        );
        assert_eq!(lines.len(), panel.reviewers().len() + found.len());

        fake.set("claude", Mode::LoggedOut);
        let sonnet: Vec<Setup> = panel
            .setups()
            .into_iter()
            .filter(|setup| setup.model.contains("sonnet"))
            .collect();
        let before = fake.calls().len();
        let found = fake.probe_setups(&sonnet).expect("probed");
        assert_eq!(fake.calls().len(), before + 1);
        assert!(
            found[0]
                .unavailable
                .as_ref()
                .is_some_and(|why| why.contains("not logged in")),
            "{found:?}"
        );
    }

    #[test]
    fn a_session_of_protocol_3_learns_which_reviewers_are_out() {
        let looped = Loop::new(ForgeKind::GitHub);
        // Set after the loop, which gives this thread its own environment.
        set_test_var(TEST_NEWEST_PROTOCOL, "3");
        let start = |down: &[&str], prices: Option<&str>| {
            looped.start_probing(
                &looped.scratch(),
                Some("2"),
                &|| Ok(answers(down)),
                prices,
                None,
                None,
            )
        };
        let why = start(&["codex", "opus"], None).expect_err("no independent reviewer");
        assert!(why.contains("child-generic-substitute"), "{why}");
        assert!(!looped.dir().exists(), "nothing is written");
        // The operator's price file is protocol 2's.
        let lines = start(&["sonnet"], Some("/none.tsv")).expect("the other finder is there");
        assert_eq!(value(&lines, "session"), "1");
        let down: Vec<&str> = lines
            .iter()
            .filter_map(|line| line.strip_prefix("panel\t")?.split('\t').next())
            .collect();
        assert_eq!(
            down,
            [
                "child-proposer",
                "child-judge-substitute",
                "epic-requirements",
                "epic-data",
                "epic-state",
                "epic-security",
                "epic-tests",
                "epic-judge-substitute"
            ]
        );
    }
}
