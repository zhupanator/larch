//! `review-first` past a clean review (#9800) on both fake forges: it finishes
//! the round's records and gives the agreement, from wherever an earlier call
//! was cut off, and gives none over anything that is not clean, still and
//! green.

use super::{
    Owner, check,
    first_job::{
        before_the_sorting, clean_panel, copy, cut_off, ready, restore, sorted_from, to_the_end,
    },
    git, last, names,
};
use crate::implement_epic_commands::Outcome;
use larch_core::implement_epic::{
    ci::{Check, CheckState, Conclusion, Optional},
    forge::{Comment, FailureKind, ForgeKind},
    inputs,
};
use std::{
    fs,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

/// What a finish leaves of the round, each with one comment on the PR.
const RECORDS: [&str; 2] = ["triage-1.md", "findings-1.md"];

const ANSWERED: &str = "answered 1 ran codex,sonnet failed -";

/// An owner whose clean review is collected and whose finish has not begun.
fn collected(kind: ForgeKind) -> Owner {
    let owner = clean_panel(kind);
    let started = owner.first(&["--prs", &owner.pr]);
    assert!(last(&started.lines).starts_with("wait first-1-1\t"));
    owner
}

/// The step as it is now: its directory and the PR's comments.
pub(super) struct Kept {
    dir: PathBuf,
    comments: Vec<Comment>,
}

fn comments(owner: &Owner) -> Vec<Comment> {
    let state = owner.world.forge.state();
    state.changes[&owner.pr].comments.clone()
}

pub(super) fn keep(owner: &Owner, name: &str) -> Kept {
    let dir = owner.bin.join(name);
    copy(&owner.dir, &dir);
    Kept {
        dir,
        comments: comments(owner),
    }
}

pub(super) fn put_back(owner: &Owner, kept: &Kept) {
    restore(&kept.dir, &owner.dir);
    let comments = kept.comments.clone();
    (owner.world.forge.state().changes)
        .get_mut(&owner.pr)
        .expect("pr")
        .comments = comments;
}

/// The texts of the log's `phase` lines.
fn logged(owner: &Owner, phase: &str) -> Vec<String> {
    let mark = format!("Z {phase}: ");
    let log = owner.read("log.md");
    log.lines()
        .filter_map(|line| line.split_once(&mark))
        .map(|(_, text)| text.to_owned())
        .collect()
}

fn on_the_pr(owner: &Owner, name: &str) -> usize {
    let marker = format!(":{name} -->");
    let there = comments(owner);
    there.iter().filter(|c| c.body.contains(&marker)).count()
}

fn head(owner: &Owner) -> String {
    owner.world.forge.state().changes[&owner.pr].head.clone()
}

/// The review is agreed, by one set of records and log lines and with no other
/// reviewer's call than `calls`.
fn agreed(owner: &Owner, done: &Outcome, case: &str) {
    let head = head(owner);
    assert_eq!(done.code, 0, "{case}: {:?}", done.lines);
    let at = done.lines.iter().position(|line| line == ANSWERED);
    let at = at.unwrap_or_else(|| panic!("{case}: {:?}", done.lines));
    assert_eq!(
        done.lines[at + 1..],
        [
            format!("agreed {head}"),
            "handback reviewers: review 1 of 3 (round 1) codex sonnet".to_owned(),
            "handback contested: 0".to_owned(),
            "handback settled: accepted 0 agreed 0 majority 0 tie 0 dropped 0".to_owned(),
            "handback rounds: 1".to_owned(),
            "handback blocking: 0".to_owned(),
            "handback other: 0".to_owned(),
            "handback capped: 0".to_owned(),
            "handback decided_alone: 0".to_owned(),
            format!(
                "next land --run {} --step s1 --prs {} --heads {head}",
                owner.run, owner.pr
            ),
        ],
        "{case}"
    );
    for name in RECORDS {
        assert_eq!(on_the_pr(owner, name), 1, "{case}: {name}");
    }
    let (review, triage) = ("1 ran codex,sonnet failed -", "1 accepted 0 contested 0");
    assert_eq!(logged(owner, "review"), [review], "{case}");
    assert_eq!(logged(owner, "triage"), [triage], "{case}");
    assert_eq!(logged(owner, "settled").len(), 1, "{case}");
    assert_eq!(
        logged(owner, "agreed"),
        [format!(
            "{head} rounds 1 blocking 0 other 0 capped 0 decided_alone 0"
        )],
        "{case}"
    );
    assert_eq!(owner.cli_calls(), [1, 1, 0, 0], "{case}");
}

/// No agreement: neither a line of it nor its log line.
fn not_agreed(owner: &Owner, done: &Outcome, (code, word): (u8, &str)) {
    assert_eq!(done.code, code, "{word}: {:?}", done.lines);
    let end = last(&done.lines);
    assert!(end.contains(word), "{word}: {end}");
    assert!(!done.lines.iter().any(|line| line.starts_with("agreed ")));
    assert_eq!(logged(owner, "agreed"), [] as [String; 0], "{word}");
}

/// Acceptance 3: a finish cut off before any read or write of the forge goes
/// on at what is left. One cut at the very post can't know whether it landed,
/// and is held for the operator as every such post is.
fn a_cut_finish_goes_on(kind: ForgeKind) {
    let owner = collected(kind);
    let before = keep(&owner, "before-finish");
    let mut cuts = 0;
    for operation in ["read_change", "comments", "post_comment"] {
        for skip in 0.. {
            put_back(&owner, &before);
            let case = format!("{operation} {skip}");
            let fired = Arc::new(AtomicBool::new(false));
            let mark = Arc::clone(&fired);
            let there = owner.dir.join("inputs-1.md");
            owner.at_call(operation, there, skip, move || {
                mark.store(true, Ordering::Relaxed);
                cut_off();
            });
            let ended = catch_unwind(AssertUnwindSafe(|| owner.first(&[])));
            if !fired.load(Ordering::Relaxed) {
                owner.world.forge.state().before.clear();
                agreed(&owner, &ended.expect("the whole finish"), &case);
                break;
            }
            cuts += 1;
            let posted = comments(&owner).len();
            if operation == "post_comment" {
                let done = owner.first(&[]);
                not_agreed(&owner, &done, (5, "pending "));
                assert_eq!(comments(&owner).len(), posted, "{case}");
                continue;
            }
            agreed(&owner, &owner.first(&[]), &case);
        }
    }
    assert!(cuts > 10, "{cuts}");
}

/// Acceptance 3: a finish cut off before one of its log lines writes the rest
/// alone; and a finished one writes nothing.
fn a_cut_log_goes_on(kind: ForgeKind) {
    let owner = collected(kind);
    agreed(&owner, &owner.first(&[]), "whole");
    let whole = keep(&owner, "whole");
    let log = owner.read("log.md");
    for phase in ["triage", "settled", "agreed"] {
        let mark = format!("Z {phase}: ");
        let kept: Vec<&str> = (log.lines())
            .take_while(|line| !line.contains(&mark))
            .collect();
        owner.write("log.md", &format!("{}\n", kept.join("\n")));
        agreed(&owner, &owner.first(&[]), phase);
        put_back(&owner, &whole);
    }
    let done = owner.first(&[]);
    agreed(&owner, &done, "again");
    assert_eq!(comments(&owner).len(), whole.comments.len());
    assert_eq!(owner.read("log.md"), log);
}

/// Acceptance 3: records an owner made by an earlier brief, one or both, are
/// used as they are.
fn an_older_owners_records_stand(kind: ForgeKind) {
    let owner = collected(kind);
    let collection = keep(&owner, "collected");
    for both in [false, true] {
        put_back(&owner, &collection);
        let head = head(&owner);
        let triage = format!("heads: {head}\nreviewers: sonnet codex\n\n");
        owner.write("triage-1.md", &triage);
        owner.post("triage-1.md");
        owner.log("triage", "1 accepted 0 contested 0");
        let list = format!("heads: {head}\n\n");
        if both {
            let dir = owner.dir.display().to_string();
            owner.ok(&["settle", "--dir", &dir, "--round", "1"]);
            owner.write("findings-1.md", &list);
            owner.post("findings-1.md");
        }
        let before = comments(&owner).len();
        agreed(&owner, &owner.first(&[]), &format!("both: {both}"));
        assert_eq!(owner.read("triage-1.md"), triage);
        if both {
            assert_eq!(owner.read("findings-1.md"), list);
            assert_eq!(comments(&owner).len(), before);
        }
    }
}

/// Give the PR another head, as a push does.
fn move_head(owner: &Owner) {
    let clone = fs::read_dir(owner.dir.join("clones")).expect("clones");
    let clone = clone.flatten().next().expect("a clone").path();
    let clone: &Path = &clone;
    git(clone, &["checkout", "--quiet", "-B", "5-make-x"]);
    Owner::commit(clone, "z.txt", "Z\n", "More of X");
    owner.push(clone, "more of X");
}

/// Acceptance 2: a head that moved before the finish, or during its writes, is
/// not agreed.
fn a_moved_head_is_not_agreed(kind: ForgeKind) {
    let owner = collected(kind);
    let before = keep(&owner, "before-finish");
    let had = head(&owner);
    let forge = Arc::clone(&owner.world.forge);
    let pr = owner.pr.clone();
    let there = owner.dir.join("findings-1.md");
    owner.at_call("post_comment", there, 0, move || {
        let mut state = forge.state();
        "f".repeat(40)
            .clone_into(&mut state.changes.get_mut(&pr).expect("pr").head);
    });
    not_agreed(&owner, &owner.first(&[]), (4, "stale 1"));

    put_back(&owner, &before);
    (owner.world.forge.state().changes)
        .get_mut(&owner.pr)
        .expect("pr")
        .head = had;
    move_head(&owner);
    not_agreed(&owner, &owner.first(&[]), (4, "stale 1"));
    for name in RECORDS {
        assert!(!owner.dir.join(name).exists(), "{name}");
    }
}

/// Acceptance 2: only green CI at the head read agrees, and the same command
/// does once it is green.
fn only_green_ci_agrees(kind: ForgeKind) {
    let owner = collected(kind);
    let (project, head) = (names(kind).app, head(&owner));
    let forge = &owner.world.forge;
    for (state, status) in [
        (CheckState::Done(Conclusion::Failure), "red"),
        (CheckState::Running, "running"),
    ] {
        let one = Check {
            state,
            ..check("test", Conclusion::Success)
        };
        forge.script_checks(project, &head, vec![vec![one]]);
        let done = owner.first(&[]);
        let line = format!("pipeline {status} {} {head}: run `ci-wait ", owner.pr);
        not_agreed(&owner, &done, (9, &line));
    }
    forge.script_checks(
        project,
        &head,
        vec![vec![check("test", Conclusion::Success)]],
    );
    agreed(&owner, &owner.first(&[]), "green");
}

/// Acceptance 2: the finish leaves out the very checks that its step's last
/// `ci-wait` stopped waiting for, also where that wait found no CI, and no check
/// that came since.
fn only_a_waived_check_is_left_out(kind: ForgeKind) {
    let optional = |name: &str| Check {
        state: CheckState::Running,
        optional: Optional::Proven,
        ..check(name, Conclusion::Success)
    };
    let owner = collected(kind);
    let before = keep(&owner, "before-finish");
    for lone in [false, true] {
        put_back(&owner, &before);
        let (project, head) = (names(kind).app, head(&owner));
        let forge = &owner.world.forge;
        let mut checks = vec![optional("scan, all")];
        if lone {
            // Else GitLab's wait goes on for a pipeline.
            (forge.state().settings.get_mut(project))
                .expect("project")
                .merge_without_checks = true;
        } else {
            checks.push(check("test", Conclusion::Success));
        }
        forge.script_checks(project, &head, vec![checks.clone()]);
        // No wait stopped waiting for it yet.
        let running = format!("pipeline running {} {head}: run `ci-wait ", owner.pr);
        not_agreed(&owner, &owner.first(&[]), (9, &running));

        // The wait takes the head in either case.
        let given = if lone {
            head.to_ascii_uppercase()
        } else {
            head.clone()
        };
        // The fake GitHub finds a head's checks by its spelling, a real one not.
        forge.script_checks(project, &given, vec![checks.clone()]);
        let words = ["--pr", owner.pr.as_str(), "--head", &given];
        let waited = owner.s1("ci-wait", &words);
        let verdict = if lone { "none " } else { "green " };
        assert!(waited[0].starts_with(verdict), "{waited:?}");
        let mut later = checks.clone();
        later.push(optional("late"));
        forge.script_checks(project, &head, vec![later]);
        not_agreed(&owner, &owner.first(&[]), (9, &running));

        forge.script_checks(project, &head, vec![checks]);
        agreed(&owner, &owner.first(&[]), verdict);
    }
}

/// A reviewer the bound panel lacks is refused as before the collection, with
/// nothing written, also while a call's usage row is still to be settled or its
/// record can't be read, and the same command without it goes on.
fn an_added_reviewer_is_refused_after_the_collection(kind: ForgeKind) {
    let owner = collected(kind);
    let words = ["--prs", owner.pr.as_str(), "--add", "fable"];
    let before = keep(&owner, "before-add");
    let log = owner.read("log.md");
    let whole = owner.read("cli-usage.tsv");
    let (rest, row) = whole.trim_end().rsplit_once('\n').expect("a row");
    let (cut, call) = (format!("{rest}\n"), ".cli-call-9-1-1");
    owner.write("cli-usage.tsv", &cut);
    let ended = format!("ended\n{row}\nassignment 0123456789ab\n");
    for record in ["no record\n", &ended] {
        owner.write(call, record);
        let why = owner.refused(&words);
        assert!(
            why.contains("this review's panel is recorded as codex sonnet, without fable: its round is bound to that panel, so leave the `--add` out"),
            "{why}"
        );
        assert_eq!(owner.read(call), record);
        assert_eq!(owner.read("cli-usage.tsv"), cut);
    }
    assert_eq!(owner.read("log.md"), log);
    assert_eq!(comments(&owner).len(), before.comments.len());
    for name in RECORDS {
        assert!(!owner.dir.join(name).exists(), "{name}");
    }
    agreed(&owner, &owner.first(&["--add", "sonnet"]), "without it");
    assert_eq!(owner.read("cli-usage.tsv"), whole);
    assert!(!owner.dir.join(call).exists());
}

/// Acceptance 2: a record whose post nothing confirms gives no agreement, and
/// the next call finds the one that landed and makes the one that did not.
fn an_unconfirmed_record_is_not_agreed(kind: ForgeKind) {
    let owner = collected(kind);
    let before = keep(&owner, "before-finish");
    for record in RECORDS {
        for lands in [true, false] {
            let case = format!("{record} {lands}");
            put_back(&owner, &before);
            let forge = Arc::clone(&owner.world.forge);
            owner.at_call("post_comment", owner.dir.join(record), 0, move || {
                if lands {
                    forge.state().landed_refusals = 1;
                    forge.script_refusal("comments", FailureKind::Other, "down");
                } else {
                    forge.script_refusal("post_comment", FailureKind::Denied, "no");
                }
            });
            let ended = catch_unwind(AssertUnwindSafe(|| owner.first(&[])));
            assert!(ended.is_err() || ended.is_ok_and(|done| done.code != 0));
            assert_eq!(logged(&owner, "agreed"), [] as [String; 0], "{case}");
            if record == RECORDS[0] {
                assert_eq!(logged(&owner, "triage"), [] as [String; 0], "{case}");
            }
            agreed(&owner, &owner.first(&[]), &case);
        }
    }
}

/// Acceptance 2: claims that the sorting files or discards leave nothing to
/// triage; a kept one, and every one of an answer no sorting may give, leave the
/// owner the triage and no record.
fn only_a_kept_claim_is_left(kind: ForgeKind) {
    let (owner, before) = before_the_sorting(kind);
    let judges = ["judge1", "judge2"].map(|judge| {
        let path = owner.bin.join(format!("{judge}.says"));
        let text = fs::read_to_string(&path).expect(judge);
        (path, text)
    });
    for (word, left) in [
        ("DISCARD | false", 0),
        ("FILE | older", 0),
        ("KEEP | harm", 1),
        ("DISCARD | harm", 2),
    ] {
        let done = sorted_from(&owner, &before, || {
            for (path, text) in &judges {
                let said = text.replace("B001 | KEEP | harm", &format!("B001 | {word}"));
                assert!(said.contains(word), "{text}");
                fs::write(path, said).expect(word);
            }
        });
        assert_eq!(done.code, 0, "{word}: {:?}", done.lines);
        let claims = done.lines.iter().filter(|line| line.starts_with("## "));
        assert_eq!(claims.count(), left, "{word}: {:?}", done.lines);
        if left == 0 {
            assert!(
                last(&done.lines).starts_with("next land "),
                "{:?}",
                done.lines
            );
            assert_eq!(logged(&owner, "agreed").len(), 1, "{word}");
            continue;
        }
        let head = head(&owner);
        let line = format!(
            "triage 1: judge each `##` finding here in triage-1.md, with `heads: {head}` and `reviewers: codex sonnet`, "
        );
        assert!(done.lines.iter().any(|one| one.starts_with(&line)));
        assert_eq!(logged(&owner, "triage"), [] as [String; 0]);
        assert!(!owner.dir.join("triage-1.md").exists());
    }
}

/// Behavior 2: a reviewer out after its retry stays in the hand-back's part.
fn an_outage_stays_in_the_record(kind: ForgeKind) {
    let owner = clean_panel(kind);
    owner.fails("codex", 2);
    let done = to_the_end(&owner);
    assert_eq!(done.code, 0, "{:?}", done.lines);
    let who = "handback reviewers: review 1 of 3 (round 1) sonnet, codex failed";
    assert!(done.lines.contains(&who.to_owned()), "{:?}", done.lines);
    assert!(last(&done.lines).starts_with("next land "));
    assert_eq!(logged(&owner, "review"), ["1 ran sonnet failed codex"]);
}

/// Behavior 4: a step the session agent lands is handed back, not landed.
fn a_step_the_session_lands_is_handed_back(kind: ForgeKind) {
    let owner = collected(kind);
    let mut table = owner.world.run.table().expect("table");
    table.steps[0].note = "a check before the merge".to_owned();
    owner.world.run.save_table(&table).expect("table");
    let done = owner.first(&[]);
    assert_eq!(done.code, 0, "{:?}", done.lines);
    assert_eq!(
        last(&done.lines),
        "next hand back `agreed`: the session agent lands this step (a check runs around the merge)"
    );
    assert_eq!(logged(&owner, "agreed"), [] as [String; 0]);
}

/// Acceptance 6: the triage with findings gives its line once posted, after a
/// cut before the line too; a correction takes its place, and a replay adds
/// none.
fn a_triage_logs_its_own_line(kind: ForgeKind) {
    let owner = ready(kind);
    to_the_end(&owner);
    let head = head(&owner);
    let triage = |verdict: &str| {
        format!(
            "heads: {head}\nreviewers: codex sonnet\n## 1. {verdict}: X loses its last line\nraised: codex-1\nseverity: blocking\nfix 1a (codex-1): keep the last line\nwhy: it drops a line\n"
        )
    };
    let post = |word: &str| {
        let (run, pr) = (&owner.run, &owner.pr);
        let file = "triage-1.md";
        let lines = owner.ok(&[
            "round-post",
            "--run",
            run,
            "--step",
            "s1",
            "--file",
            file,
            "--pr",
            pr,
        ]);
        assert_eq!(lines, [format!("{word} {pr} {file}")]);
    };
    owner.write("triage-1.md", &triage("contested"));
    assert_eq!(logged(&owner, "triage"), [] as [String; 0]);
    post("posted");
    assert_eq!(logged(&owner, "triage"), ["1 accepted 0 contested 1"]);
    post("there");
    assert_eq!(logged(&owner, "triage"), ["1 accepted 0 contested 1"]);

    owner.write("triage-1.md", &triage("accepted"));
    post("posted");
    assert_eq!(logged(&owner, "triage"), ["1 accepted 1 contested 0"]);

    let log = owner.read("log.md");
    let cut: Vec<&str> = (log.lines())
        .filter(|line| !line.contains("Z triage: "))
        .collect();
    owner.write("log.md", &format!("{}\n", cut.join("\n")));
    let dir = owner.dir.display().to_string();
    for _ in 0..2 {
        owner.ok(&["settle", "--dir", &dir, "--round", "1"]);
        assert_eq!(logged(&owner, "triage"), ["1 accepted 1 contested 0"]);
        assert_eq!(logged(&owner, "settled").len(), 1);
    }
}

/// Acceptance 2: with the round's record gone, nothing says what was read.
fn no_record_is_not_agreed(kind: ForgeKind) {
    let owner = collected(kind);
    fs::remove_file(owner.dir.join(inputs::Inputs::file(1))).expect("record");
    let ended = catch_unwind(AssertUnwindSafe(|| owner.first(&[])));
    if let Ok(done) = ended {
        assert_ne!(done.code, 0, "{:?}", done.lines);
    }
    assert_eq!(logged(&owner, "agreed"), [] as [String; 0]);
}

// Of a finish, only the CI that it reads differs by forge.
on_both! {
    ci_on_github ci_on_gitlab only_green_ci_agrees;
    a_waived_check_on_github a_waived_check_on_gitlab only_a_waived_check_is_left_out;
}

on_github! {
    a_cut_finish_on_github a_cut_finish_goes_on;
    a_cut_log_on_github a_cut_log_goes_on;
    older_records_on_github an_older_owners_records_stand;
    a_moved_head_on_github a_moved_head_is_not_agreed;
    an_added_one_on_github an_added_reviewer_is_refused_after_the_collection;
    unconfirmed_on_github an_unconfirmed_record_is_not_agreed;
    a_kept_claim_on_github only_a_kept_claim_is_left;
    an_outage_on_github an_outage_stays_in_the_record;
    the_session_on_github a_step_the_session_lands_is_handed_back;
    a_triage_on_github a_triage_logs_its_own_line;
    no_record_on_github no_record_is_not_agreed;
}
