//! What `next` says about a red default branch.
#[cfg(test)]
mod red_main_tests {
    use super::super::{World, names};
    use crate::implement_epic_commands::{
        Outcome,
        bindings::{TEST_NEWEST_PROTOCOL, set_test_var},
        deciding_alone,
        red_main::{
            IsGreen, IsOpen, LEFT, before_steps, forget_try, next_waits, note_try, tries_of,
        },
    };
    use larch_core::{
        implement_epic::{
            forge::ForgeKind,
            table::{StateTable, Step, StepKind},
        },
        red_main::{
            claim::{Claim, Incident, Seen},
            enter::{Entered, Entry},
        },
    };
    use std::{
        cell::{Cell, RefCell},
        collections::BTreeMap,
        fs,
        os::unix::fs::PermissionsExt as _,
    };

    /// What the forge says when it refuses a claim.
    const REASON: &str = "declined by a hook";

    /// The lines of `next`, and the projects it asked about, when `answer` is
    /// what each of them says.
    fn next(world: &World, answer: &Result<Entry, String>) -> (Vec<String>, Vec<String>) {
        let asked = RefCell::new(Vec::new());
        let enter = |project: &str| {
            asked.borrow_mut().push(project.to_owned());
            answer.clone().map(|entry| Entered {
                entry,
                run: Some(7),
                commit: None,
                red_commits: Vec::new(),
                reds: Vec::new(),
                unread: None,
                claim: None,
                problem: (entry == Entry::Refused).then(|| REASON.to_owned()),
            })
        };
        let lines = vec!["start a issue".to_owned(), "acted".to_owned()];
        let next = before_steps(
            &world.run,
            Outcome::ok(lines),
            Ok(()),
            &enter,
            (&|_, _| Ok(true), &|_| panic!("no look")),
        )
        .expect("lines");
        (next.lines, asked.into_inner())
    }

    fn world(kind: ForgeKind) -> World {
        let world = World::new(kind, names(kind).epic);
        let steps = ["x/one#1", "x/two#2", "X/One#3"]
            .into_iter()
            .zip(["a", "b", "c"]);
        let steps = steps.map(|(issue, name)| Step::new(name, StepKind::Issue, Some(issue)));
        let table = StateTable::new(steps.collect());
        world.run.save_table(&table).expect("table");
        world
    }

    #[test]
    fn a_red_main_comes_before_the_steps_once_for_each_project() {
        let world = world(ForgeKind::GitHub);
        let own = ["start a issue", "acted"];
        for entry in [Entry::Mine, Entry::Claimed, Entry::Retrying, Entry::Refused] {
            let (lines, asked) = next(&world, &Ok(entry));
            assert_eq!(asked, ["X/One", "x/two"]);
            let red = asked
                .iter()
                .map(|one| format!("red-main {one} {} -", entry.as_str()));
            let want: Vec<_> = red.chain(own.map(str::to_owned)).collect();
            assert_eq!(lines, want);
        }
        for answer in [
            Ok(Entry::Green),
            Ok(Entry::Verifying),
            Err("down".to_owned()),
        ] {
            assert_eq!(next(&world, &answer).0, own);
        }
    }

    #[test]
    fn a_run_that_winds_down_asks_nothing() {
        let world = world(ForgeKind::GitHub);
        world.run.write("draining", "").expect("a file");
        assert_eq!(next(&world, &Ok(Entry::Mine)).1, [""; 0]);
    }

    #[test]
    fn gitlab_is_asked_and_one_that_takes_no_claim_is_said_once() {
        let world = world(ForgeKind::GitLab);
        let (lines, asked) = next(&world, &Ok(Entry::Mine));
        assert_eq!(asked, ["X/One", "x/two"]);
        assert_eq!(lines[0], "red-main X/One mine -");
        // It holds nothing, and isn't asked about again.
        let own = ["start a issue", "acted"];
        assert_eq!(next(&world, &Ok(Entry::Refused)).0, own);
        assert_eq!(next(&world, &Ok(Entry::Mine)).1, [""; 0]);
    }

