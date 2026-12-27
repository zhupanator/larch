//! Scenario b's step of every kind of round (#9990 acceptance 10): a red
//! pipeline, a review, a conflict, two checks that take the step's last two
//! reviews, and a vote. Its PR comments, its log and its hand-back name each
//! round by its kind, a review by its place in the cap, and a fourth review is
//! refused.
use super::{
    panel::Call,
    play::{Counts, Owner},
    rounds::{ballot, check, compile, discuss, fix, reserve, settle, write},
    scenario_b::red_round,
    served::{advance, git, project_of},
};
use std::{fs, path::Path};

/// The six rounds, in order.
const NAMES: [&str; 6] = [
    "CI failure (round 1)",
    "review 1 of 3 (round 2)",
    "conflict (round 3)",
    "review 2 of 3 (round 4)",
    "review 3 of 3 (round 5)",
    "vote after review 3 of 3 (round 6)",
];

/// Codex's review: one blocking finding, which both its checks hold short.
const REVIEW: &str = "## 1. blocking: the parser drops a line\nb5.txt:1\nit drops the last line\nFix: keep the last line\nblocking: 1   not blocking: 0";

/// Round 2, a review at `head`: Codex's one finding, accepted.
fn review(owner: &Owner, head: &str) {
    let panel = &owner.session.harness.panel;
    panel.script("codex", &[Call::Says(REVIEW)]);
    assert_eq!(reserve(owner, "round-review"), "2");
    assert_eq!(
        owner.panel("review", ("2", "2"), &["codex", "sonnet", "opus"], &[]),
        "answered 2 ran codex,sonnet,opus failed -"
    );
    owner.log("review", "2 ran codex,sonnet,opus failed -");
    write(
        owner,
        "triage-2.md",
        &format!(
            "heads: {head}\nreviewers: codex sonnet opus\n## 1. accepted: the parser drops a line\nraised: codex-1\nseverity: blocking\nfix 1a (codex-1): keep the last line\nwhy: it drops a line\n"
        ),
    );
    owner.post("triage-2.md");
    owner.log("triage", "2 accepted 1 contested 0");
    settle(owner, "2");
    compile(
        owner,
        "2",
        &format!(
            "heads: {head}\n## 1. blocking: the parser drops a line\nb5.txt:1\nit drops the last line\nFix 1a: keep the last line\nsettled: accepted\n"
        ),
        "1 blocking, 0 not blocking",
    );
}

/// Codex's check of round `of`'s fix, still short.
fn short(owner: &Owner, of: &str, before: &str) -> String {
    let says = format!(
        "settled: none\nlater: none\n## 1. blocking: the last line is still dropped (open after round {of})\nb5.txt:1\nit drops the last line\nFix: keep the last line\nblocking: 1   not blocking: 0"
    );
    check(owner, of, "1", before, &says)
}

/// Round 6: the finding once to the panel, which drops it.
fn vote(owner: &Owner, head: &str) {
    assert_eq!(reserve(owner, "round"), "6");
    write(
        owner,
        "triage-6.md",
        &format!(
            "heads: {head}\nreviewers: codex sonnet opus\n## 1. contested: the last line is still dropped\nraised: check-1\nseverity: blocking\nfix 1a (check-1): keep the last line\nwhy: the file keeps it\n"
        ),
    );
    owner.post("triage-6.md");
    owner.log("triage", "6 accepted 0 contested 1");
    assert_eq!(
        settle(owner, "6").last().map(String::as_str),
        Some("due discuss 1")
    );
    for program in ["codex", "sonnet", "claude"] {
        let says = ballot(1, "drop", true);
        let panel = &owner.session.harness.panel;
        panel.script(program, &[Call::Says(&says)]);
    }
    let settled = discuss(
        owner,
        ("6", 1),
        1,
        "## 1. the last line is still dropped\nfix 1a (check-1): keep the last line\n> owner, triage: the file keeps it\n",
        &format!("heads: {head}\n## 1. drop: the file keeps it\nseverity: blocking\n"),
    );
    assert_eq!(settled.last().map(String::as_str), Some("due compile"));
    owner.log("settled", &settled[settled.len() - 2]);
    compile(
        owner,
        "6",
        &format!("heads: {head}\n"),
        "0 blocking, 0 not blocking",
    );
}

