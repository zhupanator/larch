//! The narrow second round of a child's review and the rare third one (#10762): what
//! changed since the first is searched beside the check of the repairs.
#[cfg(test)]
mod late_search_tests {
    use super::super::{
        child_panel::child_panel_tests::{Child, commit, has, write},
        child_review::child_review_tests::{ITEM, REPAIR, agreed, moves_away, repaired, request},
        names,
        whole_run::panel::{Call, LATE},
    };
    use larch_test_support::git;
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    /// What the late search finds at `head`.
    fn finds(head: &str) -> String {
        format!(
            "heads: {head}\n### 1. The repair waits for ever\nat: src/auth.rs:1\nSituation: two logins at once\nExpected: both end\nActual: keep_both() waits for itself\nRules: none\nAssumption: none\nRepair: take one lock\nread: src/auth.rs\nfindings: 1"
        )
    }

    /// The child whose one finding both voices call `grade`, its pull request and the name
    /// of its request for the repair.
    fn graded(grade: &str) -> (Child, String, String) {
        let (child, pr) = Child::begun();
        let asked = child.asked_as(grade);
        (child, pr, asked.id)
    }

    /// The staging directory of the last late search.
    fn late(child: &Child) -> PathBuf {
        let reads = child.machine.panel.late_reads();
        let read = reads.last().expect("a late search");
        PathBuf::from(read.rsplit(' ').next().expect("a stage"))
    }

    /// Of what came since the first round only the change's own part is searched, whatever
    /// the target brought, also in a file that both changed. What that finds is settled and repaired once, and an ordinary
    /// repair ends the review.
    #[test]
    fn what_a_repair_breaks_is_found_beside_its_check() {
        let (child, pr, asked) = graded("moderate");
        let read = git(&child.own, &["rev-parse", "origin/main"]);
        let source = child.own.with_file_name("source");
        let many = "fn other() {}\n".repeat(1_600);
        write(&source, "src/other.rs", &many);
        write(&source, "src/guard.rs", "fn guard() {}\n");
        commit(&source, "Something else");
        let served = child.own.with_file_name("served.git").display().to_string();
        git(&source, &["push", "-q", &served, "main"]);
        git(
            &child.own,
            &[
                "fetch",
                "-q",
                "origin",
                "+refs/heads/main:refs/remotes/larch-target/main",
            ],
        );
        // As `merge-target` does it: the clone's `origin/main` stays behind.
        git(
            &child.own,
            &["merge", "-q", "-m", "Merge main", "larch-target/main"],
        );
        let edited = many.replacen("other", "another", 1);
        write(&child.own, "src/other.rs", &edited);
        // The file is then as the first round read it, and the target's guard is gone.
        fs::remove_file(child.own.join("src/guard.rs")).expect("the guard");
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        // The target goes on from where the first round read the change.
        let now = git(&child.own, &["rev-parse", "larch-target/main"]);
        let pair = format!("{}:{read}:{now}", names(child.kind).app);
        (child.looped.world.forge.state().merge_bases).insert(pair, read);
        child
            .answers(&asked, &repaired(ITEM, &head))
            .expect("taken");

        child
            .machine
            .panel
            .script(LATE, &[Call::Says(&finds(&head))]);
        child.says(
            "codex",
            &format!("heads: {head}\n## {ITEM}. done: it is\nnew: 0"),
        );
        child.both_say(REPAIR);
        let job = child.job();
        assert_eq!(job.code, 0, "{:?}", job.lines);
        assert!(
            has(&job, "reviewer child-generic since "),
            "{:?}",
            job.lines
        );
        assert_eq!(child.machine.panel.late_reads().len(), 1);
        let brief = fs::read_to_string(late(&child).join("brief.md")).expect("the brief");
        assert!(
            brief.contains("you search what changed since, and nothing else"),
            "{brief}"
        );
        let own = fs::read_to_string(late(&child).join("own-1.patch")).expect("the change");
        assert!(
            own.contains("keep_both") && own.contains("another") && own.contains("guard"),
            "{own}"
        );
        assert!(own.lines().count() < 50, "{own}");
        let reads = child.machine.panel.reads();
        let shown: Vec<String> = { reads.iter() }
            .filter_map(|read| {
                let stage = Path::new(read.rsplit(' ').next()?);
                fs::read_to_string(stage.join("own-1.patch")).ok()
            })
            .collect();
        assert!(
            !shown.is_empty() && shown.iter().all(|own| own.contains("guard")),
            "{shown:?}"
        );
        let log = fs::read_to_string(child.step_dir().join("log.md")).expect("the log");
        assert!(log.contains("search 2: 5 changed lines, parts 1"), "{log}");

        let second = request(&child.first());
        let text = fs::read_to_string(&second.evidence).expect("the request");
        assert!(text.contains("R2-B001") && !text.contains(ITEM), "{text}");
        let head = child.pushes(&pr, "fn login() { keep_both(); }\n");
        let last = child.answers(&second.id, &repaired("R2-B001", &head));
        let last = last.expect("taken");
        assert!(!has(&last, "STARTED "), "{:?}", last.lines);
        agreed(&child.first(), 2);
        assert_eq!(child.machine.panel.late_reads().len(), 1);
    }

