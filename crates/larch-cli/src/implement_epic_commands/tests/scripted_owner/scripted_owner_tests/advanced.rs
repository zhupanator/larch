//! A step that goes on without its owner (#9828) on both fake forges: from the
//! recorded push through CI and the first review to the hand-back that
//! `record` takes, and from wherever a call was cut off.

use super::{
    Owner, check,
    first_job::{clean_panel, cut_off, ready},
    names,
};
use crate::implement_epic_commands::{
    AdvanceArgs, Outcome, Run, Verb,
    advancing::{Ports, advance_at, refuse_owner},
    binding::Pace,
    bindings::{TEST_NEWEST_PROTOCOL, set_test_var},
    cleaning::clones_of,
    one_owner::{left_due, take},
    tests::block_on,
    watching::watch_once,
};
use larch_core::implement_epic::{
    advance::{ADVANCE_FILE, Advance, TRANSFER_FILE, Transfer},
    ci::Conclusion,
    forge::{Branch, ChangeState, ForgeKind, Mergeability},
    requests::{Cause, Due},
    settings::Settings,
};
use std::{
    collections::BTreeMap,
    fs,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
};

pub(super) const EVIDENCE: &str = "## intended\nx\n## decisions\nx\n## rejected\nnone\n## weak spots\nnone\n## unchecked\nnone\n## evidence\nx\n## left\nthe docs\n";

/// The reads of a PR by `advance` up to the end of its CI wait.
const READS: usize = 3;

fn head(owner: &Owner) -> String {
    owner.world.forge.state().changes[&owner.pr].head.clone()
}

fn note(owner: &Owner) -> String {
    let table = owner.world.run.table().expect("table");
    table.get("s1").expect("s1").note.clone()
}

/// The session puts a new rule in the step's note.
fn rule(run: &Run) {
    let mut table = run.table().expect("table");
    "a new rule".clone_into(&mut table.get_mut("s1").expect("s1").note);
    run.save_table(&table).expect("table");
}

fn run_of(owner: &Owner) -> Run {
    Run::open(&PathBuf::from(&owner.run)).expect("run")
}

/// Go on under protocol 3, with no clone of the owner to start its review of.
fn three(owner: &Owner) {
    for clone in clones_of(&run_of(owner), "s1").0 {
        fs::remove_dir_all(clone).expect("the clone");
    }
    set_test_var(TEST_NEWEST_PROTOCOL, "3");
    owner.world.run.write("protocol", "3\n").expect("protocol");
}

/// The owner's hand-back at `next`, recorded, with its transfer.
fn transferred(owner: &Owner) {
    let head = head(owner);
    let base = owner.world.forge.state().changes[&owner.pr].base.clone();
    let prs = vec![(owner.pr.clone(), head.clone(), base)];
    let made = Transfer::new(
        ("run", "s1", "s1 own"),
        prs,
        Vec::new(),
        &note(owner),
        EVIDENCE,
    )
    .expect("made");
    owner.write(TRANSFER_FILE, &serde_json::to_string(&made).expect("text"));
    let more = format!(
        "step: s1\nverdict: more\nmr: {}\nhead: {head}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: -\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 0\nblocking: -\nother: -\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: first review\nleft: none\n",
        owner.pr
    );
    owner.write("handback.md", &more);
    owner.s1("record", &[]);
}

fn call(owner: &Owner, drop: Option<&str>, acting: &[&str]) -> Verb {
    let acting = || acting.iter().map(|who| (*who).to_owned()).collect();
    call_while(owner, drop, &acting)
}

/// [`call`], `acting` asked for who may still act.
fn call_while(owner: &Owner, drop: Option<&str>, acting: &dyn Fn() -> Vec<String>) -> Verb {
    call_as(owner, "advance-1", drop, acting)
}

