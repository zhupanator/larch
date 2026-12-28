//! `review-first` (#9798): one command prepares a step's first review, goes on
//! in the same round after any interruption, and shares it with
//! `round-review`. On both forges.
#[cfg(test)]
mod review_first_tests {
    use super::super::{World, names};
    use crate::implement_epic_commands::{
        Outcome, ReviewFirstArgs, RoundFetchArgs, Verb,
        review_first::review_first_at,
        round_files::{round_review, set_test_before_lock},
    };
    use larch_core::implement_epic::{
        forge::{Branch, ForgeKind, Mergeability},
        table::{StateTable, Step, StepKind, StepState},
    };
    use std::{
        cell::RefCell,
        fs,
        path::{Path, PathBuf},
        rc::Rc,
    };

    const BASE: &str = "0000000000000000000000000000000000000001";
    const LOWER: &str = "1111111111111111111111111111111111111111";
    const UPPER: &str = "2222222222222222222222222222222222222222";
    const MOVED: &str = "3333333333333333333333333333333333333333";

    /// Step `s1`, its owner started, with PRs 10 and 11 to the default branch.
    fn world(kind: ForgeKind) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.run.write("protocol", "2\n").expect("protocol");
        let issue = format!("{}#5", n.app);
        world.forge.add_project(n.app);
        world.forge.add_issue(&issue, "Do it", "Make X.");
        let mut step = Step::new("s1", StepKind::Issue, Some(&issue));
        step.state = StepState::Review;
        for (number, branch, head) in [(10, "5-a", LOWER), (11, "5-b", UPPER)] {
            let pr = format!("{}{}{number}", n.app, n.change);
            world.forge.add_change(&pr, branch, head);
            let mut state = world.forge.state();
            state.changes.get_mut(&pr).expect("pr").merge_base = Some(BASE.to_owned());
            drop(state);
            step.mr.push(pr);
            step.head.push(head.to_owned());
        }
        world.forge.state().branches.insert(
            format!("{}:main", n.app),
            Branch {
                head: BASE.to_owned(),
                protected: true,
                default: true,
            },
        );
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
        fs::write(dir(&world).join("brief-own.md"), "own").expect("brief");
        world
    }

    fn dir(world: &World) -> PathBuf {
        world.run.step_dir("s1").expect("step dir")
    }

    fn prs(world: &World) -> Vec<String> {
        world.run.table().expect("table").steps[0].mr.clone()
    }

    fn first_of(run: &Path, prs: &[String], add: &[&str]) -> Verb {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let root = fs::canonicalize(root).expect("root");
        review_first_at(
            &ReviewFirstArgs {
                run: run.to_path_buf(),
                step: "s1".to_owned(),
                prs: prs.to_vec(),
                add: add.iter().map(|name| (*name).to_owned()).collect(),
            },
            root.to_str(),
        )
    }

    fn first(world: &World, prs: &[String], add: &[&str]) -> Verb {
        first_of(&world.run.dir, prs, add)
    }

    fn reserve(world: &World) -> Outcome {
        round_review(&RoundFetchArgs {
            run: world.run.dir.clone(),
            step: "s1".to_owned(),
            prs: prs(world),
        })
        .expect("round-review")
    }

    /// The round of a call that exits 0.
    fn round(outcome: &Outcome) -> u32 {
        assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
        let line = outcome
            .lines
            .iter()
            .find_map(|line| line.strip_prefix("round "));
        line.expect("a round").parse().expect("a number")
    }

    fn stopped(outcome: &Outcome, code: u8, lead: &str) {
        assert_eq!(outcome.code, code, "{:?}", outcome.lines);
        assert!(
            outcome.lines.last().expect("why").starts_with(lead),
            "{:?}",
            outcome.lines
        );
    }

    fn reservations(world: &World) -> usize {
        fs::read_dir(dir(world))
            .expect("files")
            .filter(|entry| {
                let name = entry.as_ref().expect("entry").file_name();
                name.to_string_lossy().starts_with("round-")
            })
            .count()
    }

    fn set_head(world: &World, pr: &str, head: &str) {
        head.clone_into(&mut world.forge.state().changes.get_mut(pr).expect("pr").head);
    }

    /// Acceptance 1.
    fn one_call_prepares_the_panel(kind: ForgeKind) {
        for (add, panel) in [
            (&[][..], "codex sonnet"),
            (&["fable"][..], "codex sonnet fable"),
        ] {
            let world = world(kind);
            let why = first(&world, &prs(&world), &["gemini"]).expect_err("unknown");
            assert!(why.contains("unknown reviewer `gemini`"), "{why}");
            assert_eq!(reservations(&world), 0);
            let done = first(&world, &prs(&world), add).expect("prepared");
            assert_eq!(round(&done), 1);
            for line in ["owner s1 own", "review 1 of 3", &format!("panel {panel}")] {
                assert!(done.lines.iter().any(|had| had == line), "{:?}", done.lines);
            }
            let next = done.lines.last().expect("next");
            assert!(next.starts_with("next review-panel --run "), "{next}");
            for cli in panel.split(' ') {
                let brief = dir(&world).join(format!("brief-review-{cli}-1.md"));
                assert!(
                    next.contains(&format!(" --call {cli} {} ", brief.display())),
                    "{next}"
                );
                let text = fs::read_to_string(&brief).expect("brief");
                assert!(text.contains(LOWER) && text.contains(UPPER), "{text}");
            }
            let record = fs::read_to_string(dir(&world).join("inputs-1.md")).expect("record");
            assert!(
                record.contains(&format!("panel: {}\n", panel.replace(' ', ","))),
                "{record}"
            );
            // No reviewer has a part, and no clone was made.
            assert!(!dir(&world).join("inputs-1-codex.md").exists());
            assert!(!dir(&world).join("clones").exists());
        }
    }

    /// Acceptance 2: a stop after each part, two calls at once and a successor.
    fn an_interrupted_preparation_goes_on_in_its_round(kind: ForgeKind) {
        let world = world(kind);
        let given = prs(&world);
        // A refused post leaves the panel and the reservation.
        fs::write(dir(&world).join("inputs-1.md"), "").expect("a broken record");
        first(&world, &given, &["fable"]).expect_err("a broken record");
        fs::remove_file(dir(&world).join("inputs-1.md")).expect("remove");
        let run = world.run.dir.clone();
        let other = Rc::new(RefCell::new(None));
        let (kept, prs_of_other) = (Rc::clone(&other), given.clone());
        set_test_before_lock("review-first of s1", move || {
            *kept.borrow_mut() = Some(first_of(&run, &prs_of_other, &["fable"]).expect("other"));
        });
        let one = first(&world, &given, &["fable"]).expect("one");
        let other = other.borrow_mut().take().expect("the other call ran");
        assert_eq!(one.lines, other.lines);
        assert_eq!((round(&one), reservations(&world)), (1, 1));
        // Its briefs lost, then its record: a successor gives no PR.
        fs::write(dir(&world).join("brief-own-2.md"), "own").expect("successor");
        for lost in [
            "brief-review-sonnet-1.md",
            "brief-review-codex-1.md",
            "inputs-1.md",
        ] {
            fs::remove_file(dir(&world).join(lost)).expect(lost);
            let again = first(&world, &[], &[]).expect("again");
            assert_eq!(again.lines[0], "owner s1 own 2");
            assert_eq!(again.lines.last(), one.lines.last());
        }
        assert_eq!(reservations(&world), 1);
        // Another panel can't take the place of the one recorded.
        let why = first(&world, &given, &["opus"]).expect_err("another panel");
        assert!(why.contains("codex sonnet fable, without opus"), "{why}");
        let log = fs::read_to_string(dir(&world).join("log.md")).expect("log");
        assert_eq!(log.matches("its review panel: ").count(), 1, "{log}");
    }

    /// Acceptance 3.
    fn a_moved_change_and_a_capped_step_are_not_prepared(kind: ForgeKind) {
        type Move = fn(&World, &str);
        let moves: [Move; 2] = [
            |world, pr| set_head(world, pr, MOVED),
            |world, pr| {
                let n = pr.rsplit_once(['#', '!']).expect("a PR").0;
                let mut state = world.forge.state();
                let main = state.branches[&format!("{n}:main")].clone();
                state.branches.insert(format!("{n}:next"), main);
                "next".clone_into(&mut state.changes.get_mut(pr).expect("pr").base);
            },
        ];
        for moved in moves {
            let world = world(kind);
            let mut given = prs(&world);
            assert_eq!(round(&first(&world, &given, &[]).expect("prepared")), 1);
            given.reverse();
            stopped(
                &first(&world, &given, &[]).expect("reversed"),
                4,
                "stale 1: ",
            );
            moved(&world, &given[0]);
            given.reverse();
            stopped(&first(&world, &given, &[]).expect("moved"), 4, "stale 1: ");
            assert_eq!(reservations(&world), 1);
            // Its way on: `round-review` takes a round, and that is prepared.
            assert_eq!(round(&reserve(&world)), 2);
            assert_eq!(round(&first(&world, &given, &[]).expect("again")), 2);
        }
        let world = world(kind);
        for round in 1..=3 {
            fs::write(dir(&world).join(format!("findings-{round}-codex.md")), "x").expect("file");
        }
        let capped = first(&world, &prs(&world), &[]).expect("capped");
        stopped(&capped, 3, "capped 3: review rounds 1,2,3");
        assert_eq!(reservations(&world), 0);
    }

    /// Acceptance 4: neither entry reserves what the other has open.
    fn both_entries_share_one_round(kind: ForgeKind) {
        let world = world(kind);
        assert_eq!(round(&reserve(&world)), 1);
        assert_eq!(
            round(&first(&world, &prs(&world), &[]).expect("adopted")),
            1
        );
        assert_eq!(round(&reserve(&world)), 1);
        assert_eq!(reservations(&world), 1);
        // A reviewer's answer keeps the round open for the rest of the panel.
        fs::write(dir(&world).join("findings-1-codex.md"), "x").expect("answer");
        assert_eq!(round(&first(&world, &[], &[]).expect("goes on")), 1);
        fs::write(dir(&world).join("triage-1.md"), "x").expect("triage");
        let later = first(&world, &prs(&world), &[]).expect("later");
        stopped(&later, 6, "later 1: ");
    }

    /// Nothing is recorded for PRs that no review may read as the step's.
    fn a_refusal_records_nothing(kind: ForgeKind) {
        let world = world(kind);
        let given = prs(&world);
        let refused = |given: &[String], what: &str| {
            let why = first(&world, given, &[]).expect_err(what);
            assert!(why.contains(what), "{why}");
            assert_eq!(reservations(&world), 0);
            assert!(!dir(&world).join("log.md").exists());
        };
        refused(&given[..1], "leaves out");
        refused(&[], "give its PRs in order with --prs");
        let conflict = |to: Mergeability| {
            world
                .forge
                .state()
                .changes
                .get_mut(&given[1])
                .expect("pr")
                .mergeable = to;
        };
        conflict(Mergeability::Conflict);
        refused(&given, "conflicts with its target");
        conflict(Mergeability::Clean);
        let n = names(kind);
        let stray = format!("{}{}12", n.app, n.change);
        world.forge.add_change(&stray, "other", MOVED);
        let mut more = given.clone();
        more.push(stray);
        refused(&more, "is not shown to be step s1's");
        fs::remove_file(dir(&world).join("brief-own.md")).expect("brief");
        refused(&given, "has no owner");
    }

    #[test]
    fn one_call_prepares_the_panel_on_github() {
        one_call_prepares_the_panel(ForgeKind::GitHub);
    }

    #[test]
    fn one_call_prepares_the_panel_on_gitlab() {
        one_call_prepares_the_panel(ForgeKind::GitLab);
    }

    #[test]
    fn an_interrupted_preparation_goes_on_in_its_round_on_github() {
        an_interrupted_preparation_goes_on_in_its_round(ForgeKind::GitHub);
    }

    #[test]
    fn an_interrupted_preparation_goes_on_in_its_round_on_gitlab() {
        an_interrupted_preparation_goes_on_in_its_round(ForgeKind::GitLab);
    }

    #[test]
    fn a_moved_change_and_a_capped_step_are_not_prepared_on_github() {
        a_moved_change_and_a_capped_step_are_not_prepared(ForgeKind::GitHub);
    }

    #[test]
    fn a_moved_change_and_a_capped_step_are_not_prepared_on_gitlab() {
        a_moved_change_and_a_capped_step_are_not_prepared(ForgeKind::GitLab);
    }

    #[test]
    fn both_entries_share_one_round_on_github() {
        both_entries_share_one_round(ForgeKind::GitHub);
    }

    #[test]
    fn both_entries_share_one_round_on_gitlab() {
        both_entries_share_one_round(ForgeKind::GitLab);
    }

    #[test]
    fn a_refusal_records_nothing_on_github() {
        a_refusal_records_nothing(ForgeKind::GitHub);
    }

    #[test]
    fn a_refusal_records_nothing_on_gitlab() {
        a_refusal_records_nothing(ForgeKind::GitLab);
    }
}
