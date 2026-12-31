//! What a refusal says (#10631): `refused` once, whose verb, and the value
//! that was wrong.
#[cfg(test)]
pub(in crate::implement_epic_commands::tests) mod refusals_tests {
    use super::super::loop_ledger::loop_ledger_tests::Loop;
    use crate::implement_epic_commands::{
        AgentIdArgs, addressing,
        binding::Pace,
        granting::{end_all_from, give_from},
        origins::{record_report, record_word},
        refusal,
    };
    use larch_core::implement_epic::forge::ForgeKind;

    /// `error` is told as `verb`'s own refusal, with `refused` once.
    pub(in crate::implement_epic_commands::tests) fn told_once(verb: &str, error: &str) {
        let told = refusal(error);
        assert!(told.starts_with(&format!("refused {verb}: ")), "{told}");
        assert_eq!(told.matches("refused").count(), 1, "{told}");
    }

    #[test]
    fn each_loop_verb_says_refused_once() {
        let looped = Loop::new(ForgeKind::GitHub);
        looped.start();
        let pace = Pace::fake(0);
        for dir in [looped.scratch().join("none"), looped.dir()] {
            let refused = [
                ("loop-word", record_word(&dir, "Go.", &[], &pace)),
                ("loop-grant", give_from(&dir, "a/app", "Go.", &[], &pace)),
                ("loop-hold", end_all_from(&dir, "Go.", &[], &pace)),
                (
                    "loop-report",
                    record_report(&dir, "a", " ", looped.root(), &pace),
                ),
            ];
            for (verb, result) in refused {
                told_once(verb, &result.expect_err(verb));
            }
        }
        let error = addressing::agent_id_of(&AgentIdArgs {
            run: None,
            step: None,
            dir: Some(looped.scratch().join("none")),
            transcripts: None,
        })
        .expect_err("no loop");
        told_once("agent-id", &error);
    }

    #[test]
    fn loop_report_shows_the_agent_it_was_given() {
        let looped = Loop::new(ForgeKind::GitHub);
        looped.start();
        let given = "Epic 7 resumption";
        let error = record_report(&looped.dir(), given, "Done.", looped.root(), &Pace::fake(0))
            .expect_err("a name");
        assert_eq!(
            refusal(&error),
            "refused loop-report: `Epic 7 resumption` is no agent id: take it from the notice of the agent's end, or from `agent-id`; nothing recorded"
        );
        assert!(!looped.dir().join("reports.tsv").exists());
    }
}