/// The step from its PR to agreement: its head and counts.
pub fn every_kind(owner: &Owner, issue: &str) -> (String, Counts) {
    let harness = owner.session.harness;
    let (clone, first) = red_round(owner, issue);
    assert_eq!(
        owner.verb("panel", &["--add", "opus"]),
        ["panel codex sonnet opus"]
    );
    review(owner, &first);
    let second = fix(owner, &clone, "2", &[1], "fixed\nlast\n");

    // The target moves, and its merge is round 3.
    advance(harness, project_of(owner.pr), "other.txt", "theirs\n");
    assert_eq!(owner.reserve(), "3");
    let merged = owner.conflict_round("3", &second);
    let branch = git(&clone, &["branch", "--show-current"]);
    git(&clone, &["fetch", "--quiet", "origin", &branch]);
    git(&clone, &["merge", "--quiet", "--ff-only", "FETCH_HEAD"]);

    assert_eq!(short(owner, "2", &first), "4");
    let last = fix(owner, &clone, "4", &[1], "fixed\nlast\nline\n");
    assert_eq!(short(owner, "4", &merged), "5");
    vote(owner, &last);

    // A vote is no review, and the fourth review is still refused.
    let argv = [
        "round-review",
        "--run",
        &owner.session.run,
        "--step",
        owner.step,
        "--prs",
        owner.pr,
    ];
    let refused = harness.run(&argv).expect("round-review");
    assert_eq!(refused.code, 3, "{:?}", refused.lines);
    let why = refused.lines.last().map_or("", String::as_str);
    assert_eq!(why, "capped 3: review rounds 2,4,5");

    // The hand-back takes the names `round-count` prints.
    let named: Vec<String> = owner
        .verb("round-count", &["--prs", owner.pr])
        .iter()
        .filter_map(|line| line.strip_prefix("named ").map(str::to_owned))
        .collect();
    assert_eq!(named, NAMES);
    let who = [
        "-",
        "codex sonnet opus",
        "-",
        "codex",
        "codex",
        "codex sonnet opus",
    ];
    let reviewers: Vec<String> = named
        .iter()
        .zip(who)
        .map(|(name, who)| format!("{name} {who}"))
        .collect();
    (
        last,
        Counts {
            risk: "-".to_owned(),
            reviewers: reviewers.join("; "),
            contested: 1,
            settled: "accepted 1 agreed 0 majority 0 tie 0 dropped 1".to_owned(),
            rounds: 3,
            blocking: 1,
            other: 0,
            capped: 1,
            decided_alone: 0,
        },
    )
}

/// The step's PR comments, log and hand-back each name the six rounds, and no
/// comment has a round's bare number before its text.
pub fn named_everywhere(comments: &[String], step_dir: &Path) {
    let heads: Vec<&str> = comments
        .iter()
        .filter_map(|body| body.strip_prefix("<!-- implement-epic:")?.lines().nth(1))
        .collect();
    let read = |name: &str| fs::read_to_string(step_dir.join(name)).expect(name);
    let (log, handback) = (read("log.md"), read("handback.md"));
    for name in NAMES {
        assert!(
            heads.iter().any(|line| line.contains(name)),
            "{name}: {heads:?}"
        );
        assert!(
            log.contains(&format!("note: round name: {name}\n")),
            "{log}"
        );
        assert!(handback.contains(name), "{handback}");
    }
    for line in heads {
        assert!(
            !line.contains("round ") || line.contains("(round ") || line.contains("discussion"),
            "{line}"
        );
    }
}
