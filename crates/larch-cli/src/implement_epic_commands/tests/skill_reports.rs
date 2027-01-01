//! A skill step's reports and what it merged (#9205): `reports` gathers,
//! waits, answers and records relayed reports; `skill-record` reads each
//! PR's state from the forge under protocol 2 and takes the hand-back's word
//! under protocol 1; a checkpoint keeps the `### skill steps` tables. On both
//! fake forges.
#[cfg(test)]
mod skill_reports_tests {
    use super::super::{World, block_on, names};
    use crate::implement_epic_commands::{
        BriefArgs, ReportsArgs, StepOnlyArgs, checkpoint::checkpoint, reports::reports_with, steps,
    };
    use crate::launcher_support::unread_stays;
    use larch_core::implement_epic::{
        blocks::parse_comment,
        forge::{ChangeState, ForgeKind},
        reports::{NO_REPORT, SkillSteps},
        settings::Settings,
        skill_step,
        table::{FoundRow, MovedRow, StateTable, Step, StepKind, StepState, WaitingKind},
    };
    use std::{
        cell::Cell,
        fs,
        path::{Path, PathBuf},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    fn args(dir: &Path) -> ReportsArgs {
        ReportsArgs {
            step_dir: dir.to_path_buf(),
            wait: None,
            answered: None,
            relayed: None,
            file: None,
            project: None,
        }
    }

    /// Run `reports` on a clock that starts at 0 and moves only by its
    /// sleeps; `at_sleep` runs before each sleep with the time it starts.
    fn run(args: &ReportsArgs, at_sleep: &dyn Fn(u64)) -> Result<Vec<String>, String> {
        let settings = Settings::from_lookup(|_| None).expect("settings");
        let clock = Cell::new(0_u64);
        let mut sleep = |seconds: u64| {
            at_sleep(clock.get());
            clock.set(clock.get() + seconds);
        };
        reports_with(args, &settings, &|| clock.get(), &mut sleep).map(|outcome| outcome.lines)
    }

    fn gather(dir: &Path) -> Vec<String> {
        run(&args(dir), &|_| {}).expect("gather")
    }

    fn wait(dir: &Path, targets: &str, at_sleep: &dyn Fn(u64)) -> Vec<String> {
        run(
            &ReportsArgs {
                wait: Some(targets.to_owned()),
                ..args(dir)
            },
            at_sleep,
        )
        .expect("wait")
    }

    fn answered(dir: &Path, target: &str) -> Vec<String> {
        run(
            &ReportsArgs {
                answered: Some(target.to_owned()),
                ..args(dir)
            },
            &|_| {},
        )
        .expect("answered")
    }

    fn relayed(dir: &Path, target: &str, text: &str) -> Result<Vec<String>, String> {
        let file = dir.join("relayed.md");
        fs::write(&file, text).expect("relayed.md");
        run(
            &ReportsArgs {
                relayed: Some(target.to_owned()),
                file: Some(file),
                ..args(dir)
            },
            &|_| {},
        )
    }

    /// Write a report file whole under another name, then rename it.
    fn report(dir: &Path, name: &str, text: &str) {
        let reports = dir.join("reports");
        fs::create_dir_all(&reports).expect("reports");
        let staged = reports.join(format!("{name}.md.tmp"));
        fs::write(&staged, text).expect("staged");
        fs::rename(&staged, reports.join(format!("{name}.md"))).expect("rename");
    }

    fn read(path: PathBuf) -> String {
        fs::read_to_string(path).unwrap_or_default()
    }

    /// #9971: repeated polls add no copy of a report whose text names targets
    /// as headings: its own, one known, and one known only later.
    #[test]
    fn a_report_that_names_targets_as_headings_is_gathered_once() {
        let temp = tempfile::tempdir().expect("tmp");
        let dir = temp.path();
        report(
            dir,
            "a",
            "target: a\nA.\n## a\none\n## b\ntwo\n## c\nthree\n",
        );
        report(dir, "b", "target: b\nB.\n");
        assert_eq!(gather(dir), ["gathered\ta", "gathered\tb", "reported"]);
        assert_eq!(gather(dir), ["reported"]);
        report(dir, "c", "target: c\nC.\n");
        assert_eq!(gather(dir), ["gathered\tc", "reported"]);
        let kept = [read(dir.join("reports.md")), read(dir.join("reports.tsv"))];
        for _ in 0..3 {
            assert_eq!(gather(dir), ["reported"]);
        }
        assert_eq!(kept[0].matches("three").count(), 1, "{}", kept[0]);
        assert_eq!(kept[1].lines().count(), 4, "a header and three rows");
        assert_eq!(
            [read(dir.join("reports.md")), read(dir.join("reports.tsv"))],
            kept
        );
        let again = relayed(dir, "a", "A.\n## a\none\n## b\ntwo\n## c\nthree\n");
        assert_eq!(again.expect("relayed"), ["kept\ta"]);
    }

    #[test]
    fn reports_are_gathered_once_under_their_targets() {
        let temp = tempfile::tempdir().expect("tmp");
        let dir = temp.path();
        report(dir, "a", "target: a\nA done.\n## Summary\nfix: no\n");
        // A `/` target is named with each `/` as `%2F`, as the brief says.
        report(
            dir,
            "o%2Flib",
            "target: o/lib\nB done.\nfix: yes\nfollow-up: o/lib#9 flaky-test\n",
        );
        assert_eq!(gather(dir), ["gathered\ta", "gathered\to/lib", "reported"]);
        assert_eq!(
            read(dir.join("reports.md")),
            "## a\n\nA done.\n\\## Summary\nfix: no\n\n## o/lib\n\nB done.\nfix: yes\nfollow-up: o/lib#9 flaky-test\n"
        );
        // Only blank lines differ: nothing is added.
        report(
            dir,
            "a",
            "target: a\n\nA done.\n\n## Summary\n\nfix: no\n\n",
        );
        assert_eq!(gather(dir), ["reported"]);
        // A report added by hand is not added twice.
        let mut book = read(dir.join("reports.md"));
        book.push_str("\n## c\nC by hand.\n");
        fs::write(dir.join("reports.md"), &book).expect("by hand");
        report(dir, "c", "target: c\n\nC by hand.\n");
        // A file that is no report is said, and left alone.
        report(dir, "junk", "no target line\n");
        let lines = gather(dir);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].starts_with("skipped\t"), "{lines:?}");
        assert_eq!(lines[1], "reported");
        assert_eq!(
            read(dir.join("reports.tsv")),
            "target\treport\tfix\tfollow_ups\na\tgathered\tno\t-\no/lib\tgathered\tyes\to/lib#9=flaky-test\n"
        );
    }

    #[test]
    fn a_wait_prints_the_targets_still_waiting_then_reported() {
        let temp = tempfile::tempdir().expect("tmp");
        let dir = temp.path();
        report(dir, "a", "target: a\nA.\n");
        assert_eq!(wait(dir, "a,b", &|_| {}), ["gathered\ta", "waiting\tb"]);
        // b is written halfway through the next wait.
        let lines = wait(dir, "a,b", &|now| {
            if now == 75 {
                report(dir, "b", "target: b\nB.\n");
            }
        });
        assert_eq!(lines, ["gathered\tb", "reported"]);
        assert_eq!(read(dir.join("waits.log")), "waiting\tb\n");
        assert_eq!(wait(dir, "none", &|_| {}), ["reported"]);
        assert!(
            run(
                &ReportsArgs {
                    wait: Some("a b".to_owned()),
                    ..args(dir)
                },
                &|_| {}
            )
            .is_err()
        );
    }

    #[test]
    fn an_answered_report_is_moved_aside_and_the_next_one_waited_for() {
        let temp = tempfile::tempdir().expect("tmp");
        let dir = temp.path();
        report(dir, "a", "target: a\nShould I go on?\n");
        let aside = dir.join("reports/answered/a-1.md");
        assert_eq!(
            answered(dir, "a"),
            [
                "gathered\ta".to_owned(),
                format!("answered\ta\t{}", aside.display())
            ]
        );
        assert!(!dir.join("reports/a.md").exists());
        assert_eq!(read(aside), "target: a\nShould I go on?\n");
        assert_eq!(wait(dir, "a", &|_| {}), ["waiting\ta"]);
        report(dir, "a", "target: a\nDone.\n");
        assert_eq!(wait(dir, "a", &|_| {}), ["gathered\ta", "reported"]);
        assert_eq!(
            answered(dir, "a").last().map(String::as_str),
            Some(
                format!(
                    "answered\ta\t{}",
                    dir.join("reports/answered/a-2.md").display()
                )
                .as_str()
            )
        );
        assert_eq!(answered(dir, "x"), ["answered\tx\t-"]);
    }

    #[test]
    fn a_relayed_report_is_recorded_once() {
        let temp = tempfile::tempdir().expect("tmp");
        let dir = temp.path();
        assert_eq!(
            relayed(dir, "d", "Late report.\n"),
            Ok(vec!["recorded\td".to_owned()])
        );
        assert_eq!(
            read(dir.join("reports/relayed/d.md")),
            "target: d\nLate report.\n"
        );
        // It waits in reports/ already.
        assert_eq!(
            relayed(dir, "d", "\nLate report.\n\n"),
            Ok(vec!["kept\td".to_owned()])
        );
        assert_eq!(gather(dir), ["gathered\td", "reported"]);
        assert!(read(dir.join("reports.tsv")).contains("d\trelayed\t-\t-\n"));
        // Answered, it is seen in reports.md and reports/answered/.
        answered(dir, "d");
        assert_eq!(
            relayed(dir, "d", "Late report.\n"),
            Ok(vec!["kept\td".to_owned()])
        );
        report(dir, "e", "target: e\nE asks.\n");
        answered(dir, "e");
        fs::remove_file(dir.join("reports.md")).expect("forget the book");
        assert_eq!(
            relayed(dir, "e", "target: e\nE asks.\n"),
            Ok(vec!["kept\te".to_owned()])
        );
        // A new report is recorded; a file for another target or no text is refused.
        assert_eq!(
            relayed(dir, "d", "Second.\n"),
            Ok(vec!["recorded\td".to_owned()])
        );
        assert!(relayed(dir, "f", "target: g\nx\n").is_err());
        assert!(relayed(dir, "f", "\n\n").is_err());
        assert!(relayed(dir, "a b", "x\n").is_err());
        let path = dir.join("relayed.md");
        assert!(
            run(
                &ReportsArgs {
                    relayed: Some("f".to_owned()),
                    file: Some(path),
                    ..args(&dir.join("missing"))
                },
                &|_| {}
            )
            .is_err()
        );
    }

    /// The waits for an earlier report of a target don't count against its next one.
    #[test]
    fn an_answered_target_gets_all_its_waits_again() {
        let temp = tempfile::tempdir().expect("tmp");
        let dir = temp.path();
        for _ in 0..47 {
            wait(dir, "z,y", &|_| {});
        }
        report(dir, "z", "target: z\nWhich lane?\n");
        let answered = run(
            &ReportsArgs {
                answered: Some("z".to_owned()),
                ..args(dir)
            },
            &|_| {},
        );
        answered.expect("answered");
        let lines = wait(dir, "z,y", &|_| {});
        assert_eq!(lines, ["gathered\ty", "no-report\ty", "waiting\tz"]);
        // It reports after all: that stands in place of larch's record.
        for _ in 0..47 {
            wait(dir, "z", &|_| {});
        }
        assert!(read(dir.join("reports.md")).ends_with(&format!("## z\n\n{NO_REPORT}\n")));
        report(dir, "z", "target: z\nDone.\n");
        assert_eq!(wait(dir, "z", &|_| {}), ["gathered\tz", "reported"]);
    }

    /// A real report that is relayed by message takes the place of larch's record
    /// too, before it is there and after.
    #[test]
    fn a_late_relayed_report_is_kept() {
        let temp = tempfile::tempdir().expect("tmp");
        let dir = temp.path();
        let message = dir.join("message");
        fs::write(&message, "Done.\n").expect("message");
        let relay = |target: &str| {
            let relayed = ReportsArgs {
                relayed: Some(target.to_owned()),
                file: Some(message.clone()),
                ..args(dir)
            };
            run(&relayed, &|_| {}).expect("relayed")
        };
        for _ in 0..47 {
            wait(dir, "z,y", &|_| {});
        }
        // `y` is relayed between the last look of the last wait and its end.
        let settings = Settings::from_lookup(|_| None).expect("settings");
        let clock = Cell::new(0_u64);
        let now = || {
            if clock.get() >= settings.await_seconds {
                relay("y");
            }
            clock.get()
        };
        let last = ReportsArgs {
            wait: Some("z,y".to_owned()),
            ..args(dir)
        };
        let mut sleep = |seconds: u64| clock.set(clock.get() + seconds);
        let lines = reports_with(&last, &settings, &now, &mut sleep).expect("last wait");
        let ended = ["gathered\ty", "gathered\tz", "no-report\tz", "reported"];
        assert_eq!(lines.lines, ended);
        assert_eq!(relay("z"), ["recorded\tz"]);
        assert_eq!(wait(dir, "z,y", &|_| {}), ["gathered\tz", "reported"]);
        assert_eq!(relay("z"), ["kept\tz"]);
    }

    #[test]
    fn a_target_that_never_reports_is_stopped_after_48_waits() {
        let temp = tempfile::tempdir().expect("tmp");
        let dir = temp.path();
        report(dir, "a", "target: a\nA.\n");
        for _ in 0..47 {
            let lines = wait(dir, "a,z", &|_| {});
            assert_eq!(lines.last().map(String::as_str), Some("waiting\tz"));
        }
        // larch counts the waits and records the target that never reported.
        let ended = ["gathered\tz", "no-report\tz", "reported"];
        assert_eq!(wait(dir, "a,z", &|_| {}), ended);
        let waits = read(dir.join("waits.log"));
        assert_eq!(
            waits.lines().filter(|line| *line == "waiting\tz").count(),
            48
        );
        // An agent that comes later is told too.
        assert_eq!(wait(dir, "a,z", &|_| {}), ended[1..]);
        assert!(read(dir.join("reports.md")).ends_with(&format!("## z\n\n{NO_REPORT}\n")));
        assert!(read(dir.join("reports.tsv")).ends_with("z\tnone\t-\t-\n"));
        let handback = skill_step::parse_for(
            "step: k\nfinished: yes\nmerged: none\nwaiting: none\nstopped: z: no report\nissues: none\n",
            "k",
            2,
        )
        .expect("hand-back");
        assert_eq!(handback.stopped, ["z: no report"]);
    }

    /// A protocol-`protocol` run with a skill step `k` under way and a step
    /// `w` it blocks in the app project.
    fn skill_world(kind: ForgeKind, protocol: u8) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        world.forge.add_project(n.app);
        if protocol == 2 {
            world.run.write("protocol", "2\n").expect("protocol");
        }
        let mut skill = Step::new("k", StepKind::Skill, None);
        skill.state = StepState::Doing;
        skill.note = "skill: release".to_owned();
        let mut later = Step::new("w", StepKind::Issue, Some(&format!("{}#5", n.app)));
        later.blocked_by = vec!["k".to_owned()];
        world
            .run
            .save_table(&StateTable::new(vec![skill, later]))
            .expect("table");
        world
    }

    fn pr(kind: ForgeKind, app: bool, number: u32) -> String {
        let n = names(kind);
        format!("{}{}{number}", if app { n.app } else { n.lib }, n.change)
    }

    fn add_pr(world: &World, pr: &str, state: ChangeState) {
        world.forge.add_change(pr, "release", "abc");
        world
            .forge
            .state()
            .changes
            .get_mut(pr)
            .expect("change")
            .state = state;
    }

    fn skill_record(world: &World, handback: &str) -> Result<Vec<String>, String> {
        let dir = world.run.step_dir("k").expect("dir");
        fs::write(dir.join("handback.md"), handback).expect("handback");
        steps::skill_record(&StepOnlyArgs {
            run: world.run.dir.clone(),
            step: "k".to_owned(),
        })
        .map(|outcome| outcome.lines)
    }

    fn handback(merged: &str, waiting: &str, extra: &str) -> String {
        format!(
            "step: k\nfinished: yes\nmerged: {merged}\nwaiting: {waiting}\nstopped: none\nissues: none\n{extra}"
        )
    }

    #[test]
    fn skill_record_reads_each_prs_state_from_the_forge() {
        for kind in KINDS {
            // The hand-back calls the app PR merged; the forge has it open.
            let world = skill_world(kind, 2);
            let (app, lib) = (pr(kind, true, 40), pr(kind, false, 41));
            add_pr(&world, &app, ChangeState::Open);
            add_pr(&world, &lib, ChangeState::Merged);
            let lines = skill_record(
                &world,
                &handback(&format!("{app},{lib}"), "none", "targets: 2\n"),
            )
            .expect("record");
            assert_eq!(
                lines,
                [
                    format!("mr {app} open https://forge.test/{app}"),
                    format!("mr {lib} merged https://forge.test/{lib}"),
                    "next wait".to_owned()
                ],
                "{kind:?}"
            );
            let table = world.run.table().expect("table");
            let k = table.get("k").expect("k");
            assert_eq!(k.mr, [app.clone(), lib.clone()]);
            assert_eq!(k.head, ["open", "merged"]);
            assert_eq!(k.state, StepState::Doing);
            let rows = world.run.waiting().expect("waiting");
            assert_eq!(rows.len(), 1, "{rows:?}");
            assert_eq!(
                (rows[0].kind, rows[0].reference.as_str()),
                (WaitingKind::Approval, app.as_str())
            );
            assert_eq!(rows[0].holds, ["k", "w"]);

            // Every PR merged or closed: close.
            let world = skill_world(kind, 2);
            add_pr(&world, &app, ChangeState::Merged);
            add_pr(&world, &lib, ChangeState::Closed);
            let lines = skill_record(&world, &handback(&app, &lib, "")).expect("record");
            assert_eq!(lines.last().map(String::as_str), Some("next close"));
            assert_eq!(
                world.run.table().expect("table").get("k").expect("k").head,
                ["merged", "closed"]
            );

            // A PR that cannot be read is `-` and waits.
            let world = skill_world(kind, 2);
            add_pr(&world, &app, ChangeState::Merged);
            let lines = skill_record(&world, &handback(&app, &lib, "")).expect("record");
            assert!(lines[1].starts_with(&format!("mr {lib} - ")), "{lines:?}");
            assert_eq!(lines[2], "next wait");
            assert_eq!(
                world.run.table().expect("table").get("k").expect("k").head,
                ["merged", "-"]
            );

            // A malformed optional field is refused, writing nothing.
            let world = skill_world(kind, 2);
            assert!(
                skill_record(&world, &handback("none", "none", "follow-ups: o/r#1\n")).is_err()
            );
            assert!(!world.run.dir.join("steps/k/handbacks.tsv").exists());
        }
    }

    /// #9945: neither ledger, nor the book, is replaced by its newest entry
    /// when it can't be read, and nothing of the hand-back is recorded.
    #[test]
    fn a_ledger_that_cannot_be_read_is_not_replaced() {
        let world = skill_world(ForgeKind::GitHub, 2);
        let app = pr(ForgeKind::GitHub, true, 40);
        add_pr(&world, &app, ChangeState::Merged);
        let dir = world.run.step_dir("k").expect("dir");
        let project = names(ForgeKind::GitHub).app;
        report(&dir, "app", &format!("target: {project}\nDone.\n"));
        gather(&dir);
        report(&dir, "app", &format!("target: {project}\nDone again.\n"));
        for name in ["reports.md", "reports.tsv"] {
            for refused in unread_stays(&dir.join(name), || run(&args(&dir), &|_| {})) {
                assert!(refused.expect_err("refused").contains(name));
            }
        }

        let text = handback(&app, "none", "");
        skill_record(&world, &text).expect("first");
        let state = || fs::read_to_string(world.run.dir.join("state.tsv")).expect("state");
        world.run.write("finished", "").expect("finished");
        let before = state();
        for refused in unread_stays(&dir.join("handbacks.tsv"), || skill_record(&world, &text)) {
            assert!(refused.expect_err("refused").contains("handbacks.tsv"));
        }
        assert_eq!(state(), before);
        assert_eq!(world.run.read("finished"), "", "nothing was recorded");

        // Nor a relayed report, by the next one of its target.
        let relayed = dir.join("reports/relayed");
        fs::create_dir_all(&relayed).expect("dir");
        let other = names(ForgeKind::GitHub).lib;
        let given = dir.join("given.md");
        fs::write(&given, "By hand.\n").expect("report");
        let mut relay = args(&dir);
        (relay.relayed, relay.file) = (Some(other.to_owned()), Some(given));
        run(&relay, &|_| {}).expect("relayed");
        let kept = fs::read_dir(&relayed).expect("dir").next().expect("one");
        let kept = kept.expect("entry").path();
        for refused in unread_stays(&kept, || run(&relay, &|_| {})) {
            let why = refused.expect_err("refused");
            assert!(why.contains(&kept.display().to_string()), "{why}");
        }
    }

    /// #9945: the state and the lists of the run are what each save writes
    /// back: one that can't be read refuses the save, and the epic.
    #[test]
    fn no_table_of_the_run_is_replaced_unread() {
        let kind = ForgeKind::GitHub;
        let world = skill_world(kind, 2);
        let app = pr(kind, true, 40);
        add_pr(&world, &app, ChangeState::Merged);
        let run = &world.run;
        for list in ["started", "finished", "running"] {
            run.write(list, "other\nk\n").expect("list");
        }
        let rows = [FoundRow {
            issue: format!("{}#8", names(kind).app),
            found_in: "k".to_owned(),
            against: None,
            filed: None,
            child_limit: false,
        }];
        run.save_found(&rows).expect("found");
        let moved = [MovedRow {
            issue: format!("{}#9", names(kind).app),
            to: None,
            repairs: None,
        }];
        run.save_moved(&moved).expect("moved");
        let text = handback(&app, "none", "");
        let all = || {
            ["state.tsv", "started", "finished", "running"]
                .map(|name| fs::read(run.dir.join(name)).expect("a table"))
        };
        let before = all();
        for name in ["state.tsv", "moved.tsv", "started", "finished", "running"] {
            for refused in unread_stays(&run.dir.join(name), || skill_record(&world, &text)) {
                let why = refused.expect_err("refused");
                assert!(why.contains(name), "{name}: {why}");
            }
            assert_eq!(all(), before, "{name}");
        }
        let epic = names(kind).epic;
        let body = || world.forge.state().issues[epic].body.clone();
        let published = body();
        for name in ["state.tsv", "found.tsv", "moved.tsv"] {
            let checkpoint = || block_on(checkpoint(world.dyn_forge(), run, None, false, false));
            for refused in unread_stays(&run.dir.join(name), checkpoint) {
                let why = refused.expect_err("refused");
                assert!(why.contains(name), "{name}: {why}");
            }
            assert_eq!(body(), published, "{name}");
        }
        skill_record(&world, &text).expect("recorded");
        let lists = run.lists().expect("lists");
        assert_eq!(lists.running, ["other"], "k alone left it");
    }

    #[test]
    fn a_checkpoint_keeps_the_skill_steps_tables() {
        for kind in KINDS {
            let world = skill_world(kind, 2);
            let app = pr(kind, true, 40);
            add_pr(&world, &app, ChangeState::Merged);
            let dir = world.run.step_dir("k").expect("dir");
            fs::write(dir.join("brief-skill.md"), "brief").expect("brief");
            skill_record(&world, "step: k\nfinished: no\nwaiting for: lane 2\n").expect("first");
            fs::write(dir.join("brief-skill-2.md"), "brief").expect("brief");
            report(
                &dir,
                "app",
                &format!(
                    "target: {0}\nDone.\n## {0}\nMore.\nfix: yes\n",
                    names(kind).app
                ),
            );
            // #9971: polled again, it is still one row.
            for _ in 0..3 {
                gather(&dir);
            }
            let follow_up = format!("follow-ups: {}#7=release-note\n", names(kind).app);
            skill_record(&world, &handback(&app, "none", &follow_up)).expect("second");
            block_on(checkpoint(
                world.dyn_forge(),
                &world.run,
                None,
                false,
                false,
            ))
            .expect("checkpoint");
            let epic = world.run.epic();
            let timeline = world.forge.state().issues[&epic]
                .comments
                .iter()
                .find_map(|comment| parse_comment("timeline", &comment.body))
                .map(|(_, _, text)| text)
                .expect("timeline comment");
            let tables = SkillSteps::parse(&timeline)
                .expect("readable")
                .expect("a section");
            let app_project = names(kind).app;
            assert_eq!(
                tables,
                SkillSteps {
                    handbacks: vec![
                        ["k", "k skill", "no", "-", "-", "-", "-", "-", "lane 2", "-"]
                            .map(str::to_owned)
                            .to_vec(),
                        vec![
                            "k".to_owned(),
                            "k skill 2".to_owned(),
                            "yes".to_owned(),
                            "-".to_owned(),
                            app,
                            "none".to_owned(),
                            "none".to_owned(),
                            "none".to_owned(),
                            "-".to_owned(),
                            format!("{app_project}#7=release-note"),
                        ],
                    ],
                    reports: vec![vec![
                        "k".to_owned(),
                        app_project.to_owned(),
                        "gathered".to_owned(),
                        "yes".to_owned(),
                        "-".to_owned(),
                    ]],
                },
                "{kind:?}"
            );
            // A fresh scratch directory reads the same tables from the forge.
            let fresh = World::new(kind, names(kind).epic);
            let comments = world.forge.state().issues[&epic].comments.clone();
            fresh
                .forge
                .add_issue(names(kind).epic, "[EPIC] Ship it", "Plan.\n");
            fresh
                .forge
                .state()
                .issues
                .get_mut(names(kind).epic)
                .expect("epic")
                .comments = comments;
            let again = fresh.forge.state().issues[&epic]
                .comments
                .iter()
                .find_map(|comment| parse_comment("timeline", &comment.body))
                .map(|(_, _, text)| text)
                .expect("timeline comment");
            assert_eq!(SkillSteps::parse(&again), Ok(Some(tables)));
        }
    }

    /// #9558: only protocol 3 keeps where a project stood.
    #[test]
    fn protocol_two_records_no_projects_start() {
        let world = skill_world(ForgeKind::GitHub, 2);
        let args = ReportsArgs {
            project: Some("o/lib".to_owned()),
            ..args(&world.run.step_dir("k").expect("directory"))
        };
        let why = run(&args, &|_| {}).expect_err("refused");
        assert!(why.contains("--project is protocol 3's"), "{why}");
    }

    #[test]
    fn the_shipped_protocol_two_brief_fills_for_each_agent() {
        // Not below /tmp: CI's test directories are /tmp/larch-test-runs-<uid>.
        const ROOT: &str = "/plugins/larch";
        let world = skill_world(ForgeKind::GitHub, 2);
        let template = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../skills/implement-epic/references/v2/skill-step.md");
        for (number, description) in [(None, "k skill"), (Some(2), "k skill 2")] {
            let outcome = steps::brief_at(
                &BriefArgs {
                    run: world.run.dir.clone(),
                    step: "k".to_owned(),
                    work: None,
                    role: "skill".to_owned(),
                    template: template.clone(),
                    why: None,
                    number,
                    context_file: None,
                    findings_file: None,
                    values: Vec::new(),
                    size: None,
                    reviewer: None,
                },
                Some(ROOT),
            )
            .expect("brief");
            assert_eq!(outcome.lines[1], format!("description {description}"));
            let path = outcome.lines[0].strip_prefix("brief ").expect("path");
            let brief = read(PathBuf::from(path));
            assert_eq!(brief.matches(ROOT).count(), 1, "{brief}");
            let step_dir = world.run.dir.join("steps/k").display().to_string();
            assert_eq!(brief.matches(&step_dir).count(), 1, "{brief}");
            let brief = super::super::expanded(&brief);
            assert!(
                brief.contains(&format!("You are {description}.")),
                "{brief}"
            );
            assert!(
                brief.contains("\"/plugins/larch/scripts/larch.sh\" implement-epic reports"),
                "{brief}"
            );
            assert!(
                brief.contains("`<name>` with each `/` written `%2F`"),
                "{brief}"
            );
            assert!(
                brief.contains("If you are ended early, hand back `finished: no`"),
                "{brief}"
            );
            assert!(!brief.contains("{{"), "{brief}");
        }
    }
}
