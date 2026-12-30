//! A step that goes on without its owner (#9828) on both fake forges: from the
//! recorded push through CI and the first review to the hand-back that
//! `record` takes, and from wherever a call was cut off.

use super::{
    Owner, check,
    first_job::{clean_panel, ready},
    names,
};
use crate::implement_epic_commands::{
    AdvanceArgs, Outcome, Run, Verb,
    advancing::{Ports, advance_at, refuse_owner},
    binding::Pace,
    tests::block_on,
    watching::watch_once,
};
use larch_core::implement_epic::{
    advance::{ADVANCE_FILE, Advance, TRANSFER_FILE, Transfer},
    ci::Conclusion,
    forge::{ChangeState, ForgeKind, Mergeability},
    settings::Settings,
};
use std::{
    fs,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
};

pub(super) const EVIDENCE: &str = "## intended\nx\n## decisions\nx\n## rejected\nnone\n## weak spots\nnone\n## unchecked\nnone\n## evidence\nx\n## left\nthe docs\n";

fn head(owner: &Owner) -> String {
    owner.world.forge.state().changes[&owner.pr].head.clone()
}

/// The owner's hand-back at `next`, recorded, with its transfer.
fn transferred(owner: &Owner) {
    let head = head(owner);
    let base = owner.world.forge.state().changes[&owner.pr].base.clone();
    let prs = vec![(owner.pr.clone(), head.clone(), base)];
    let made = Transfer::new(("run", "s1", "s1 own"), prs, Vec::new(), EVIDENCE).expect("made");
    owner.write(TRANSFER_FILE, &serde_json::to_string(&made).expect("text"));
    let more = format!(
        "step: s1\nverdict: more\nmr: {}\nhead: {head}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: -\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 0\nblocking: -\nother: -\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: first review\nleft: none\n",
        owner.pr
    );
    owner.write("handback.md", &more);
    owner.s1("record", &[]);
}

fn call(owner: &Owner, drop: Option<&str>, acting: &[&str]) -> Verb {
    let acting = |_: &Run, _: &str| Ok(acting.iter().map(|who| (*who).to_owned()).collect());
    owner.with_effects(|effects, root| {
        advance_at(
            &AdvanceArgs {
                run: PathBuf::from(&owner.run),
                step: "s1".to_owned(),
                job: "advance-1".to_owned(),
                drop: drop.map(str::to_owned),
            },
            &Ports {
                root: Some(root),
                effects,
                acting: &acting,
            },
        )
    })
}

fn advance(owner: &Owner) -> Outcome {
    call(owner, None, &[]).expect("advance")
}

fn next(owner: &Owner) -> Vec<String> {
    owner.ok(&["next", "--run", &owner.run])
}

fn handback(owner: &Owner, key: &str) -> String {
    let text = owner.read("handback.md");
    let mark = format!("{key}: ");
    let found = text.lines().find_map(|line| line.strip_prefix(&mark));
    found
        .unwrap_or_else(|| panic!("no {key}: {text}"))
        .to_owned()
}

/// Acceptance 1 and 5: a clean step is agreed with no other owner, and holds
/// its place until that is recorded.
fn a_clean_step_is_agreed(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    assert!(next(&owner).contains(&"advance s1".to_owned()));
    let refused = call_start(&owner);
    assert!(refused.contains("goes on without an owner"), "{refused}");

    let done = advance(&owner);
    assert_eq!((done.code, done.lines.len()), (0, 1), "{:?}", done.lines);
    assert_eq!(handback(&owner, "verdict"), "agreed");
    assert_eq!(handback(&owner, "left"), "the docs");
    assert!(next(&owner).contains(&"record s1".to_owned()));
    // A second call makes nothing again.
    let calls = owner.cli_calls();
    assert_eq!(advance(&owner).lines, done.lines);
    assert_eq!(owner.cli_calls(), calls);

    owner.s1("record", &[]);
    let after = next(&owner);
    assert!(after.contains(&"land s1".to_owned()), "{after:?}");
}

/// Why no owner starts.
fn call_start(owner: &Owner) -> String {
    let run = Run::open(&PathBuf::from(&owner.run)).expect("run");
    let table = run.table().expect("table");
    refuse_owner(&run, table.get("s1").expect("s1")).expect_err("refused")
}

