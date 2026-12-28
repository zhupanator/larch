//! Scenario j, a run that a bug of larch stops (#9917 acceptance 1), on both
//! fake forges: session 1 of a limited run lands two of five steps from an
//! installed release and ends `blocked`. The run moves to a patched copy of
//! that release, lands two more there up to the same limit, and a new
//! invocation, on the copy too, finishes the epic. No step is done twice, and
//! the limit, the tripwire and the costs add up over both installations.
use super::{
    super::names,
    harness::{Harness, run_from},
    play::Session,
    scenario_a::{Acts, at_context},
    served::serve,
};
use crate::{
    implement_epic_commands::{binding::Pace, bindings::set_test_var, version::set_test_release},
    patch_commands::tests::patch_commands_tests::{Fixture, use_with},
};
use larch_core::implement_epic::{
    forge::ForgeKind,
    table::{Step, StepKind},
};
use std::{collections::BTreeMap, fs, path::Path, process::Command};

/// What the tool of the installation at `root` that step j3 needs answers.
fn tool(harness: &Harness, root: &Path) -> String {
    let output = Command::new(root.join("bin/larch")) // lint-subprocess-via-runner: ok test runs its own scripted executable
        .arg("anything")
        .env("HOME", harness.world.scratch())
        .output()
        .expect("the tool");
    String::from_utf8(output.stdout)
        .expect("text")
        .trim()
        .to_owned()
}

/// Session `n` of the loop, started from `root` with `limit`: its run, and
/// what `loop-start` printed.
fn begin<'a>(
    harness: &'a Harness,
    root: &Path,
    n: u32,
    limit: Option<&str>,
) -> (Session<'a>, Vec<String>) {
    run_from(root);
    let printed = harness.loop_start(limit).expect("loop-start");
    assert!(printed.contains(&format!("session\t{n}")), "{printed:?}");
    let (run, brief) = harness.start_session(n);
    // The operator's amount of session 1 is every later session's too.
    let tripwire = if n == 1 { "none" } else { "37.00" };
    assert!(
        brief.contains(&format!("Tripwire: {tripwire}.")),
        "session {n}"
    );
    at_context(harness, n, 1000);
    harness.reviewers(Path::new(&run));
    let session = Session { harness, run };
    session.verb("tripwire", &["--set", "37"]);
    session.verb("waiting-check", &[]);
    session.verb("continuation-read", &[]);
    (session, printed)
}

/// Pass after pass, to the verdict that ends the session.
fn passes(acts: &mut Acts, session: &Session) -> String {
    loop {
        match acts.pass(session).as_str() {
            "go" => {}
            verdict => return verdict.to_owned(),
        }
    }
}

/// The agent of session `n` has ended, as its transcript says.
fn ended(harness: &Harness, n: u32) {
    let dir = harness.transcript.with_extension("").join("subagents");
    let meta = format!("{{\"description\": \"session {n}\", \"finished\": true}}");
    fs::write(dir.join(format!("s{n}.meta.json")), meta).expect("meta");
}

/// The epic's costs comments, one for each session, in order.
fn costs(harness: &Harness) -> Vec<String> {
    harness.world.forge.state().issues[harness.epic]
        .comments
        .iter()
        .filter(|comment| comment.body.contains("implement-epic:costs:"))
        .map(|comment| comment.body.clone())
        .collect()
}

/// The scenario on one forge; the harness, for the coverage gate.
pub fn scenario_j(kind: ForgeKind) -> Harness {
    let harness = Harness::new(kind);
    let state = fs::canonicalize(harness.world.scratch())
        .expect("scratch")
        .join("state");
    set_test_var("XDG_STATE_HOME", &state.display().to_string());
    let fixture = Fixture::for_epics(&state);
    set_test_release(Some(fixture.release()));
    let release = fixture.installed();
    let n = names(kind);
    serve(&harness, n.app);
    let mut issues = BTreeMap::new();
    let mut steps = Vec::new();
    for (step, number, after) in [
        ("j1", 5, None),
        ("j2", 6, None),
        ("j3", 7, Some("j1")),
        ("j4", 8, Some("j2")),
        ("j5", 9, Some("j4")),
    ] {
        let issue = harness.child(n.app, number);
        let mut row = Step::new(step, StepKind::Issue, Some(&issue));
        row.blocked_by = after.into_iter().map(str::to_owned).collect();
        steps.push(row);
        issues.insert(step, issue);
    }
    harness.plan(steps);
    let mut acts = Acts::new(&harness, kind, issues, BTreeMap::new());

    let (session, _) = begin(&harness, &release, 1, Some("4"));
    assert_eq!(acts.pass(&session), "go");
    let bug = tool(&harness, &release);
    assert_eq!(bug, "division by zero");
    session.end_with(1, "blocked", &format!("larch's tool for j3 fails: {bug}"));
    let old = session.run.clone();
    drop(session);
    let printed = harness.loop_end().expect("loop-end");
    assert!(printed[0].starts_with("stop\tblocked\t"), "{printed:?}");
    ended(&harness, 1);

    let copy = fixture.one_fix();
    let id = copy.manifest.id;
    let copy = copy.folder;
    let pace = Pace::fake(0);
    let printed = use_with(Some(&copy), harness.epic, &pace).expect("moved");
    let resume = format!("resume\t/implement-epic {} --limit 2", harness.epic);
    assert!(printed.contains(&resume), "{printed:?}");

    let (session, printed) = begin(&harness, &copy, 2, None);
    assert!(
        printed.iter().any(|line| line.starts_with("limit\t2/")),
        "{printed:?}"
    );
    let why = harness
        .run(&["show", "--run", &old])
        .expect_err("superseded");
    assert!(why.contains("is superseded"), "{why}");
    assert_eq!(tool(&harness, &copy), "one half");
    assert_eq!(passes(&mut acts, &session), "limit 2");
    session.end_with(
        2,
        "limit",
        "the run started the 2 steps left and finished them",
    );
    drop(session);
    let printed = harness.loop_end().expect("loop-end");
    assert!(printed[0].starts_with("limit\t"), "{printed:?}");
    ended(&harness, 2);

    let (session, _) = begin(&harness, &copy, 3, None);
    assert_eq!(passes(&mut acts, &session), "done");
    session.end_done(3, "The rest landed.\n");
    drop(session);
    let printed = harness.loop_end().expect("loop-end");
    assert_eq!(printed[0], "done", "{printed:?}");

    let started: Vec<_> = acts
        .done
        .iter()
        .filter_map(|line| line.strip_prefix("start "))
        .collect();
    assert_eq!(
        started,
        ["j1 issue", "j2 issue", "j3 issue", "j4 issue", "j5 issue"]
    );
    let costs = costs(&harness);
    let patched: Vec<bool> = costs
        .iter()
        .map(|body| body.contains(&format!("\npatch {id}\n")))
        .collect();
    assert_eq!(patched, [false, true, true]);
    // Each session is priced once, with the one amount of the tripwire.
    for body in &costs {
        assert!(body.contains("\ntripwire 37.00 ok"), "{body}");
    }
    drop(acts);
    harness.finish();
    harness
}

#[cfg(test)]
mod tests {
    #[test]
    fn scenario_j_moves_a_stopped_run_and_finishes_it_on_the_copy() {
        super::super::coverage::passes("j. a move to a patched copy");
    }
}
