#[cfg(test)]
mod land_tests {
    use super::super::{
        Agreed, Checks, LandForge, Landing, Look, May, Merge, Obstacle, Own, Stopped, change_own,
        give_up, land, refused, replace_agent, set,
    };
    use crate::{
        implement_epic::forge::RunFuture,
        red_main::{
            claim::{Change, Claim, Me, Repair},
            enter::{
                ChangeNow, Entry,
                tests::enter_tests::{Fake, Session, block_on, commit, done, session},
            },
        },
    };
    use std::sync::Mutex;

    /// The pull request 7, and what GitHub answers to its merge.
    struct Pull {
        look: Mutex<Look>,
        merge: Merge,
        merges: Mutex<Vec<(u64, String)>>,
    }

    const MAY: May<'static> = May {
        merge: true,
        stopped: &|| Ok(None),
    };

    impl LandForge for Pull {
        fn look(&self, _: u64, _: Option<u64>) -> RunFuture<'_, Look> {
            done(self.look.lock().expect("a look").clone())
        }

        fn merge<'a>(
            &'a self,
            number: u64,
            head: &'a str,
            stopped: Stopped<'a>,
        ) -> RunFuture<'a, Merge> {
            if let Some(merge) = refused(stopped).transpose() {
                return Box::pin(std::future::ready(merge));
            }
            let merge = (number, head.to_owned());
            self.merges.lock().expect("merges").push(merge);
            done(self.merge.clone())
        }

        fn leave_queue(&self, _: u64) -> RunFuture<'_, ()> {
            self.change(|look| look.is_queued = false);
            done(())
        }

        fn owes_approval(&self, _: u64) -> RunFuture<'_, bool> {
            done(false)
        }
    }

    impl Pull {
        fn change(&self, change: impl FnOnce(&mut Look)) {
            change(&mut self.look.lock().expect("a look"));
        }

        fn merges(&self) -> usize {
            self.merges.lock().expect("merges").len()
        }
    }

    /// A red main that session `a` repairs, and its pull request, all green.
    fn repair(a: &Session, merge: Merge) -> (Fake, Pull) {
        let fake = Fake::default();
        fake.red(2, "x::bin one");
        let entered = fake.enter(&a.at(0));
        assert_eq!(entered.entry, Entry::Mine);
        let look = Look {
            now: ChangeNow::Open { head: commit(70) },
            branch: entered.branch().expect("a branch"),
            is_ours: true,
            is_draft: false,
            is_queued: false,
            obstacle: None,
            checks: Checks::Passed,
        };
        let pull = Pull {
            look: Mutex::new(look),
            merge,
            merges: Mutex::default(),
        };
        (fake, pull)
    }

    fn step(fake: &Fake, pull: &Pull, me: &Me<'_>) -> Landing {
        step_of(fake, pull, me, false)
    }

    fn step_of(fake: &Fake, pull: &Pull, me: &Me<'_>, is_last: bool) -> Landing {
        let own = Own {
            token: me.token,
            now: me.now,
            waited: 0,
        };
        let generation = fake.claim().map_or(0, |claim| claim.generation);
        let head = &commit(70);
        let agreed = Agreed {
            number: 7,
            head,
            generation,
        };
        let may = May {
            merge: me.may_merge,
            ..MAY
        };
        block_on(land(fake, pull, own, agreed, may, is_last)).expect("an answer")
    }

    fn done_as(number: u64) -> Merge {
        Merge::Merged {
            commit: commit(number),
        }
    }

    #[test]
    fn a_repair_is_merged_at_its_reviewed_head_and_proven_by_main() {
        let a = session("a");
        let (fake, pull) = repair(&a, done_as(3));
        let merged = Landing::Merged { commit: commit(3) };
        assert_eq!(step(&fake, &pull, &a.at(1)), merged);
        // Asked again, it merges nothing twice.
        assert_eq!(step(&fake, &pull, &a.at(2)), merged);
        assert_eq!(*pull.merges.lock().expect("merges"), [(7, commit(70))]);
        assert_eq!(fake.enter(&a.at(3)).entry, Entry::Verifying);
        fake.green(3);
        assert_eq!(fake.enter(&a.at(4)).entry, Entry::Green);
        assert_eq!(fake.claim(), None);
        assert!(!fake.issues()[0].1.open);
    }

    /// One that an earlier merge repairs has its own proof: a filter by path can
    /// keep its check from the commit of this one.
    #[test]
    fn a_repair_is_not_for_what_an_earlier_one_repaired() {
        let a = session("a");
        let (fake, pull) = repair(&a, done_as(3));
        fake.change_claim(|claim| {
            let mut earlier = claim.incidents[0].clone();
            earlier.id = crate::red_main::claim::short_hash("earlier");
            earlier.merge_commits = vec![commit(1)];
            claim.incidents.insert(0, earlier);
        });
        let merged = Landing::Merged { commit: commit(3) };
        assert_eq!(step(&fake, &pull, &a.at(1)), merged);
        let claim = fake.claim().expect("a claim");
        let covered = claim.incidents.iter().map(|one| one.in_repair);
        assert_eq!(covered.collect::<Vec<_>>(), [false, true]);
    }

    #[test]
    fn nothing_but_the_reviewed_and_green_change_of_this_repair_is_merged() {
        type Spoil = fn(&mut Look);
        let spoils: [Spoil; 8] = [
            |look| look.now = ChangeNow::Open { head: commit(71) },
            |look| look.now = ChangeNow::Closed,
            |look| {
                look.now = ChangeNow::Merged {
                    head: commit(71),
                    commit: commit(3),
                };
            },
            // A branch of the same generation, but another incident's.
            |look| "larch/red-main-0123456789ab-1".clone_into(&mut look.branch),
            |look| look.is_ours = false,
            |look| look.is_draft = true,
            |look| look.obstacle = Some(Obstacle::Conflict("a conflict".to_owned())),
            |look| look.checks = Checks::Failed(vec!["tests".to_owned()]),
        ];
        for (case, spoil) in spoils.into_iter().enumerate() {
            let a = session("a");
            let (fake, pull) = repair(&a, done_as(3));
            pull.change(spoil);
            let branch = fake.claim().expect("a claim").branch();
            let landing = step(&fake, &pull, &a.at(1));
            // To one that is closed or merged nothing more may be pushed.
            let is_gone = matches!(landing, Landing::Gone(_));
            assert!(
                is_gone || matches!(landing, Landing::Unfit(_)),
                "{case}: {landing:?}"
            );
            assert_eq!(is_gone, [1, 2].contains(&case), "{landing:?}");
            if is_gone {
                // And says so again when its answer was lost.
                let (own, head) = (
                    Own {
                        token: &a.token,
                        now: a.at(1).now,
                        waited: 0,
                    },
                    &commit(70),
                );
                let agreed = Agreed {
                    number: 7,
                    head,
                    generation: 1,
                };
                let again = block_on(land(&fake, &pull, own, agreed, MAY, false));
                assert!(matches!(again, Ok(Landing::Gone(_))), "{again:?}");
            }
            let next = fake.enter(&a.at(2));
            assert_eq!(next.entry, Entry::Mine);
            assert_eq!(next.branch() != branch, is_gone, "{case}");
            assert_eq!(pull.merges(), 0, "{case}");
            assert_eq!(fake.claim().expect("a claim").repair, Repair::Working);
        }
    }

    #[test]
    fn whoever_has_no_claim_merges_nothing() {
        let a = session("a");
        let (fake, pull) = repair(&a, done_as(3));
        assert_eq!(step(&fake, &pull, &session("b").at(1)), Landing::NotMine);
        fake.change_claim(|claim| claim.owner = None);
        assert_eq!(step(&fake, &pull, &a.at(1)), Landing::NotMine);
        assert_eq!(pull.merges(), 0);
    }

    #[test]
    fn a_change_whose_checks_take_too_long_is_left_to_others() {
        let (a, b) = (session("a"), session("b"));
        let (fake, pull) = repair(&a, done_as(3));
        pull.change(|look| look.checks = Checks::Waiting);
        fake.state(|state| state.change = Some(ChangeNow::Open { head: commit(70) }));
        assert!(matches!(
            step_of(&fake, &pull, &a.at(1), true),
            Landing::Ready(_)
        ));
        assert_eq!(pull.merges(), 0);
        let next = fake.enter(&b.at(2));
        assert_eq!(next.entry, Entry::Mine);
        assert_eq!(next.change().map(|change| change.number), Some(7));
        // Its new owner pushes to it, and somebody else asks meanwhile.
        fake.state(|state| state.change = Some(ChangeNow::Open { head: commit(71) }));
        assert_eq!(fake.enter(&session("c").at(3)).entry, Entry::Claimed);
        let own = fake.enter(&b.at(4));
        assert_eq!(own.entry, Entry::Mine);
        assert_eq!(own.change().map(|change| &*change.head), Some(&*commit(71)));
        // Whoever takes it over then goes on with it.
        let next = fake.enter(&session("c").at(4 + 60 * 60));
        assert_eq!((next.entry, next.change()), (Entry::Mine, own.change()));
    }

    #[test]
    fn a_change_that_left_the_queue_stays_its_owners_while_it_is_repaired() {
        let (a, b) = (session("a"), session("b"));
        let (fake, pull) = repair(&a, Merge::Asked);
        fake.state(|state| state.change = Some(ChangeNow::Open { head: commit(70) }));
        assert!(matches!(step(&fake, &pull, &a.at(1)), Landing::Waiting(_)));
        pull.change(|look| look.checks = Checks::Failed(vec!["tests".to_owned()]));
        assert!(matches!(step(&fake, &pull, &a.at(2)), Landing::Unfit(_)));
        fake.state(|state| state.change = Some(ChangeNow::Open { head: commit(71) }));
        assert_eq!(fake.enter(&b.at(3)).entry, Entry::Claimed);
        let own = fake.enter(&a.at(4));
        assert_eq!(own.entry, Entry::Mine);
        let claim = own.claim.expect("a claim");
        let Repair::Waiting { change, taken } = claim.repair else {
            panic!("{:?}", claim.repair);
        };
        assert_eq!((change.number, change.head, taken), (7, commit(71), true));
    }

    /// Another agent of the session makes the repair anew. What the first one still brings
    /// is not merged, also when it was about to ask for the merge (#10695).
    #[test]
    fn a_repair_taken_from_its_agent_needs_another_change() {
        let a = session("a");
        let own = |now| Own {
            token: a.at(now).token,
            now,
            waited: 0,
        };
        let change = Change {
            number: 7,
            head: commit(70),
        };
        let states = [
            Repair::Working,
            Repair::Waiting {
                change: change.clone(),
                taken: true,
            },
            Repair::Submitted {
                change: change.clone(),
            },
        ];
        for state in states {
            let (fake, pull) = repair(&a, Merge::Asked);
            let change_to = |claim: &mut Claim| claim.repair = state.clone();
            block_on(change_own(&fake, own(1), &change_to)).expect("a record");
            let before = fake.claim().expect("a claim");
            if matches!(state, Repair::Submitted { .. }) {
                // The queue decides first.
                pull.change(|look| look.is_queued = true);
                assert_eq!(block_on(replace_agent(&fake, &pull, own(2))), Ok(false));
                assert_eq!(fake.claim().map(|now| now.repair), Some(state.clone()));
                pull.change(|look| look.is_queued = false);
            }
            assert_eq!(block_on(replace_agent(&fake, &pull, own(3))), Ok(true));
            let after = fake.claim().expect("a claim");
            assert_eq!(after.repair, Repair::Working);
            assert_ne!(after.branch(), before.branch());
            assert!(after.is_owned_by(a.at(3).token));
            assert_eq!(after.incidents[0].issue, before.incidents[0].issue);
            // The first one's review and change are of the repair before.
            let agreed = Agreed {
                number: 7,
                head: &commit(70),
                generation: before.generation,
            };
            let landing = block_on(land(&fake, &pull, own(4), agreed, MAY, false));
            assert!(matches!(landing, Ok(Landing::Unfit(_))), "{landing:?}");
            let asks = Repair::Submitted {
                change: change.clone(),
            };
            let late = set(&fake, own(5), &change, asks, Some(before.generation));
            assert_eq!(block_on(late), Ok(None));
            assert_eq!(fake.claim().map(|now| now.repair), Some(Repair::Working));
            assert_eq!(pull.merges(), 0);
        }
        // What is merged stands.
        let (fake, pull) = repair(&a, Merge::Asked);
        let merged = Repair::Verifying {
            merge_commit: commit(71),
        };
        let change_to = |claim: &mut Claim| claim.repair = merged.clone();
        block_on(change_own(&fake, own(1), &change_to)).expect("a record");
        assert_eq!(block_on(replace_agent(&fake, &pull, own(2))), Ok(true));
        assert_eq!(fake.claim().map(|now| now.repair), Some(merged));
    }

    #[test]
    fn a_wait_renews_the_claim_only_when_it_is_old() {
        let a = session("a");
        let (fake, pull) = repair(&a, done_as(3));
        pull.change(|look| look.checks = Checks::Waiting);
        let seen = || {
            fake.claim()
                .and_then(|claim| claim.owner)
                .expect("an owner")
                .seen
        };
        for (now, renewed) in [(60, 0), (700, 700), (900, 700)] {
            assert!(matches!(
                step(&fake, &pull, &a.at(now)),
                Landing::Waiting(_)
            ));
            assert_eq!(seen(), renewed);
        }
    }

    #[test]
    fn without_the_right_to_merge_the_ready_change_waits_for_a_run_that_has_it() {
        let (a, b) = (session("a"), session("b"));
        let (fake, pull) = repair(&a, done_as(3));
        let limited = Me {
            may_merge: false,
            ..a.at(1)
        };
        assert!(matches!(step(&fake, &pull, &limited), Landing::Ready(_)));
        assert_eq!(pull.merges(), 0);
        fake.state(|state| state.change = Some(ChangeNow::Open { head: commit(70) }));
        // The other may merge, though the owner is alive.
        let taken = fake.enter(&b.at(2));
        assert_eq!(taken.entry, Entry::Mine);
        assert_eq!(taken.change().map(|change| change.number), Some(7));
        assert_eq!(step(&fake, &pull, &a.at(3)), Landing::NotMine);
        assert_eq!(
            step(&fake, &pull, &b.at(3)),
            Landing::Merged { commit: commit(3) }
        );
    }

    #[test]
    fn a_merge_without_an_answer_is_looked_up() {
        let a = session("a");
        let (fake, pull) = repair(&a, Merge::Asked);
        assert!(matches!(step(&fake, &pull, &a.at(1)), Landing::Waiting(_)));
        pull.change(|look| look.is_queued = true);
        assert!(matches!(step(&fake, &pull, &a.at(2)), Landing::Waiting(_)));
        assert_eq!(pull.merges(), 1);
        pull.change(|look| {
            look.now = ChangeNow::Merged {
                head: commit(70),
                commit: commit(3),
            };
        });
        assert_eq!(
            step(&fake, &pull, &a.at(3)),
            Landing::Merged { commit: commit(3) }
        );
        assert_eq!(pull.merges(), 1);
    }

    #[test]
    fn a_change_that_left_the_queue_is_not_put_into_it_again_and_again() {
        let a = session("a");
        let (fake, pull) = repair(&a, Merge::Asked);
        assert!(matches!(step(&fake, &pull, &a.at(1)), Landing::Waiting(_)));
        // A change that has to be repaired isn't ready.
        let checks = Checks::Failed(vec!["tests".to_owned()]);
        pull.change(|look| look.checks = checks.clone());
        assert!(matches!(step(&fake, &pull, &a.at(2)), Landing::Unfit(_)));
        pull.change(|look| look.checks = Checks::Passed);
        assert!(matches!(step(&fake, &pull, &a.at(3)), Landing::Ready(_)));
        assert_eq!(pull.merges(), 1);
    }

    #[test]
    fn a_ready_change_stays_this_repairs_when_its_first_failure_is_over() {
        let a = session("a");
        let (fake, pull) = repair(&a, done_as(3));
        fake.change_claim(|claim| {
            let mut other = claim.incidents[0].clone();
            other.id = "f".repeat(32);
            claim.incidents = vec![other];
        });
        let merged = Landing::Merged { commit: commit(3) };
        assert_eq!(step(&fake, &pull, &a.at(1)), merged);
    }

    #[test]
    fn an_agreement_from_before_somebody_else_had_the_claim_counts_no_more() {
        let a = session("a");
        let (fake, pull) = repair(&a, done_as(3));
        let own = Own {
            token: &a.token,
            now: 1,
            waited: 0,
        };
        let agreed = Agreed {
            number: 7,
            head: &commit(70),
            generation: fake.claim().expect("a claim").generation,
        };
        fake.change_claim(|claim| claim.generation += 2);
        let landing = block_on(land(&fake, &pull, own, agreed, MAY, false));
        assert!(matches!(landing, Ok(Landing::Unfit(_))), "{landing:?}");
        assert_eq!(pull.merges(), 0);
    }

    #[test]
    fn a_claim_that_names_one_pull_request_is_for_no_other() {
        let a = session("a");
        let (fake, pull) = repair(&a, done_as(3));
        fake.change_claim(|claim| {
            claim.repair = Repair::Waiting {
                change: Change {
                    number: 8,
                    head: commit(70),
                },
                taken: true,
            };
        });
        assert!(matches!(step(&fake, &pull, &a.at(1)), Landing::Unfit(_)));
        assert_eq!(pull.merges(), 0);
    }

    #[test]
    fn a_refused_merge_leaves_the_ready_change_to_a_person() {
        let a = session("a");
        let (fake, pull) = repair(&a, Merge::Refused("a review is owed".to_owned()));
        let landing = step(&fake, &pull, &a.at(1));
        assert_eq!(landing, Landing::Ready("a review is owed".to_owned()));
        let claim = fake.claim().expect("a claim");
        assert!(matches!(claim.repair, Repair::Waiting { taken: false, .. }));
        assert!(claim.incidents[0].in_repair);
    }

    #[test]
    fn whoever_gives_up_leaves_the_repair_and_its_issue_to_the_next() {
        let (a, b) = (session("a"), session("b"));
        let (fake, _) = repair(&a, done_as(3));
        let own = |me: &Me<'_>| {
            block_on(give_up(
                &fake,
                Own {
                    token: me.token,
                    now: me.now,
                    waited: 0,
                },
            ))
        };
        assert_eq!(own(&b.at(1)).expect("an answer"), None);
        assert!(own(&a.at(1)).expect("an answer").is_some());
        assert_eq!(fake.enter(&b.at(2)).entry, Entry::Mine);
        let issues = fake.issues();
        assert!(issues.len() == 1 && issues[0].1.open);
    }

    #[test]
    fn a_renewal_that_loses_the_race_doesnt_undo_the_other_change() {
        let (a, b) = (session("a"), session("b"));
        let (fake, _) = repair(&a, done_as(3));
        let mut rival = fake.claim().expect("a claim");
        rival
            .owner
            .as_mut()
            .expect("an owner")
            .token
            .clone_from(&b.token);
        fake.state(|state| state.rival = Some(rival.clone()));
        let own = Own {
            token: &a.token,
            now: 700,
            waited: 0,
        };
        let kept = block_on(change_own(&fake, own, &|_| {})).expect("an answer");
        assert_eq!((kept, fake.claim()), (None, Some(rival)));
    }
}