    /// A severe repair in round 2 is checked once more, and nothing is searched then.
    #[test]
    fn a_severe_repair_of_the_second_round_is_checked() {
        let (child, pr, asked) = graded("moderate");
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        child
            .answers(&asked, &repaired(ITEM, &head))
            .expect("taken");
        child
            .machine
            .panel
            .script(LATE, &[Call::Says(&finds(&head))]);
        child.says(
            "codex",
            &format!("heads: {head}\n## {ITEM}. done: it is\nnew: 0"),
        );
        child.both_say(&REPAIR.replace("moderate", "severe"));
        assert_eq!(child.job().code, 0);
        let second = request(&child.first());
        let head = child.pushes(&pr, "fn login() { keep_both(); }\n");
        let taken = child.answers(&second.id, &repaired("R2-B001", &head));
        assert!(has(&taken.expect("taken"), "STARTED "));
        child.checked(&head, "R2-B001");
        agreed(&child.first(), 3);
        let log = fs::read_to_string(child.step_dir().join("log.md")).expect("the log");
        for line in [
            "search 1: 4 changed lines, parts 1, searches 2, findings 1",
            "search 2: 2 changed lines, parts 1, searches 1, findings 1",
            "third check, since the severe R2-B001 was found late and repaired",
            "note: repairs child-generic repaired 2 reopened 0 regressions 1 additional rounds 1",
        ] {
            assert!(log.contains(line), "{line}: {log}");
        }
        assert_eq!(child.machine.panel.late_reads().len(), 1);
    }

