//! #10050: a handle in place of `--run` and `--step`. It stands for the same
//! arguments, each kind of stale or foreign handle is refused with nothing
//! changed, and what a call by handle prints names the run by it.
#[cfg(test)]
mod handle_tests {
    use super::super::{ODD_FOLDER, World, names, without_digest, words as of_shell};
    use crate::implement_epic_commands::{
        ImplementEpicCommand, Run, allowance, argument,
        bindings::set_test_var,
        call_forms::{FORMS, Role},
        dispatch,
        handles::{Holder, expand, make, shown},
        ledger::{LEDGER, RUN_TSV, render_pairs},
        locks::{lock_dir, older_locks},
        round_files::CARRIED,
        round_names::in_text,
        steps,
    };
    use clap::Parser;
    use larch_core::implement_epic::{
        brief::STATE_VERBS,
        forge::ForgeKind,
        installation::INSTALLATION_FILE,
        ledger::{BROKEN, LedgerRow, render_ledger},
        table::{StateTable, Step, StepKind},
    };
    use std::{collections::BTreeMap, ffi::OsString, fs, path::Path};

    /// A run with steps `s1` and `s2`, the first owner of each at work.
    fn world() -> World {
        let n = names(ForgeKind::GitHub);
        let world = World::new(ForgeKind::GitHub, n.epic);
        world.keep_installation();
        world.run.write("protocol", "2\n").expect("protocol");
        let step = |name: &str| Step::new(name, StepKind::Issue, Some(&format!("{}#5", n.app)));
        world
            .run
            .save_table(&StateTable::new(vec![step("s1"), step("s2")]))
            .expect("table");
        for name in ["s1", "s2"] {
            let dir = world.run.step_dir(name).expect("step dir");
            fs::write(dir.join("brief-own.md"), "own\n").expect("brief");
        }
        world
    }

    /// Session `n`'s id in its loop.
    fn id(n: u32) -> String {
        format!("20260101T00000{n}Z-0000")
    }

    /// The records of the run `dir` as session `n`'s of the loop.
    fn in_loop(world: &World, dir: &Path, n: u32) {
        fs::create_dir_all(dir).expect("run");
        let looped = world.scratch().join("loop").display().to_string();
        let pairs = [
            ("epic", world.run.epic()),
            ("session", n.to_string()),
            ("id", id(n)),
            ("loop", looped),
            ("started", format!("2026-01-01T00:00:0{n}Z")),
        ];
        fs::write(dir.join(RUN_TSV), render_pairs(&pairs)).expect("run.tsv");
        fs::write(dir.join("session"), format!("{n} {}\n", id(n))).expect("session");
    }

    /// The loop's ledger, a session for each of `verdicts`.
    fn sessions(world: &World, verdicts: &[&str]) {
        let rows: Vec<LedgerRow> = (1..)
            .zip(verdicts)
            .map(|(session, verdict)| LedgerRow {
                session,
                id: id(session),
                verdict: (*verdict).to_owned(),
                ..LedgerRow::default()
            })
            .collect();
        let dir = world.scratch().join("loop");
        fs::create_dir_all(&dir).expect("loop");
        fs::write(dir.join(LEDGER), render_ledger(&rows)).expect("ledger");
    }

    /// [`world`], its run of session 1 of a loop, and the handles of the
    /// session, of the owner of `s1` and of a fixer of `s2`, all at work.
    fn looped() -> (World, [String; 3]) {
        let world = world();
        in_loop(&world, &world.run.dir, 1);
        sessions(&world, &["-"]);
        let dir = world.run.step_dir("s2").expect("step dir");
        fs::write(dir.join("brief-fix-1.md"), "fix\n").expect("brief");
        let fixer = Holder::Fixer {
            round: 1,
            attempt: 1,
        };
        let handles = [
            make(&world.run, None, Holder::Session(1)).expect("handle"),
            owner(&world.run, "s1"),
            make(&world.run, Some("s2"), fixer).expect("handle"),
        ];
        for handle in &handles {
            put(&["log", "--handle", handle]).expect("at work");
        }
        (world, handles)
    }

    #[derive(Parser)]
    struct Line {
        #[command(subcommand)]
        verb: ImplementEpicCommand,
    }

