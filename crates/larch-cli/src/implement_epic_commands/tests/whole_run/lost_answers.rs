//! Whole runs whose forge loses the first answer to every write, after the
//! write landed (#9576 item 2): the caller gives a failed command again, and
//! the run ends as it does when no answer is lost, with nothing written twice.
use super::harness::Harness;
use larch_core::implement_epic::forge::ForgeKind;
use std::fmt::Write as _;

/// The scenarios that also run with answers lost.
pub const INTERRUPTED: [&str; 4] = [
    "a. plan to done",
    "b. every review round",
    "child issues",
    "e. a split",
];

/// What the runs of [`INTERRUPTED`] write on each forge, in order, with how
/// often in a row. The run that loses no answer, in [`super::coverage`], and the
/// run that loses them have to write the same.
const WRITTEN: &str = include_str!("fixtures/writes.tsv");

/// Hold what the run of the scenario `name` wrote to be what [`WRITTEN`] lists.
/// Edits of a comment aren't counted: one more
/// changes nothing, and their number depends on the minute.
pub fn writes_as_listed(name: &str, kind: ForgeKind, harness: &Harness) {
    let prefix = format!("{name}\t{kind:?}\t");
    let listed: String = (WRITTEN.split_inclusive('\n'))
        .filter(|line| line.starts_with(&prefix))
        .collect();
    let ignored = ["default-ci ", "recheck ", "edit-comment "];
    let calls = harness.world.forge.state().calls.clone();
    let counted: Vec<&String> = (calls.iter())
        .filter(|call| !ignored.iter().any(|name| call.starts_with(name)))
        .collect();
    let mut written = String::new();
    for same in counted.chunk_by(|one, next| one == next) {
        writeln!(written, "{prefix}{}\t{}", same.len(), same[0]).expect("a string");
    }
    assert!(
        written == listed,
        "{name} writes now what fixtures/writes.tsv doesn't list. If that is meant, its lines are:\n{written}"
    );
}

#[cfg(test)]
mod lost_answer_tests {
    use super::{
        super::{
            super::names, children::children, harness::LOSES_EACH, play::Session,
            scenario_a::scenario_a, scenario_b::rounds, scenario_e::scenario_e,
        },
        ForgeKind, Harness, writes_as_listed,
    };
    use crate::implement_epic_commands::bindings::set_test_var;
    use larch_core::implement_epic::{
        table::{Step, StepKind},
        withheld_words::{ANOMALY, marks_in},
    };
    use std::{collections::BTreeSet, fs, path::Path};

    /// The run of `scenario` on `kind`, which loses `at_least` so many answers.
    fn loses_nothing_else(
        name: &str,
        scenario: fn(ForgeKind) -> Harness,
        kind: ForgeKind,
        at_least: usize,
    ) {
        LOSES_EACH.set(true);
        let harness = scenario(kind);
        let lost = harness.world.forge.state().lost_calls.len();
        assert!(lost >= at_least, "{lost} answers lost");
        writes_as_listed(name, kind, &harness);
    }

    #[test]
    fn a_run_from_its_plan_to_done_repeats_no_write_on_github() {
        loses_nothing_else("a. plan to done", scenario_a, ForgeKind::GitHub, 100);
    }

    #[test]
    fn a_run_from_its_plan_to_done_repeats_no_write_on_gitlab() {
        loses_nothing_else("a. plan to done", scenario_a, ForgeKind::GitLab, 100);
    }

    #[test]
    fn every_review_round_repeats_no_write_on_github() {
        loses_nothing_else("b. every review round", rounds, ForgeKind::GitHub, 60);
    }

    #[test]
    fn every_review_round_repeats_no_write_on_gitlab() {
        loses_nothing_else("b. every review round", rounds, ForgeKind::GitLab, 60);
    }

    #[test]
    fn child_issues_repeat_no_write_on_github() {
        loses_nothing_else("child issues", children, ForgeKind::GitHub, 30);
    }

    #[test]
    fn child_issues_repeat_no_write_on_gitlab() {
        loses_nothing_else("child issues", children, ForgeKind::GitLab, 30);
    }

    #[test]
    fn a_split_repeats_no_write_on_github() {
        loses_nothing_else("e. a split", scenario_e, ForgeKind::GitHub, 60);
    }

    #[test]
    fn a_split_repeats_no_write_on_gitlab() {
        loses_nothing_else("e. a split", scenario_e, ForgeKind::GitLab, 60);
    }

    /// What an agent files by its own words, with no marker to find it again by.
    #[test]
    fn what_an_agent_files_is_filed_and_said_once() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            LOSES_EACH.set(true);
            let harness = Harness::new(kind);
            let n = names(kind);
            harness.world.forge.add_project(n.lib);
            // Whoever reads the filed issues can read the project of the step.
            harness.world.forge.add_project(n.app);
            set_test_var("LARCH_IMPLEMENT_EPIC_SKILL_BUGS_REPO", n.lib);
            let issue = harness.child(n.app, 5);
            harness.plan(vec![Step::new("s1", StepKind::Issue, Some(&issue))]);
            harness.loop_start(None).expect("loop-start");
            let (run, _) = harness.start_session(1);
            let session = Session {
                harness: &harness,
                run,
            };
            let anomaly = |instead: &str| {
                let said = [
                    "--what",
                    "it stops",
                    "--where",
                    "next",
                    "--instead",
                    instead,
                ];
                session.verb("anomaly", &said)
            };
            anomaly("it goes on");
            anomaly("it says why");
            // Who reads a group's epic can't be told, so its words are marks.
            let marked = kind == ForgeKind::GitLab;
            if marked {
                // Told by its mark, one met again is the one filed before.
                anomaly("it says why");
            }
            let body = Path::new(&session.run).join("found.md");
            for text in ["The first words.\n", "The second words.\n"] {
                fs::write(&body, text).expect("body");
                let body = body.display().to_string();
                session.verb(
                    "found",
                    &[
                        "--kind",
                        "work",
                        "--step",
                        "s1",
                        "--project",
                        n.app,
                        "--title",
                        "A limit",
                        "--body-file",
                        &body,
                        "--against",
                        "s1",
                    ],
                );
            }
            let issues = harness.world.forge.state().issues.clone();
            let titled = |title: &str| {
                let all = issues.values().filter(|it| it.title == title);
                all.collect::<Vec<_>>()
            };
            let own = titled("/implement-epic: it stops");
            assert_eq!(own.len(), if marked { 0 } else { 2 });
            let filed = (issues.values())
                .filter(|it| it.title.starts_with("/implement-epic: "))
                .collect::<Vec<_>>();
            assert_eq!(filed.len(), 2);
            if marked {
                let marks: BTreeSet<_> = (filed.iter())
                    .map(|it| {
                        let mark = it.title.strip_prefix("/implement-epic: an anomaly ");
                        let mark = mark.expect("the fixed title");
                        let id = marks_in(mark).pop_first().expect("a mark");
                        assert_eq!(mark, format!("[words withheld {id}]"));
                        assert_eq!(it.body.trim_end(), format!("{mark}\n\n{ANOMALY}"));
                        mark
                    })
                    .collect();
                assert_eq!(marks.len(), 2, "one for each");
            }
            let found = titled("A limit");
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].body.trim_end(), "The first words.");
            let said: Vec<&str> = (found[0].comments.iter())
                .map(|one| one.body.trim_end())
                .collect();
            assert_eq!(said, ["The second words."]);
        }
    }
}
