//! `move` of a `todo` step out of the run, on both fake forges: whose child
//! its issue is by then decides what `move` writes (#10239).
#[cfg(test)]
mod move_out_tests {
    use super::super::{World, lines, names};
    use crate::implement_epic_commands::{MoveArgs, steps};
    use crate::launcher_support::unread_stays;
    use larch_core::implement_epic::{
        forge::{FailureKind, ForgeKind},
        table::{MovedRow, StateTable, Step, StepKind},
    };
    use larch_test_support::{CallHook, FakeRunForge};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    fn issue(kind: ForgeKind) -> String {
        format!("{}#2", names(kind).app)
    }

    /// Two other epics.
    fn others(kind: ForgeKind) -> [&'static str; 2] {
        match kind {
            ForgeKind::GitHub => ["o/other#70", "o/other#71"],
            ForgeKind::GitLab => ["other&70", "other&71"],
        }
    }

    fn set_parent(forge: &FakeRunForge, kind: ForgeKind, parent: Option<&str>) {
        let mut state = forge.state();
        let item = state.issues.get_mut(&issue(kind)).expect("issue");
        item.parent = parent.map(str::to_owned);
        drop(state);
    }

    /// A run whose `todo` step `s1` has an issue with the parent `parent`.
    fn world(kind: ForgeKind, parent: Option<&str>) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        world.forge.add_issue(&issue(kind), "Leaf", "A leaf.\n");
        set_parent(&world.forge, kind, parent);
        world.run.write("protocol", "2\n").expect("protocol");
        let step = Step::new("s1", StepKind::Issue, Some(&issue(kind)));
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
        world
    }

    fn args(world: &World, to: Option<&str>) -> MoveArgs {
        MoveArgs {
            run: world.run.dir.clone(),
            step: "s1".to_owned(),
            to: to.map(str::to_owned),
        }
    }

    /// The step left the run for `to`, and its open issue has `parent`.
    fn assert_moved(world: &World, kind: ForgeKind, to: Option<&str>, parent: Option<&str>) {
        let issue = issue(kind);
        assert_eq!(world.run.table().expect("table").steps, []);
        let rows = world.run.moved().expect("moved");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].issue, issue);
        assert_eq!(rows[0].to.as_deref(), to);
        let left = world.forge.state().issues[&issue].clone();
        assert_eq!(left.parent.as_deref(), parent);
        assert!(left.open);
    }

    fn assert_no_calls(world: &World) {
        assert_eq!(world.forge.state().calls, [""; 0]);
    }

    /// Nothing changed, on the forge or in the run.
    fn assert_kept(world: &World, kind: ForgeKind, parent: Option<&str>) {
        assert_eq!(world.run.table().expect("table").steps.len(), 1);
        assert_eq!(world.run.moved().expect("moved"), []);
        let kept = world.forge.state().issues[&issue(kind)].clone();
        assert_eq!(kept.parent.as_deref(), parent);
        assert_no_calls(world);
    }

    /// #9945: what moved before is not forgotten, and nothing moves.
    #[test]
    fn an_unread_list_of_the_moved_refuses_a_move() {
        for kind in KINDS {
            let epic = Some(names(kind).epic);
            let world = world(kind, epic);
            let earlier = MovedRow {
                issue: format!("{}#9", names(kind).app),
                to: None,
            };
            world
                .run
                .save_moved(std::slice::from_ref(&earlier))
                .expect("moved");
            let list = world.run.dir.join("moved.tsv");
            for refused in unread_stays(&list, || steps::move_out(&args(&world, None))) {
                assert!(refused.expect_err("refused").contains("moved.tsv"));
            }
            assert_eq!(world.run.moved(), Ok(vec![earlier]));
            assert_eq!(world.run.table().expect("table").steps.len(), 1);
            let left = world.forge.state().issues[&issue(kind)].parent.clone();
            assert_eq!(left.as_deref(), epic);
        }
    }

    #[test]
    fn a_child_of_the_epic_moves() {
        for kind in KINDS {
            let [other, _] = others(kind);
            for to in [None, Some(other)] {
                let world = world(kind, Some(names(kind).epic));
                assert_eq!(
                    lines(steps::move_out(&args(&world, to))),
                    [format!("moved {} {}", issue(kind), to.unwrap_or("-"))]
                );
                assert_moved(&world, kind, to, to);
            }
        }
    }

    /// Fail the test at each write of a parent that is even tried: one that
    /// is refused or changes nothing leaves no trace in the fake's calls.
    fn forbid_writes(world: &World) {
        for write in ["remove_child", "add_child"] {
            let tried = CallHook(Box::new(move || panic!("{write} was tried")));
            world.forge.state().before.insert(write.to_owned(), tried);
        }
    }

    fn leaves_with_no_write(kind: ForgeKind) {
        let [other, _] = others(kind);
        for (parent, to) in [
            (Some(other), Some(other)),
            (Some(other), None),
            (None, None),
        ] {
            let world = world(kind, parent);
            forbid_writes(&world);
            lines(steps::move_out(&args(&world, to)));
            assert_moved(&world, kind, to, parent);
            assert_no_calls(&world);
        }
    }

    #[test]
    fn an_issue_that_left_the_epic_leaves_the_run_on_github() {
        leaves_with_no_write(ForgeKind::GitHub);
    }

    #[test]
    fn an_issue_that_left_the_epic_keeps_its_parent_on_gitlab() {
        leaves_with_no_write(ForgeKind::GitLab);
    }

    #[test]
    fn a_move_whose_add_failed_completes_when_run_again() {
        for kind in KINDS {
            let [other, _] = others(kind);
            let world = world(kind, Some(names(kind).epic));
            world
                .forge
                .script_refusal("add_child", FailureKind::Other, "502");
            steps::move_out(&args(&world, Some(other))).expect_err("the add failed");
            assert_eq!(world.run.table().expect("table").steps.len(), 1);
            lines(steps::move_out(&args(&world, Some(other))));
            assert_moved(&world, kind, Some(other), Some(other));
        }
    }

    fn parent(world: &World, kind: ForgeKind) -> Option<String> {
        world.forge.state().issues[&issue(kind)].parent.clone()
    }

    /// #9971: the new epic refuses the issue, which goes back to the old one.
    #[test]
    fn a_refused_add_gives_the_issue_back_to_its_epic() {
        for kind in KINDS {
            let [other, _] = others(kind);
            let epic = names(kind).epic;
            for failure in [FailureKind::Denied, FailureKind::Timeout] {
                let world = world(kind, Some(epic));
                world.forge.script_refusal("add_child", failure, "no");
                let refused = steps::move_out(&args(&world, Some(other))).expect_err("refused");
                assert!(
                    refused.contains(&format!("it is {epic}'s child again")),
                    "{refused}"
                );
                assert_eq!(parent(&world, kind).as_deref(), Some(epic));
                assert_eq!(world.run.table().expect("table").steps.len(), 1);
                assert_eq!(world.run.moved().expect("moved"), []);
            }
        }
    }

    /// The add landed and its answer was lost: the move is done, with no
    /// second write.
    #[test]
    fn an_add_whose_answer_was_lost_is_seen_to_have_landed() {
        for kind in KINDS {
            let [other, _] = others(kind);
            let world = world(kind, Some(names(kind).epic));
            let forge = world.forge.clone();
            let lands = CallHook(Box::new(move || set_parent(&forge, kind, Some(other))));
            world
                .forge
                .state()
                .before
                .insert("add_child".to_owned(), lands);
            world
                .forge
                .script_refusal("add_child", FailureKind::Timeout, "no answer");
            lines(steps::move_out(&args(&world, Some(other))));
            assert_moved(&world, kind, Some(other), Some(other));
        }
    }

    /// Neither epic takes the issue, or its parent can't be read: the error
    /// says that the move is unresolved, and the move made again completes it.
    #[test]
    fn an_unresolved_move_says_so_and_completes_when_run_again() {
        for kind in KINDS {
            let [other, _] = others(kind);
            for unread in [false, true] {
                let world = world(kind, Some(names(kind).epic));
                world
                    .forge
                    .script_refusal("add_child", FailureKind::Other, "502");
                if unread {
                    let mut state = world.forge.state();
                    state.pass_first.insert("parent_of".to_owned(), 1);
                    state.fail_times.insert("parent_of".to_owned(), 1);
                } else {
                    world
                        .forge
                        .script_refusal("add_child", FailureKind::Other, "502");
                }
                let refused = steps::move_out(&args(&world, Some(other))).expect_err("refused");
                assert!(refused.contains("the move is unresolved"), "{refused}");
                assert!(refused.contains("may"), "{refused}");
                assert_eq!(parent(&world, kind), None);
                assert_eq!(world.run.table().expect("table").steps.len(), 1);
                lines(steps::move_out(&args(&world, Some(other))));
                assert_moved(&world, kind, Some(other), Some(other));
            }
        }
    }

    #[test]
    fn a_third_epic_keeps_its_child() {
        for kind in KINDS {
            let [other, third] = others(kind);
            let world = world(kind, Some(third));
            forbid_writes(&world);
            let refused = steps::move_out(&args(&world, Some(other))).expect_err("refused");
            assert!(refused.contains("another epic's child"), "{refused}");
            assert_kept(&world, kind, Some(third));
        }
    }

    /// Somebody moves the issue after `move` read its parent.
    #[test]
    fn an_issue_moved_during_the_move_keeps_its_new_parent() {
        for kind in KINDS {
            let [other, third] = others(kind);
            let world = world(kind, Some(names(kind).epic));
            let forge = world.forge.clone();
            let away = CallHook(Box::new(move || set_parent(&forge, kind, Some(third))));
            let mut state = world.forge.state();
            state.before.insert("remove_child".to_owned(), away);
            drop(state);
            steps::move_out(&args(&world, Some(other))).expect_err("refused");
            assert_kept(&world, kind, Some(third));
            lines(steps::move_out(&args(&world, None)));
            assert_moved(&world, kind, None, Some(third));
        }
    }

    #[test]
    fn the_runs_own_epic_never_moves_nor_is_a_target_in_any_case() {
        for kind in KINDS {
            let world = world(kind, None);
            let own = names(kind).epic.to_uppercase();
            let refused = steps::move_out(&args(&world, Some(&own))).expect_err("refused");
            assert!(refused.contains("the run's own epic"), "{refused}");
            assert_kept(&world, kind, None);
        }
        // On GitHub the epic is an issue, which a step can name.
        let world = world(ForgeKind::GitHub, None);
        let own = names(ForgeKind::GitHub).epic.to_uppercase();
        let step = Step::new("s1", StepKind::Issue, Some(&own));
        let table = StateTable::new(vec![step]);
        world.run.save_table(&table).expect("table");
        let refused = steps::move_out(&args(&world, None)).expect_err("refused");
        assert!(refused.contains("the run's own epic"), "{refused}");
    }

    #[test]
    fn an_unproven_absence_changes_nothing() {
        for kind in KINDS {
            // The parent, the issue, or the epic's children can't be read.
            let [other, _] = others(kind);
            for read in ["parent_of", "read_issue", "epic_children"] {
                for (parent, to) in [
                    (None, None),
                    (None, Some(other)),
                    (Some(other), Some(other)),
                ] {
                    let world = world(kind, parent);
                    world
                        .forge
                        .script_refusal(read, FailureKind::NotFound, "returned 404");
                    forbid_writes(&world);
                    steps::move_out(&args(&world, to)).expect_err(read);
                    assert_kept(&world, kind, parent);
                }
            }
            // Nor can the parent when it is asked of the epic to move to.
            let world = world(kind, Some(other));
            {
                let mut state = world.forge.state();
                state.pass_first.insert("parent_of".to_owned(), 1);
                state.fail_times.insert("parent_of".to_owned(), 1);
            }
            forbid_writes(&world);
            let refused = steps::move_out(&args(&world, Some(other))).expect_err("refused");
            assert!(refused.contains("parent_of returned 502"), "{refused}");
            assert_kept(&world, kind, Some(other));
            // The epic lists the issue, though the issue named no parent.
            let epic = names(kind).epic;
            let world = self::world(kind, None);
            let forge = world.forge.clone();
            let back = CallHook(Box::new(move || set_parent(&forge, kind, Some(epic))));
            let mut state = world.forge.state();
            state.before.insert("read_issue".to_owned(), back);
            drop(state);
            let refused = steps::move_out(&args(&world, None)).expect_err("refused");
            assert!(refused.contains("lists"), "{refused}");
            assert_kept(&world, kind, Some(epic));
        }
    }
}