    /// What the call `words` by handle prints.
    fn printed(words: &[&str]) -> Vec<String> {
        let mut line = put(words).expect("a call by handle");
        line.insert(0, "implement-epic".to_owned());
        let line = Line::try_parse_from(line).unwrap_or_else(|error| panic!("{error}"));
        let outcome = dispatch(line.verb).expect("the verb");
        outcome.lines.iter().map(|line| shown(line)).collect()
    }

    fn owner(run: &Run, step: &str) -> String {
        make(run, Some(step), Holder::Owner(1)).expect("handle")
    }

    fn put(words: &[&str]) -> Result<Vec<String>, String> {
        let line = expand(words.iter().map(OsString::from).collect())?;
        Ok(line
            .into_iter()
            .map(|word| word.into_string().expect("text"))
            .collect())
    }

    /// Every file under `root`, by its path.
    fn files(root: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut found = BTreeMap::new();
        let mut left = vec![root.to_owned()];
        while let Some(dir) = left.pop() {
            for entry in fs::read_dir(dir).expect("dir") {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    left.push(path);
                } else {
                    let bytes = fs::read(&path).expect("file");
                    found.insert(path.display().to_string(), bytes);
                }
            }
        }
        found
    }

    /// `log` by `handle` is refused for `why`, and no file changed.
    fn refused(world: &World, handle: &str, why: &str) {
        let call = ["log", "--handle", handle, "--phase", "note", "--text", "x"];
        refused_call(world, &call, why);
    }

    fn refused_call(world: &World, call: &[&str], why: &str) {
        let before = files(world.scratch());
        let error = put(call).expect_err("a refusal");
        assert!(error.contains(why), "{error}");
        assert!(error.ends_with("; nothing was changed"), "{error}");
        assert!(before == files(world.scratch()), "{why}: a file changed");
    }

    #[test]
    fn a_handle_stands_for_its_own_run_and_step_alone() {
        let world = world();
        let run = world.run.dir.display().to_string();
        let (one, two) = (owner(&world.run, "s1"), owner(&world.run, "s2"));
        assert_eq!(one, owner(&world.run, "s1"), "made again, it is the same");
        // Two owners at once: each handle gives its own step.
        for (handle, step) in [(&one, "s1"), (&two, "s2")] {
            assert_eq!(
                put(&["decide", "--handle", handle, "--round", "4"]).expect("decide"),
                [
                    "decide",
                    "--dir",
                    &format!("{run}/steps/{step}"),
                    "--round",
                    "4"
                ]
            );
            assert_eq!(
                put(&["context", "--handle", handle]).expect("context"),
                ["context", "--run", &run, "--step", step]
            );
            let dir = format!("{run}/steps/{step}");
            assert_eq!(
                put(&[
                    "checks",
                    "red",
                    &format!("--handle={handle}"),
                    "--round",
                    "2"
                ])
                .expect("checks"),
                ["checks", "red", "--dir", &dir, "--round", "2"]
            );
            assert_eq!(
                put(&["check-worker", "--kind", "compiled", "--handle", handle]).expect("compiled"),
                ["check-worker", "--kind", "compiled", "--dir", &dir]
            );
        }
        let another = put(&["log", "--handle", &one, "--step", "s2"]).expect_err("another step");
        assert!(another.contains("stands for --step"), "{another}");
        let another = put(&["log", "--run", "/other", "--handle", &one]).expect_err("another run");
        assert!(another.contains("stands for --run"), "{another}");
        let twice = put(&["log", "--handle", &one, "--handle", &two]).expect_err("two");
        assert!(twice.contains("given twice"), "{twice}");
        let none = put(&["loop-end", "--handle", &one]).expect_err("a verb of no run");
        assert!(none.contains("takes no --handle"), "{none}");
        // With no handle nothing is put in, and what a job runs is its own.
        let plain = ["log", "--phase", "note", "--", "--handle", "x"];
        assert_eq!(put(&plain).expect("plain"), plain);
    }

    /// A step given by its place, or a state table that all steps share, is
    /// out of an owner's and a fixer's reach.
    #[test]
    fn an_owner_or_a_fixer_changes_no_other_owners_step() {
        let (world, [_, one, fixer]) = looped();
        for handle in [&one, &fixer] {
            for call in [
                &["step", "--handle", handle, "give-up", "s2"][..],
                &["step", "give-up", "s2", "--handle", handle],
                &["set", "--handle", handle, "s2", "note=x"],
            ] {
                refused_call(&world, call, "is the session's to run");
            }
            for verb in STATE_VERBS {
                refused_call(
                    &world,
                    &[verb, "--handle", handle],
                    "is the session's to run",
                );
            }
        }
    }

    /// B229: of what `forms` gives the session alone, an owner's handle runs only what
    /// changes no table, limit or question of the epic.
    #[test]
    fn a_call_of_the_session_alone_changes_nothing_by_an_owners_handle() {
        const HARMLESS: [&str; 19] = [
            // They read.
            "continuation-read",
            "inbox",
            "next",
            "reviewers",
            "show",
            "table",
            "waiting-check",
            "waiting-show",
            // They take no handle.
            "agent-id",
            "rule",
            "start-run",
            // An owner of protocol 2 makes them, or they ask the evidence themselves.
            "anomaly",
            "found-sorted",
            "land",
            "post-merge",
            "round-post",
            // They are of its own step, or of work outside any.
            "deadline",
            "stop-jobs",
            "work-round",
        ];
        let is_sessions = |verb: &str| {
            let mut own = FORMS.iter().filter(|(_, form)| words_of(form) == verb);
            own.all(|(roles, _)| *roles == [Role::Session])
        };
        for (_, form) in FORMS {
            let verb = words_of(form);
            assert!(
                !is_sessions(verb) || STATE_VERBS.contains(&verb) != HARMLESS.contains(&verb),
                "{verb}"
            );
        }
    }

    fn words_of(form: &str) -> &str {
        form.split(' ').next().unwrap_or_default()
    }

    /// A step's name may have dots.
    #[test]
    fn a_step_with_a_dot_has_handles_like_any_other() {
        let world = world();
        let mut table = world.run.table().expect("table");
        table.steps.push(Step::new(
            "api.v2",
            StepKind::Issue,
            Some(&format!("{}#6", names(ForgeKind::GitHub).app)),
        ));
        world.run.save_table(&table).expect("table");
        let dir = world.run.step_dir("api.v2").expect("step dir");
        fs::write(dir.join("brief-own.md"), "own\n").expect("brief");
        fs::write(dir.join("brief-fix-2.md"), "fix\n").expect("brief");
        let fixer = Holder::Fixer {
            round: 2,
            attempt: 1,
        };
        let run = world.run.dir.display().to_string();
        for (holder, name) in [
            (Holder::Owner(1), "api.v2.own.1"),
            (fixer, "api.v2.fix-2.1"),
        ] {
            let handle = make(&world.run, Some("api.v2"), holder).expect("handle");
            assert_eq!(
                put(&["context", "--handle", &handle]).expect("context"),
                ["context", "--run", &run, "--step", "api.v2"]
            );
            assert_eq!(
                without_digest(&format!("is `{handle}`: x.y")),
                format!("is `{name}.<digest>`: x.y")
            );
        }
    }

    #[test]
    fn the_handles_of_an_ended_session_are_refused() {
        let (world, handles) = looped();
        for verdict in ["next", "blocked", "done"] {
            sessions(&world, &[verdict]);
            for handle in &handles {
                refused(&world, handle, "session 1 has ended");
            }
        }
    }

    /// Not so those of a cancelled one: its owner's and its fixer's commands are refused,
    /// by handle and by `--run`, and what cleans up after it goes on.
    #[test]
    fn the_handles_of_a_cancelled_sessions_agents_are_refused() {
        let (world, [_, one, fixer]) = looped();
        sessions(&world, &[BROKEN]);
        put(&["log", "--handle", &one]).expect("at work");
        world.run.write("cancelled", "\n").expect("the mark");
        let verb = |words: Vec<String>| {
            let words = std::iter::once("implement-epic".to_owned()).chain(words);
            dispatch(Line::try_parse_from(words).expect("a verb").verb)
        };
        for handle in [&one, &fixer] {
            let words = put(&["inbox", "--handle", handle]).expect("words");
            let why = verb(words).map(drop).expect_err("refused");
            assert!(why.starts_with("session 1 has ended"), "{why}");
        }
        let run = world.run.dir.display().to_string();
        let verb = |words: &[&str]| {
            let words = [words, &["--run", &run]].concat();
            verb(words.into_iter().map(str::to_owned).collect())
        };
        for words in [
            &["inbox"][..],
            &["owner-turn", "--step", "s1"],
            &["show"],
            &["advance", "--step", "s1", "--job", "a", "--drop", "it"],
            &[
                "post-merge",
                "--project",
                "a/app",
                "--commit",
                "c",
                "--reported",
                "A1",
            ],
        ] {
            let why = verb(words).map(drop).expect_err("refused");
            assert!(why.starts_with("session 1 has ended"), "{words:?}: {why}");
        }
        verb(&["stop-jobs"]).expect("stops what is left");
    }

    /// A session that broke off left its agents, whom `recover` waits for:
    /// theirs pass until a later session briefs the step.
    #[test]
    fn the_handle_of_a_broken_sessions_owner_passes_until_a_later_brief() {
        let (world, [session, one, fixer]) = looped();
        sessions(&world, &[BROKEN, "-"]);
        refused(&world, &session, "session 1 has ended");
        let later = world.scratch().join("run-2");
        in_loop(&world, &later, 2);
        let at_work = |handle: &str| put(&["log", "--handle", handle]).expect("at work");
        at_work(&one);
        // The earlier owner's brief, carried there, is not the later session's.
        let dir = later.join("steps/s1");
        fs::create_dir_all(&dir).expect("step dir");
        fs::write(dir.join("brief-own.md"), "own\n").expect("brief");
        fs::write(dir.join(CARRIED), "brief-own.md\n").expect("carried");
        at_work(&one);
        fs::write(dir.join("brief-own-2.md"), "own 2\n").expect("brief");
        refused(&world, &one, "session 1 has ended");
        at_work(&fixer);
        let dir = later.join("steps/s2");
        fs::create_dir_all(&dir).expect("step dir");
        fs::write(dir.join("brief-own-2.md"), "own 2\n").expect("brief");
        refused(&world, &fixer, "session 1 has ended");

        // With the later run's records lost or at odds, its briefs still
        // refuse both.
        let refuse = |why: &str| {
            for handle in [&one, &fixer] {
                refused(&world, handle, why);
            }
        };
        let (tsv, own) = (later.join(RUN_TSV), later.join("session"));
        let [told, named] = [&tsv, &own].map(|file| fs::read_to_string(file).expect("record"));
        let unsure = tsv.display().to_string();
        fs::remove_file(&tsv).expect("lost");
        refuse(&unsure);
        fs::remove_file(&own).expect("lost");
        refuse(&unsure);
        fs::write(&own, &named).expect("restored");
        for damaged in [
            told.replace(&id(2), ""),
            told.replace(&id(2), &id(1)),
            told.replace("session\t2", "session\t1"),
        ] {
            fs::write(&tsv, damaged).expect("damaged");
            refuse(&unsure);
        }
        fs::write(&tsv, &told).expect("restored");
        refuse("session 1 has ended");
    }

    /// The briefs of another epic's run, whose steps may have the same names,
    /// and of an earlier session's say nothing, whatever records it lost.
    #[test]
    fn another_runs_brief_leaves_a_broken_sessions_owner_its_handle() {
        let (world, [_, one, _]) = looped();
        sessions(&world, &[BROKEN, "-"]);
        for (name, lost) in [("other", "epic"), ("other", RUN_TSV), ("earlier", RUN_TSV)] {
            let run = world.scratch().join(name);
            in_loop(&world, &run, 9);
            fs::write(run.join("epic"), format!("{}\n", world.run.epic())).expect("epic");
            if name == "other" {
                fs::write(run.join("epic"), "x/other#1\n").expect("epic");
                fs::write(run.join("session"), "2 x\n").expect("session");
                fs::write(run.join(RUN_TSV), "epic\tx/other#1\n").expect("run.tsv");
            }
            fs::remove_file(run.join(lost)).expect("lost");
            let dir = run.join("steps/s1");
            fs::create_dir_all(&dir).expect("step dir");
            fs::write(dir.join("brief-own.md"), "own\n").expect("brief");
            put(&["log", "--handle", &one]).expect("at work");
        }
    }

    /// A later run that the loop issued and is gone may have briefed the step.
    #[test]
    fn a_later_run_that_is_gone_refuses_a_broken_sessions_owner() {
        let (world, [_, one, _]) = looped();
        sessions(&world, &[BROKEN, "-"]);
        let looped = world.scratch().join("loop");
        let later = world.scratch().join("run-2");
        in_loop(&world, &later, 2);
        allowance::issue(&looped, 2, None).expect("issued");
        allowance::note_run(&looped, 2, &later).expect("noted");
        put(&["log", "--handle", &one]).expect("at work");
        fs::remove_dir_all(&later).expect("gone");
        refused(&world, &one, &format!("{} is gone", later.display()));
    }

    /// With a record of the session lost or damaged, nothing shows that it is
    /// under way.
    #[test]
    fn a_lost_or_damaged_session_record_refuses_every_handle() {
        let (world, handles) = looped();
        for file in [
            world.run.dir.join("session"),
            world.run.dir.join(RUN_TSV),
            world.scratch().join("loop").join(LEDGER),
        ] {
            let name = file.display().to_string();
            let folder = file.parent().expect("a directory").display().to_string();
            let text = fs::read_to_string(&file).expect("record");
            let named = if name.ends_with(LEDGER) {
                &folder
            } else {
                &name
            };
            let refuse = || {
                for handle in &handles {
                    refused(&world, handle, named);
                }
            };
            fs::remove_file(&file).expect("lost");
            refuse();
            for damaged in [&b""[..], b"what\n", b"\xff\xfe"] {
                fs::write(&file, damaged).expect("damaged");
                refuse();
            }
            // The same number's, in another loop.
            fs::write(&file, text.replace(&id(1), &id(2))).expect("another id");
            refuse();
            // Another session's, in form.
            fs::write(&file, text.replace(&id(1), &id(2)).replace('1', "2")).expect("another");
            refuse();
            fs::write(&file, text).expect("restored");
            for handle in &handles {
                put(&["log", "--handle", handle]).expect("at work");
            }
        }
    }

    /// A run that had no loop when the handle was made has none now.
    #[test]
    fn a_run_that_names_a_loop_after_all_refuses_the_handle() {
        let world = world();
        fs::remove_file(world.run.dir.join(RUN_TSV)).expect("lost");
        let lost = make(&world.run, Some("s1"), Holder::Owner(1)).expect_err("a loop's run");
        assert!(lost.contains(RUN_TSV), "{lost}");
        fs::remove_file(world.run.dir.join(INSTALLATION_FILE)).expect("no loop's");
        let handle = owner(&world.run, "s1");
        put(&["log", "--handle", &handle]).expect("no loop");
        let session = world.run.read("session");
        in_loop(&world, &world.run.dir, 1);
        world.run.write("session", &session).expect("session");
        refused(&world, &handle, RUN_TSV);
    }

    /// A session's names no step, so the caller still does.
    #[test]
    fn a_sessions_handle_stands_for_the_run_alone() {
        let world = world();
        let run = world.run.dir.display().to_string();
        let handle = make(&world.run, None, Holder::Session(1)).expect("handle");
        assert_eq!(
            put(&["step", "--handle", &handle, "start", "s1"]).expect("step"),
            ["step", "--run", &run, "start", "s1"]
        );
        assert_eq!(
            put(&["record", "--handle", &handle, "--step", "s2"]).expect("record"),
            ["record", "--run", &run, "--step", "s2"]
        );
        let settle = put(&["settle", "--handle", &handle]).expect_err("no step");
        assert!(settle.contains("names no step"), "{settle}");
        world
            .run
            .write("session", "2 20260102T000000Z\n")
            .expect("session");
        refused(
            &world,
            &handle,
            "names session 2 20260102T000000Z, not 1 20260101T000000Z",
        );
    }

    #[test]
    fn an_unknown_or_damaged_handle_is_refused() {
        let world = world();
        let handle = owner(&world.run, "s1");
        refused(&world, "s1.own.1.00000000", "unknown");
        for form in ["s1", "../../x", "s1.own.1.00000000/..", "a.b.c.d.e"] {
            refused(&world, form, "it has not the form of one");
        }
        let record = world.scratch().join("locks/handles").join(&handle);
        let text = fs::read_to_string(&record).expect("record");
        fs::write(&record, text.replace("s1", "s2")).expect("record");
        refused(&world, &handle, "its record is damaged");
    }

    #[test]
    fn the_handle_of_an_ended_attempt_is_refused() {
        let world = world();
        let dir = world.run.step_dir("s1").expect("step dir");
        let first = owner(&world.run, "s1");
        fs::write(dir.join("brief-own-2.md"), "own 2\n").expect("brief");
        refused(&world, &first, "owner 1 of step s1 has ended");
        let second = make(&world.run, Some("s1"), Holder::Owner(2)).expect("handle");
        put(&["context", "--handle", &second]).expect("the owner at work");
        fs::write(dir.join(steps::HANDBACK_RECORDED), "x\n").expect("recorded");
        refused(&world, &second, "its hand-back is recorded");
        // The other step's owner is untouched by it.
        put(&["context", "--handle", &owner(&world.run, "s2")]).expect("s2");

        let fixer = Holder::Fixer {
            round: 3,
            attempt: 1,
        };
        let fixer = make(&world.run, Some("s2"), fixer).expect("handle");
        refused(&world, &fixer, "round 3 has no fixer attempt 1");
        let dir = world.run.step_dir("s2").expect("step dir");
        fs::write(dir.join("brief-fix-3.md"), "fix\n").expect("brief");
        put(&["log", "--handle", &fixer]).expect("the fixer at work");
        fs::write(dir.join("fixer-3.md"), "done\n").expect("hand-back");
        refused(&world, &fixer, "handled already");
    }

    #[test]
    fn a_handle_of_another_installation_is_refused() {
        let world = world();
        let handle = owner(&world.run, "s1");
        let own = world.scratch().join("plugin").display().to_string();
        let other = world.scratch().join("other");
        fs::create_dir_all(&other).expect("other");
        set_test_var("CLAUDE_PLUGIN_ROOT", &other.display().to_string());
        refused(&world, &handle, &format!("of the installation at {own}"));
        set_test_var("CLAUDE_PLUGIN_ROOT", &own);
        put(&["context", "--handle", &handle]).expect("its own");

        // One that an older larch made where it kept its locks (#9945).
        let settings = Run::settings().expect("settings");
        let new = lock_dir(&settings).expect("locks").join("handles");
        let temporary = world.scratch().join("temporary");
        set_test_var("TMPDIR", &temporary.display().to_string());
        let older = older_locks(&settings).expect("a place");
        fs::create_dir_all(&older).expect("older");
        fs::rename(&new, older.join("handles")).expect("moved");
        set_test_var("CLAUDE_PLUGIN_ROOT", &other.display().to_string());
        refused(&world, &handle, &format!("of the installation at {own}"));
        set_test_var("CLAUDE_PLUGIN_ROOT", &own);
        world
            .run
            .write(INSTALLATION_FILE, "{\"moved\":1}\n")
            .expect("installation");
        refused(&world, &handle, "keeps another installation now");
    }

    #[test]
    fn a_call_by_handle_reads_and_prints_paths_from_the_run() {
        let world = world();
        let run = world.run.dir.display().to_string();
        let handle = owner(&world.run, "s1");
        put(&["context"]).expect("no handle");
        let line = format!("file {run}/steps/s1/a.md");
        assert_eq!(shown(&line), line, "with explicit arguments, as it was");

        let words = put(&["log", "--handle", &handle, "--file", "steps/s1/a.md"]).expect("log");
        assert_eq!(words[6], format!("{run}/steps/s1/a.md"));
        let words = put(&["log", "--handle", &handle, "--text", "steps/s1 is new"]).expect("log");
        assert_eq!(words[6], "steps/s1 is new");

        assert_eq!(shown(&line), line, "its caller works elsewhere");
        for same in [
            format!("cloned\t{run}/steps/s1/clones/s1-1\tabc"),
            format!("(3 earlier lines in {run}/steps/s1/bgjob/ci.stdout.log)"),
            format!("continuation {run}/continued.md"),
            format!("prompt Read {run}/steps/s1/brief-fix-1.md"),
            format!("run /p/scripts/larch.sh implement-epic log --run {run} --step s1"),
            format!("log --run {run} --step s12"),
            format!("elsewhere {run}2/steps"),
        ] {
            assert_eq!(shown(&same), same);
        }
        for file in ["PR it's.md", "users' guide.md", "it's-a$.md"] {
            let path = world.run.dir.join("steps/s1").join(file);
            let line = shown(&format!(
                "log --handle {handle} --file {} --phase note",
                argument(&path)
            ));
            assert!(line.contains(&run), "{line}");
            let given = of_shell(&line).expect("a command");
            let given: Vec<&str> = given.iter().map(String::as_str).collect();
            let back = put(&given).expect("log");
            assert!(back.contains(&path.display().to_string()), "{back:?}");
        }
        assert_eq!(
            shown(&format!(
                "then `settle --dir {run}/steps/s1 --round 1` and `log --run {run} --step s1`"
            )),
            format!("then `settle --handle {handle} --round 1` and `log --handle {handle}`")
        );
    }

    /// #10670: a quoted command is shortened as a plain one is, and the name of a folder
    /// is no round.
    #[test]
    fn a_line_with_quoted_paths_is_read_as_a_plain_one() {
        for folder in ["round 3 here", ODD_FOLDER] {
            let mut world = world();
            let to = world.scratch().join(folder);
            fs::rename(&world.run.dir, &to).expect("the run's folder");
            world.run.dir = to;
            let (run, step) = (&world.run, world.run.dir.join("steps/s1"));
            let other = argument(&run.dir.join("steps/s2"));
            let (dir, own) = (argument(&run.dir), argument(&step));

            let line = format!(
                "round 3 waits: log --run {dir} --step s1, settle --dir {own}, settle --dir {other}"
            );
            let named = in_text(run, "s1", &line);
            let round = "round 3 (its kind is unknown)";
            assert_eq!(named, line.replacen("round 3", round, 1));
            let raw = format!("{}/a.md: round 3", run.dir.display());
            assert_eq!(
                in_text(run, "s1", &raw),
                format!("{raw} (its kind is unknown)")
            );

            let handle = owner(run, "s1");
            put(&["log", "--handle", &handle]).expect("log");
            assert_eq!(
                shown(&line),
                format!(
                    "round 3 waits: log --handle {handle}, settle --handle {handle}, settle --dir {other}"
                )
            );
        }
    }

    /// What no verb takes back, the caller opens itself: it stays absolute.
    #[test]
    fn a_path_the_caller_opens_itself_stays_absolute() {
        let world = world();
        let run = world.run.dir.display().to_string();
        let session = make(&world.run, None, Holder::Session(1)).expect("handle");
        let file = world.run.dir.join("steps/continue.md");
        fs::write(
            &file,
            "#### Where the run stands\n\nIt runs.\n\n#### First\n\nRun `next`.\n\n#### Instructions\n\nnone.\n",
        )
        .expect("continuation");
        let read = printed(&[
            "continuation-read",
            "--handle",
            &session,
            "--file",
            "steps/continue.md",
        ]);
        let continued = read
            .iter()
            .find_map(|line| line.strip_prefix("continuation "))
            .unwrap_or_else(|| panic!("{read:?}"));
        assert!(Path::new(continued).is_file(), "{continued}");
        assert!(continued.starts_with(&run), "{continued}");

        let jobs = world.run.step_dir("s1").expect("step dir").join("bgjob");
        fs::create_dir_all(&jobs).expect("bgjob");
        fs::write(
            jobs.join("check-1.result.env"),
            "BGJOB_RC=1\nBGJOB_ELAPSED_S=7\nSTEP=check-1\n",
        )
        .expect("result");
        fs::write(jobs.join("check-1.stdout.log"), "a line\n".repeat(2_000)).expect("log");
        fs::write(jobs.join("check-1.stderr.log"), "why\n").expect("log");
        fs::write(jobs.join("torn-1.result.env"), "BGJOB_R").expect("damaged");
        let owner = owner(&world.run, "s1");
        let wait = |job: &str| printed(&["wait", "--handle", &owner, "--job", job]);
        let failed = wait("check-1");
        let jobs = jobs.display();
        assert_eq!(failed[1], "failed check-1 rc 1 7 s");
        assert!(
            failed[2].ends_with(&format!(" earlier lines in {jobs}/check-1.stdout.log)")),
            "{}",
            failed[2]
        );
        assert!(
            failed.contains(&format!("stderr {jobs}/check-1.stderr.log")),
            "{failed:?}"
        );
        assert_eq!(
            wait("torn-1")[1],
            format!("unreadable torn-1: {jobs}/torn-1.result.env is damaged")
        );
    }
}
