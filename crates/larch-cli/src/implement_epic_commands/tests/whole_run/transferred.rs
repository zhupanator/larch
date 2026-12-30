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

#[cfg(test)]
mod transferred_tests {
    use super::super::{
        super::{
            lifts_landing::lifts_landing_tests::owe_pr,
            lifts_landing::lifts_landing_tests::owe_project, names,
        },
        baseline::baseline_tests::{advanced, opened, pass},
        play::{Owner, Session},
        served::{commit, commit_at, git, push},
    };
    use larch_core::implement_epic::forge::{Branch, ForgeKind};
    use std::{fs, path::PathBuf};

    const FORGES: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// The session's landing of the agreed step, recorded: the landing's last
    /// line and what `land-record` printed.
    fn landed(session: &Session, prs: &str, heads: &str) -> (String, Vec<String>) {
        let lines = session.verb("land", &["--step", "s1", "--prs", prs, "--heads", heads]);
        let file = session.step_dir("s1").join("land-1.out");
        fs::write(&file, lines.join("\n") + "\n").expect("output");
        let file = file.display().to_string();
        let recorded = session.verb("land-record", &["--step", "s1", "--file", &file]);
        session.checkpoint();
        (lines.last().expect("an end").clone(), recorded)
    }

    fn merges(session: &Session, pr: &str) -> usize {
        let state = session.harness.world.forge.state();
        let merge = format!("merge {pr}");
        state
            .calls
            .iter()
            .filter(|call| call.starts_with(&merge))
            .count()
    }

    /// Acceptance 6: an approval still owed holds the landing of an agreement
    /// that `advance` reached, as any other's.
    #[test]
    fn an_owed_approval_holds_the_landing_of_a_transferred_step() {
        for kind in FORGES {
            opened(kind, false, |owner, head| {
                let session = owner.session;
                advanced(owner, head);
                let world = &session.harness.world;
                owe_project(world, kind, names(kind).app);
                owe_pr(world, owner.pr);
                assert_eq!(pass(session), ["land s1", "go"]);
                let (last, _) = landed(session, owner.pr, head);
                assert!(last.starts_with("review-required "), "{last}");
                assert_eq!(merges(session, owner.pr), 0);
                let next = pass(session);
                assert!(!next.contains(&"land s1".to_owned()), "{next:?}");
            });
        }
    }

    /// Acceptance 6: a merge whose answer was lost is found on the forge and
    /// sent once.
    #[test]
    fn an_uncertain_merge_of_a_transferred_step_is_sent_once() {
        for kind in FORGES {
            opened(kind, false, |owner, head| {
                let session = owner.session;
                advanced(owner, head);
                let world = &session.harness.world;
                world.forge.state().lost_merges.insert(owner.pr.to_owned());
                assert_eq!(pass(session), ["land s1", "go"]);
                let (last, recorded) = landed(session, owner.pr, head);
                assert!(last.starts_with("merged"), "{last}");
                assert!(
                    recorded.iter().any(|line| line.starts_with("landed ")),
                    "{recorded:?}"
                );
                assert_eq!(merges(session, owner.pr), 1);
            });
        }
    }

    /// Acceptance 6: two PRs, the second on the first's branch, are reviewed
    /// and agreed in the owner's order at their own heads.
    #[test]
    fn a_transferred_stack_is_agreed_in_its_order() {
        for kind in FORGES {
            opened(kind, false, |owner, head| {
                let (session, first) = (owner.session, owner.pr);
                let (harness, n) = (session.harness, names(kind));
                let clones = fs::read_dir(session.step_dir("s1").join("clones"));
                let clone: PathBuf = clones
                    .expect("clones")
                    .next()
                    .expect("one")
                    .expect("one")
                    .path();
                git(&clone, &["checkout", "--quiet", "-b", "5-top"]);
                commit(&clone, "top.txt", "top\n");
                let second = format!("{}{}8", n.app, n.change);
                harness
                    .world
                    .forge
                    .add_change(&second, "5-top", &commit_at(&clone, "HEAD"));
                let top = push(harness, &clone, &second);
                let mut state = harness.world.forge.state();
                let below = state.changes[first].branch.clone();
                state.branches.insert(
                    format!("{}:{below}", n.app),
                    Branch {
                        head: head.to_owned(),
                        protected: false,
                        default: false,
                    },
                );
                let change = state.changes.get_mut(&second).expect("pr");
                change.base = below;
                change.base_commit = Some(head.to_owned());
                change.merge_base = Some(head.to_owned());
                "Part of #5.\n".clone_into(&mut change.description);
                drop(state);
                let (prs, heads) = (format!("{first},{second}"), format!("{head},{top}"));
                let both = Owner {
                    session,
                    step: "s1",
                    pr: &prs,
                };
                advanced(&both, &heads);
                let text = fs::read_to_string(session.step_dir("s1").join("handback.md"));
                let text = text.expect("hand-back");
                for want in [
                    "verdict: agreed".to_owned(),
                    format!("mr: {first}, {second}"),
                    format!("head: {head}, {top}"),
                ] {
                    assert!(text.lines().any(|line| line == want), "{want}: {text}");
                }
                assert_eq!(pass(session), ["land s1", "go"]);
            });
        }
    }
}
