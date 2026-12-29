//! A step whose owner hands it over at its push (#9828): the session takes it
//! through CI and the first review, whose one finding a new owner takes from
//! its triage to the merge.
use super::{
    baseline::baseline_tests::{advanced, finds_one, one_settled, opened, pass},
    harness::Harness,
    host_calls::Caller,
};
use larch_core::implement_epic::forge::ForgeKind;

/// The scenario on one forge; the harness, for the coverage gate.
pub fn transferred(kind: ForgeKind) -> Harness {
    opened(kind, false, |owner, head| {
        let session = owner.session;
        finds_one(session.harness);
        advanced(owner, head);
        assert_eq!(pass(session), ["start s1 issue", "go"]);
        assert_eq!(session.start_successor("s1", "more"), "s1 own 2");

        session.harness.acting(Caller::Owner);
        let seen = owner.verb("view", &[]);
        let pr = format!("pr {} {head}", owner.pr);
        for want in ["next round 1 triage", &pr] {
            assert!(seen.iter().any(|line| line == want), "{want}: {seen:?}");
        }
        // The review is made: the same command gives it again, with no job.
        let again = owner.verb("review-first", &["--prs", owner.pr]);
        for line in &again {
            if let Some(outcome) = line.strip_prefix("outcome ") {
                let cells: Vec<&str> = outcome.split('\t').collect();
                session.harness.keep_review_clone("s1", cells[0], cells[4]);
            }
        }
        assert!(
            again.iter().any(|line| line.starts_with("triage 1:")),
            "{again:?}"
        );
        let (fixed, counts) = one_settled(owner, head, true);
        owner.land(&fixed, &counts);

        session.harness.acting(Caller::Session);
        let recorded = session.record_handback("s1");
        assert_eq!(recorded.last().map(String::as_str), Some("next merged"));
    })
}
