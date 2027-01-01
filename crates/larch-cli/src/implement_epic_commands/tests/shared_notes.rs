//! Notes that several steps share (#10051), through the verbs, the checkpoint
//! and the next session, on both fake forges: every step's whole note stays, a
//! note that can't be made whole holds its steps alone, and new steps that the
//! description has no room for are refused before anything is filed.
#[cfg(test)]
mod shared_notes_tests {
    use super::super::{
        FakeWorkspace, World, block_on, lines, names,
        overflow_parts::overflow_parts_tests::{
            body, body_line, calls, checkpoint, comments, draft, padded, short_title, start,
            started, world,
        },
    };
    use crate::audit_epic_run_commands::audited::audited;
    use crate::implement_epic_commands::{
        AddArgs, FoundArgs, SharedNoteArgs, SplitArgs, StepOnlyArgs,
        attempts::{record_landing, record_reformat, reformat_check, reformat_do},
        scripted::run_chore,
        shared_note, splitting, steps,
    };
    use larch_core::implement_epic::{
        forge::ForgeKind,
        table::{StateTable, Step, StepKind, StepState},
    };
    use std::fs;

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const RULES: &str = "Every implementer, fixer and reviewer reads both rule files of the repository in full before writing or judging code.";
    const SPLIT: &str = "Over the plan's size.\n\n## 1. One\nneeds: -\n- it parses\n\n## 2. Two\nneeds: 1\n- it files\n";
    const PART: &str = "Part 2 of #2, split at its start (over the plan's size: 900 lines against 400 changed lines)\n\nIt changes one thing.\n";

    fn table(kind: ForgeKind, notes: &[String]) -> StateTable {
        let steps = notes.iter().enumerate().map(|(index, note)| {
            let issue = format!("{}#{}", names(kind).app, index + 2);
            let mut step = Step::new(&format!("s{}", index + 1), StepKind::Issue, Some(&issue));
            step.note.clone_from(note);
            step
        });
        let mut table = StateTable::new(steps.collect());
        table.protocol = 2;
        table
    }

    fn notes(table: &StateTable) -> Vec<String> {
        table.steps.iter().map(|step| step.note.clone()).collect()
    }

    fn args(world: &World) -> SharedNoteArgs {
        SharedNoteArgs {
            run: world.run.dir.clone(),
            ..SharedNoteArgs::default()
        }
    }

    fn store(world: &World, name: &str, text: &str, open: bool) -> Vec<String> {
        let file = world.scratch().join("shared.md");
        fs::write(&file, text).expect("text");
        let mut args = args(world);
        args.name = Some(name.to_owned());
        args.file = Some(file);
        args.open = open;
        lines(shared_note::shared_note(&args))
    }

    fn gather(world: &World) -> Vec<String> {
        let mut args = args(world);
        args.gather = true;
        lines(shared_note::shared_note(&args))
    }

    fn add(world: &World, step: &str, note: &str) -> Result<Vec<String>, String> {
        steps::add(&AddArgs {
            run: world.run.dir.clone(),
            step: step.to_owned(),
            kind: "issue".to_owned(),
            issue: None,
            blocked_by: None,
            merge_after: None,
            note: Some(note.to_owned()),
            first: false,
        })
        .map(|outcome| lines(Ok(outcome)))
    }

    /// The notes that the session after this one reads from the epic.
    fn next_session(world: &World, scratch: &str) -> StateTable {
        let printed = start(world, scratch, 2).expect("start-run");
        started(&printed).table().expect("table")
    }

    /// Acceptance 4: whole notes are read as before; once moved they shrink
    /// the description, and the next session has every note to the byte.
    #[test]
    fn moved_notes_reach_the_next_session_whole() {
        for kind in KINDS {
            let own: Vec<String> = (1..=30)
                .map(|index| format!("own {index} ; {}", RULES.repeat(4)))
                .collect();
            let world = world(kind, "Plan.\n", &table(kind, &own), &short_title);
            let (before, _) = body_line(&checkpoint(&world).expect("checkpoint"));
            assert_eq!(notes(&next_session(&world, "old-form")), own, "{kind:?}");

            let printed = gather(&world);
            assert!(printed[0].starts_with("gathered common-1 "), "{printed:?}");
            let (after, _) = body_line(&checkpoint(&world).expect("checkpoint"));
            assert!(
                after + 29 * RULES.len() * 4 < before + 1_000,
                "{before} {after}"
            );
            let read = next_session(&world, "new-form");
            assert_eq!(notes(&read), own, "{kind:?}");
            assert_eq!(read, world.run.table().expect("table"));
        }
    }

