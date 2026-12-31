//! Whole runs whose forge loses the first answer to every write, after the
//! write landed (#9576 item 2): the caller gives a failed command again, and
//! the run ends as it does when no answer is lost, with nothing written twice.
use super::{
    super::names,
    children::children,
    coverage::spawn_in_test,
    harness::{Harness, LOSES_EACH},
    play::Session,
    scenario_a::scenario_a,
    scenario_b::rounds,
    scenario_e::scenario_e,
};
use crate::implement_epic_commands::bindings::set_test_var;
use larch_core::implement_epic::{
    forge::ForgeKind,
    table::{Step, StepKind},
};
use std::{fs, path::Path, thread};

/// What `scenario` wrote on its forge in a run that loses answers or none, in
/// order, and how many answers it lost. Edits of a comment aren't among it: one
/// more changes nothing, and their number depends on the minute.
fn writes(
    scenario: fn(ForgeKind) -> Harness,
    kind: ForgeKind,
    is_lossy: bool,
) -> (Vec<String>, usize) {
    LOSES_EACH.set(is_lossy);
    let harness = scenario(kind);
    let state = harness.world.forge.state();
    let ignored = ["default-ci ", "recheck ", "edit-comment "];
    let written = (state.calls.iter())
        .filter(|call| !ignored.iter().any(|name| call.starts_with(name)))
        .cloned()
        .collect();
    (written, state.lost_calls.len())
}

/// The runs of `scenario`, side by side on both forges.
fn loses_nothing_else(scenario: fn(ForgeKind) -> Harness, at_least: usize) {
    thread::scope(|scope| {
        let runs = [ForgeKind::GitHub, ForgeKind::GitLab].map(|kind| {
            let run = |is_lossy| spawn_in_test(scope, move || writes(scenario, kind, is_lossy));
            (run(false), run(true))
        });
        for (plain, lossy) in runs {
            let (plain, none) = plain.join().expect("a run that loses no answer");
            let (lossy, lost) = lossy.join().expect("a run that loses answers");
            assert_eq!(none, 0);
            assert!(lost >= at_least, "{lost} answers lost");
            let same = (lossy.iter().zip(&plain)).take_while(|(a, b)| a == b);
            let at = same.count();
            let (lossy, plain) = (lossy.get(at..), plain.get(at..));
            assert_eq!(lossy, plain, "from write {at} on");
        }
    });
}

#[test]
fn a_run_from_its_plan_to_done_repeats_no_write() {
    loses_nothing_else(scenario_a, 100);
}

#[test]
fn every_review_round_repeats_no_write() {
    loses_nothing_else(rounds, 60);
}

#[test]
fn child_issues_repeat_no_write() {
    loses_nothing_else(children, 30);
}

#[test]
fn a_split_repeats_no_write() {
    loses_nothing_else(scenario_e, 60);
}

/// What an agent files by its own words, with no marker to find it again by.
#[test]
fn what_an_agent_files_is_filed_and_said_once() {
    for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
        LOSES_EACH.set(true);
        let harness = Harness::new(kind);
        let n = names(kind);
        harness.world.forge.add_project(n.lib);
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
        let state = harness.world.forge.state();
        let titled = |title: &str| {
            let all = state.issues.values().filter(|it| it.title == title);
            all.collect::<Vec<_>>()
        };
        assert_eq!(titled("/implement-epic: it stops").len(), 2);
        let found = titled("A limit");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].body.trim_end(), "The first words.");
        let said: Vec<&str> = (found[0].comments.iter())
            .map(|one| one.body.trim_end())
            .collect();
        assert_eq!(said, ["The second words."]);
    }
}
