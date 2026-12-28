//! #10050: a handle in place of `--run` and `--step`. It stands for the same
//! arguments, each kind of stale or foreign handle is refused with nothing
//! changed, and what a call by handle prints names the run by it.
#[cfg(test)]
mod handle_tests {
    use super::super::{World, names};
    use crate::implement_epic_commands::{
        Run,
        bindings::set_test_var,
        handles::{Holder, expand, make, shown},
        steps,
    };
    use larch_core::implement_epic::{
        forge::ForgeKind,
        installation::INSTALLATION_FILE,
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
        let before = files(world.scratch());
        let error = put(&["log", "--handle", handle, "--phase", "note", "--text", "x"])
            .expect_err("a refusal");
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
        refused(&world, &handle, "its run is of session 2");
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

        assert_eq!(shown(&line), "file steps/s1/a.md");
        for same in [
            format!("cloned\t{run}/steps/s1/clones/s1-1\tabc"),
            format!("prompt Read {run}/steps/s1/brief-fix-1.md"),
            format!("run /p/scripts/larch.sh implement-epic log --run {run} --step s1"),
            format!("log --run {run} --step s12"),
            format!("elsewhere {run}2/steps"),
        ] {
            assert_eq!(shown(&same), same);
        }
        assert_eq!(
            shown(&format!(
                "then `settle --dir {run}/steps/s1 --round 1` and `log --run {run} --step s1`"
            )),
            format!("then `settle --handle {handle} --round 1` and `log --handle {handle}`")
        );
    }
}