    /// Acceptance 5: an edit is a plan change that reaches the steps not
    /// finished; the audit shows the text a finished step ran with.
    #[test]
    fn an_edit_is_a_plan_change_and_the_audit_keeps_what_ran() {
        for kind in KINDS {
            let own = ["one", "two"].map(str::to_owned);
            let world = world(kind, "Plan.\n", &table(kind, &own), &short_title);
            checkpoint(&world).expect("first");
            let printed = store(&world, "rules", RULES, true);
            assert_eq!(printed, ["stored rules -", "named |rules| s1,s2"]);
            checkpoint(&world).expect("named");
            let mut kept = world.run.table().expect("table");
            kept.steps[0].state = StepState::Done;
            world.run.save_table(&kept).expect("table");

            let printed = store(&world, "rules", "Read the rules twice.", false);
            assert_eq!(printed, ["stored rules s2"]);
            let kept = world.run.table().expect("table");
            assert!(kept.steps[0].note.contains(RULES), "{}", kept.steps[0].note);
            assert!(kept.steps[1].note.contains("Read the rules twice."));
            assert!(!kept.steps[1].note.contains(RULES));
            checkpoint(&world).expect("edited");
            let told: String = comments(&world)
                .iter()
                .filter(|comment| comment.body.contains("plan changed"))
                .map(|comment| comment.body.clone())
                .collect();
            assert!(told.contains("shared note rules named by s1, s2"), "{told}");
            assert!(told.contains("shared note rules changed for s2"), "{told}");

            let audit = audited(
                &world.forge,
                &world.run.epic(),
                &world.scratch().join("audit"),
            )
            .expect("audit")
            .file("state.tsv");
            let row = |step: &str| {
                let start = format!("{step}\t");
                let row = audit.lines().find(|line| line.starts_with(&start));
                row.unwrap_or_else(|| panic!("no {step}: {audit}"))
                    .to_owned()
            };
            assert!(row("s1").contains(RULES), "{audit}");
            assert!(row("s2").contains("Read the rules twice."), "{audit}");
        }
    }

    /// Acceptance 3: a fault holds the steps that name the note, says why,
    /// and starts none of them; the others go on.
    #[test]
    fn a_fault_holds_its_steps_alone() {
        for kind in KINDS {
            let own = ["one", "two"].map(str::to_owned);
            let world = world(kind, "Plan.\n", &table(kind, &own), &short_title);
            let mut join = args(&world);
            let file = world.scratch().join("shared.md");
            fs::write(&file, RULES).expect("text");
            join.name = Some("rules".to_owned());
            join.file = Some(file);
            join.steps = vec!["s1".to_owned()];
            lines(shared_note::shared_note(&join));
            let state = world.run.dir.join("state.tsv");
            let good = fs::read_to_string(&state).expect("state");
            let line = good.lines().next().expect("shared line").to_owned();
            for bad in [
                good.replacen(&format!("{line}\n"), "", 1),
                good.replacen(&line, &format!("{line}\n{line}"), 1),
                good.replacen("judging code.", "judging", 1),
                good.replacen("|rules|", "|rule|", 1),
            ] {
                assert_ne!(bad, good);
                fs::write(&state, &bad).expect("state");
                let printed = lines(steps::next(&world.run));
                let held = printed
                    .iter()
                    .filter(|line| line.starts_with("held `s1` is held, since its note"));
                assert_eq!(held.count(), 1, "{printed:?}");
                assert!(
                    printed.iter().any(|line| line.starts_with("start s2")),
                    "{printed:?}"
                );
                assert!(
                    !printed.iter().any(|line| line.starts_with("start s1")),
                    "{printed:?}"
                );
                assert_eq!(fs::read_to_string(&state).expect("state"), bad);
            }
        }
    }

