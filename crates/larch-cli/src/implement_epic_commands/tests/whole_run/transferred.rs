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
            check, lifts_landing::lifts_landing_tests::owe_pr,
            lifts_landing::lifts_landing_tests::owe_project, names,
        },
        baseline::baseline_tests::{advanced, handed_over, opened, pass},
        play::{Owner, Session},
        served::{commit, commit_at, git, push},
    };
    use crate::implement_epic_commands::{
        Run,
        bindings::{TEST_NEWEST_PROTOCOL, set_test_var},
        cleaning::clones_of,
    };
    use larch_core::implement_epic::{
        ci::{Check, Conclusion},
        forge::{Branch, ForgeKind},
    };
    use std::{
        fs,
        path::{Path, PathBuf},
    };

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
                owe_pr(&world.forge, owner.pr);
                assert_eq!(pass(session), ["land s1", "go"]);
                let (last, _) = landed(session, owner.pr, head);
                assert!(last.starts_with("review-required "), "{last}");
                assert_eq!(merges(session, owner.pr), 0);
                let next = pass(session);
                assert!(!next.contains(&"land s1".to_owned()), "{next:?}");
            });
        }
    }

    /// #10500: a transferred push that turns red under protocol 3 is a round with
    /// every fault, posted, that an owner repairs.
    #[test]
    fn a_red_transferred_push_is_a_whole_red_round() {
        for kind in FORGES {
            opened(kind, false, |owner, head| {
                let session = owner.session;
                let world = &session.harness.world;
                // The run and the loop that it is of.
                let protocol = |protocol: &str| {
                    let runs = Path::new(&session.run).parent().expect("runs");
                    for dir in fs::read_dir(runs).expect("runs") {
                        let file = dir.expect("a directory").path().join("protocol");
                        if file.exists() {
                            fs::write(file, format!("{protocol}\n")).expect("protocol");
                        }
                    }
                };
                let failed = |id: &str, name| Check {
                    job: id.to_owned(),
                    ..check(name, Conclusion::Failure)
                };
                let project = names(kind).app;
                let checks = vec![failed("11", "unit"), failed("12", "lint")];
                world.forge.script_checks(project, head, vec![checks]);
                let log = "error[E0425]: cannot find function `gone`\n   --> src/b.rs:9:5\n\nerror: could not compile `b`\n";
                let key = format!("{project}#11");
                world.forge.state().job_logs.insert(key, log.to_owned());
                handed_over(owner, head);
                // Of protocol 3 for this one command, whose part it is.
                set_test_var(TEST_NEWEST_PROTOCOL, "3");
                protocol("3");
                // No clone of this owner is there to review.
                let run = Run::open(Path::new(&session.run)).expect("run");
                for clone in clones_of(&run, "s1").0 {
                    fs::remove_dir_all(clone).expect("the clone");
                }
                session.verb("advance", &["--step", "s1", "--job", "advance-1"]);
                protocol("2");
                set_test_var(TEST_NEWEST_PROTOCOL, "2");
                let dir = session.step_dir("s1");
                let text = |name: &str| fs::read_to_string(dir.join(name)).expect(name);
                let handback = text("handback.md");
                assert!(handback.contains("next: first review: "), "{handback}");
                assert!(text("owed-1.json").contains("red"));
                let found = text("findings-1.md");
                for part in ["cannot find function `gone`", "the log of ci/lint"] {
                    assert!(found.contains(part), "{part}: {found}");
                }
                assert!(text("red-1.json").contains(head));
                let posted = world.forge.state().changes[owner.pr].comments.clone();
                assert!(
                    posted
                        .iter()
                        .any(|it| it.body.contains("the red group r1-g1"))
                );
            });
        }
    }

    /// Acceptance 6: a merge whose answer was lost is found on the forge and
    /// sent once. On one forge: `a_lost_answer_is_settled_by_the_pr_itself` has
    /// both.
    #[test]
    fn an_uncertain_merge_of_a_transferred_step_is_sent_once() {
        let kind = ForgeKind::GitLab;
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

    /// Acceptance 6: two PRs, the second on the first's branch, are reviewed
    /// and agreed in the owner's order at their own heads. On GitLab alone:
    /// there a head's checks are read by its own merge request.
    #[test]
    fn a_transferred_stack_is_agreed_in_its_order() {
        let kind = ForgeKind::GitLab;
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