    /// A severe repair that Astra calls incomplete holds the landing. What the owner then
    /// shows goes to Astra alone, which takes that back or keeps it.
    #[test]
    fn an_incomplete_severe_repair_holds_the_landing() {
        for gives_way in [true, false] {
            let (child, pr, asked) = graded("severe");
            let head = child.pushes(&pr, "fn login() { keep_both() }\n");
            child
                .answers(&asked, &repaired(ITEM, &head))
                .expect("taken");
            let open = format!("heads: {head}\n## {ITEM}. not done: a third one is lost\n");
            let not_done = format!("{open}new: 0");
            // What the check finds besides is settled by its words, whatever is disputed.
            child.says(
                "codex",
                &format!("{open}## new 1. the lock stays\nat: src/auth.rs:1\nNobody can log in.\nAssumption: none\nRepair: let it go\nnew: 1"),
            );
            child.both_say(REPAIR);
            assert_eq!(child.job().code, 0);
            if gives_way {
                // Another machine knows of the check what the comments say.
                moves_away(&child);
            }
            let wanted = request(&child.first());
            let told = |of: &Path| fs::read_to_string(of).expect("the request");
            let text = told(&wanted.evidence);
            assert!(text.contains("a third one is lost"), "{text}");
            assert!(!text.contains("can be contested again"), "{text}");
            let contest = |fact: &str| {
                let text = format!("## {ITEM}. contested: {fact}\n");
                child.answers(&wanted.id, &text)
            };
            contest("it is fine").expect_err("no fact");
            let fact = "AGENTS.md:1 wants no third one";
            assert!(has(&contest(fact).expect("taken"), "STARTED "));
            let calls = child.machine.panel.reads().len();
            if gives_way {
                child.checked(&head, ITEM);
                let rest = request(&child.first());
                let text = told(&rest.evidence);
                assert!(text.contains("R2-B001") && !text.contains(ITEM), "{text}");
                let head = child.pushes(&pr, "fn login() { keep_both(); }\n");
                let last = child.answers(&rest.id, &repaired("R2-B001", &head));
                last.expect("taken");
                agreed(&child.first(), 2);
            } else {
                child.says("codex", &not_done);
                assert_eq!(child.job().code, 0);
                let again = request(&child.first());
                let text = told(&again.evidence);
                assert!(
                    text.contains("nothing that it said can be contested again"),
                    "{text}"
                );
                let text = format!("## {ITEM}. contested: {fact} at all\n");
                let twice = child.answers(&again.id, &text).expect_err("twice");
                assert!(twice.contains("once"), "{twice}");
            }
            let reads = child.machine.panel.reads();
            assert_eq!(reads.len(), calls + 1);
            let stage = reads[calls].rsplit(' ').next().expect("a stage");
            let brief = told(&Path::new(stage).join("brief.md"));
            assert!(!brief.contains(fact), "{brief}");
            let disputed = told(&Path::new(stage).join("review/disputed.md"));
            assert!(disputed.contains(fact), "{disputed}");
            assert_eq!(child.machine.panel.late_reads().len(), 1);
        }
    }

    /// A severe repair that the last check finds incomplete too isn't checked a fourth
    /// time: its owner is told to take back what causes it, or to ask the operator.
    #[test]
    fn a_severe_repair_is_never_checked_a_fourth_time() {
        let (child, pr, mut asked) = graded("severe");
        for round in 2..=3 {
            let head = child.pushes(&pr, &format!("fn login() {{ keep({round}) }}\n"));
            child
                .answers(&asked, &repaired(ITEM, &head))
                .expect("taken");
            child.says(
                "codex",
                &format!("heads: {head}\n## {ITEM}. not done: one is lost\nnew: 0"),
            );
            assert_eq!(child.job().code, 0);
            let next = request(&child.first());
            let text = fs::read_to_string(&next.evidence).expect("the request");
            assert_eq!(text.contains("take back the part that causes"), round == 3);
            asked = next.id;
        }
        let head = child.pushes(&pr, "fn login() {}\n");
        let last = child
            .answers(&asked, &repaired(ITEM, &head))
            .expect("taken");
        assert!(!has(&last, "STARTED "), "{:?}", last.lines);
        agreed(&child.first(), 3);
    }

    /// No round is kept of which a part was not searched.
    #[test]
    fn a_late_search_that_fails_leaves_no_round() {
        let (child, pr, asked) = graded("moderate");
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        child
            .answers(&asked, &repaired(ITEM, &head))
            .expect("taken");
        child
            .machine
            .panel
            .script(LATE, &[Call::Says("I can't."); 8]);
        child.says(
            "codex",
            &format!("heads: {head}\n## {ITEM}. done: it is\nnew: 0"),
        );
        child.job();
        assert!(!child.step_dir().join("review-2/checked.json").exists());
        assert!(
            !child
                .first()
                .lines
                .iter()
                .any(|it| it.starts_with("agreed"))
        );
    }
}
