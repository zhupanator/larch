//! Scenario i, a run under `/run-and-debug` (#9915), on both fake forges,
//! with `SKILL_BUGS_REPO` set. The owner of `i1` meets a bug of larch while
//! `i2` is healthy: the session has the notice at its next `watch`, both
//! steps go on and land, and the same bug met on `i2` is no second notice.
//! A private entry reaches neither the epic nor its notice, nothing is
//! filed, and the hand-back repeats what is still open.
use super::{
    super::{names, scripted_driver::scripted_driver_tests::Invocation},
    harness::Harness,
    play::{Counts, Owner, Session},
    scenario_a::clean,
    served::serve,
};
use crate::implement_epic_commands::bindings::set_test_var;
use larch_core::implement_epic::{
    forge::ForgeKind,
    table::{Step, StepKind},
};

const LEAK: &str = "a client name in the log";

/// One bug of larch, met by the owner of `step`: its brief's own command.
fn bug(session: &Session, step: &str, what: &str, extra: &[&str]) -> Vec<String> {
    let by = format!("{step} own");
    let mut argv = vec![
        "--step",
        step,
        "--by",
        &by,
        "--what",
        what,
        "--where",
        "land",
        "--instead",
        "ran it again",
    ];
    argv.extend_from_slice(extra);
    session.verb("anomaly", &argv)
}

/// Everything the epic publishes: its description and comments.
fn published(harness: &Harness) -> String {
    let state = harness.world.forge.state();
    let epic = &state.issues[harness.epic];
    let comments = epic.comments.iter().map(|comment| comment.body.as_str());
    std::iter::once(epic.body.as_str())
        .chain(comments)
        .collect::<Vec<_>>()
        .join("\n")
}

/// The scenario on one forge; the harness, for the coverage gate.
pub fn scenario_i(kind: ForgeKind) -> Harness {
    let debugger = Invocation::of("run-and-debug", false);
    let harness = Harness::new(kind);
    let n = names(kind);
    set_test_var("LARCH_IMPLEMENT_EPIC_SKILL_BUGS_REPO", n.lib);
    serve(&harness, n.app);
    let steps = [("i1", 5), ("i2", 6)].map(|(step, number)| (step, harness.child(n.app, number)));
    harness.plan(
        steps
            .iter()
            .map(|(step, issue)| Step::new(step, StepKind::Issue, Some(issue)))
            .collect(),
    );
    let issues = || harness.world.forge.state().issues.len();
    let before = issues();
    harness
        .loop_start_under(&debugger.context)
        .expect("loop-start");
    let (run, _, started) = harness.start_session_lines(1);
    assert!(started.contains(&"debugged".to_owned()), "{started:?}");
    harness.reviewers(run.as_ref());
    let session = Session {
        harness: &harness,
        run,
    };
    session.verb("waiting-check", &[]);
    session.verb("continuation-read", &[]);
    assert_eq!(session.next()[..2], ["start i1 issue", "start i2 issue"]);
    for (step, _) in &steps {
        let brief = session.start_owner(step);
        let command = format!(
            "implement-epic anomaly --run {} --step {step} --by \"{step} own\"",
            session.run
        );
        assert!(brief.contains(&command), "{brief}");
    }

    // i1's owner meets the bug: the session has it while i2 works.
    bug(&session, "i1", "land fails", &["--blocking"]);
    assert_eq!(session.verb("watch", &[]), ["notice A1"]);
    let told = session.verb("inbox", &[]);
    assert!(
        told[0].starts_with(
            "notice\tA1\tlarch bug A1 of session 1: land fails; where: land [met by i1 own, step i1, blocking]"
        ),
        "{told:?}"
    );
    session.verb("inbox", &["--done", "A1"]);
    let again = bug(&session, "i2", "land fails", &[]);
    assert_eq!(again, ["anomaly A1 known - for the debugger"]);
    bug(&session, "i2", LEAK, &["--private"]);
    let told = session.verb("inbox", &[]);
    assert!(told.len() == 1 && told[0].starts_with("notice\tP1\t"));
    assert!(!told[0].contains(LEAK), "{told:?}");
    session.verb("inbox", &["--done", "P1"]);

    // Both steps go on and land.
    for (index, (step, issue)) in steps.iter().enumerate().rev() {
        let pr = format!("{}{}{}", n.app, n.change, index + 25);
        let owner = Owner {
            session: &session,
            step,
            pr: &pr,
        };
        let (head, counts): (String, Counts) = clean(&owner, issue);
        owner.land(&head, &counts);
        session.record_handback(step);
    }
    assert_eq!(session.next(), ["close i1", "close i2", "go"]);
    for (step, _) in &steps {
        session.verb("step", &["close", step]);
        session.checkpoint();
    }
    assert_eq!(session.next(), ["done"]);

    // One is settled; the hand-back repeats the other, by its file alone.
    session.verb("anomaly", &["--entry", "A1", "--filed", "larch/larch#7"]);
    let open = session.verb("anomaly", &["--open"]);
    assert_eq!(open.len(), 1, "{open:?}");
    assert!(
        open[0].contains("P1") && !open[0].contains(LEAK),
        "{open:?}"
    );
    session.end_done(1, "Both landed.\n");
    drop(session);
    assert_eq!(harness.loop_end().expect("loop-end")[0], "done");
    let text = published(&harness);
    assert!(text.contains("Filed as: larch/larch#7"), "{text}");
    assert!(!text.contains(LEAK) && !text.contains("private-anomalies"));
    assert_eq!(issues(), before, "no bug is filed by the run");
    harness.finish();
    harness
}

#[cfg(test)]
mod tests {
    #[test]
    fn scenario_i_tells_the_debugger_while_the_run_goes_on() {
        super::super::coverage::passes("i. under the debugger");
    }
}
