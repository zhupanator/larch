//! `advance` beside CI under protocol 3 (#9738): the review starts at the push, the
//! owner is asked while CI runs, and one push repairs what both found.
#[cfg(test)]
mod beside_ci_tests {
    use super::super::{
        check,
        child_panel::child_panel_tests::{Child, has},
        child_review::child_review_tests::{ITEM, REPAIR, Request, ours, repaired, request},
        names,
    };
    use crate::implement_epic_commands::{
        AdvanceArgs, Outcome,
        advancing::{Ports, advance_at, beside},
        review_first::dispatch::{Effects, LiveJob, NO_JOB},
    };
    use larch_core::implement_epic::{
        ci::{Check, CheckState, Conclusion},
        forge::{Branch, ForgeKind, Mergeability},
        handback::recording::{RecordLine, digest},
    };
    use std::{fs, path::Path};

    const ACCOUNT: &str = "## intended\nx\n## decisions\nx\n## rejected\nnone\n## weak spots\nnone\n## unchecked\nnone\n## evidence\nx\n## left\nthe docs\n";

    fn running(name: &str) -> Check {
        Check {
            state: CheckState::Running,
            ..check(name, Conclusion::Success)
        }
    }

    /// What CI shows at `head`, poll by poll. The last goes on.
    fn ci(child: &Child, head: &str, polls: Vec<Vec<Check>>) {
        let app = names(ForgeKind::GitHub).app;
        child.looped.world.forge.script_checks(app, head, polls);
    }

    /// The owner hands `pr` back with `next`, and the session records it.
    fn handed(child: &Child, pr: &str, next: &str) {
        let dir = child.step_dir();
        if !dir.join("brief-own.md").exists() {
            fs::write(dir.join("brief-own.md"), "the brief").expect("brief");
        }
        let text = format!(
            "step: s1\nverdict: more\nmr: {pr}\nhead: {}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: -\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 0\nblocking: -\nother: -\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: {next}\nleft: none\n",
            child.head()
        );
        fs::write(dir.join("handback.md"), &text).expect("hand-back");
        beside::hand_over(&child.run, "s1", &dir, ACCOUNT).expect("handed over");
        child.listed(pr);
        recorded(&dir, &text, next);
    }

    fn recorded(dir: &Path, text: &str, next: &str) {
        let path = fs::canonicalize(dir.join("handback.md")).expect("path");
        let line = RecordLine {
            digest: digest(text.as_bytes()),
            path: path.display().to_string(),
            verdict: "more".to_owned(),
            when: jiff::Timestamp::now(),
        };
        fs::write(dir.join("recorded.tsv"), line.render()).expect("receipt");
        fs::write(dir.join("next-phase"), format!("{next}\n")).expect("phase");
    }

    /// `advance`, each job of the review done when it is started.
    fn advance(child: &Child) -> Outcome {
        let start = |_: &Path, job: &str, _: &[String], _: u32| {
            let done = child.job();
            assert_eq!(done.code, 0, "{:?}", done.lines);
            Ok(format!("STARTED {job}"))
        };
        let effects = Effects {
            start: &start,
            ..NO_JOB
        };
        let args = AdvanceArgs {
            run: child.run.dir.clone(),
            step: "s1".to_owned(),
            job: "advance-1".to_owned(),
            drop: None,
        };
        let ports = Ports {
            root: Some("/larch"),
            effects: &effects,
            acting: &|_, _| Ok(Vec::new()),
        };
        advance_at(&args, &ports).expect("advance")
    }

    /// The value of `key` in the hand-back that `advance` wrote.
    fn came_to(child: &Child, key: &str) -> String {
        let done = advance(child);
        assert_eq!(done.code, 0, "{:?}", done.lines);
        let text = fs::read_to_string(child.step_dir().join("handback.md")).expect("hand-back");
        let mark = format!("{key}: ");
        let value = text.lines().find_map(|line| line.strip_prefix(&mark));
        value
            .unwrap_or_else(|| panic!("no {key}: {text}"))
            .to_owned()
    }

    fn agrees(child: &Child) -> String {
        assert_eq!(came_to(child, "verdict"), "agreed");
        let text = fs::read_to_string(child.step_dir().join("handback.md")).expect("hand-back");
        assert!(text.contains("verdict: agreed\n"), "{text}");
        text
    }