    /// The `session` command's agent reads no standard error, so each answer is a line
    /// or an entry of the run's.
    #[test]
    fn protocol_three_is_told_all_of_it() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let world = world(kind);
            let mut table = world.run.table().expect("table");
            table.protocol = 3;
            set_test_var(TEST_NEWEST_PROTOCOL, "3");
            world.run.write("protocol", "3\n").expect("protocol");
            world.run.save_table(&table).expect("table");
            let own = ["start a issue", "acted"];
            let private = |name: &str| {
                let kept = fs::metadata(world.run.dir.join(name)).expect("the file");
                assert_eq!(kept.permissions().mode() & 0o777, 0o600, "{name}");
            };
            // What can't be read is said once for a project, and its rest counts. A
            // start that was cut short had only the reason written.
            world
                .run
                .write("red-main-unread", "X/One before\n")
                .expect("a file");
            for _ in 0..2 {
                let enter = |_: &str| {
                    Ok(Entered {
                        entry: Entry::Green,
                        run: Some(7),
                        commit: None,
                        red_commits: Vec::new(),
                        reds: Vec::new(),
                        unread: Some(REASON.to_owned()),
                        claim: None,
                        problem: None,
                    })
                };
                let lines = Outcome::ok(own.map(str::to_owned).to_vec());
                let next = before_steps(
                    &world.run,
                    lines,
                    Ok(()),
                    &enter,
                    (&|_, _| panic!("no issue"), &|_| panic!("no look")),
                )
                .expect("lines");
                assert_eq!(next.lines, own);
            }
            let told = world.run.read("anomalies.md");
            assert_eq!(told.matches("nobody knows whether it is red").count(), 2);
            assert!(!told.contains(REASON), "{told}");
            private("red-main-unread");
            let why = format!("X/One before\nx/two {REASON}\n");
            assert_eq!(world.run.read("red-main-unread"), why);
            let lines = next(&world, &Err("it is\ndown".to_owned())).0;
            assert_eq!(lines[0], "red-main X/One unknown it is down");
            assert_eq!(lines.len(), 4);
            // Said in one entry for each project, and not asked about again.
            assert_eq!(next(&world, &Ok(Entry::Refused)).0, own);
            let told = world.run.read("anomalies.md");
            // A checkpoint publishes these.
            assert!(!told.contains(REASON), "{told}");
            let why = format!("X/One {REASON}\nx/two {REASON}\n");
            assert_eq!(world.run.read("red-main-refused"), why);
            private("red-main-refused");
            assert_eq!(told.matches("no session can claim its repair").count(), 2);
            assert_eq!(next(&world, &Ok(Entry::Mine)).1, [""; 0]);