    /// Every command of one step refuses a held one before it reads or writes
    /// the forge, takes a result or changes the state; once the note is
    /// mended the same command goes on.
    #[test]
    fn a_held_step_is_not_worked_on() {
        for kind in KINDS {
            let n = names(kind);
            let mut kept = table(kind, &["reformat paths: a.rs; |gone|".to_owned()]);
            // As a table that lost a shared line is read.
            kept.steps[0].note_fault = Some("lost".to_owned());
            let world = world(kind, "Plan.\n", &kept, &short_title);
            let part = world.scratch().join("part.md");
            fs::write(&part, "One thing.\n").expect("part");
            let dir = world.run.step_dir("s1").expect("step");
            fs::write(dir.join("split.md"), SPLIT).expect("split");
            fs::write(dir.join("part-2.md"), PART).expect("part");
            let split = || {
                steps::split(&SplitArgs {
                    run: world.run.dir.clone(),
                    step: "s1".to_owned(),
                    project: n.app.to_owned(),
                    title: "Part".to_owned(),
                    body_file: part.clone(),
                })
                .map(|outcome| outcome.lines)
            };
            let (forge, pace, run) = (world.dyn_forge(), &world.pace, &world.run);
            let workspace = FakeWorkspace::default();
            for of in [StepKind::Issue, StepKind::Reformat, StepKind::Chore] {
                kept.steps[0].kind = of;
                run.save_table(&kept).expect("table");
                let before = run.read("state.tsv");
                assert!(before.contains("|gone|"), "{before}");
                let made = splitting::split_start(&StepOnlyArgs {
                    run: run.dir.clone(),
                    step: "s1".to_owned(),
                });
                let output = "mr x#1 b h\nreformat full red CI";
                for (what, refused) in [
                    ("split", split()),
                    (
                        "split-start",
                        made.and_then(|outcome| Err(outcome.lines.concat())),
                    ),
                    (
                        "chore",
                        block_on(run_chore(forge, run, "s1")).map(|outcome| outcome.lines),
                    ),
                    (
                        "reformat-do",
                        block_on(reformat_do(forge, pace, run, &workspace, "s1")),
                    ),
                    (
                        "reformat-check",
                        block_on(reformat_check(forge, pace, run, &workspace, "s1")),
                    ),
                    (
                        "reformat-record",
                        block_on(record_reformat(forge, pace, run, "s1", output)),
                    ),
                    (
                        "land-record",
                        block_on(record_landing(forge, pace, run, "s1", "landed")),
                    ),
                ] {
                    let why = refused.expect_err(what);
                    assert!(
                        why.contains("`s1` is held, since its note"),
                        "{what}: {why}"
                    );
                    assert_eq!(run.read("state.tsv"), before, "{what}");
                    assert_eq!(world.forge.state().calls, [] as [&str; 0], "{what}");
                }
            }
            kept.steps[0].kind = StepKind::Issue;
            kept.steps[0].note.clear();
            kept.steps[0].note_fault = None;
            run.save_table(&kept).expect("table");
            assert_eq!(split().expect("mended").len(), 1);
            assert_eq!(calls(&world, "create-issue "), 1);
        }
    }

    /// Acceptance 7: steps the unfolded description can't hold go to comments
    /// with no row lost, also when the write stops between; once the notes
    /// are shared the description holds them itself.
    #[test]
    fn eight_steps_past_the_limit_go_to_comments_until_the_notes_are_shared() {
        for kind in KINDS {
            let note = |index: usize| format!("own {index} ; {}", RULES.repeat(11));
            let own: Vec<String> = (1..=45).map(note).collect();
            let world = world(
                kind,
                &padded(kind, "Plan.\n"),
                &table(kind, &own),
                &short_title,
            );
            checkpoint(&world).expect("fits");
            let first = body(&world);
            add(&world, "s46", &note(46)).expect("added");
            // Six more as `add` leaves them, which takes a tenth of a second for each.
            let mut kept = world.run.table().expect("table");
            for index in 47..=52 {
                let mut step = kept.steps[45].clone();
                step.name = format!("s{index}");
                step.note = note(index);
                kept.steps.push(step);
            }
            world.run.save_table(&kept).expect("table");
            add(&world, "s53", &note(53)).expect("added");
            world
                .forge
                .state()
                .fail_times
                .insert("post_comment".to_owned(), 1);
            checkpoint(&world).expect_err("stopped");
            assert_eq!(body(&world), first);
            assert_eq!(world.run.table().expect("table").steps.len(), 53);
            let (_, rest) = body_line(&checkpoint(&world).expect("again"));
            assert!(rest.contains("fold state"), "{rest}");
            let all: Vec<String> = (1..=53).map(note).collect();
            assert_eq!(notes(&next_session(&world, "folded")), all);

            gather(&world);
            let (_, rest) = body_line(&checkpoint(&world).expect("moved"));
            assert!(rest.ends_with(" fold none"), "{rest}");
            assert_eq!(notes(&next_session(&world, "moved")), all);
        }
    }

