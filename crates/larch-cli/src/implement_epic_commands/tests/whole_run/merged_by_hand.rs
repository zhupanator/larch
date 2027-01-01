//! A person merges a step's PR that no reviewer read, after the session ended
//! (#10275). A new loop knows the step from the epic alone, nothing of the
//! earlier one being left on disk: it asks the operator, whose word ends the
//! step, not reviewed, and the epic.
use super::{
    super::names,
    harness::Harness,
    host_calls::Caller,
    play::{Owner, Session},
    served::serve,
};
use crate::implement_epic_commands::Run;
use larch_core::implement_epic::{
    forge::{ChangeState, ForgeKind},
    table::{Review, Step, StepKind, StepState},
};
use std::{fs, path::Path};

/// Session 1: `s1` handed back unfinished, in review. The PR and its head.
fn session_one(harness: &Harness, kind: ForgeKind) -> (String, String) {
    let n = names(kind);
    serve(harness, n.app);
    let issue = harness.child(n.app, 5);
    harness.plan(vec![Step::new("s1", StepKind::Issue, Some(&issue))]);
    harness.loop_start(None).expect("loop-start");
    let (run, _) = harness.start_session(1);
    let session = Session { harness, run };
    session.start_owner("s1");
    let pr = format!("{}{}7", n.app, n.change);
    let owner = Owner {
        session: &session,
        step: "s1",
        pr: &pr,
    };
    harness.acting(Caller::Owner);
    let head = owner.open(&issue);
    owner.write("handback.md", &format!(
        "step: s1\nverdict: more\nmr: {pr}\nhead: {head}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: -\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 0\nblocking: -\nother: -\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: first review\nleft: none\n"
    ));
    harness.acting(Caller::Session);
    session.record_handback("s1");
    session.verb("step", &["review", "s1"]);
    session.end_swept(1, "blocked", "s1 waits for a person", &["s1"]);
    drop(session);
    harness.loop_end().expect("loop-end");
    (pr, head)
}

/// The scenario on one forge; the harness, for the coverage gate.
pub fn merged_by_hand(kind: ForgeKind) -> Harness {
    let harness = Harness::new(kind);
    let (pr, head) = session_one(&harness, kind);
    fs::remove_dir_all(harness.scratch()).expect("the earlier loop's files");
    let mut state = harness.world.forge.state();
    let change = state.changes.get_mut(&pr).expect("pr");
    change.state = ChangeState::Merged;
    change.merge_commit = Some("c".repeat(40));
    drop(state);

    let started = harness.loop_start(None).expect("second loop-start");
    assert!(
        started.contains(&"continuation\tepic".to_owned()),
        "{started:?}"
    );
    let (run, _) = harness.start_session(1);
    let session = Session {
        harness: &harness,
        run,
    };
    session.verb("recover", &[]);
    let asked = session.verb("settle-merged", &["--step", "s1"]);
    assert_eq!(asked[0], "waiting q1 added");
    session.checkpoint();
    let run = Run::open(Path::new(&session.run)).expect("run");
    let waiting = run.waiting().expect("waiting");
    let why = &waiting.last().expect("a question").why;
    for told in [
        &format!(
            "{pr} merged at {head}, commits no reviewer read: {}",
            &head[..12]
        ),
        "(no review or check of it is recorded)",
        "as round.number: unknown.",
    ] {
        assert!(why.contains(told), "{told}: {why}");
    }
    harness.operator_answers(&format!("q1: {why}"), "accept unread");
    let dir = harness.loop_dir().display().to_string();
    let answer = ["--reference", "q1", "--answer", "accept unread"];
    harness.ok(&[&["loop-answer", "--loop", &dir][..], &answer].concat());
    let settled = session.verb("settle-merged", &["--step", "s1"]);
    assert!(settled.contains(&"step s1 done".to_owned()), "{settled:?}");
    session.checkpoint();
    // The harness holds what the epic then says to these tables.
    let (table, waiting, _) = harness.synced().expect("a sync");
    let step = table.get("s1").expect("s1");
    assert_eq!((step.state, step.review), (StepState::Done, Review::None));
    assert!(step.note.contains(&head), "{}", step.note);
    assert!(waiting.is_empty(), "{waiting:?}");
    let owed = session.verb("next", &[]);
    let app = names(kind).app;
    assert!(
        owed.contains(&format!("post-merge s1 {app} {} owed", "c".repeat(40))),
        "{owed:?}"
    );
    session.post_green(app, &"c".repeat(40));
    session.end_done(1, "s1 merged by hand.\n");
    drop(session);
    harness.loop_end().expect("loop-end");
    harness.finish();
    harness
}