            let enter = |_: &str| panic!("nobody may ask");
            let lines = Outcome::ok(own.map(str::to_owned).to_vec());
            let unknown = Err("no process".to_owned());
            let next = before_steps(
                &world.run,
                lines,
                unknown,
                &enter,
                (&|_, _| panic!("no issue"), &|_| panic!("no look")),
            )
            .expect("lines");
            assert_eq!(next.lines[0], "red-main unasked no process");
            assert_eq!(next.lines[1..], own);
        }
    }

    #[test]
    fn a_project_whose_repair_was_given_up_is_left_and_no_other() {
        let world = world(ForgeKind::GitHub);
        world.run.write("red-main-left", "x/one\n").expect("left");
        assert_eq!(next(&world, &Ok(Entry::Mine)).1, ["x/two"]);
    }

    /// The pause after two failed repairs goes on in the loop's next session, and a failure
    /// that nobody has tried to repair yet doesn't wait for it.
    #[test]
    fn a_pause_is_of_one_failure_and_of_the_whole_loop() {
        let root = tempfile::tempdir().expect("a loop");
        let of_loop = || {
            let world = world(ForgeKind::GitHub);
            let own = format!("loop\t{}\n", root.path().display());
            world.run.write("run.tsv", &own).expect("run.tsv");
            world
        };
        let first = of_loop();
        let waits = |world: &World, issues: &str, now: i64| {
            let why = next_waits(&world.run, "x/one", issues, now).expect("read");
            why.is_some()
        };
        for number in [1, 2] {
            assert!(!waits(&first, "90", 1_000));
            note_try(&first.run, ("x/one", "90"), number).expect("a try");
        }
        assert!(waits(&first, "90", 1_000));
        let later = of_loop();
        assert!(waits(&later, "90", 1_001));
        // Another failure came beside it, then alone.
        assert!(!waits(&later, "90,91", 1_002));
        assert!(!waits(&later, "91", 1_003));
        assert!(!waits(&later, "90", 1_000 + 86_400));
    }

    /// A later session's end names what an earlier one left.
    #[test]
    fn what_an_earlier_session_left_is_told_at_the_end() {
        let root = tempfile::tempdir().expect("a loop");
        let of_loop = || {
            let world = world(ForgeKind::GitHub);
            let own = format!("loop\t{}\n", root.path().display());
            world.run.write("run.tsv", &own).expect("run.tsv");
            world
        };
        let (first, later) = (of_loop(), of_loop());
        first.run.write(LEFT, "x/one\n").expect("left");
        for world in [&first, &later] {
            let told = deciding_alone::told(&world.run).expect("told");
            let of = "given up the red default branch of x/one";
            assert!(told.iter().any(|line| line == of), "{told:?}");
        }
    }

    /// An emergency issue that can't be written is told of once, and the repair goes on.
    #[test]
    fn an_unwritten_issue_is_told_of_and_stops_no_repair() {
        let world = world(ForgeKind::GitHub);
        let run = &world.run;
        let mut table = run.table().expect("table");
        table.protocol = 3;
        set_test_var(TEST_NEWEST_PROTOCOL, "3");
        run.write("protocol", "3\n").expect("protocol");
        run.save_table(&table).expect("table");
        let enter = |_: &str| {
            let mut own = Entered::new(Entry::Mine, None, None);
            own.problem = Some(REASON.to_owned());
            Ok(own)
        };
        for _ in 0..2 {
            let looks: (IsOpen<'_>, IsGreen<'_>) = (&|_, _| Ok(true), &|_| Ok(false));
            let next = before_steps(run, Outcome::ok(Vec::new()), Ok(()), &enter, looks);
            assert_eq!(next.expect("lines").lines[0], "red-main X/One mine -");
        }
        let told = run.read("anomalies.md");
        assert_eq!(
            told.matches("the emergency issue of X/One").count(),
            1,
            "{told}"
        );
        assert!(!told.contains(REASON));
        assert!(run.read("red-main-issues-unwritten").contains(REASON));
    }

    /// What one session gave up, the loop's next ones leave alone.
    #[test]
    fn what_was_given_up_stays_so_in_the_later_sessions_of_the_loop() {
        let root = tempfile::tempdir().expect("a loop");
        let of_loop = || {
            let world = world(ForgeKind::GitHub);
            let own = format!("loop\t{}\n", root.path().display());
            world.run.write("run.tsv", &own).expect("run.tsv");
            world
        };
        let first = of_loop();
        first.run.write("red-main-left", "x/one\n").expect("left");
        assert_eq!(next(&first, &Ok(Entry::Mine)).1, ["x/two"]);
        let later = of_loop();
        assert_eq!(next(&later, &Ok(Entry::Mine)).1, ["x/two"]);
        later.run.write("red-main-left", "x/two\n").expect("left");
        assert_eq!(next(&later, &Ok(Entry::Mine)).1, [""; 0]);
    }

    /// A try ends with its issues, and none of it counts any longer. What was given
    /// up is then looked at again, once for each issue.
    #[test]
    fn a_closed_issue_ends_the_tries_of_it_once() {
        let world = world(ForgeKind::GitHub);
        let run = &world.run;
        let mut table = run.table().expect("table");
        table.protocol = 3;
        set_test_var(TEST_NEWEST_PROTOCOL, "3");
        run.write("protocol", "3\n").expect("protocol");
        run.save_table(&table).expect("table");
        let open = RefCell::new(vec![90, 91]);
        let look = |is_read: bool| {
            let asked = RefCell::new(Vec::new());
            let enter = |project: &str| {
                asked.borrow_mut().push(project.to_owned());
                Err("no answer".to_owned())
            };
            let is_open = |project: &str, issue: u64| {
                assert_eq!(project, "X/One");
                let open = open.borrow().contains(&issue);
                is_read.then_some(open).ok_or_else(|| "unread".to_owned())
            };
            let own = Outcome::ok(Vec::new());
            before_steps(run, own, Ok(()), &enter, (&is_open, &|_| Ok(false))).expect("lines");
            asked.into_inner()
        };
        run.write("red-main-left", "x/one\n").expect("left");
        for (number, issues) in [(1, "90"), (2, "90,91")] {
            note_try(run, ("X/One", issues), number).expect("a try");
        }
        assert_eq!(look(true), ["x/two"]);
        open.borrow_mut().retain(|issue| *issue != 90);
        assert_eq!(look(false), ["x/two"]);
        // The second try is still one of the other issue.
        assert_eq!(look(true), ["X/One", "x/two"]);
        assert_eq!(tries_of(run, "x/one"), Ok(1));
        open.borrow_mut().clear();
        for number in [3, 4] {
            note_try(run, ("x/one", "90"), number).expect("a try");
        }
        run.write("red-main-left", "x/one\n").expect("left");
        assert_eq!(look(true), ["x/two"]);
        assert_eq!(tries_of(run, "x/one"), Ok(2));
        // The run was told why once, apart from what is unread of a branch.
        let why = fs::read_to_string(run.dir.join("red-main-issues-unread"));
        assert!(why.expect("why").ends_with(" unread\n"));
        // Noted twice it is one try, and never given none.
        note_try(run, ("x/one", "90"), 4).expect("again");
        assert_eq!(tries_of(run, "x/one"), Ok(2));
        forget_try(run, 4).expect("withdrawn");
        assert_eq!(tries_of(run, "x/one"), Ok(1));
        // The last one was proven: larch had no open issue to close.
        run.write("red-main-left", "").expect("left");
        next(&world, &Ok(Entry::Green));
        assert_eq!(tries_of(run, "x/one"), Ok(0));
    }

    /// At the limit a green branch ends all tries, once in a loop: a failure may come
    /// and go. Given up, the branch is looked at without a claim.
    #[test]
    fn a_green_branch_ends_the_tries_once() {
        for (issues, is_left) in [("-", false), ("-", true), ("90", true)] {
            let world = world(ForgeKind::GitHub);
            let run = &world.run;
            let note = |number| note_try(run, ("x/one", issues), number).expect("a try");
            let green = Cell::new(false);
            let look = || {
                let asked = RefCell::new(Vec::new());
                let enter = |project: &str| {
                    asked.borrow_mut().push(project.to_owned());
                    Err("no answer".to_owned())
                };
                let looks: (IsOpen<'_>, IsGreen<'_>) =
                    (&|_, _| Err("gone".to_owned()), &|_| Ok(green.get()));
                let own = Outcome::ok(Vec::new());
                before_steps(run, own, Ok(()), &enter, looks).expect("lines");
                asked.into_inner()
            };
            note(1);
            next(&world, &Ok(Entry::Green));
            assert_eq!(tries_of(run, "x/one"), Ok(1));
            note(2);
            if is_left {
                run.write("red-main-left", "x/one\n").expect("left");
                assert_eq!(look(), ["x/two"]);
                green.set(true);
                assert_eq!(look(), ["X/One", "x/two"]);
            } else {
                next(&world, &Ok(Entry::Green));
            }
            assert_eq!(tries_of(run, "x/one"), Ok(0));
            note(3);
            note(4);
            run.write("red-main-left", "x/one\n").expect("left");
            assert_eq!(look(), ["x/two"]);
            assert_eq!(tries_of(run, "x/one"), Ok(2));
        }
    }

    /// A try learns the issue that its agent filed, and a closed one ends it also
    /// below the limit.
    #[test]
    fn a_try_without_an_issue_gets_the_one_of_the_claim() {
        let world = world(ForgeKind::GitHub);
        let run = &world.run;
        note_try(run, ("x/one", "-"), 1).expect("a try");
        for (is_open, left) in [(true, 1), (false, 0)] {
            let enter = |_: &str| {
                let seen = Seen { run: 7, attempt: 1 };
                let incident = Incident {
                    id: "one".to_owned(),
                    issue: Some(90),
                    failures: Vec::new(),
                    seen,
                    first_red: String::new(),
                    last_green: None,
                    began: 7,
                    in_repair: false,
                    merge_commits: Vec::new(),
                    workflows: BTreeMap::new(),
                };
                let mut claim = Claim::default();
                claim.incidents.push(incident);
                Ok(Entered {
                    entry: Entry::Mine,
                    run: Some(7),
                    commit: None,
                    red_commits: Vec::new(),
                    reds: Vec::new(),
                    unread: None,
                    claim: Some(claim),
                    problem: None,
                })
            };
            let looks: (IsOpen<'_>, IsGreen<'_>) =
                (&|_, issue| Ok(is_open && issue == 90), &|_| {
                    panic!("no look")
                });
            let own = Outcome::ok(Vec::new());
            before_steps(run, own, Ok(()), &enter, looks).expect("lines");
            assert_eq!(tries_of(run, "x/one"), Ok(left));
        }
    }

    /// Nothing is claimed by a count that nobody knows.
    #[test]
    fn a_damaged_list_of_the_tries_is_an_error() {
        let world = world(ForgeKind::GitHub);
        for line in ["x/one 90", "x/one 90 a/1 fail", "x/one 90, a/1 failed"] {
            fs::write(world.run.dir.join("red-main-tries"), line).expect("tries");
            let enter = |_: &str| panic!("asked");
            let own = Outcome::ok(Vec::new());
            let looks: (IsOpen<'_>, IsGreen<'_>) = (&|_, _| panic!("asked"), &|_| panic!("asked"));
            let refused = before_steps(&world.run, own, Ok(()), &enter, looks);
            assert!(refused.is_err_and(|why| why.contains(line)), "{line}");
        }
    }
}
