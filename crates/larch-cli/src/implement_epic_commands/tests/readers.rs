//! What an epic shows of a step whose project its readers may not all read, and
//! what the next session has of it, on this machine and on another. On both
//! forges.
#[cfg(test)]
mod readers_tests {
    use super::super::{World, block_on, lines, names};
    use crate::implement_epic_commands::{
        ImplementEpicCommand, Run, StartRunArgs,
        bindings::{TEST_NEWEST_PROTOCOL, set_test_var},
        checkpoint::{checkpoint, start_run},
        landed,
        ledger::list_of_epic,
        readers, steps, waitlist,
    };
    use clap::Parser;
    use larch_core::implement_epic::{
        forge::ForgeKind,
        landed::{How, Landed, Landing, Paths, Sure, Target},
        table::{
            MovedRow, StateTable, Step, StepKind, StepState, WaitingKind, WaitingRow, project_of,
        },
        withheld_words::{WHAT, WHAT_PRIVATE, marks_in},
    };
    use std::{fs, os::unix::fs::PermissionsExt as _, path::PathBuf};

    #[derive(Parser)]
    struct Line {
        #[command(subcommand)]
        verb: ImplementEpicCommand,
    }

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    /// Every free text of the private step and of the session has this word.
    const PRIVATE: &str = "hush";
    const NOTE: &str = "reformat paths: hush/a.rs, hush/b.rs ; hush words, commits kept ; left: hush rest, in step s2";
    const CONTINUATION: &str = "#### Where the run stands\nPhase: children cycle 0 round 0\nhush\n#### First\nhush first\n#### Instructions\nhush instructions\n";

