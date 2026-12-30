//! A person merges a step's PR before any review of it (#10275): the session
//! asks the operator, whose word ends the step, not reviewed, and the epic.
use super::{baseline::baseline_tests::opened, harness::Harness, host_calls::Caller};
use crate::implement_epic_commands::Run;
use larch_core::implement_epic::{
    forge::{ChangeState, ForgeKind},
    table::{Review, StepState},
};
use std::path::Path;

/// The scenario on one forge; the harness, for the coverage gate.
pub fn merged_by_hand(kind: ForgeKind) -> Harness {
    opened(kind, false, |owner, head| {
        let (session, pr) = (owner.session, owner.pr);
        let harness = session.harness;
        owner.write("handback.md", &format!(
            "step: s1\nverdict: more\nmr: {pr}\nhead: {head}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: -\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 0\nblocking: -\nother: -\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: first review\nleft: none\n"
        ));
        harness.acting(Caller::Session);
        session.record_handback("s1");
        session.verb("step", &["review", "s1"]);
        let mut state = harness.world.forge.state();
        let change = state.changes.get_mut(pr).expect("pr");
        change.state = ChangeState::Merged;
        change.merge_commit = Some("c".repeat(40));
        drop(state);

        let asked = session.verb("settle-merged", &["--step", "s1"]);
        assert_eq!(asked[0], "waiting q1 added");
        session.checkpoint();
        let run = Run::open(Path::new(&session.run)).expect("run");
        let waiting = run.waiting().expect("waiting");
        let why = &waiting.last().expect("a question").why;
        assert!(why.contains(head), "{why}");
        harness.operator_answers(&format!("q1: {why}"), "accept unread");
        let dir = harness.loop_dir().display().to_string();
        let answer = ["--reference", "q1", "--answer", "accept unread"];
        harness.ok(&[&["loop-answer", "--loop", &dir][..], &answer].concat());
        let settled = session.verb("settle-merged", &["--step", "s1"]);
        assert!(settled.contains(&"step s1 done".to_owned()), "{settled:?}");
        session.checkpoint();
        // The harness holds what the epic then says to these tables.
        let (table, waiting, _) = harness.synced().expect("a sync");
        let step = table.get("s1").expect("s1");
        assert_eq!((step.state, step.review), (StepState::Done, Review::None));
        assert!(step.note.contains(head), "{}", step.note);
        assert!(waiting.is_empty(), "{waiting:?}");
    })
}
