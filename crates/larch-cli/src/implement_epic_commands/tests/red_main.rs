//! What `next` says about a red default branch.
#[cfg(test)]
mod red_main_tests {
    use super::super::{World, names};
    use crate::implement_epic_commands::{Outcome, bindings::set_test_var, red_main::before_steps};
    use larch_core::{
        ENV_LARCH_CLAUDE_PID,
        implement_epic::{
            forge::ForgeKind,
            table::{StateTable, Step, StepKind},
        },
        red_main::enter::{Entered, Entry},
    };
    use std::cell::RefCell;

    /// The lines of `next`, and the projects it asked about, when `answer` is
    /// what each of them says.
    fn next(world: &World, answer: &Result<Entry, String>) -> (Vec<String>, Vec<String>) {
        let asked = RefCell::new(Vec::new());
        let enter = |project: &str| {
            asked.borrow_mut().push(project.to_owned());
            answer.clone().map(|entry| Entered {
                entry,
                run: Some(7),
                commit: None,
                claim: None,
                problem: None,
            })
        };
        let lines = vec!["start a issue".to_owned(), "acted".to_owned()];
        let next = before_steps(&world.run, Outcome::ok(lines), &enter).expect("lines");
        (next.lines, asked.into_inner())
    }

    fn world(kind: ForgeKind) -> World {
        let world = World::new(kind, names(kind).epic);
        let steps = ["x/one#1", "x/two#2", "X/One#3"]
            .into_iter()
            .zip(["a", "b", "c"]);
        let steps = steps.map(|(issue, name)| Step::new(name, StepKind::Issue, Some(issue)));
        let table = StateTable::new(steps.collect());
        world.run.save_table(&table).expect("table");
        set_test_var(ENV_LARCH_CLAUDE_PID, "1");
        world
    }

    #[test]
    fn a_red_main_comes_before_the_steps_once_for_each_project() {
        let world = world(ForgeKind::GitHub);
        let own = ["start a issue", "acted"];
        for entry in [Entry::Mine, Entry::Claimed, Entry::Retrying, Entry::Refused] {
            let (lines, asked) = next(&world, &Ok(entry));
            assert_eq!(asked, ["X/One", "x/two"]);
            let red = asked
                .iter()
                .map(|one| format!("red-main {one} {} -", entry.as_str()));
            let want: Vec<_> = red.chain(own.map(str::to_owned)).collect();
            assert_eq!(lines, want);
        }
        for answer in [
            Ok(Entry::Green),
            Ok(Entry::Verifying),
            Err("down".to_owned()),
        ] {
            assert_eq!(next(&world, &answer).0, own);
        }
    }

    #[test]
    fn a_run_that_winds_down_and_gitlab_ask_nothing() {
        for (kind, file) in [(ForgeKind::GitHub, "draining"), (ForgeKind::GitLab, "note")] {
            // A new world replaces the environment of the one before.
            let world = world(kind);
            world.run.write(file, "").expect("a file");
            assert_eq!(next(&world, &Ok(Entry::Mine)).1, [""; 0]);
        }
    }

    #[test]
    fn a_project_whose_repair_was_given_up_is_left_and_no_other() {
        let world = world(ForgeKind::GitHub);
        world.run.write("red-main-left", "x/one\n").expect("left");
        assert_eq!(next(&world, &Ok(Entry::Mine)).1, ["x/two"]);
    }
}