/// Acceptance 1: findings start an owner at their triage.
fn findings_are_an_owners(kind: ForgeKind) {
    let owner = ready(kind);
    transferred(&owner);
    advance(&owner);
    assert_eq!(handback(&owner, "verdict"), "more");
    assert_eq!(handback(&owner, "next"), "round 1 triage");
    owner.s1("record", &[]);
    let after = next(&owner);
    assert!(
        !after.iter().any(|line| line.starts_with("advance ")),
        "{after:?}"
    );
}

/// Acceptance 1: a red and a conflict take a round of their own, once.
fn a_red_and_a_conflict_are_fixed(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    let red = vec![vec![check("test", Conclusion::Failure)]];
    owner
        .world
        .forge
        .script_checks(names(kind).app, &head(&owner), red);
    advance(&owner);
    assert_eq!(handback(&owner, "next"), "round 1 fix");
    assert!(owner.read("findings-1.md").contains("test"));
    assert_eq!(owner.cli_calls(), [0; 4]);

    let owner = clean_panel(kind);
    transferred(&owner);
    (owner.world.forge.state().changes)
        .get_mut(&owner.pr)
        .expect("pr")
        .mergeable = Mergeability::Conflict;
    advance(&owner);
    let said = handback(&owner, "next");
    assert!(said.starts_with("round 1 fix: "), "{said}");
}

/// Acceptance 3 and 7: nothing starts beside an owner, over a hand-back that
/// changed, or in a drain, and what is left stays there.
fn nothing_starts_over_a_hold(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    let held = |done: Verb, why: &str| {
        let done = done.expect("held");
        assert_eq!(done.code, 8, "{:?}", done.lines);
        assert!(done.lines[0].contains(why), "{:?}", done.lines);
        assert!(!owner.dir.join(ADVANCE_FILE).exists());
    };
    held(call(&owner, None, &["s1 own"]), "may still act: s1 own");
    let draining = PathBuf::from(&owner.run).join("draining");
    fs::write(&draining, "\n").expect("draining");
    held(call(&owner, None, &[]), "drains");
    fs::remove_file(&draining).expect("draining");
    let recorded = owner.read("handback.md");
    owner.write("handback.md", &recorded.replace("found: none", "found: x"));
    held(call(&owner, None, &[]), "changed after its record");
    fs::remove_file(owner.dir.join("handback.md")).expect("moved aside");
    advance(&owner);
    assert_eq!(handback(&owner, "verdict"), "agreed");
}

/// Acceptance 6: a head that moved is no longer what the owner left.
fn a_moved_head_is_an_owners(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    (owner.world.forge.state().changes)
        .get_mut(&owner.pr)
        .expect("pr")
        .head = "f".repeat(40);
    advance(&owner);
    let said = handback(&owner, "next");
    assert!(said.starts_with("first review: "), "{said}");
    assert_eq!(owner.cli_calls(), [0; 4]);
}

/// Acceptance 4: a cut before the file loses nothing, and one before the end
/// goes on in the same round.
fn a_cut_operation_goes_on(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    advance(&owner);
    let (text, calls) = (owner.read("handback.md"), owner.cli_calls());
    fs::remove_file(owner.dir.join("handback.md")).expect("cut");
    assert!(next(&owner).contains(&"advance s1".to_owned()));
    advance(&owner);
    assert_eq!(owner.read("handback.md"), text);

    let mut kept: serde_json::Value =
        serde_json::from_str(&owner.read(ADVANCE_FILE)).expect("record");
    kept["end"] = serde_json::Value::Null;
    owner.write(ADVANCE_FILE, &kept.to_string());
    fs::remove_file(owner.dir.join("handback.md")).expect("cut");
    advance(&owner);
    assert_eq!(owner.read("handback.md"), text);
    assert_eq!(owner.cli_calls(), calls);
}

/// Acceptance 9: a damaged record holds the step, `view` names it, and
/// `--drop` gives the step back to an owner.
fn a_damaged_record_is_named(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    let seen = owner.s1("view", &[]);
    for want in ["next first review", "operation due"] {
        assert!(seen.iter().any(|line| line == want), "{want}: {seen:?}");
    }
    owner.write(TRANSFER_FILE, "{");
    let said = next(&owner);
    let unsure = |line: &String| line.starts_with("uncertain s1 ");
    assert!(said.iter().any(unsure), "{said:?}");
    let seen = owner.s1("view", &[]);
    let damaged = |line: &String| line.starts_with("damaged transfer.json");
    assert!(seen.iter().any(damaged), "{seen:?}");
    call(&owner, Some("damaged"), &[]).expect("dropped");
    assert!(next(&owner).contains(&"start s1 issue".to_owned()));
}

