//! What a refusal says (#10631): `refused` once, whose verb, and the value
//! that was wrong.
#[cfg(test)]
pub(in crate::implement_epic_commands::tests) mod refusals_tests {
    use super::super::loop_ledger::loop_ledger_tests::Loop;
    use crate::implement_epic_commands::{
        AgentIdArgs, addressing,
        binding::Pace,
        call_forms::{beside, hide_values},
        granting::{end_all_from, give_from},
        handles,
        origins::{record_report, record_word},
        refusal,
    };
    use larch_core::implement_epic::{blocks::write_block, forge::ForgeKind, rules::insert_entry};
    use std::ffi::OsString;

    /// `error` is told with `refused` once.
    pub(in crate::implement_epic_commands::tests) fn once(error: &str) {
        let told = refusal(error);
        assert_eq!(told.matches("refused").count(), 1, "{told}");
    }

    /// `error` is told as `verb`'s own refusal, with `refused` once.
    pub(in crate::implement_epic_commands::tests) fn told_once(verb: &str, error: &str) {
        let told = refusal(error);
        assert!(told.starts_with(&format!("refused {verb}: ")), "{told}");
        once(error);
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

    /// The call's words kept as `main` keeps them, and the line made as
    /// `run` makes it: one word is told as given, several can be anybody's
    /// text.
    #[test]
    fn loop_report_tells_the_agent_it_was_given() {
        let looped = Loop::new(ForgeKind::GitHub);
        looped.start();
        for (given, told) in [("bad:id", "bad:id"), ("Epic 7 resumption", "<agent>")] {
            let words = ["loop-report", "--agent", given, "--report", "Done."];
            handles::expand(words.map(OsString::from).to_vec()).expect("no handle");
            let error = record_report(&looped.dir(), given, "Done.", looped.root(), &Pace::fake(0))
                .expect_err("no id");
            assert_eq!(
                refusal(&hide_values(&error)),
                format!(
                    "refused loop-report: `{told}` is no agent id: take it from the notice of the agent's end, or from `agent-id`; nothing recorded"
                )
            );
        }
        assert!(!looped.dir().join("reports.tsv").exists());
    }

    /// A call that its verb refuses and that fits no form is told both, with
    /// `refused` once.
    #[test]
    fn the_forms_beside_a_refusal_say_it_no_second_time() {
        let words = "brief --run r --work q1 --step s1 --role review --template f";
        let words = words.split(' ').map(OsString::from).collect();
        handles::expand(words).expect("no handle");
        let beside = beside(true);
        assert_eq!(beside[0], "brief: not in this call: --step");
        assert!(!beside.concat().contains("refused"), "{beside:?}");
    }

    /// A list that isn't there is a result on stdout, which doesn't say
    /// `refused`: then the lines beside it do.
    #[test]
    fn the_forms_beside_a_result_say_refused() {
        let words = "check-worker --kind answers --file f --fixed 0 --disputed 0 --later 0";
        let words = words.split(' ').map(OsString::from).collect();
        handles::expand(words).expect("no handle");
        let beside = beside(false);
        assert_eq!(
            beside[0],
            "refused check-worker: missing: --run, --step, --findings"
        );
    }

    #[test]
    fn a_malformed_description_says_refused_once() {
        let marker = "<!-- larch:epic-proposal:start -->";
        for refused in [
            write_block(marker, "state", Some("S")),
            insert_entry("Goal.\n", &[marker.to_owned()]),
        ] {
            let error = refused.expect_err("malformed");
            assert!(error.contains("can't be written"), "{error}");
            once(&error);
        }
    }
}
