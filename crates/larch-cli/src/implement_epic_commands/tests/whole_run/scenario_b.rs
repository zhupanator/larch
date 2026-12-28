//! Scenario b, review paths (#9210 rule 5b), on both fake forges, in three
//! runs that can go on at the same time. In the first, one step whose Sonnet
//! fails both attempts, so Codex reviews alone; one whose Codex and Sonnet
//! both fail, so Opus stands in; and one whose pipeline is red before its
//! review, a round of its own. Each failed CLI is an anomaly by the outage
//! rule. In the second, one step through every review round (`rounds.rs`). In
//! the third, one with a round of every kind (`round_kinds.rs`). Each run goes
//! on to `done`.
use super::{
    super::{Names, check, names},
    harness::Harness,
    panel::Call,
    play::{Counts, Owner, Session},
    round_kinds::{every_kind, named_everywhere},
    rounds::every_round,
    scenario_a::{Acts, Review, clean},
    served::{commit, open_pr, project_of, push, serve},
};
use larch_core::implement_epic::{
    ci::Conclusion,
    forge::{ChildStatus, ForgeKind},
    table::{Step, StepKind},
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// Sonnet fails both attempts: Codex reviews alone.
fn sonnet_out(owner: &Owner, issue: &str) -> (String, Counts) {
    let panel = &owner.session.harness.panel;
    panel.script("sonnet", &[Call::Fail, Call::Fail]);
    clean(owner, issue)
}

/// Codex and Sonnet both fail both attempts: Opus stands in.
fn both_out(owner: &Owner, issue: &str) -> (String, Counts) {
    let panel = &owner.session.harness.panel;
    panel.script("codex", &[Call::Fail, Call::Fail]);
    panel.script("sonnet", &[Call::Fail, Call::Fail]);
    clean(owner, issue)
}

/// `ci-wait` at `head`, its lines kept in `ci-<k>.txt`: the file.
fn ci_wait(owner: &Owner, head: &str, k: u32) -> (Vec<String>, String) {
    owner.log("wait", &format!("{} {head}", owner.pr));
    let argv = [
        "ci-wait",
        "--run",
        &owner.session.run,
        "--pr",
        owner.pr,
        "--head",
        head,
    ];
    let waited = owner
        .session
        .harness
        .run(&argv)
        .unwrap_or_else(|error| panic!("{argv:?}: {error}"))
        .lines;
    let file = owner
        .session
        .step_dir(owner.step)
        .join(format!("ci-{k}.txt"));
    fs::write(&file, waited.join("\n") + "\n").expect("ci output");
    (waited, file.display().to_string())
}

/// A red pipeline before the review: a round of its own, its findings by
/// `checks red`, the fix pushed and answered, the pipeline green. The owner's
/// clone and the PR's head.
pub fn red_round(owner: &Owner, issue: &str) -> (PathBuf, String) {
    let (harness, step, pr) = (owner.session.harness, owner.step, owner.pr);
    let number = issue.rsplit_once(['#', '!']).expect("issue").1;
    let (clone, head) = open_pr(
        harness,
        &owner.session.run,
        step,
        pr,
        &format!("{step}.txt"),
        "broken\n",
        &format!("Closes #{number}.\n\n## What is left\n\nnone\n"),
    );
    harness.world.forge.script_checks(
        project_of(pr),
        &head,
        vec![vec![check("test", Conclusion::Failure)]],
    );
    let (waited, ci) = ci_wait(owner, &head, 1);
    assert!(waited[0].starts_with("red "), "{waited:?}");
    owner.log("pipeline", &format!("{} {head}", waited[0]));
    let reserved = owner.verb("round", &["--prs", pr]);
    let round = reserved
        .last()
        .and_then(|line| line.strip_prefix("round "))
        .unwrap_or_else(|| panic!("{reserved:?}"))
        .to_owned();
    let dir = owner.session.step_dir(step);
    let dir_text = dir.display().to_string();
    let wrote = harness.ok(&[
        "checks", "red", "--dir", &dir_text, "--round", &round, "--ci", &ci,
    ]);
    assert_eq!(wrote[0], format!("wrote findings-{round}.md"), "{wrote:?}");
    owner.post(&format!("findings-{round}.md"));

    // The fix, pushed, answered and green.
    commit(&clone, &format!("{step}.txt"), "fixed\n");
    let head = push(harness, &clone, pr);
    owner.log("note", &format!("pushed {head}: the red job's fix"));
    let answers = dir.join(format!("answers-{round}.md"));
    fs::write(&answers, format!("## 1. fixed in {}\n", &head[..12])).expect("answers");
    owner.verb(
        "check-worker",
        &[
            "--kind",
            "answers",
            "--file",
            &answers.display().to_string(),
            "--fixed",
            "1",
            "--disputed",
            "0",
            "--later",
            "0",
            "--findings",
            &dir.join(format!("findings-{round}.md"))
                .display()
                .to_string(),
        ],
    );
    owner.post(&format!("answers-{round}.md"));
    let (waited, _) = ci_wait(owner, &head, 2);
    assert!(waited[0].starts_with("green "), "{waited:?}");
    owner.log("pipeline", &format!("{} {head}", waited[0]));
    (clone, head)
}

/// A red pipeline's round, then the review.
fn red_first(owner: &Owner, issue: &str) -> (String, Counts) {
    let (_, head) = red_round(owner, issue);
    let reviewers = owner.first_review_clean(&head);
    (head, Counts::clean(reviewers))
}

/// The run of `steps`, each with its issue's number and its review, to `done`
/// on one forge, ended with `report`. `check` reads the session before the loop
/// ends. The harness, for the coverage gate.
fn run(
    kind: ForgeKind,
    asked: &[(&'static str, u32, Review)],
    report: &str,
    check: fn(&Session, &Names),
) -> Harness {
    let harness = Harness::new(kind);
    let n = names(kind);
    serve(&harness, n.app);
    let mut issues = BTreeMap::new();
    let mut steps = Vec::new();
    let mut reviews: BTreeMap<&'static str, Review> = BTreeMap::new();
    for &(step, number, review) in asked {
        let issue = harness.child(n.app, number);
        reviews.insert(step, review);
        steps.push(Step::new(step, StepKind::Issue, Some(&issue)));
        issues.insert(step, issue);
    }
    harness.plan(steps);
    harness.loop_start(None).expect("loop-start");
    let (run, _) = harness.start_session(1);
    harness.reviewers(Path::new(&run));
    let session = Session {
        harness: &harness,
        run,
    };
    session.verb("waiting-check", &[]);
    session.verb("continuation-read", &[]);
    let mut acts = Acts::new(&harness, kind, issues, reviews);
    loop {
        match acts.pass(&session).as_str() {
            "go" => {}
            "done" => break,
            verdict => panic!("ended `{verdict}`: {:?}", acts.done),
        }
    }
    session.end_done(1, report);
    check(&session, &n);
    drop(session);
    let ended = harness.loop_end().expect("loop-end");
    assert_eq!(ended[0], "done", "{ended:?}");
    let state = harness.world.forge.state();
    for issue in acts.issues.values() {
        let child = &state.issues[issue];
        assert_eq!(
            (child.open, child.status),
            (false, Some(ChildStatus::Done)),
            "{issue}"
        );
    }
    drop(state);
    drop(acts);
    harness.finish();
    harness
}

/// The panel's outages and a red pipeline. Each outage was logged as an
/// anomaly, and each step's log says who reviewed and who failed.
pub fn outages(kind: ForgeKind) -> Harness {
    run(
        kind,
        &[
            ("b1", 5, sonnet_out),
            ("b2", 6, both_out),
            ("b3", 7, red_first),
        ],
        "Three steps landed through the panel's outages and a red.\n",
        |session, _| {
            let anomalies = fs::read_to_string(Path::new(&session.run).join("anomalies.md"))
                .expect("anomalies");
            assert!(
                anomalies.contains("b1: review 1 of 3 (round 1) codex, sonnet failed"),
                "{anomalies}"
            );
            assert!(
                anomalies.contains("b2: review 1 of 3 (round 1) opus, codex sonnet failed"),
                "{anomalies}"
            );
            assert!(!anomalies.contains("b3: "), "{anomalies}");
        },
    )
}

/// Every review round of a step, to the caps.
pub fn rounds(kind: ForgeKind) -> Harness {
    run(
        kind,
        &[("b4", 8, every_round)],
        "One step landed through every review round.\n",
        |_, _| {},
    )
}

/// A round of every kind, each named the same everywhere.
pub fn round_kinds(kind: ForgeKind) -> Harness {
    run(
        kind,
        &[("b5", 9, every_kind)],
        "One step landed through every kind of round.\n",
        |session, n| {
            let pr = format!("{}{}29", n.app, n.change);
            let comments: Vec<String> = session.harness.world.forge.state().changes[&pr]
                .comments
                .iter()
                .map(|comment| comment.body.clone())
                .collect();
            named_everywhere(&comments, &session.step_dir("b5"));
        },
    )
}

#[cfg(test)]
mod tests {
    use super::super::coverage::passes;

    #[test]
    fn scenario_b_goes_through_outages_and_a_red_to_done() {
        passes("b. outages and a red");
    }

    #[test]
    fn scenario_b_takes_every_review_round_to_done() {
        passes("b. every review round");
    }

    #[test]
    fn scenario_b_takes_every_kind_of_round_to_done() {
        passes("b. every kind of round");
    }
}