    /// Whether anyone can read the files of the first step's project; `None`
    /// is a project whose settings can't be read.
    fn world(kind: ForgeKind, protocol: u8, lib: Option<bool>) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        set_test_var(TEST_NEWEST_PROTOCOL, &protocol.to_string());
        world.claude_session("0b6fd1c2");
        let plan = "Plan.\n";
        world.forge.add_issue(n.epic, "[EPIC] Ship it", plan);
        // Every project of a private group is private too.
        for (project, public) in [(n.app, lib == Some(true)), (n.lib, lib.unwrap_or(true))] {
            world.forge.add_project(project);
            world
                .forge
                .state()
                .settings
                .get_mut(project)
                .expect("settings")
                .public_files = public;
        }
        world
            .forge
            .add_issue(&format!("{}#2", n.lib), "hush title", "Do it.\n");
        world
            .forge
            .add_issue(&format!("{}#3", n.app), "Open title", "Do it.\n");
        if lib.is_none() {
            world.forge.state().settings.remove(n.lib);
        }
        let run = start(&world, "here", 1, protocol).0;
        let mut table = StateTable::new(vec![
            Step::new("s1", StepKind::Issue, Some(&format!("{}#2", n.lib))),
            Step::new("s2", StepKind::Issue, Some(&format!("{}#3", n.app))),
        ]);
        table.protocol = protocol;
        table.steps[0].note = NOTE.to_owned();
        table.steps[1].note = "open words".to_owned();
        run.save_table(&table).expect("table");
        run.save_waiting(&[WaitingRow {
            kind: WaitingKind::Question,
            reference: "q1".to_owned(),
            holds: vec!["s1".to_owned()],
            since: "2026-12-14T10:00:00Z".to_owned(),
            why: "Is hush right?".to_owned(),
        }])
        .expect("waiting");
        let log = |step: &str, text: &str| {
            let dir = run.step_dir(step).expect("dir");
            fs::write(dir.join("log.md"), text).expect("log");
        };
        log(
            "s1",
            "- 2026-12-14T10:00:00Z start: s1 own\n\
             - 2026-12-14T10:01:00Z handback: hush\n\
             - 2026-12-14T10:02:00Z ask: q1 holds s1: Is hush right?\n\
             - 2026-12-14T10:03:00Z end: more hush\n",
        );
        log("s2", "- 2026-12-14T10:04:00Z note: open log\n");
        for (name, text) in [
            ("log.md", "- 2026-12-14T10:05:00Z note: hush run\n"),
            (
                "anomalies.md",
                "A1. hush\nWhere: hush\nInstead: hush\nFiled as: - hush\n",
            ),
            ("continue.md", CONTINUATION),
        ] {
            run.write(name, text).expect(name);
        }
        world
    }

    /// The run that session `n` starts on the machine `machine`, and its lines.
    fn start(world: &World, machine: &str, n: u32, protocol: u8) -> (Run, Vec<String>) {
        let lines = lines(start_run(&StartRunArgs {
            scratch: world.scratch().join(machine),
            epic: world.run.epic(),
            session: n,
            protocol,
            transcript: None,
            session_id: Some(format!("2026010{n}T000000Z-000{n}")),
            loop_dir: None,
            limit: None,
        }));
        let dir = PathBuf::from(lines[0].strip_prefix("run ").expect("run line"));
        (Run { dir }, lines)
    }

    fn first(world: &World) -> Run {
        let root = world.scratch().join("here/implement-epic");
        let dir = fs::read_dir(root).expect("root").next().expect("run");
        Run {
            dir: dir.expect("run").path(),
        }
    }

    fn write(world: &World, run: &Run) -> Vec<String> {
        let done = checkpoint(world.dyn_forge(), run, None, false, false);
        lines(block_on(done))
    }

    fn body(world: &World) -> String {
        world.forge.state().issues[&world.run.epic()].body.clone()
    }

    /// All that the epic shows: its description, then each comment.
    fn epic(world: &World) -> String {
        let state = world.forge.state();
        let issue = &state.issues[&world.run.epic()];
        let comments = issue.comments.iter().map(|comment| comment.body.as_str());
        let shown = std::iter::once(issue.body.as_str())
            .chain(comments)
            .collect::<Vec<_>>()
            .join("\n");
        drop(state);
        shown
    }

    /// A public epic with a private step, a private group whose projects are
    /// private, and a project whose settings can't be read: the epic keeps
    /// larch's words, counts, step names and references alone.
    #[test]
    fn an_epic_shows_a_private_step_in_fixed_words() {
        for kind in KINDS {
            for protocol in [2, 3] {
                for lib in [Some(false), None] {
                    let world = world(kind, protocol, lib);
                    let run = first(&world);
                    write(&world, &run);
                    let shown = epic(&world);
                    assert!(!shown.contains(PRIVATE), "{lib:?}: {shown}");
                    for kept in [
                        "reformat paths: [2 paths withheld ",
                        ": commits kept]",
                        ", in step s2",
                        "start: s1 own",
                        "ask: q1 holds s1: words withheld",
                        "end: more words withheld",
                        "A1. words withheld",
                        WHAT,
                    ] {
                        assert!(shown.contains(kept), "{kept}: {shown}");
                    }
                    // GitHub's epic is in the project of the second step.
                    let open = kind == ForgeKind::GitHub;
                    for own in ["Open title", "open words", "note: open log"] {
                        assert_eq!(shown.contains(own), open, "{own}: {shown}");
                    }
                    // The run keeps the words, and its key for itself.
                    assert_eq!(run.table().expect("table").steps[0].note, NOTE);
                    let key = fs::metadata(run.dir.join("words.key")).expect("key");
                    assert_eq!(key.permissions().mode() & 0o777, 0o600);
                }
            }
        }
    }

    #[test]
    fn an_epic_whose_readers_can_read_every_step_shows_all() {
        for kind in KINDS {
            let world = world(kind, 3, Some(true));
            let run = first(&world);
            write(&world, &run);
            let shown = epic(&world);
            for own in [
                "hush title",
                NOTE,
                "Is hush right?",
                "handback: hush",
                "note: hush run",
                "Where: hush",
                "hush instructions",
                "Open title",
            ] {
                assert!(shown.contains(own), "{own}: {shown}");
            }
            assert!(!shown.contains("withheld"), "{shown}");
            assert!(!run.exists("words.key"));
        }
    }

    /// The next session of this machine has every word again. One that finds no
    /// record of them goes on with the marks, which it is told of once, and
    /// writes them back as they were.
    #[test]
    fn the_next_session_has_the_words_where_they_were_written() {
        for kind in KINDS {
            for protocol in [2, 3] {
                let world = world(kind, protocol, Some(false));
                let run = first(&world);
                write(&world, &run);
                // As a loop's run keeps it.
                run.write("epic.md", &body(&world)).expect("epic");
                let rows = list_of_epic(&run.dir).expect("rows");
                assert_eq!(rows, run.waiting().expect("rows"));
                let (next, said) = start(&world, "here", 2, protocol);
                assert!(
                    !said.iter().any(|line| line.starts_with("words-missing")),
                    "{said:?}"
                );
                assert_eq!(
                    next.table().expect("table").steps,
                    run.table().expect("table").steps
                );
                assert_eq!(next.waiting().expect("rows"), run.waiting().expect("rows"));
                assert_eq!(
                    next.read("continuation-epic.md").trim(),
                    CONTINUATION.trim()
                );
                write(&world, &next);
                let shown = epic(&world);
                assert!(!shown.contains(PRIVATE), "{shown}");

                let marks = marks_in(&body(&world));
                assert_eq!(marks.len(), if kind == ForgeKind::GitHub { 5 } else { 6 });

                let (away, said) = start(&world, "away", 3, protocol);
                let told: Vec<&String> = said
                    .iter()
                    .filter(|line| line.starts_with("words-missing"))
                    .collect();
                let [told] = told[..] else { panic!("{said:?}") };
                for what in ["the note of s1", "why q1 waits", "the continuation"] {
                    assert!(told.contains(what), "{told}");
                }
                assert!(said.contains(&"continuation none".to_owned()), "{said:?}");
                let table = away.table().expect("table");
                assert_eq!(table.steps.len(), 2);
                assert!(table.steps[0].keeps_commits());
                write(&world, &away);
                assert_eq!(marks_in(&body(&world)), marks);
                assert!(!epic(&world).contains(PRIVATE));
            }
        }
    }

    /// What the run wrote since its last checkpoint takes no word from the next
    /// session: it has them as the epic does, also after a checkpoint that was
    /// cut short before or after its write.
    #[test]
    fn the_next_session_has_the_words_as_the_epic_has_them() {
        for kind in KINDS {
            for sent in [None, Some(false), Some(true)] {
                let world = world(kind, 3, Some(false));
                let run = first(&world);
                write(&world, &run);
                let (steps, asked) = (
                    run.table().expect("table").steps,
                    run.waiting().expect("rows"),
                );
                let had = body(&world);
                let mut table = run.table().expect("table");
                table.steps[0].note = "hush anew".to_owned();
                run.save_table(&table).expect("table");
                run.save_waiting(&[]).expect("settled");
                run.write(
                    "continue.md",
                    &CONTINUATION.replace("hush first", "hush other"),
                )
                .expect("continuation");
                let mut expected = (steps, asked, CONTINUATION.to_owned());
                if let Some(sent) = sent {
                    let before = fs::read(run.dir.join("as-published.json")).expect("kept");
                    write(&world, &run);
                    let after = fs::read(run.dir.join("as-published.json")).expect("kept");
                    // Cut short, the run has both, and the epic one of them.
                    let two = |text: &[u8]| -> Vec<(String, String)> {
                        serde_json::from_slice(text).expect("kept")
                    };
                    let both = [two(&before), two(&after)].concat();
                    let text = serde_json::to_string(&both).expect("text");
                    run.write("as-published.json", &text).expect("both");
                    if sent {
                        expected = (
                            table.steps,
                            Vec::new(),
                            CONTINUATION.replace("hush first", "hush other"),
                        );
                    } else {
                        let mut state = world.forge.state();
                        state.issues.get_mut(&world.run.epic()).expect("epic").body = had;
                        drop(state);
                    }
                }
                let (next, said) = start(&world, "here", 2, 3);
                assert!(
                    !said.iter().any(|line| line.starts_with("words-missing")),
                    "{said:?}"
                );
                assert_eq!(next.table().expect("table").steps, expected.0);
                assert_eq!(next.waiting().expect("rows"), expected.1);
                assert_eq!(next.read("continuation-epic.md").trim(), expected.2.trim());
            }
        }
    }

    /// A mark in another place than where the run published it gives no words,
    /// and neither does one whose record is gone or can't be read.
    #[test]
    fn a_mark_gives_words_only_where_it_was_published() {
        for kind in KINDS {
            for edit in [true, false] {
                let world = world(kind, 3, Some(false));
                let run = first(&world);
                if edit {
                    let mut state = world.forge.state();
                    state
                        .settings
                        .get_mut(names(kind).app)
                        .expect("app")
                        .public_files = true;
                }
                write(&world, &run);
                let kept = fs::metadata(run.dir.join("as-published.json")).expect("kept");
                assert_eq!(kept.permissions().mode() & 0o777, 0o600);
                if edit {
                    let text = body(&world);
                    let mark = text
                        .split_once("[words withheld ")
                        .and_then(|(_, rest)| rest.split_once(']'))
                        .map(|(id, _)| format!("[words withheld {id}]"))
                        .expect("a mark");
                    assert!(text.contains("open words"), "{text}");
                    let mut state = world.forge.state();
                    state.issues.get_mut(&world.run.epic()).expect("epic").body =
                        text.replace("open words", &mark);
                } else {
                    run.write("as-published.json", "[[\"cut").expect("broken");
                }
                let (next, said) = start(&world, "here", 2, 3);
                let told = said.iter().filter(|line| line.starts_with("words-missing"));
                assert_eq!(told.count(), 1, "{said:?}");
                let table = next.table().expect("table");
                assert!(!table.steps[1].note.contains(PRIVATE), "{table:?}");
                write(&world, &next);
                let shown = epic(&world);
                assert!(!shown.contains(PRIVATE), "{shown}");
            }
        }
    }

    /// GitLab can keep a public project's issues, its merge requests or one
    /// issue to its members. GitHub has no such setting.
    #[test]
    fn a_step_whose_issue_not_everyone_can_read_is_withheld() {
        let kind = ForgeKind::GitLab;
        for (items, single, why) in [
            (false, false, WHAT),
            (true, true, WHAT_PRIVATE),
            (true, false, WHAT_PRIVATE),
        ] {
            let world = world(kind, 3, Some(true));
            let lib = names(kind).lib;
            let mut state = world.forge.state();
            state.settings.get_mut(lib).expect("lib").public_items = items;
            let reference = format!("{lib}#2");
            if items && !single {
                // Nobody can tell.
                state.issues.remove(&reference).expect("issue");
            } else {
                let issue = state.issues.get_mut(&reference).expect("issue");
                issue.members_only = single;
            }
            drop(state);
            write(&world, &first(&world));
            let shown = epic(&world);
            assert!(!shown.contains(PRIVATE), "{items} {single}: {shown}");
            assert!(shown.contains("open words"), "{shown}");
            for one in [WHAT, WHAT_PRIVATE] {
                assert_eq!(shown.contains(one), one == why, "{one}: {shown}");
            }
        }
    }

    /// What waits on a person or an issue is as private as that is, also where
    /// it holds a step that everyone can read, and in that step's log.
    #[test]
    fn what_waits_for_a_private_item_is_withheld_with_its_log() {
        for kind in KINDS {
            let world = world(kind, 3, Some(false));
            let run = first(&world);
            let app = names(kind).app;
            let mut state = world.forge.state();
            state.settings.get_mut(app).expect("app").public_files = true;
            drop(state);
            let decision = format!("{}#9", names(kind).lib);
            let open = format!("{app}#3");
            let row = |kind, reference: &str, holds: &[&str]| WaitingRow {
                kind,
                reference: reference.to_owned(),
                holds: holds.iter().map(|&step| step.to_owned()).collect(),
                since: "2026-12-14T10:00:00Z".to_owned(),
                why: "hush".to_owned(),
            };
            run.save_waiting(&[
                row(WaitingKind::Person, "s1", &["s2"]),
                row(WaitingKind::Decision, &decision, &["s2"]),
                row(WaitingKind::Question, "q2", &["s2", "s1"]),
                // Its line in the log of the first step isn't written yet.
                row(WaitingKind::Decision, &open, &["s2", "s1"]),
            ])
            .expect("rows");
            let time = "- 2026-12-14T10:04:00Z";
            fs::write(
                run.step_dir("s2").expect("dir").join("log.md"),
                format!(
                    "{time} note: open log\n{time} escalate: held for s1: hush\n\
                     {time} escalate: held for {decision}: hush\n{time} ask: q2 holds s2,s1: hush\n\
                     {time} answer: q2 holds s2,s1: hush\n{time} note: q2 withdrawn: hush\n\
                     {time} escalate: held for {open}: hush\n"
                ),
            )
            .expect("log");
            write(&world, &run);
            let shown = epic(&world);
            assert!(!shown.contains(PRIVATE), "{shown}");
            assert!(shown.contains("note: open log"), "{shown}");
            assert!(
                shown.contains("ask: q2 holds s2,s1: words withheld"),
                "{shown}"
            );
        }
    }

    /// The session's own log is withheld also where a step that everyone can read has the
    /// name of its heading.
    #[test]
    fn a_step_of_any_name_leaves_the_log_of_the_session_withheld() {
        for kind in KINDS {
            let world = world(kind, 3, Some(false));
            let run = first(&world);
            let mut state = world.forge.state();
            let app = state.settings.get_mut(names(kind).app).expect("app");
            app.public_files = true;
            drop(state);
            let mut table = run.table().expect("table");
            "run".clone_into(&mut table.steps[1].name);
            run.save_table(&table).expect("table");
            let steps = run.dir.join("steps");
            fs::rename(steps.join("s2"), steps.join("run")).expect("renamed");
            write(&world, &run);
            let shown = epic(&world);
            assert!(!shown.contains(PRIVATE), "{shown}");
            assert!(shown.contains("note: open log"), "{shown}");
        }
    }

    /// The branches of a project that not everyone can read, also where a step
    /// only starts there, and their names again from the forge.
    #[test]
    fn a_withheld_branch_gets_its_name_from_the_forge() {
        for kind in KINDS {
            let world = world(kind, 3, Some(true));
            let run = first(&world);
            let app = names(kind).app;
            let far = format!("{}-far", names(kind).lib);
            let pr = format!("{far}{}7", names(kind).change);
            world.forge.add_project(&far);
            world.forge.add_change(&pr, "feature", &"b".repeat(40));
            let mut state = world.forge.state();
            state.settings.get_mut(app).expect("app").public_files = true;
            let settings = state.settings.get_mut(&far).expect("far");
            settings.public_files = false;
            "hush-main".clone_into(&mut settings.default_branch);
            "hush-next".clone_into(&mut state.changes.get_mut(&pr).expect("pr").base);
            drop(state);
            let target = |project: &str, branch: &str| Target {
                project: project.to_owned(),
                branch: branch.to_owned(),
                start: "a".repeat(40),
                by: "step s1".to_owned(),
                seen: "a".repeat(40),
            };
            let mut landed = Landed {
                targets: vec![target(&far, "hush-main"), target(app, "open-branch")],
                ..Landed::default()
            };
            run.write("landed", &landed.render()).expect("landed");
            write(&world, &run);
            assert!(!epic(&world).contains("hush-main"), "{}", epic(&world));
            landed.targets.push(target(&far, "hush-next"));
            let landing = |pr: String| Landing {
                pr,
                step: "s1".to_owned(),
                branch: "hush-next".to_owned(),
                how: How::Unseen,
                reviewed: None,
                head: None,
                before: None,
                last: None,
                sure: Sure::Unknown("unread".to_owned()),
                within: None,
                identity: None,
                undo: None,
                paths: Paths::default(),
                text: None,
                left: Vec::new(),
            };
            // The forge no longer has the first PR that landed there.
            let gone = format!("{far}{}6", names(kind).change);
            landed.landings = vec![landing(gone), landing(pr)];
            run.write("landed", &landed.render()).expect("landed");
            write(&world, &run);
            let shown = epic(&world);
            for branch in ["hush-main", "hush-next"] {
                assert!(!shown.contains(branch), "{shown}");
            }
            assert!(shown.contains("open-branch"), "{shown}");
            let (away, said) = start(&world, "away", 2, 3);
            assert!(!said.iter().any(|line| line.contains("a branch of")));
            let kept = Landed::parse(&away.read("landed")).expect("landed");
            assert_eq!(kept.targets, landed.targets, "{said:?}");
            assert_eq!(kept.landings[0].branch, "hush-next");

            // A run that could not read it goes on with the name once it can.
            let withheld = format!("withheld-{}", "0".repeat(16));
            let mut unread = kept.clone();
            unread.rename_branch(&far, "hush-next", &withheld);
            assert_ne!(unread, kept);
            away.write("landed", &unread.render()).expect("landed");
            block_on(landed::name_again(world.dyn_forge(), &away)).expect("named");
            assert_eq!(Landed::parse(&away.read("landed")), Ok(kept.clone()));
            // One record has the name that the other lacks: it is one branch.
            for (mut one, other) in [(kept.clone(), unread.clone()), (unread, kept.clone())] {
                one.adopt(other);
                assert_eq!(one, kept);
            }
        }
    }

    /// A filed anomaly has its words only where the readers of its repository
    /// can read each project of the run. The run's own file always has them.
    #[test]
    fn a_filed_anomaly_is_told_to_who_can_read_the_run() {
        for (kind, lib) in KINDS
            .into_iter()
            .flat_map(|kind| [Some(true), Some(false), None].map(|lib| (kind, lib)))
        {
            let world = world(kind, 3, lib);
            let run = first(&world);
            let bugs = format!("{}-bugs", names(kind).lib);
            world.forge.add_project(&bugs);
            set_test_var("LARCH_IMPLEMENT_EPIC_SKILL_BUGS_REPO", &bugs);
            let file = |what: &str| {
                let dir = run.dir.display().to_string();
                let words = [
                    "implement-epic",
                    "anomaly",
                    "--run",
                    &dir,
                    "--what",
                    what,
                    "--where",
                    "hush place",
                    "--instead",
                    "hush way",
                ];
                let line = Line::try_parse_from(words).expect("parses");
                let ImplementEpicCommand::Anomaly(args) = line.verb else {
                    panic!("no anomaly");
                };
                let told = lines(steps::anomaly(&args)).remove(0);
                told.rsplit_once(' ').expect("issue").1.to_owned()
            };
            let one = file("hush one");
            assert_eq!(file("hush one"), one, "the same one is filed once");
            assert_ne!(file("hush two"), one);
            let filed = world.forge.state().issues[&one].clone();
            let issue = format!("{}\n{}", filed.title, filed.body);
            // A group's epic names no project whose readers could be told.
            let told = lib == Some(true) && project_of(names(kind).epic).is_some();
            assert_eq!(issue.contains(PRIVATE), told, "{issue}");
            assert_eq!(issue.contains("words withheld"), !told, "{issue}");
            let kept = run.read("anomalies.md");
            for words in ["hush one", "hush two", "hush place", "hush way"] {
                assert!(kept.contains(words), "{kept}");
            }
        }
    }

    /// A skill that works in a project before it has a PR there, a step that
    /// left the plan, and a decision that only a log still names.
    #[test]
    fn what_the_table_no_longer_shows_counts_too() {
        for (kind, case) in KINDS
            .into_iter()
            .flat_map(|kind| [0, 1, 2].map(|case| (kind, case)))
        {
            let world = world(kind, 3, Some(true));
            let run = first(&world);
            let app = names(kind).app;
            let far = format!("{}-far", names(kind).lib);
            world.forge.add_project(&far);
            let mut state = world.forge.state();
            state.settings.get_mut(&far).expect("far").public_files = false;
            drop(state);
            run.save_waiting(&[]).expect("waiting");
            let mut table = run.table().expect("table");
            table.steps.remove(0);
            table.steps[0].note = "open words".to_owned();
            match case {
                0 => {
                    table.steps[0].kind = StepKind::Skill;
                    table.steps[0].state = StepState::Doing;
                    table.steps[0].note = "hush skill".to_owned();
                    let landed = Landed {
                        targets: vec![Target {
                            project: far,
                            branch: "main".to_owned(),
                            start: "a".repeat(40),
                            by: "step s2".to_owned(),
                            seen: "a".repeat(40),
                        }],
                        ..Landed::default()
                    };
                    run.write("landed", &landed.render()).expect("landed");
                }
                1 => (run.save_moved(&[MovedRow {
                    issue: format!("{far}#4"),
                    to: Some(format!("{app}#9")),
                }]))
                .expect("moved"),
                _ => {
                    let dir = run.step_dir("s2").expect("dir");
                    let line = format!("- 2026-12-14T10:00:00Z escalate: held for {far}#4: hush\n");
                    fs::write(dir.join("log.md"), line).expect("log");
                }
            }
            run.save_table(&table).expect("table");
            fs::remove_dir_all(run.dir.join("steps/s1")).expect("s1's log");
            write(&world, &run);
            assert!(!epic(&world).contains(PRIVATE), "{case}: {}", epic(&world));
        }
    }

    /// The reason of a decision whose add was cut short is in the log of each
    /// step it holds before its row leaves.
    #[test]
    fn a_decision_cut_short_is_logged_whole_before_it_leaves() {
        let world = world(ForgeKind::GitHub, 3, Some(false));
        let run = first(&world);
        let row = WaitingRow {
            kind: WaitingKind::Decision,
            reference: "a/app#3".to_owned(),
            holds: vec!["s2".to_owned(), "s1".to_owned()],
            since: "2026-12-14T10:06:00Z".to_owned(),
            why: "hush".to_owned(),
        };
        let line = "escalate: held for a/app#3: hush";
        let logged = |step: &str| run.read(&format!("steps/{step}/log.md")).contains(line);
        // Another run's add: this run's logs have nothing of it.
        waitlist::finish_decision(&run, &row).expect("nothing owed");
        assert!(!logged("s1") && !logged("s2"));
        run.log("s2", &format!("- 2026-12-14T10:06:00Z {line}"))
            .expect("log");
        waitlist::finish_decision(&run, &row).expect("finished");
        assert!(logged("s1"));
        run.save_waiting(&[]).expect("waiting");
        write(&world, &run);
        assert!(!epic(&world).contains(PRIVATE), "{}", epic(&world));
    }

    /// A private repository's own readers can read it.
    #[test]
    fn a_private_repository_has_the_anomalies_of_its_own_epic_whole() {
        let world = world(ForgeKind::GitHub, 3, Some(false));
        let run = first(&world);
        let mut table = run.table().expect("table");
        table.steps.remove(0);
        run.save_table(&table).expect("table");
        run.save_waiting(&[]).expect("waiting");
        for (repo, whole) in [("a/app", true), ("a/lib", false)] {
            let mark = readers::mark_outside(&run, world.dyn_forge(), repo, "words");
            assert_eq!(block_on(mark).expect("read").is_none(), whole, "{repo}");
        }
    }
}
