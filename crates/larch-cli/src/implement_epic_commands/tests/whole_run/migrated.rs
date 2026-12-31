//! An epic that larch 61.4.0 migrated from protocol 1 (#9210), resumed by a
//! new protocol-2 loop to `done`, on both fake forges.
use super::{
    super::migration::migration_tests::load_migrated,
    harness::Harness,
    play::Session,
    scenario_a::Acts,
    served::{bare_of, commit, commit_at, git, push, serve},
};
use larch_core::implement_epic::forge::ForgeKind;
use std::{collections::BTreeMap, path::Path};

/// The epic's open PRs: step, PR number, project (`app` or `lib`) and branch.
const OPEN: [(&str, u32, &str, &str); 4] = [
    ("s2", 12, "app", "s2-branch"),
    ("s3", 13, "lib", "s3-branch"),
    ("s4", 15, "lib", "s4-branch"),
    ("r1", 103, "app", "6-reformat"),
];

/// The epic loaded with its projects served: each open PR's branch a real
/// commit, which is its head in the epic's state.
fn loaded(harness: &Harness, kind: ForgeKind) {
    let n = super::super::names(kind);
    load_migrated(&harness.world, kind);
    serve(harness, n.app);
    serve(harness, n.lib);
    // A forge gives a head's and a merge commit's full SHA: the fixture's
    // short ones are its fake forge's placeholders.
    for change in harness.world.forge.state().changes.values_mut() {
        change.head = format!("{:0<40}", change.head);
        if let Some(commit) = change
            .merge_commit
            .as_mut()
            .filter(|commit| commit.len() < 40)
        {
            *commit = format!("{commit:0<40}");
        }
    }
    let root = harness.world.scratch().join("served");
    let mut body = harness.world.forge.state().issues[harness.epic]
        .body
        .clone();
    for (step, number, project, branch) in OPEN {
        let project = if project == "app" { n.app } else { n.lib };
        let pr = format!("{project}{}{number}", n.change);
        let work = root.join(format!("{}-{branch}", project.replace('/', "-")));
        let served = bare_of(harness, project).display().to_string();
        git(
            &root,
            &["clone", "--quiet", &served, &work.display().to_string()],
        );
        git(&work, &["checkout", "--quiet", "-b", branch]);
        let base = commit_at(&work, "HEAD");
        if step == "r1" {
            // What its issue's `make fmt` leaves.
            commit(&work, "README.md", "Formatted.\n");
        } else {
            commit(&work, &format!("{step}.txt"), &format!("{step}\n"));
        }
        let head = push(harness, &work, &pr);
        harness
            .world
            .forge
            .state()
            .changes
            .get_mut(&pr)
            .expect("pr")
            .merge_base = Some(base);
        body = body.replace(&format!("HEAD-OF-{step}"), &head);
    }
    harness
        .world
        .forge
        .state()
        .issues
        .get_mut(harness.epic)
        .expect("epic")
        .body = body;
}

/// The scripted operator's word on each person step, by message to the
/// session under way, recorded with `loop-answer`: the session
/// writes it into the step's note, settles its row and closes the step.
fn operator_words(session: &Session) {
    for (step, word) in [
        ("p1", "the release is signed"),
        ("p101", "keep finding 2 as the owner had it"),
    ] {
        let harness = session.harness;
        harness
            .loop_answer_at(&harness.loop_dir(), step, word)
            .expect("loop-answer");
        session.verb(
            "set",
            &[step, &format!("note=\"{word}\" (2026-12-18, step {step})")],
        );
        assert_eq!(
            session.verb("waiting-settle", &["--reference", step]),
            [format!("settled\t{step}")]
        );
        session.verb("step", &["close", step]);
        session.checkpoint();
    }
}

/// The epic on one forge, resumed to `done` in one session, its person steps
/// answered by the scripted operator. The harness.
pub fn resumed(kind: ForgeKind) -> Harness {
    let harness = Harness::new(kind);
    loaded(&harness, kind);
    let looped = harness.loop_start(None).expect("loop-start");
    assert_eq!(looped[0], "protocol\t2", "{looped:?}");
    let (run, _, started) = harness.start_session_lines(1);
    assert!(started.contains(&"state loaded".to_owned()), "{started:?}");
    harness.reviewers(Path::new(&run));
    let session = Session {
        harness: &harness,
        run,
    };
    assert_eq!(session.verb("waiting-check", &[]), ["waitlist 2 p1,p101"]);
    session.verb("continuation-read", &[]);
    let n = super::super::names(kind);
    let issues = BTreeMap::from([("b102", format!("{}#102", n.lib))]);
    let mut acts = Acts::new(&harness, kind, issues, BTreeMap::new());
    let mut answered = false;
    loop {
        match acts.pass(&session).as_str() {
            "go" => {}
            "done" => break,
            _ if !answered => {
                operator_words(&session);
                answered = true;
            }
            verdict => panic!("the session ended `{verdict}`: {:?}", acts.done),
        }
    }
    let at = |line: &str| {
        acts.done
            .iter()
            .position(|done| done == line)
            .unwrap_or_else(|| panic!("`{line}` never acted on: {:?}", acts.done))
    };
    // The migrated state's first pass: the bug step, the two agreed steps
    // back in review, the agreed reformat landed; s2 waits on p101.
    assert_eq!(
        acts.done[..4],
        ["start b102 issue", "review s3", "review s4", "land r1"]
    );
    assert!(at("landed r1") < at("review s2"));
    session.end_done(1, "The migrated epic's last steps landed.\n");
    drop(session);
    let ended = harness.loop_end().expect("loop-end");
    assert_eq!(ended[0], "done", "{ended:?}");
    let state = harness.world.forge.state();
    assert!(!state.issues[harness.epic].open, "the epic is closed");
    for (reference, issue) in &state.issues {
        if issue.parent.as_deref() == Some(harness.epic) {
            assert!(!issue.open, "{reference}");
        }
    }
    drop(state);
    drop(acts);
    harness.finish();
    harness
}