/// One look of the session's watch, `ahead` seconds from now.
fn watch(owner: &Owner, ahead: i64) -> Vec<String> {
    let run = Run::open(&PathBuf::from(&owner.run)).expect("run");
    let pace = Pace::fake(jiff::Timestamp::now().as_second() + ahead);
    let settings = Settings {
        await_seconds: 0,
        ..Settings::default()
    };
    let looked = block_on(watch_once(&run, &pace, &settings, None, true));
    looked.expect("watch").lines
}

/// Acceptance 5: the session's one watch tells of an operation that ended,
/// and, once in a while, of one that nobody takes on or can tell.
fn the_watch_sees_operations(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    let waiting = ["watch: waiting"];
    assert_eq!(watch(&owner, 0), waiting);
    let idle = ["idle s1 -: nothing takes its operation on: run `next`"];
    assert_eq!(watch(&owner, 700), idle);
    assert_eq!(watch(&owner, 710), waiting);
    let draining = PathBuf::from(&owner.run).join("draining");
    fs::write(&draining, "\n").expect("draining");
    assert_eq!(watch(&owner, 1400), waiting);
    fs::remove_file(&draining).expect("draining");

    let made = owner.read(TRANSFER_FILE);
    owner.write(TRANSFER_FILE, "{");
    let said = watch(&owner, 2100);
    assert!(said[0].starts_with("uncertain s1 "), "{said:?}");
    owner.write(TRANSFER_FILE, &made);
    advance(&owner);
    let ended = ["advanced s1: run `record --step s1`"];
    assert_eq!(watch(&owner, 2110), ended);
    owner.s1("record", &[]);
    assert_eq!(watch(&owner, 2120), waiting);
}

/// Acceptance 6: a target that moved, or a PR closed, is an owner's again.
fn a_moved_target_is_an_owners(kind: ForgeKind) {
    for closed in [false, true] {
        let owner = clean_panel(kind);
        transferred(&owner);
        if closed {
            (owner.world.forge.state().changes)
                .get_mut(&owner.pr)
                .expect("pr")
                .state = ChangeState::Closed;
        } else {
            (owner.world.forge.state().changes)
                .get_mut(&owner.pr)
                .expect("pr")
                .base = "other".to_owned();
        }
        advance(&owner);
        let said = handback(&owner, "next");
        assert!(said.starts_with("first review: "), "{said}");
        assert_eq!(owner.cli_calls(), [0; 4]);
    }
}

/// Behavior 11: a drain that comes in the CI wait starts no review, and the
/// same operation goes on after it.
fn a_drain_in_the_ci_wait_holds_the_review(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    let draining = PathBuf::from(&owner.run).join("draining");
    let drain = draining.clone();
    owner.at_call("gating_ci", owner.dir.join(ADVANCE_FILE), 0, move || {
        fs::write(drain, "\n").expect("draining");
    });
    let done = advance(&owner);
    assert_eq!(
        (done.code, done.lines[0].as_str()),
        (8, "held s1: the run drains")
    );
    assert_eq!(owner.cli_calls(), [0; 4]);
    fs::remove_file(&draining).expect("draining");
    let id = |owner: &Owner| {
        Advance::parse(&owner.read(ADVANCE_FILE))
            .expect("record")
            .id
    };
    let had = id(&owner);
    advance(&owner);
    assert_eq!(
        (id(&owner), handback(&owner, "verdict")),
        (had, "agreed".to_owned())
    );
}

/// Acceptance 1: an infrastructure failure, its retries spent, is the
/// operator's, and takes no round.
fn an_infrastructure_red_is_escalated(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    let mut infra = check("test", Conclusion::Failure);
    infra.infra = Some("runner_system_failure".to_owned());
    let red = vec![vec![infra]];
    owner
        .world
        .forge
        .script_checks(names(kind).app, &head(&owner), red);
    advance(&owner);
    assert_eq!(handback(&owner, "verdict"), "escalate");
    let said = handback(&owner, "escalate");
    assert!(said.starts_with("infra https://"), "{said}");
    assert!(!owner.dir.join("findings-1.md").exists());
    assert_eq!(owner.cli_calls(), [0; 4]);
}