/// [`call_while`], as the job `job`.
fn call_as(owner: &Owner, job: &str, drop: Option<&str>, acting: &dyn Fn() -> Vec<String>) -> Verb {
    let acting = |_: &Run, _: &str| Ok(acting());
    owner.with_effects(|effects, root| {
        advance_at(
            &AdvanceArgs {
                run: PathBuf::from(&owner.run),
                step: "s1".to_owned(),
                job: job.to_owned(),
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

/// #9829: the one owner reads which PR is in conflict, in which round. What a
/// finding quotes is no cause.
fn a_conflict_reaches_the_one_owner(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    three(&owner);
    let main = Branch {
        head: "e".repeat(40),
        protected: false,
        default: true,
    };
    let mut state = owner.world.forge.state();
    state.changes.get_mut(&owner.pr).expect("pr").mergeable = Mergeability::Conflict;
    let target = format!("{}:main", names(kind).app);
    state.branches.insert(target, main);
    drop(state);
    advance(&owner);
    owner.s1("record", &[]);
    let findings = owner.dir.join("findings-1.md").display().to_string();
    let at = head(&owner);
    let owed = |cause| Due {
        head: Some(at.clone()),
        ..Due::new(cause, vec![findings.clone()])
    };
    let due = take(&owner.dir, 2, std::slice::from_ref(&at)).expect("due");
    assert_eq!(due, [owed(Cause::Conflict)]);
    let text = owner.read("findings-1.md");
    assert!(text.contains(&format!("{}: the forge", owner.pr)), "{text}");

    owner.write("next-phase", "round 1 fix\n");
    let due = left_due(&owner.dir, std::slice::from_ref(&at)).expect("due");
    assert!(due.is_some());
    let due = left_due(&owner.dir, &["f".repeat(40)]).expect("due");
    assert_eq!(due, None, "a head that was left");

    let quoted = "## 1. blocking: wrong\n```\n## 1. blocking: a conflict with main\n```\n";
    owner.write("findings-1.md", quoted);
    let due = left_due(&owner.dir, &[]).expect("due").expect("a round");
    assert_eq!(due.cause, Cause::Repair);
}

/// #9829: the one owner owes the red that CI shows at the pushed head.
fn a_red_reaches_the_one_owner(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    three(&owner);
    let at = head(&owner);
    let red = vec![vec![check("test", Conclusion::Failure)]];
    let forge = &owner.world.forge;
    forge.script_checks(names(kind).app, &at, red);
    advance(&owner);
    let due = take(&owner.dir, 2, std::slice::from_ref(&at)).expect("due");
    let findings = owner.dir.join("findings-1.md").display().to_string();
    let red = Due {
        head: Some(at.clone()),
        ..Due::new(Cause::Red, vec![findings])
    };
    assert_eq!(due, [red]);
    owner.write("next-phase", "round 1 fix\n");
    let left = left_due(&owner.dir, std::slice::from_ref(&at)).expect("due");
    assert_eq!(left.map(|due| due.cause), Some(Cause::Red));
    let left = left_due(&owner.dir, &["f".repeat(40)]).expect("due");
    assert_eq!(left, None, "a head that was left");
}

/// #9829: a PR that moved while its conflict was read has no findings of it.
fn a_conflict_of_a_moved_pr_is_none(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    three(&owner);
    let at = head(&owner);
    {
        let mut state = owner.world.forge.state();
        let change = state.changes.get_mut(&owner.pr).expect("pr");
        change.mergeable = Mergeability::Conflict;
        change.head = "f".repeat(40);
        // The reads before that of the findings show the pushed head.
        let reads = vec![at; READS];
        state.late_heads.insert(owner.pr.clone(), reads);
    }
    advance(&owner);
    let said = handback(&owner, "next");
    assert!(said.contains("on its target, as its owner"), "{said}");
    assert!(!owner.dir.join("findings-1.md").exists());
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
    let idle = ["idle s1 -: nothing took its operation on yet: run `next`"];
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
    // The session, whose last work it was, hears of it and ends.
    let idle = ["idle s1 advance-1: held s1: the run drains: run `next`"];
    assert_eq!(watch(&owner, 0), idle);
    assert_eq!(next(&owner).last().map(String::as_str), Some("drain 0"));
    assert_eq!(watch(&owner, 10), ["watch: waiting"]);
    assert_eq!(watch(&owner, 700), idle);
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

/// A `gating_ci` read of the operation, which has begun, does `act` first.
fn during_ci(owner: &Owner, act: impl FnOnce(&Run) + Send + 'static) {
    let run = run_of(owner);
    owner.at_call("gating_ci", owner.dir.join(ADVANCE_FILE), 0, move || {
        act(&run);
    });
}

fn held(done: &Outcome, why: &str) {
    assert_eq!(done.code, 8, "{:?}", done.lines);
    assert_eq!(done.lines, [format!("held s1: {why}")]);
}

const CHANGED: &str = "its handback.md changed after its record";

/// A late owner's hand-back holds the operation whenever it comes, is written
/// over by nothing, and once it is moved aside the same operation goes on.
fn a_late_hand_back_holds_the_operation(kind: ForgeKind) {
    let rewrite = |dir: &PathBuf| {
        let file = dir.join("handback.md");
        let text = fs::read_to_string(&file).expect("hand-back");
        fs::write(file, text.replace("found: none", "found: x")).expect("hand-back");
    };
    for (when, calls) in [
        ("owner", [0; 4]),
        ("ci", [0; 4]),
        // The panel is asked already: its answers are settled all the same.
        ("review", [1, 1, 0, 0]),
    ] {
        let owner = clean_panel(kind);
        transferred(&owner);
        let dir = owner.dir.clone();
        let ports = || {
            if when == "owner" {
                rewrite(&dir);
            }
            Vec::new()
        };
        let late = owner.dir.clone();
        if when == "ci" {
            during_ci(&owner, move |_| rewrite(&late));
        } else if when == "review" {
            let answer = owner.dir.join("findings-1-codex.md");
            owner.at_call("post_comment", answer, 0, move || rewrite(&late));
        }
        held(&call_while(&owner, None, &ports).expect(when), CHANGED);
        assert_eq!(owner.cli_calls(), calls, "{when}");
        assert_eq!(handback(&owner, "found"), "x", "{when}");
        if when == "owner" {
            // Nothing has begun: the way on is that of the whole operation.
            continue;
        }
        let aside = owner.dir.join("handback-changed.md");
        fs::rename(owner.dir.join("handback.md"), aside).expect("moved aside");
        advance(&owner);
        assert_eq!(handback(&owner, "verdict"), "agreed", "{when}");
        assert_eq!(owner.cli_calls(), [1, 1, 0, 0], "{when}");
    }
}

/// A drain in the wait for a CI that ends red takes no round, and a trip there
/// calls no reviewer.
fn a_hold_in_the_ci_wait_writes_nothing(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    let red = vec![vec![check("test", Conclusion::Failure)]];
    owner
        .world
        .forge
        .script_checks(names(kind).app, &head(&owner), red);
    during_ci(&owner, |run| run.write("draining", "\n").expect("drain"));
    held(&advance(&owner), "the run drains");
    // The session waits for nothing else, hears of it at once, and ends.
    let idle = ["idle s1 advance-1: held s1: the run drains: run `next`"];
    assert_eq!(watch(&owner, 0), idle);
    assert_eq!(next(&owner).last().map(String::as_str), Some("drain 0"));
    for file in ["round-1", "findings-1.md"] {
        assert!(!owner.dir.join(file).exists(), "{file}");
    }
    let run = run_of(&owner);
    fs::remove_file(run.dir.join("draining")).expect("draining");
    advance(&owner);
    assert_eq!(handback(&owner, "next"), "round 1 fix");

    let owner = clean_panel(kind);
    transferred(&owner);
    during_ci(&owner, |run| run.write("tripped", "1\n").expect("trip"));
    held(&advance(&owner), "the run's tripwire tripped");
    assert_eq!(owner.cli_calls(), [0; 4]);
    assert!(!owner.dir.join("round-1").exists());
}

/// A rule put in the step's note after the push is an owner's to read: before
/// the panel is asked, and before its answers are settled.
fn a_new_rule_is_an_owners(kind: ForgeKind) {
    for (when, calls) in [("before", [0; 4]), ("ci", [0; 4]), ("review", [1, 1, 0, 0])] {
        let owner = clean_panel(kind);
        transferred(&owner);
        let run = run_of(&owner);
        match when {
            "before" => rule(&run),
            "ci" => during_ci(&owner, rule),
            _ => {
                let answer = owner.dir.join("findings-1-sonnet.md");
                owner.at_call("post_comment", answer, 0, move || rule(&run));
            }
        }
        advance(&owner);
        assert_eq!(
            handback(&owner, "next"),
            "first review: the step's note changed since the owner's push: new: a new rule",
            "{when}"
        );
        assert_eq!(owner.cli_calls(), calls, "{when}");
    }
}

/// A hand-back of `advance` that `record` refuses holds its step no more: a
/// successor starts, whatever becomes of its own.
fn a_refused_hand_back_gets_a_successor(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    advance(&owner);
    fs::remove_file(owner.dir.join("findings-1-sonnet.md")).expect("evidence");
    let recorded = catch_unwind(AssertUnwindSafe(|| owner.s1("record", &[])));
    assert!(recorded.is_err(), "the gate refuses it");
    let after = next(&owner);
    assert_eq!(after, ["review s1", "go"]);
    assert_eq!(watch(&owner, 0), ["watch: waiting"]);
    let template = super::references("v2/owner.md");
    let words = ["--role", "owner", "--why", "other", "--template", &template];
    let brief = owner.s1("brief", &words);
    assert_eq!(brief[1], "description s1 own 2");
    // Its own refusal takes the mark's place.
    owner.write("refused", "0/0\t2026-01-01T00:00:00Z\n");
    fs::remove_file(owner.dir.join("handback.md")).expect("hand-back");
    let run = run_of(&owner);
    let table = run.table().expect("table");
    refuse_owner(&run, table.get("s1").expect("s1")).expect("no operation");
}

/// Whether a call that nobody knows the end of was spent is an owner's to say.
fn an_uncertain_call_is_an_owners(kind: ForgeKind) {
    for (which, who) in [("alone", "codex"), ("beside", "codex"), ("judge", "sort")] {
        let owner = ready(kind);
        transferred(&owner);
        if which == "alone" {
            owner.fails("sonnet", 2);
        }
        if which == "judge" {
            owner.cut_during_judge();
        } else {
            owner.cut_during_call(1);
        }
        let cut = catch_unwind(AssertUnwindSafe(|| advance(&owner)));
        assert!(cut.is_err(), "{which}");
        advance(&owner);
        assert_eq!(handback(&owner, "verdict"), "more", "{which}");
        let said = handback(&owner, "next");
        let start = format!("first review: uncertain {who} attempt 1 of ");
        assert!(said.starts_with(&start), "{which}: {said}");
        assert!(said.contains(&format!(" --spent {who}`")), "{said}");
        let calls = owner.cli_calls();
        assert_eq!((calls[0], calls[3]), (1, usize::from(which == "judge")));
        owner.s1("record", &[]);
    }
}

/// The `slow` lines of the green wait reach each reviewer, after a cut too.
fn slow_jobs_reach_the_reviewers(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    let mut slow = check("test", Conclusion::Success);
    slow.completed = Some(4_000);
    let app = names(kind).app;
    owner
        .world
        .forge
        .script_checks(app, &head(&owner), vec![vec![slow]]);
    let base = BTreeMap::from([("ci/test".to_owned(), 10)]);
    (owner.world.forge.state().durations).insert(app.to_owned(), base);
    owner.cut_during_call(1);
    let cut = catch_unwind(AssertUnwindSafe(|| advance(&owner)));
    assert!(cut.is_err(), "the call is killed in its review");
    // A later wait that has none takes none away.
    owner.world.forge.state().durations.clear();
    for name in ["codex", "sonnet"] {
        let file = owner.dir.join(format!("brief-review-{name}-1.md"));
        let _ = fs::remove_file(file);
    }
    advance(&owner);
    for name in ["codex", "sonnet"] {
        let brief = owner.read(&format!("brief-review-{name}-1.md"));
        let line = "slow test-1 ci/test 4000 10 https://ci/test";
        assert!(brief.contains(line), "{name}: {brief}");
    }
}

/// `view` names a round file whose post was cut off, and one never posted.
fn view_names_what_is_not_posted(kind: ForgeKind) {
    let unposted = |owner: &Owner| -> Vec<String> {
        let mut seen = owner.s1("view", &[]);
        seen.retain(|line| line.starts_with("unposted "));
        seen
    };
    let owner = ready(kind);
    transferred(&owner);
    advance(&owner);
    assert_eq!(unposted(&owner), [] as [String; 0]);
    owner.write("triage-1.md", "cut before its post\n");
    assert_eq!(unposted(&owner), ["unposted triage-1.md"]);

    let owner = clean_panel(kind);
    transferred(&owner);
    let red = vec![vec![check("test", Conclusion::Failure)]];
    owner
        .world
        .forge
        .script_checks(names(kind).app, &head(&owner), red);
    let findings = owner.dir.join("findings-1.md");
    owner.at_call("post_comment", findings, 0, || cut_off());
    let cut = catch_unwind(AssertUnwindSafe(|| advance(&owner)));
    assert!(cut.is_err(), "the call is killed at its post");
    assert_eq!(unposted(&owner), ["unposted findings-1.md"]);
    let owed = clean_panel(kind);
    transferred(&owed);
    owed.unposted(1);
    let cut = catch_unwind(AssertUnwindSafe(|| advance(&owed)));
    assert!(cut.is_err(), "the call is killed at its answer's post");
    let seen = unposted(&owed);
    let answer = "unposted findings-1-codex.md".to_owned();
    assert!(seen.contains(&answer), "{seen:?}");
}

/// Acceptance 9: a record emptied or removed after the dispatch never reads as
/// nothing outstanding.
fn a_lost_record_is_named(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    during_ci(&owner, |run| run.write("draining", "\n").expect("drain"));
    held(&advance(&owner), "the run drains");
    fs::remove_file(PathBuf::from(&owner.run).join("draining")).expect("draining");
    let run = run_of(&owner);
    let table = run.table().expect("table");
    for name in [ADVANCE_FILE, TRANSFER_FILE, "next-phase"] {
        let had = owner.read(name);
        for emptied in [true, false] {
            if emptied {
                owner.write(name, "");
            } else {
                fs::remove_file(owner.dir.join(name)).expect(name);
            }
            let said = next(&owner);
            if name == ADVANCE_FILE && !emptied {
                // The transfer alone tells of it: it begins again.
                assert!(said.contains(&"advance s1".to_owned()), "{said:?}");
                continue;
            }
            let unsure = |line: &String| line.starts_with("uncertain s1 ") && line.contains(name);
            assert!(said.iter().any(unsure), "{name}: {said:?}");
            refuse_owner(&run, table.get("s1").expect("s1")).expect_err(name);
            let seen = owner.s1("view", &[]);
            let named = |line: &String| line.starts_with("uncertain the operation: ");
            let named = seen.iter().any(|line| named(line) && line.contains(name));
            assert!(named, "{name}: {seen:?}");
        }
        owner.write(name, &had);
    }
    advance(&owner);
    assert_eq!(handback(&owner, "verdict"), "agreed");
}

/// A receipt lost after the dispatch holds the step, `view` names it, and no
/// successor is briefed over the operation.
fn a_lost_receipt_is_named(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    during_ci(&owner, |run| run.write("draining", "\n").expect("drain"));
    held(&advance(&owner), "the run drains");
    fs::remove_file(PathBuf::from(&owner.run).join("draining")).expect("draining");
    let had = owner.read("recorded.tsv");
    let mut cells: Vec<&str> = had.trim_end().split('\t').collect();
    cells[3] = "2020-01-01T00:00:00Z";
    let earlier = format!("{}\n", cells.join("\t"));
    let template = super::references("v2/owner.md");
    let words = ["--role", "owner", "--why", "other", "--template", &template];
    for (what, text) in [
        ("removed", None),
        ("emptied", Some(String::new())),
        ("corrupt", Some(format!("{had}cut\toff\n"))),
        ("an earlier owner's", Some(earlier)),
    ] {
        match text {
            None => fs::remove_file(owner.dir.join("recorded.tsv")).expect(what),
            Some(text) => owner.write("recorded.tsv", &text),
        }
        let said = next(&owner);
        let unsure =
            |line: &String| line.starts_with("uncertain s1 ") && line.contains("recorded.tsv");
        assert!(said.iter().any(unsure), "{what}: {said:?}");
        let starts = |line: &String| line.starts_with("start ") || line.starts_with("review ");
        assert!(!said.iter().any(starts), "{what}: {said:?}");
        let seen = owner.s1("view", &[]);
        let named = |line: &String| {
            line.starts_with("uncertain the operation: ") && line.contains("recorded.tsv")
        };
        assert!(seen.iter().any(named), "{what}: {seen:?}");
        let why = call_start(&owner);
        assert!(why.contains("recorded.tsv"), "{what}: {why}");
        let briefed = catch_unwind(AssertUnwindSafe(|| owner.s1("brief", &words)));
        assert!(briefed.is_err(), "{what}: a successor is briefed");
        assert!(!owner.dir.join("brief-own-2.md").exists(), "{what}");
    }
    owner.write("recorded.tsv", &had);
    advance(&owner);
    assert_eq!(handback(&owner, "verdict"), "agreed");
}

/// A call killed in its wait for the owner's end, the first or a later one, is
/// told of by its own job in a drain, which then ends.
fn a_call_cut_in_the_owner_wait_is_told(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    let draining = PathBuf::from(&owner.run).join("draining");
    let cut_in_wait = |job: &str| {
        let acting = || {
            fs::write(&draining, "\n").expect("draining");
            cut_off()
        };
        let cut = catch_unwind(AssertUnwindSafe(|| call_as(&owner, job, None, &acting)));
        assert!(cut.is_err(), "{job} is killed in its wait");
        let idle = [format!("idle s1 {job}: it was cut off: run `next`")];
        assert_eq!(watch(&owner, 0), idle);
        assert_eq!(watch(&owner, 0), ["watch: waiting"]);
        assert_eq!(next(&owner).last().map(String::as_str), Some("drain 0"));
        fs::remove_file(&draining).expect("draining");
    };
    cut_in_wait("advance-1");
    assert!(!owner.dir.join(ADVANCE_FILE).exists());
    // One that began the operation, so that its record names it.
    during_ci(&owner, |run| run.write("draining", "\n").expect("drain"));
    let done = call_as(&owner, "advance-2", None, &Vec::new).expect("held");
    held(&done, "the run drains");
    fs::remove_file(&draining).expect("draining");
    cut_in_wait("advance-3");
    advance(&owner);
    assert_eq!(handback(&owner, "verdict"), "agreed");
    assert!(!owner.dir.join("advance-left").exists());
}

/// In a drain with a held operation and an owner past its deadline, each is
/// told once in every wake interval.
fn a_held_operation_hides_no_late_owner(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    during_ci(&owner, |run| run.write("draining", "\n").expect("drain"));
    held(&advance(&owner), "the run drains");
    let run = run_of(&owner);
    let dir = run.dir.join("steps/s2");
    fs::create_dir_all(&dir).expect("s2");
    // Due long ago, with no progress since what it was given time for.
    fs::write(dir.join("deadline"), "1 10 1 9999999999\n").expect("deadline");
    let running = run.read("running");
    run.write("running", &format!("{running}s2\n"))
        .expect("running");
    let idle = ["idle s1 advance-1: held s1: the run drains: run `next`"];
    for ahead in [0, 700, 1400, 2100] {
        assert_eq!(watch(&owner, ahead), idle, "{ahead}");
        assert_eq!(watch(&owner, ahead), ["late s2 -"], "{ahead}");
        assert_eq!(watch(&owner, ahead + 10), ["watch: waiting"], "{ahead}");
    }
}

/// A step held for its note hides no late owner, however often the session
/// looks; `next` says why it is held.
fn a_faulty_note_hides_no_late_owner(kind: ForgeKind) {
    let owner = clean_panel(kind);
    transferred(&owner);
    let run = run_of(&owner);
    let mut table = run.table().expect("table");
    let step = table.get_mut("s1").expect("s1");
    "|gone|".clone_into(&mut step.note);
    step.note_fault = Some("lost".to_owned());
    run.save_table(&table).expect("table");
    let dir = run.dir.join("steps/s2");
    fs::create_dir_all(&dir).expect("s2");
    fs::write(dir.join("deadline"), "1 10 1 9999999999\n").expect("deadline");
    let running = run.read("running");
    run.write("running", &format!("{running}s2\n"))
        .expect("running");
    assert_eq!(watch(&owner, 700), ["late s2 -"]);
    assert_eq!(watch(&owner, 710), ["watch: waiting"]);
    assert_eq!(watch(&owner, 1400), ["late s2 -"]);
    let why = "`s1` is held, since its note can't be made whole";
    assert!(next(&owner).iter().any(|line| line.contains(why)));
}

/// `view` gives the phase of a partial implementation, calls one that a later
/// owner went past contradictory, and tells checks by their records.
fn view_tells_what_is_gone_by(kind: ForgeKind) {
    let owner = ready(kind);
    owner.write("next-phase", "implement the parser\n");
    let checks = owner.dir.join("checks");
    let root = owner.dir.display().to_string();
    let record = |number: u32, command: &str, passed: Option<bool>| {
        let dir = checks.join(number.to_string());
        fs::create_dir_all(&dir).expect("check");
        fs::write(checks.join("lock"), "").expect("lock");
        fs::write(dir.join("lock"), "").expect("lock");
        let words: Vec<&str> = command.split(' ').collect();
        let mut start = serde_json::json!({
            "schema_version": 1, "command": words, "repo_root": root,
            "working_directory": root, "head": "-", "started_at": 1,
        });
        fs::write(dir.join("start.json"), start.to_string()).expect("start");
        let Some(passed) = passed else {
            return;
        };
        let end = serde_json::json!({
            "seconds": 1, "end": {"exited": i32::from(!passed)},
            "verdict": if passed { "passed" } else { "failed" }, "why": "",
            "exit": u8::from(!passed), "log_complete": true, "stdout_bytes": 0,
            "stderr_bytes": 0, "tests": null, "warnings": 0,
        });
        let cells = end.as_object().expect("cells").clone();
        start.as_object_mut().expect("cells").extend(cells);
        fs::write(dir.join("result.json"), start.to_string()).expect("result");
    };
    record(1, "make lint", Some(false));
    record(2, "make lint", Some(true));
    record(3, "cargo test", Some(true));
    record(4, "cargo test", Some(false));
    record(5, "make validate", None);
    owner.log("note", "ran make lint: failed");
    owner.log("note", "ran npm test: exit 0");
    let seen = owner.s1("view", &[]);
    let has = |start: &str| seen.iter().any(|line| line.starts_with(start));
    for want in [
        "next implement the parser",
        "check failed: cargo test: ",
        "check without a result: make validate; ",
        "noted npm test: exit 0",
    ] {
        assert!(has(want), "{want}: {seen:?}");
    }
    assert!(!seen.iter().any(|line| line.contains("make lint")));

    // The owner it was given to left no hand-back, and a third one looks.
    for number in [2, 3] {
        owner.write(&format!("brief-own-{number}.md"), "x\n");
    }
    owner.write("round-1", "x\n");
    owner.write("round-2", "x\n");
    owner.write("findings-2.md", "x\n");
    let seen = owner.s1("view", &[]);
    let has = |start: &str| seen.iter().any(|line| line.starts_with(start));
    assert!(has("contradictory next-phase: `implement the parser` "));
    assert!(!has("next "), "{seen:?}");
    assert!(has("round 2: findings-2.md round-2"), "{seen:?}");
}

// Of an operation, only the CI and the state of the PR differ by forge.
on_both! {
    infra_on_github infra_on_gitlab an_infrastructure_red_is_escalated;
    clean_on_github clean_on_gitlab a_clean_step_is_agreed;
    red_on_github red_on_gitlab a_red_and_a_conflict_are_fixed;
    conflict_on_github conflict_on_gitlab a_conflict_reaches_the_one_owner;
    owed_red_on_github owed_red_on_gitlab a_red_reaches_the_one_owner;
    unowed_on_github unowed_on_gitlab a_conflict_of_a_moved_pr_is_none;
}

on_github! {
    late_on_github a_late_hand_back_holds_the_operation;
    hold_on_github a_hold_in_the_ci_wait_writes_nothing;
    rule_on_github a_new_rule_is_an_owners;
    refused_on_github a_refused_hand_back_gets_a_successor;
    uncertain_on_github an_uncertain_call_is_an_owners;
    slow_on_github slow_jobs_reach_the_reviewers;
    unposted_on_github view_names_what_is_not_posted;
    lost_on_github a_lost_record_is_named;
    receipt_on_github a_lost_receipt_is_named;
    killed_on_github a_call_cut_in_the_owner_wait_is_told;
    faulty_on_github a_faulty_note_hides_no_late_owner;
    overdue_on_github a_held_operation_hides_no_late_owner;
    view_on_github view_tells_what_is_gone_by;
    drained_on_github a_drain_in_the_ci_wait_holds_the_review;
    reviewer_on_github an_unavailable_reviewer_agrees_to_nothing;
    order_on_github reordered_prs_are_an_owners;
    post_on_github an_unconfirmed_post_is_asked_about;
    watched_on_github the_watch_sees_operations;
    target_on_github a_moved_target_is_an_owners;
    findings_on_github findings_are_an_owners;
    holds_on_github nothing_starts_over_a_hold;
    moved_on_github a_moved_head_is_an_owners;
    cut_on_github a_cut_operation_goes_on;
    damaged_on_github a_damaged_record_is_named;
}