    fn finds_nothing(child: &Child) {
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &child.head());
        }
    }

    /// Acceptance 1 and 2: a clean review ends in the agreement once CI is green, by
    /// one call that wakes nobody.
    #[test]
    fn a_clean_review_is_agreed_once_ci_is_green() {
        let (child, pr) = Child::begun();
        finds_nothing(&child);
        let green = vec![check("test", Conclusion::Success)];
        let polls = vec![vec![running("test")], vec![running("test")], green];
        ci(&child, &child.head(), polls);
        handed(&child, &pr, "first review");
        agrees(&child);
        assert_eq!(child.machine.panel.reads().len(), 2);
    }

    /// Behavior 7: the owner is asked while CI still runs. A red that came before is
    /// repaired by the same push, and the step then goes on to its agreement.
    #[test]
    fn a_red_and_a_finding_take_one_push() {
        let (child, pr) = Child::begun();
        let head = child.head();
        child.found();
        // The negotiator answers while the owner does.
        let item = format!("## {ITEM}. repair blocking\n{REPAIR}");
        child.says("codex", &item);
        ci(&child, &head, vec![vec![running("test")]]);
        let slow = "slow 7 ci/test 400 100 u/test";
        fs::write(child.step_dir().join("advance-slow.md"), slow).expect("slow");
        handed(&child, &pr, "first review");
        let next = came_to(&child, "next");
        let id = next.strip_prefix("round 1 triage: ").expect("a position");

        let app = names(ForgeKind::GitHub).app;
        let forge = &child.looped.world.forge;
        forge.script_checks(app, &head, vec![vec![check("test", Conclusion::Failure)]]);
        let seen = || {
            let prs = [(pr.clone(), child.head())];
            beside::asks(&child.run, "s1", &prs, &NO_JOB).expect("asks")
        };
        let lines = seen();
        assert!(lines.contains(&format!("review request {id}")), "{lines:?}");
        assert!(
            lines[0].starts_with("ci ") && lines[0].contains("failed"),
            "{lines:?}"
        );
        let evidence = lines
            .iter()
            .find_map(|it| it.strip_prefix("review evidence "));
        let asks = Request {
            id: id.to_owned(),
            evidence: evidence.expect("evidence").into(),
        };
        let taken = child.answers(id, &ours(&asks, &item)).expect("taken");
        let repair = request(&taken);
        let text = fs::read_to_string(&repair.evidence).expect("the request");
        assert!(text.contains(ITEM) && text.contains("job "), "{text}");
        let job = text.lines().find_map(|it| it.strip_prefix("## job "));
        let job = job.and_then(|it| it.split(". ").next()).expect("the job");
        let job = format!("job {job}");

        let now = child.pushes(&pr, "fn login() { keep_both() }\n");
        let both = repaired(ITEM, &now) + &repaired(&job, &now);
        child.answers(&repair.id, &both).expect("taken");
        child.says(
            "codex",
            &format!("heads: {now}\n## {ITEM}. done: it is\n## {job}. done: it is\nnew: 0"),
        );
        ci(&child, &now, vec![vec![check("test", Conclusion::Success)]]);
        handed(&child, &pr, "round 1 check");
        let text = agrees(&child);
        let kept = fs::read_to_string(child.step_dir().join("slow-2.md")).expect("slow");
        assert!(kept.contains(slow), "{kept}");
        let filled = "rounds: 2\nblocking: 1\nother: 0\n";
        assert!(text.contains(filled), "{text}");
        assert!(text.contains("reviewers: 1 child-"), "{text}");
        assert_eq!(child.machine.panel.reads().len(), 5);
    }

    /// A conflict with the target is asked for as any repair, though the review found
    /// nothing.
    #[test]
    fn a_conflict_is_a_repair_of_the_review() {
        let (child, pr) = Child::begun();
        finds_nothing(&child);
        let mut state = child.looped.world.forge.state();
        state.changes.get_mut(&pr).expect("pr").mergeable = Mergeability::Conflict;
        let main = Branch {
            head: "e".repeat(40),
            protected: false,
            default: true,
        };
        let app = names(ForgeKind::GitHub).app;
        state.branches.insert(format!("{app}:main"), main);
        drop(state);
        handed(&child, &pr, "first review");
        let next = came_to(&child, "next");
        assert!(next.starts_with("round 1 fix: repair-1-"), "{next}");
        let owed = fs::read_to_string(child.step_dir().join("owed-1.json")).expect("owed");
        let due: serde_json::Value = serde_json::from_str(&owed).expect("due");
        assert_eq!(due["cause"], "repair");
        let evidence = due["evidence"][0].as_str().expect("evidence");
        let text = fs::read_to_string(evidence).expect("the request");
        assert!(
            text.contains("## conflict ") && text.contains("merge-target"),
            "{text}"
        );
    }

    /// While a job of the review works, `advance` leaves it alone, and an owner's look
    /// starts none.
    #[test]
    fn a_job_at_work_is_waited_for() {
        let (child, pr) = Child::begun();
        assert!(beside::is_review("first-1-2") && !beside::is_review("ci-first-1"));
        let job = LiveJob {
            name: "first-1-1".to_owned(),
            verb: None,
        };
        let started = child.jobs.borrow().len();
        let lines = beside::asks(
            &child.run,
            "s1",
            &[(pr, child.head())],
            &Effects {
                live: &|_| Ok(vec![job.clone()]),
                ..NO_JOB
            },
        );
        let last = lines.expect("asks").pop().expect("a line");
        assert!(last.starts_with("review asks nothing: "), "{last}");
        assert_eq!(child.jobs.borrow().len(), started);
        assert!(!has(&child.first(), "request "));
    }
}