/// Acceptance 6: with no reviewer left there is no agreement, and with one
/// left the review is that one's.
fn an_unavailable_reviewer_agrees_to_nothing(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    for name in ["codex", "sonnet", "opus"] {
        owner.fails(name, 2);
    }
    advance(&owner);
    assert_eq!(handback(&owner, "verdict"), "escalate");
    let said = handback(&owner, "escalate");
    assert!(
        said.starts_with("stuck no-reviewer unanswered 1 "),
        "{said}"
    );

    let owner = clean_panel(kind);
    transferred(&owner);
    owner.fails("sonnet", 2);
    advance(&owner);
    assert_eq!(handback(&owner, "verdict"), "agreed");
    let said = handback(&owner, "reviewers");
    assert!(said.contains("sonnet failed"), "{said}");
}

/// Acceptance 6: PRs in another order than the owner left them are no longer
/// its transfer, so an owner starts.
fn reordered_prs_are_an_owners(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    let two = |mr: [&str; 2]| {
        let mut table = owner.world.run.table().expect("table");
        let row = table.get_mut("s1").expect("s1");
        row.mr = mr.map(str::to_owned).to_vec();
        row.head = vec!["a".repeat(40), "a".repeat(40)];
        owner.world.run.save_table(&table).expect("table");
    };
    let other = format!("{}9", owner.pr);
    let mut made: serde_json::Value =
        serde_json::from_str(&owner.read(TRANSFER_FILE)).expect("record");
    made["prs"] = serde_json::json!([owner.pr, other]);
    made["heads"] = serde_json::json!(["a".repeat(40), "a".repeat(40)]);
    made["targets"] = serde_json::json!(["main", "main"]);
    owner.write(TRANSFER_FILE, &made.to_string());
    two([&owner.pr, &other]);
    assert!(next(&owner).contains(&"advance s1".to_owned()));
    two([&other, &owner.pr]);
    let said = next(&owner);
    assert!(said.contains(&"start s1 issue".to_owned()), "{said:?}");
    let why = call(&owner, None, &[]).expect_err("no transfer");
    assert!(why.contains("no transfer to go on with"), "{why}");
}

/// Acceptance 4 and 6: a post that nobody knows the end of is the operator's
/// question, and is not sent again.
fn an_unconfirmed_post_is_asked_about(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    owner.unposted(2);
    let cut = catch_unwind(AssertUnwindSafe(|| advance(&owner)));
    assert!(cut.is_err(), "the call is killed at its post");
    assert!(next(&owner).contains(&"advance s1".to_owned()));
    advance(&owner);
    assert_eq!(handback(&owner, "verdict"), "escalate");
    let said = handback(&owner, "escalate");
    assert!(said.starts_with("question Whether "), "{said}");
    assert_eq!(owner.cli_calls()[..3], [1, 1, 0]);
}

on_both! {
    drained_on_github drained_on_gitlab a_drain_in_the_ci_wait_holds_the_review;
    infra_on_github infra_on_gitlab an_infrastructure_red_is_escalated;
    reviewer_on_github reviewer_on_gitlab an_unavailable_reviewer_agrees_to_nothing;
    order_on_github order_on_gitlab reordered_prs_are_an_owners;
    post_on_github post_on_gitlab an_unconfirmed_post_is_asked_about;
    watched_on_github watched_on_gitlab the_watch_sees_operations;
    target_on_github target_on_gitlab a_moved_target_is_an_owners;
    clean_on_github clean_on_gitlab a_clean_step_is_agreed;
    findings_on_github findings_on_gitlab findings_are_an_owners;
    red_on_github red_on_gitlab a_red_and_a_conflict_are_fixed;
    holds_on_github holds_on_gitlab nothing_starts_over_a_hold;
    moved_on_github moved_on_gitlab a_moved_head_is_an_owners;
    cut_on_github cut_on_gitlab a_cut_operation_goes_on;
    damaged_on_github damaged_on_gitlab a_damaged_record_is_named;
}