    /// Acceptance 7: with no room even folded, `add`, `found`, `split-start`
    /// and `skill-record` give both figures and file, post and add nothing.
    #[test]
    fn steps_without_room_are_refused_before_anything_is_filed() {
        for kind in KINDS {
            let n = names(kind);
            let text = padded(kind, &format!("{}\n", "e".repeat(65_400)));
            let mut kept = table(kind, &["one".to_owned(), "two".to_owned()]);
            kept.steps[0].state = StepState::Doing;
            let world = world(kind, &text, &kept, &short_title);
            let mut skill = Step::new("k", StepKind::Skill, None);
            skill.state = StepState::Doing;
            skill.note = "skill: release".to_owned();
            kept.steps.push(skill);
            world.run.save_table(&kept).expect("table");
            let state = || fs::read_to_string(world.run.dir.join("state.tsv")).expect("state");
            let before = state();
            let refused = |why: &str| {
                assert!(
                    why.starts_with("no room for the new steps, so nothing is filed or added: the epic body would be ")
                        && why.contains(", over "),
                    "{why}"
                );
                assert_eq!(state(), before);
                assert_eq!(calls(&world, "create-issue "), 0);
                assert_eq!(calls(&world, "write-body "), 0);
            };
            refused(&add(&world, "s3", "three").expect_err("add"));

            let found = world.run.dir.join("found-body.md");
            fs::write(&found, "Found.\n").expect("body");
            let made = steps::found(&FoundArgs {
                run: world.run.dir.clone(),
                kind: "bug".to_owned(),
                step: "s2".to_owned(),
                project: n.app.to_owned(),
                title: "A bug".to_owned(),
                body_file: found,
                against: Some("none".to_owned()),
                ..FoundArgs::default()
            });
            refused(&made.map(|outcome| outcome.lines).expect_err("found"));

            let dir = world.run.step_dir("s1").expect("step");
            fs::write(dir.join("split.md"), SPLIT).expect("split");
            fs::write(dir.join("part-2.md"), PART).expect("part");
            let made = splitting::split_start(&StepOnlyArgs {
                run: world.run.dir.clone(),
                step: "s1".to_owned(),
            });
            refused(&made.map(|outcome| outcome.lines).expect_err("split"));

            let dir = world.run.step_dir("k").expect("step");
            let issue = format!("{}#77", n.app);
            let text = format!(
                "step: k\nfinished: yes\nmerged: none\nwaiting: none\nstopped: none\nissues: {issue}\n"
            );
            fs::write(dir.join("handback.md"), text).expect("hand-back");
            let made = steps::skill_record(&StepOnlyArgs {
                run: world.run.dir.clone(),
                step: "k".to_owned(),
            });
            refused(&made.map(|outcome| outcome.lines).expect_err("skill"));
            assert!(!dir.join("handbacks.tsv").exists());
        }
    }

    /// `add` names a shared note, and a draft written without the shared
    /// lines keeps them.
    #[test]
    fn a_new_row_names_a_shared_note() {
        for kind in KINDS {
            let world = world(
                kind,
                "Plan.\n",
                &table(kind, &["one".to_owned()]),
                &short_title,
            );
            store(&world, "rules", RULES, false);
            add(&world, "s2", "two ; |rules|").expect("added");
            let kept = world.run.table().expect("table");
            assert_eq!(kept.steps[1].note, format!("two ; {RULES}"));
            assert!(add(&world, "s3", "|none|").is_err());
            assert_eq!(world.run.table().expect("table"), kept);
            let printed = draft(&world).expect("draft");
            assert!(
                !printed.iter().any(|line| line.starts_with("fault")),
                "{printed:?}"
            );
            assert_eq!(world.run.table().expect("table"), kept);
        }
    }
}
