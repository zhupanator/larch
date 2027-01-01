//! `review-first` (#9798): one command prepares a step's first review, goes on
//! in the same round after any interruption, and shares it with
//! `round-review`. On both forges.
#[cfg(test)]
mod review_first_tests {
    use super::super::{World, child_panel::child_panel_tests::replayed, names};
    use crate::implement_epic_commands::{
        BriefArgs, Outcome, PanelArgs, ReviewFirstArgs, RoundFetchArgs, Verb,
        review_first::{
            dispatch::{Effects, LiveJob, NO_JOB},
            review_first_at,
        },
        round_files::{round_review, set_test_before_lock},
        steps::{brief_at, panel as panel_verb},
    };
    use larch_core::implement_epic::{
        agreement::RECHECK_FILE,
        brief::STAGED_HEAD,
        forge::{Branch, ChangeState, ForgeKind, Mergeability},
        inputs::{Inputs, assignment},
        reformat::{Recheck, instructions, parse_block},
        table::{StateTable, Step, StepKind, StepState},
    };
    use std::{
        cell::{Cell, RefCell},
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

    fn root() -> PathBuf {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        fs::canonicalize(root).expect("root")
    }

    fn arguments(run: &Path, prs: &[String]) -> ReviewFirstArgs {
        ReviewFirstArgs {
            run: run.to_path_buf(),
            step: "s1".to_owned(),
            prs: prs.to_vec(),
            add: Vec::new(),
            context_file: None,
            spent: Vec::new(),
            clone: Vec::new(),
            pr_text: Vec::new(),
            target: Vec::new(),
            request: None,
            answer: None,
            in_job: false,
        }
    }

    fn first_of(run: &Path, prs: &[String], add: &[&str]) -> Verb {
        let args = ReviewFirstArgs {
            add: add.iter().map(|name| (*name).to_owned()).collect(),
            ..arguments(run, prs)
        };
        review_first_at(&args, root().to_str(), &NO_JOB)
    }

    fn first(world: &World, prs: &[String], add: &[&str]) -> Verb {
        first_of(&world.run.dir, prs, add)
    }

    fn reserve_for(world: &World, prs: &[String]) -> Outcome {
        round_review(&RoundFetchArgs {
            run: world.run.dir.clone(),
            step: "s1".to_owned(),
            prs: prs.to_vec(),
        })
        .expect("round-review")
    }

    fn reserve(world: &World) -> Outcome {
        reserve_for(world, &prs(world))
    }

    /// Change the state's row of the step.
    fn set_row(world: &World, change: impl FnOnce(&mut Step)) {
        let mut table = world.run.table().expect("table");
        change(&mut table.steps[0]);
        world.run.save_table(&table).expect("table");
    }

    /// Another PR of the step, by its branch and description.
    fn another(world: &World, kind: ForgeKind, number: u32) -> String {
        let n = names(kind);
        let pr = format!("{}{}{number}", n.app, n.change);
        world.forge.add_change(&pr, "5-c", MOVED);
        let mut state = world.forge.state();
        let change = state.changes.get_mut(&pr).expect("pr");
        change.merge_base = Some(BASE.to_owned());
        change.description = format!("part of {}#5", n.app);
        drop(state);
        pr
    }

    /// The words of the `verb` call that `line` prints between backticks.
    fn printed(line: &str, verb: &str) -> Vec<String> {
        let call = line.split('`').find(|part| part.starts_with(verb));
        let call = call.unwrap_or_else(|| panic!("no `{verb}` in {line}"));
        call.split(' ').map(str::to_owned).collect()
    }

    fn flag(words: &[String], name: &str) -> String {
        let at = words.iter().position(|word| word == name).expect("a flag");
        words[at + 1].clone()
    }

    /// Follow the `round-review` that `outcome` prints: its round.
    fn take_printed(world: &World, outcome: &Outcome) -> u32 {
        let words = printed(outcome.lines.last().expect("a line"), "round-review ");
        let prs = flag(&words, "--prs");
        let prs: Vec<String> = prs.split(',').map(str::to_owned).collect();
        round(&reserve_for(world, &prs))
    }

    fn reserved_prs(world: &World, round: u32) -> String {
        let text = fs::read_to_string(dir(world).join(format!("round-{round}")));
        let text = text.expect("reservation");
        text.trim_end().split_once('\t').expect("PRs").1.to_owned()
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
            assert!(next.starts_with("wait first-1-1\twait --run "), "{next}");
            for cli in panel.split(' ') {
                let brief = dir(&world).join(format!("brief-review-{cli}-1.md"));
                let line = format!("assignment {cli}\t{}\tfindings-1-{cli}.md", brief.display());
                assert!(done.lines.contains(&line), "{:?}", done.lines);
                let text = fs::read_to_string(&brief).expect("brief");
                // The heads are the record's and the staged ones (#10115).
                assert_eq!(text.matches(STAGED_HEAD).count(), 2, "{text}");
                assert!(!text.contains(LOWER) && !text.contains(UPPER), "{text}");
            }
            let record = fs::read_to_string(dir(&world).join("inputs-1.md")).expect("record");
            assert!(record.contains(LOWER) && record.contains(UPPER), "{record}");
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
            let given = prs(&world);
            assert_eq!(round(&first(&world, &given, &[]).expect("prepared")), 1);
            moved(&world, &given[1]);
            let stale = first(&world, &given, &[]).expect("moved");
            stopped(&stale, 4, "stale 1: ");
            assert_eq!(reservations(&world), 1);
            // Its way on: `round-review` takes a round, and that is prepared.
            assert_eq!(take_printed(&world, &stale), 2);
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

    /// #10654: the line of a wait before any round is prepared goes on as it stands.
    fn a_wait_before_any_round_goes_on(kind: ForgeKind) {
        let world = world(kind);
        let job = LiveJob {
            name: "codex-1".to_owned(),
            verb: Some("review-cli".to_owned()),
        };
        let effects = Effects {
            live: &|_| Ok(vec![job.clone()]),
            ..NO_JOB
        };
        let given = prs(&world);
        let args = ReviewFirstArgs {
            add: vec!["fable".to_owned()],
            ..arguments(&world.run.dir, &given)
        };
        let call = |args: &ReviewFirstArgs, effects: &Effects<'_>| {
            review_first_at(args, root().to_str(), effects).expect("review-first")
        };
        let again = replayed(&call(&args, &effects));
        assert_eq!((&again.prs, &again.add), (&given, &args.add));
        assert_eq!(round(&call(&again, &NO_JOB)), 1);
        // A record that can't be read is not taken for none.
        let damaged = dir(&world).join("inputs-1.md");
        let record = fs::read_to_string(&damaged).expect("record");
        fs::write(&damaged, "").expect("damage");
        review_first_at(&args, root().to_str(), &effects).expect_err("a damaged record");
        fs::write(&damaged, record).expect("repair");
        // The round knows them now.
        assert_eq!(replayed(&call(&args, &effects)).prs, [""; 0]);
    }

    /// #10654: a job that another call started while this one prepared the round is found.
    fn a_job_started_meanwhile_is_waited_for(kind: ForgeKind) {
        let world = world(kind);
        let looks = Cell::new(0);
        let effects = Effects {
            live: &|_| {
                let job = LiveJob {
                    name: "first-1-1".to_owned(),
                    verb: Some("review-first".to_owned()),
                };
                looks.set(looks.get() + 1);
                Ok((looks.get() > 1).then_some(job).into_iter().collect())
            },
            start: &|_, job, _, _| panic!("{job} starts beside a live one"),
            ..NO_JOB
        };
        let args = arguments(&world.run.dir, &prs(&world));
        let waits = review_first_at(&args, root().to_str(), &effects).expect("waits");
        let last = waits.lines.last().expect("a line");
        assert!(last.starts_with("wait first-1-1\t"), "{:?}", waits.lines);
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

    /// The forge is asked before the lock is had: what changed until then is
    /// asked again.
    fn a_change_before_the_lock_is_seen(kind: ForgeKind) {
        // A preparation that ends meanwhile is given again.
        let world = world(kind);
        let given = prs(&world);
        let run = world.run.dir.clone();
        set_test_before_lock("round-review of s1", move || {
            assert_eq!(round(&first_of(&run, &given, &[]).expect("prepared")), 1);
        });
        assert_eq!(round(&reserve(&world)), 1);
        assert_eq!(reservations(&world), 1);
        // One whose reviewer is called meanwhile is not.
        let at = dir(&world);
        set_test_before_lock("round-review of s1", move || {
            let record = fs::read_to_string(at.join("inputs-1.md")).expect("record");
            let (part, text) = assignment(&record, 1, "codex", &[]);
            fs::write(at.join(part), text).expect("part");
        });
        assert_eq!(round(&reserve(&world)), 2);
        assert_eq!(reservations(&world), 2);
    }

    /// Step `s1` before its first hand-back: the state lists none of its PRs,
    /// and their descriptions tell whose they are.
    fn unlisted(kind: ForgeKind) -> (World, Vec<String>) {
        let world = world(kind);
        let given = prs(&world);
        for change in world.forge.state().changes.values_mut() {
            change.description = format!("part of {}#5", names(kind).app);
        }
        set_row(&world, |step| {
            step.mr.clear();
            step.head.clear();
        });
        (world, given)
    }

    /// With no PR given or listed, the PRs are of the look that the lock's
    /// holder compares with, however the rounds change around it.
    fn the_prs_are_those_of_the_look(kind: ForgeKind) {
        // A preparation that ends right after the look, or before the lock.
        for before in ["the use of a look at s1", "round-review of s1"] {
            let (world, given) = unlisted(kind);
            let run = world.run.dir.clone();
            set_test_before_lock(before, move || {
                assert_eq!(round(&first_of(&run, &given, &[]).expect("prepared")), 1);
            });
            assert_eq!(round(&reserve_for(&world, &[])), 1, "{before}");
            assert_eq!(reservations(&world), 1);
        }
        // One of other PRs takes its place.
        let (world, given) = unlisted(kind);
        assert_eq!(round(&first(&world, &given, &[]).expect("one")), 1);
        let other = [given[0].clone(), another(&world, kind, 12)];
        let (run, prs) = (world.run.dir.clone(), other.clone());
        set_test_before_lock("round-review of s1", move || {
            let args = RoundFetchArgs {
                run: run.clone(),
                step: "s1".to_owned(),
                prs: prs.to_vec(),
            };
            assert_eq!(round(&round_review(&args).expect("another")), 2);
            assert_eq!(round(&first_of(&run, &prs, &[]).expect("two")), 2);
        });
        assert_eq!(round(&reserve_for(&world, &[])), 2);
        assert_eq!(reservations(&world), 2);
        assert_eq!(reserved_prs(&world, 2), other.join(","));
    }

    /// An earlier larch's record that names no panel.
    fn a_record_with_no_panel_gets_the_logs(kind: ForgeKind) {
        for logged in [true, false] {
            let world = world(kind);
            let given = prs(&world);
            assert_eq!(round(&first(&world, &given, &["fable"]).expect("one")), 1);
            let path = dir(&world).join("inputs-1.md");
            let text = fs::read_to_string(&path).expect("record");
            let text = text.replace("panel: codex,sonnet,fable\n", "panel: -\n");
            fs::write(&path, &text).expect("record");
            for change in world.forge.state().changes.values_mut() {
                for comment in &mut change.comments {
                    comment.body = comment
                        .body
                        .replace("panel: codex,sonnet,fable\n", "panel: -\n");
                }
            }
            if !logged {
                fs::remove_file(dir(&world).join("log.md")).expect("log");
                let why = first(&world, &given, &[]).expect_err("no panel");
                let words = printed(&why, "panel ");
                panel_verb(&PanelArgs {
                    run: world.run.dir.clone(),
                    step: flag(&words, "--step"),
                    add: vec!["fable".to_owned()],
                })
                .expect("panel");
            }
            let again = first(&world, &given, &[]).expect("again");
            assert_eq!(round(&again), 1);
            assert!(again.lines.contains(&"panel codex sonnet fable".to_owned()));
            let assigned = again
                .lines
                .iter()
                .filter(|line| line.starts_with("assignment "));
            assert_eq!(assigned.count(), 3);
            let fable = |line: &String| line.starts_with("assignment fable\t");
            assert!(again.lines.iter().any(fable), "{:?}", again.lines);
            let kept = fs::read_to_string(&path).expect("record");
            assert!(kept.contains("panel: -\n"), "{kept}");
        }
    }

    /// Only a recheck at the head that the round reads limits it.
    fn a_path_limit_needs_a_recheck_at_the_head(kind: ForgeKind) {
        let block = "```reformat\nmake fmt\n```\n";
        let world = world(kind);
        let pr = prs(&world).remove(0);
        set_row(&world, |step| {
            step.mr.truncate(1);
            step.head.truncate(1);
            step.note = "reformat paths: src/a.rs".to_owned();
        });
        let issue = format!("{}#5", names(kind).app);
        block.clone_into(
            &mut world
                .forge
                .state()
                .issues
                .get_mut(&issue)
                .expect("issue")
                .body,
        );
        let recheck = |head: &str| {
            let line = Recheck {
                step: "s1".to_owned(),
                pr: pr.clone(),
                head: head.to_owned(),
                target: "main".to_owned(),
                base: BASE.to_owned(),
                commands: instructions(&parse_block(block).expect("block")),
                rest: "r".repeat(64),
                paths: vec!["src/a.rs".to_owned()],
            }
            .line();
            fs::write(dir(&world).join(RECHECK_FILE), format!("{line}\n")).expect("recheck");
        };
        let given = [pr.clone()];
        recheck(LOWER);
        let limited = first(&world, &given, &[]).expect("limited");
        assert_eq!(round(&limited), 1);
        let next = limited
            .lines
            .iter()
            .find(|line| line.starts_with("paths "))
            .expect("paths");
        assert!(next.ends_with("paths src/a.rs"), "{next}");
        // An edit outside the paths, from the same merge base.
        set_head(&world, &pr, MOVED);
        let stale = first(&world, &given, &[]).expect("moved");
        stopped(&stale, 4, "stale 1: ");
        assert_eq!(take_printed(&world, &stale), 2);
        let whole = first(&world, &given, &[]).expect("whole");
        assert_eq!(round(&whole), 2);
        let said = |line: &String| line.contains("whole change") && line.contains("reformat-check");
        assert!(whole.lines.iter().any(said), "{:?}", whole.lines);
        assert!(!whole.lines.iter().any(|line| line.starts_with("paths ")));
        assert_eq!(round(&reserve(&world)), 2);
        // The recheck at this head makes another round of it.
        recheck(MOVED);
        let stale = first(&world, &given, &[]).expect("rechecked");
        stopped(&stale, 4, "stale 2: ");
        assert_eq!(take_printed(&world, &stale), 3);
        let limited = first(&world, &[], &[]).expect("limited");
        let next = limited
            .lines
            .iter()
            .find(|line| line.starts_with("paths "))
            .expect("paths");
        assert!(next.ends_with("paths src/a.rs"), "{next}");
    }

    /// The order given is the round's, by either command.
    fn a_reorder_is_kept(kind: ForgeKind) {
        for by_review_first in [true, false] {
            let world = world(kind);
            let mut given = prs(&world);
            let third = another(&world, kind, 12);
            set_row(&world, |step| {
                step.mr.push(third.clone());
                step.head.push(MOVED.to_owned());
            });
            given.push(third);
            let mut other = given.clone();
            other.swap(1, 2);
            assert_eq!(round(&first(&world, &given, &[]).expect("one")), 1);
            if by_review_first {
                let stale = first(&world, &other, &[]).expect("reordered");
                stopped(&stale, 4, "stale 1: ");
                assert_eq!(take_printed(&world, &stale), 2);
            } else {
                assert_eq!(round(&reserve_for(&world, &other)), 2);
            }
            assert_eq!(reserved_prs(&world, 2), other.join(","));
            // With its order kept, the round is prepared and given again.
            assert_eq!(round(&first(&world, &[], &[]).expect("two")), 2);
            assert_eq!(round(&reserve_for(&world, &other)), 2);
            assert_eq!(reservations(&world), 2);
            // The step's first PR holds its records, so it stays the first.
            other.reverse();
            let why = first(&world, &other, &[]).expect_err("another first");
            assert!(why.contains(&format!("first PR is {}", given[0])), "{why}");
            assert_eq!(reservations(&world), 2);
        }
    }

    /// A round `round-review` took holds the order it was given too.
    fn a_reorder_of_an_unbound_round_is_stale(kind: ForgeKind) {
        let world = world(kind);
        let mut given = prs(&world);
        let third = another(&world, kind, 12);
        set_row(&world, |step| {
            step.mr.push(third.clone());
            step.head.push(MOVED.to_owned());
        });
        given.push(third);
        let mut other = given.clone();
        other.swap(1, 2);
        assert_eq!(round(&reserve_for(&world, &other)), 1);
        let stale = first(&world, &given, &[]).expect("reordered");
        stopped(&stale, 4, "stale 1: ");
        assert!(!dir(&world).join("inputs-1.md").exists());
        // The round is still good for its own order, and the way on for this.
        assert_eq!(round(&first(&world, &other, &[]).expect("own order")), 1);
        assert_eq!(take_printed(&world, &stale), 2);
        assert_eq!(round(&first(&world, &given, &[]).expect("two")), 2);
        assert_eq!(reserved_prs(&world, 2), given.join(","));
    }

    /// A review that a reviewer answered before its change moved.
    fn an_answered_round_that_moved_has_a_way_on(kind: ForgeKind) {
        let world = world(kind);
        let given = prs(&world);
        assert_eq!(round(&first(&world, &given, &[]).expect("one")), 1);
        fs::write(dir(&world).join("findings-1-codex.md"), "x").expect("answer");
        set_head(&world, &given[1], MOVED);
        let stale = first(&world, &given, &[]).expect("moved");
        stopped(&stale, 4, "stale 1: ");
        let taken = take_printed(&world, &stale);
        assert_eq!(taken, 2);
        let line = stale.lines.last().expect("line");
        let at = root().display().to_string();
        let line = line
            .replace("<reviewer>", "codex")
            .replace("<that round>", &taken.to_string())
            .replace("<plugin root>", &at);
        let words = printed(&line, "brief ");
        let brief = brief_at(
            &BriefArgs {
                run: world.run.dir.clone(),
                step: flag(&words, "--step"),
                work: None,
                role: flag(&words, "--role"),
                template: PathBuf::from(flag(&words, "--template")),
                why: None,
                number: Some(flag(&words, "--number").parse().expect("round")),
                context_file: None,
                findings_file: None,
                values: vec![flag(&words, "--set")],
                size: None,
                reviewer: Some(flag(&words, "--reviewer")),
            },
            Some(&at),
        );
        brief.expect("brief");
        let text = fs::read_to_string(dir(&world).join("brief-review-codex-2.md"));
        let text = text.expect("brief");
        assert!(
            text.contains(&given[1]) && text.contains(STAGED_HEAD),
            "{text}"
        );
    }

    /// A review that ran whole, or that is sorted, is not ready to run once a
    /// triage has read it.
    fn a_finished_review_is_not_prepared_again(kind: ForgeKind) {
        for last in ["findings-1-sonnet.md", "sort-1.md"] {
            let world = world(kind);
            let given = prs(&world);
            assert_eq!(round(&first(&world, &given, &[]).expect("one")), 1);
            for file in ["findings-1-codex.md", last] {
                fs::write(dir(&world).join(file), "x").expect("file");
            }
            if last == "sort-1.md" {
                // It is on no PR, so the review goes on until it is.
                assert_eq!(round(&first(&world, &given, &[]).expect("owed")), 1);
            } else {
                // Its answers are given until a triage has read them.
                let done = first(&world, &given, &[]).expect("collected");
                let end = "answered 1 ran codex,sonnet failed -";
                assert!(done.lines.contains(&end.to_owned()), "{:?}", done.lines);
                // An answer that says nothing is no clean review.
                stopped(&done, 8, "held 1: findings-1-codex.md holds neither");
                assert!(!dir(&world).join("triage-1.md").exists());
            }
            fs::write(dir(&world).join("triage-1.md"), "x").expect("triage");
            for prs in [&[][..], &given] {
                stopped(&first(&world, prs, &[]).expect("later"), 6, "later 1: ");
            }
        }
    }

    /// A panel that stopped after its last answer, its sorting still due.
    fn an_unsorted_review_goes_on_to_its_sorting(kind: ForgeKind) {
        let world = world(kind);
        let given = prs(&world);
        let one = first(&world, &given, &[]).expect("one");
        let new = "## 1. blocking: wrong\nsrc/a.rs:1\n";
        for (file, text) in [("findings-1-codex.md", new), ("findings-1-sonnet.md", "x")] {
            fs::write(dir(&world).join(file), text).expect("answer");
        }
        for prs in [&[][..], &given] {
            let due = first(&world, prs, &[]).expect("due");
            assert_eq!(round(&due), 1);
            assert_eq!(due.lines.last(), one.lines.last());
        }
        assert_eq!(reservations(&world), 1);
        fs::write(dir(&world).join("triage-1.md"), "x").expect("triage");
        stopped(&first(&world, &given, &[]).expect("later"), 6, "later 1: ");
    }

    /// A PR the state lists since the preparation is reviewed too.
    fn a_pr_listed_since_makes_the_round_stale(kind: ForgeKind) {
        for recorded in [true, false] {
            let world = world(kind);
            if recorded {
                let given = prs(&world);
                assert_eq!(round(&first(&world, &given, &[]).expect("one")), 1);
            } else {
                assert_eq!(round(&reserve(&world)), 1);
            }
            let third = another(&world, kind, 12);
            set_row(&world, |step| {
                step.mr.push(third.clone());
                step.head.push(MOVED.to_owned());
            });
            let stale = first(&world, &[], &[]).expect("listed since");
            stopped(&stale, 4, "stale 1: ");
            assert_eq!(take_printed(&world, &stale), 2);
            assert_eq!(reserved_prs(&world, 2), prs(&world).join(","));
            let two = first(&world, &[], &[]).expect("two");
            assert_eq!(round(&two), 2);
            let record = fs::read_to_string(dir(&world).join("inputs-2.md")).expect("record");
            assert!(record.contains(&third), "{record}");
        }
    }

    /// Before the first hand-back the state lists no PR.
    fn a_preparations_prs_stand_for_none_given(kind: ForgeKind) {
        let (world, given) = unlisted(kind);
        assert_eq!(round(&first(&world, &given, &[]).expect("one")), 1);
        assert_eq!(round(&reserve_for(&world, &[])), 1);
        assert_eq!(reservations(&world), 1);
        // One that moved is not given again, and its PRs are still the step's.
        set_head(&world, &given[1], MOVED);
        assert_eq!(round(&reserve_for(&world, &[])), 2);
        assert_eq!(reserved_prs(&world, 2), given.join(","));
    }

    fn the_context_is_in_each_brief(kind: ForgeKind) {
        let world = world(kind);
        let file = dir(&world).join("context.txt");
        let args = |file: &Path| ReviewFirstArgs {
            context_file: Some(file.to_path_buf()),
            ..arguments(&world.run.dir, &prs(&world))
        };
        let call = |file: &Path| review_first_at(&args(file), root().to_str(), &NO_JOB);
        call(&file).expect_err("no such file");
        assert_eq!(reservations(&world), 0);
        let context = "PR 11 stacks on PR 10. slow: the job test took 40 minutes.";
        fs::write(&file, context).expect("context");
        for _ in 0..2 {
            assert_eq!(round(&call(&file).expect("prepared")), 1);
            for cli in ["codex", "sonnet"] {
                let brief = dir(&world).join(format!("brief-review-{cli}-1.md"));
                let text = fs::read_to_string(brief).expect("brief");
                assert!(text.contains(context), "{text}");
            }
        }
    }

    /// A closed PR stops the review; a merged one of the stack does not.
    fn only_a_closed_pr_is_refused(kind: ForgeKind) {
        let world = world(kind);
        let given = prs(&world);
        let set = |state: ChangeState| {
            let mut forge = world.forge.state();
            let change = forge.changes.get_mut(&given[0]).expect("pr");
            change.state = state;
            change.merge_commit = (state == ChangeState::Merged).then(|| "c".repeat(40));
            drop(forge);
        };
        set(ChangeState::Closed);
        let why = first(&world, &given, &[]).expect_err("closed");
        assert!(
            why.contains("is closed unmerged") && why.contains("reopen it"),
            "{why}"
        );
        assert_eq!(reservations(&world), 0);
        assert!(!dir(&world).join("log.md").exists());
        set(ChangeState::Merged);
        assert_eq!(round(&first(&world, &given, &[]).expect("merged")), 1);
        let record = fs::read_to_string(dir(&world).join("inputs-1.md")).expect("record");
        let record = Inputs::parse(&record).expect("record");
        assert_eq!(record.heads(), ["-", UPPER]);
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
    fn a_wait_before_any_round_goes_on_on_github() {
        a_wait_before_any_round_goes_on(ForgeKind::GitHub);
    }

    #[test]
    fn a_wait_before_any_round_goes_on_on_gitlab() {
        a_wait_before_any_round_goes_on(ForgeKind::GitLab);
    }

    #[test]
    fn a_job_started_meanwhile_is_waited_for_on_github() {
        a_job_started_meanwhile_is_waited_for(ForgeKind::GitHub);
    }

    #[test]
    fn a_job_started_meanwhile_is_waited_for_on_gitlab() {
        a_job_started_meanwhile_is_waited_for(ForgeKind::GitLab);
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

    #[test]
    fn a_change_before_the_lock_is_seen_on_github() {
        a_change_before_the_lock_is_seen(ForgeKind::GitHub);
    }

    #[test]
    fn a_change_before_the_lock_is_seen_on_gitlab() {
        a_change_before_the_lock_is_seen(ForgeKind::GitLab);
    }

    #[test]
    fn a_record_with_no_panel_gets_the_logs_on_github() {
        a_record_with_no_panel_gets_the_logs(ForgeKind::GitHub);
    }

    #[test]
    fn a_record_with_no_panel_gets_the_logs_on_gitlab() {
        a_record_with_no_panel_gets_the_logs(ForgeKind::GitLab);
    }

    #[test]
    fn a_path_limit_needs_a_recheck_at_the_head_on_github() {
        a_path_limit_needs_a_recheck_at_the_head(ForgeKind::GitHub);
    }

    #[test]
    fn a_path_limit_needs_a_recheck_at_the_head_on_gitlab() {
        a_path_limit_needs_a_recheck_at_the_head(ForgeKind::GitLab);
    }

    #[test]
    fn a_reorder_is_kept_on_github() {
        a_reorder_is_kept(ForgeKind::GitHub);
    }

    #[test]
    fn a_reorder_is_kept_on_gitlab() {
        a_reorder_is_kept(ForgeKind::GitLab);
    }

    #[test]
    fn an_answered_round_that_moved_has_a_way_on_on_github() {
        an_answered_round_that_moved_has_a_way_on(ForgeKind::GitHub);
    }

    #[test]
    fn an_answered_round_that_moved_has_a_way_on_on_gitlab() {
        an_answered_round_that_moved_has_a_way_on(ForgeKind::GitLab);
    }

    #[test]
    fn a_finished_review_is_not_prepared_again_on_github() {
        a_finished_review_is_not_prepared_again(ForgeKind::GitHub);
    }

    #[test]
    fn a_finished_review_is_not_prepared_again_on_gitlab() {
        a_finished_review_is_not_prepared_again(ForgeKind::GitLab);
    }

    #[test]
    fn a_pr_listed_since_makes_the_round_stale_on_github() {
        a_pr_listed_since_makes_the_round_stale(ForgeKind::GitHub);
    }

    #[test]
    fn a_pr_listed_since_makes_the_round_stale_on_gitlab() {
        a_pr_listed_since_makes_the_round_stale(ForgeKind::GitLab);
    }

    #[test]
    fn a_preparations_prs_stand_for_none_given_on_github() {
        a_preparations_prs_stand_for_none_given(ForgeKind::GitHub);
    }

    #[test]
    fn a_preparations_prs_stand_for_none_given_on_gitlab() {
        a_preparations_prs_stand_for_none_given(ForgeKind::GitLab);
    }

    #[test]
    fn the_context_is_in_each_brief_on_github() {
        the_context_is_in_each_brief(ForgeKind::GitHub);
    }

    #[test]
    fn the_context_is_in_each_brief_on_gitlab() {
        the_context_is_in_each_brief(ForgeKind::GitLab);
    }

    #[test]
    fn only_a_closed_pr_is_refused_on_github() {
        only_a_closed_pr_is_refused(ForgeKind::GitHub);
    }

    #[test]
    fn only_a_closed_pr_is_refused_on_gitlab() {
        only_a_closed_pr_is_refused(ForgeKind::GitLab);
    }

    #[test]
    fn the_prs_are_those_of_the_look_on_github() {
        the_prs_are_those_of_the_look(ForgeKind::GitHub);
    }

    #[test]
    fn the_prs_are_those_of_the_look_on_gitlab() {
        the_prs_are_those_of_the_look(ForgeKind::GitLab);
    }

    #[test]
    fn a_reorder_of_an_unbound_round_is_stale_on_github() {
        a_reorder_of_an_unbound_round_is_stale(ForgeKind::GitHub);
    }

    #[test]
    fn a_reorder_of_an_unbound_round_is_stale_on_gitlab() {
        a_reorder_of_an_unbound_round_is_stale(ForgeKind::GitLab);
    }

    #[test]
    fn an_unsorted_review_goes_on_to_its_sorting_on_github() {
        an_unsorted_review_goes_on_to_its_sorting(ForgeKind::GitHub);
    }

    #[test]
    fn an_unsorted_review_goes_on_to_its_sorting_on_gitlab() {
        an_unsorted_review_goes_on_to_its_sorting(ForgeKind::GitLab);
    }
}
