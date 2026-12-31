#[cfg(test)]
mod review_engine_gate_tests {
    use super::super::{
        claims::{Outcome, Sorting},
        decision::Decision,
        gate::{Agreed, Permitted},
        landing::Accounted,
        left::Cause,
        record::write,
        rounds_tests::review_engine_rounds_tests::{Child, KEEP, at, commit, due, job, repairs},
        subject::{Digest, Revision},
    };

    fn agreed(child: &Child) -> Result<Agreed, String> {
        child.history(Agreed::of)
    }

    fn refused(child: &Child, why: &str) {
        let said = agreed(child).expect_err("refused");
        assert!(said.contains(why), "{said}");
    }

    /// Claims that the judge kept and the negotiators settled as a repair.
    fn settled() -> Child {
        let mut child = Child::searched('a', 1);
        child.sorted(&[KEEP]);
        child.settled(true, false);
        child
    }

    /// Three rounds, the last of which settled one more repair.
    fn third() -> Child {
        let mut child = settled();
        for head in ['b', 'c'] {
            child.repaired(head, &[]);
            child.checked(true, 1);
            child.sorted(&[KEEP]);
            child.settled(true, false);
        }
        child
    }

    /// Acceptance 1: a review with nothing to repair lands on its sorting, and
    /// not without it.
    #[test]
    fn a_clean_review_rests_on_its_sorting() {
        let clean = Child::searched('a', 0);
        let mut discarded = Child::searched('a', 2);
        refused(&discarded, "the judge's call is due");
        discarded.sorted(&[Decision::DiscardMinor, Decision::DiscardFalse]);
        // A judge that never decided leaves its claims to the negotiators.
        let mut exhausted = Child::searched('a', 1);
        exhausted.sorted(&[KEEP]);
        exhausted.settled(false, false);
        let mut unsettled = exhausted.clone();
        unsettled.last().settlement = None;
        refused(&unsettled, "the discussion is due");
        for child in [&clean, &discarded, &exhausted] {
            let evidence = agreed(child).expect("agreed").landing(&[]).expect("lands");
            assert_eq!(evidence.prs[0].lands, commit('a'));
            assert_eq!(evidence.prs[0].since, []);
            write(&evidence).expect("a record");
        }

        // A missing decision, and one that was made at another head.
        let mut missing = discarded.clone();
        let claims = missing.last().claims.as_mut().expect("claims");
        let Sorting::Ended { groups, .. } = &mut claims.sorting else {
            panic!("unsorted");
        };
        groups.pop();
        agreed(&missing).expect_err("a claim without a decision");
        let mut elsewhere = exhausted.clone();
        elsewhere.last().claims.as_mut().expect("claims").revisions = at('b');
        refused(&elsewhere, "of other claims");
        refused(&Child::default(), "nobody has reviewed it");
    }

    /// The claims of a judge that was out go on as they are, and are settled.
    #[test]
    fn an_exhausted_sorter_leaves_every_claim_to_the_discussion() {
        let mut child = Child::searched('a', 1);
        child.sorted(&[KEEP]);
        let claims = child.last().claims.as_mut().expect("claims");
        let Sorting::Ended { groups, .. } = &mut claims.sorting else {
            panic!("unsorted");
        };
        groups[0].outcome = Outcome::Unfiltered;
        refused(&child, "the discussion is due");
    }

    /// Acceptance 1 and 8: a checked repair, and a last one that is on record.
    #[test]
    fn a_repair_is_checked_or_one_of_the_last() {
        let mut child = settled();
        refused(&child, "what round 1 settled isn't repaired: R1-B001");
        child.repaired('b', &[]);
        refused(&child, "the check of round 2 is due");
        child.checked(true, 0);
        let evidence = agreed(&child).expect("agreed");
        assert_eq!(evidence.permitted(true), Permitted::Check { round: 3 });
        assert_eq!(evidence.permitted(false), Permitted::TakeBack);
        let evidence = evidence.landing(&[]).expect("lands");
        assert_eq!(
            (&evidence.prs[0].reviewed, &evidence.prs[0].lands),
            (&commit('b'), &commit('b'))
        );
        assert_eq!((evidence.claims.len(), evidence.settlements.len()), (2, 1));
        // A check of other commits is none of this repair.
        let mut other = child.clone();
        let last = other.last();
        last.checked.as_mut().expect("check").revisions = at('c');
        last.claims.as_mut().expect("claims").revisions = at('c');
        refused(&other, "other commits");

        let mut child = third();
        refused(&child, "what round 3 settled isn't repaired: R3-B001");
        child.repaired('d', &[]);
        child.repaired('e', &[due(job("CI/test"))]);
        let last = agreed(&child).expect("agreed");
        assert_eq!(last.permitted(true), Permitted::LastRepair);
        assert_eq!(last.outside, [vec![], vec![job("CI/test")]]);
        assert_eq!(last.repaired(), [(job("CI/test"), at('d'))]);
        let now = Revision {
            base: commit('9'),
            ..at('f').remove(0)
        };
        let evidence = last.landing(&[(now, Digest::of("same"))]).expect("lands");
        let pr = &evidence.prs[0];
        assert_eq!((&pr.reviewed, &pr.lands), (&commit('c'), &commit('f')));
        let by: Vec<_> = pr.since.iter().map(|it| it.by.clone()).collect();
        let onto = commit('9');
        assert_eq!(
            by,
            [
                Accounted::LastRepair,
                Accounted::LastRepair,
                Accounted::Equivalent { onto }
            ]
        );
    }

    /// Acceptance 2: the author can't call a push the repair of an item that
    /// the round didn't settle.
    #[test]
    fn a_last_repair_is_of_something_that_was_settled() {
        let item = |name: &str| {
            let id = super::super::subject::ItemId::new(name).expect("item id");
            due(Cause::Item(id))
        };
        let mut child = third();
        child.repaired('d', &[]);
        child.push(repairs(3, 'e', &[item("R3-B001")]), false);
        refused(&child, "R3-B001 is called repaired after round 3");
        let mut child = third();
        child.repaired('d', &[item("R9-B001")]);
        refused(&child, "R9-B001 is called repaired after round 3");
    }

    /// Acceptance 4: a push that is proven to change nothing of the PR keeps
    /// the review, and the proof is in the evidence.
    #[test]
    fn an_equivalent_push_needs_no_check() {
        let mut child = settled();
        child.repaired('b', &[]);
        child.checked(true, 0);
        child.push(repairs(2, 'c', &[due(Cause::Conflict(commit('e')))]), true);
        let evidence = agreed(&child).expect("agreed").landing(&[]).expect("lands");
        let since = &evidence.prs[0].since;
        assert_eq!(since[0].by, Accounted::Equivalent { onto: commit('0') });
        assert_eq!(evidence.prs[0].lands, commit('c'));
    }
}
