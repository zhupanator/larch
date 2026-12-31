//! What an epic shows of a step whose project its readers may not all read, and
//! what the next session has of it, on this machine and on another. On both
//! forges.
#[cfg(test)]
mod readers_tests {
    use super::super::{World, block_on, lines, names};
    use crate::implement_epic_commands::{
        Run, StartRunArgs,
        bindings::{TEST_NEWEST_PROTOCOL, set_test_var},
        checkpoint::{checkpoint, start_run},
    };
    use larch_core::implement_epic::{
        forge::ForgeKind,
        table::{StateTable, Step, StepKind, WaitingKind, WaitingRow},
        withheld_words::marks_in,
    };
    use std::{fs, os::unix::fs::PermissionsExt as _, path::PathBuf};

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

    /// The next session of this machine has every word again. One of another
    /// machine goes on with the marks, which it is told of once, writes them
    /// back as they were, and leaves the words to be found here.
    #[test]
    fn the_next_session_has_the_words_where_they_were_written() {
        for kind in KINDS {
            for protocol in [2, 3] {
                let world = world(kind, protocol, Some(false));
                let run = first(&world);
                write(&world, &run);
                let marks = marks_in(&body(&world));
                assert_eq!(marks.len(), if kind == ForgeKind::GitHub { 5 } else { 6 });

                let (away, said) = start(&world, "away", 2, protocol);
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

                let (next, said) = start(&world, "here", 3, protocol);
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
                let before = world.forge.state().issues[&world.run.epic()].comments.len();
                write(&world, &next);
                let shown = epic(&world);
                assert!(!shown.contains(PRIVATE), "{shown}");
                assert!(!shown[..].contains("shared note"), "{before}: {shown}");
            }
        }
    }

    /// A question settled since the last checkpoint is in no table of its run:
    /// the loop's own record of questions has its words.
    #[test]
    fn a_question_settled_since_is_found_in_the_loops_record() {
        for kind in KINDS {
            let world = world(kind, 3, Some(false));
            let run = first(&world);
            write(&world, &run);
            let looped = world.scratch().join("here/loop");
            fs::create_dir_all(&looped).expect("loop");
            run.write("run.tsv", &format!("loop\t{}\n", looped.display()))
                .expect("run.tsv");
            let asked = run.waiting().expect("rows");
            fs::write(
                looped.join("questions.tsv"),
                format!(
                    "ref\tsince\tkind\tholds\trun\tquestion\nq1\t{}\tquestion\ts1\t{}\t{}\n",
                    asked[0].since,
                    run.dir.display(),
                    asked[0].why
                ),
            )
            .expect("questions");
            run.save_waiting(&[]).expect("settled");
            let (next, said) = start(&world, "here", 2, 3);
            assert_eq!(next.waiting().expect("rows"), asked, "{said:?}");
        }
    }
}
