//! The checkpoint a run was made from (#9740): under protocol 3 no session
//! writes over a state that it never loaded, on both fake forges.
#[cfg(test)]
mod bound_checkpoint_tests {
    use super::super::{
        block_on, names,
        session_command::session_command_tests::{Host, KINDS},
    };
    use crate::implement_epic_commands::{Run, binding::Pace, checkpoint::checkpoint_with};
    use larch_core::implement_epic::{blocks, forge::ForgeKind, table::StepState};
    use larch_test_support::LostWrite;

    fn checkpoint(host: &Host, run: &Run) -> Result<Vec<String>, String> {
        block_on(checkpoint_with(
            host.looped.world.dyn_forge(),
            &Pace::fake(0),
            run,
            None,
            false,
            false,
            None,
        ))
        .map(|outcome| outcome.lines)
    }

    fn body(host: &Host, kind: ForgeKind) -> String {
        host.looped.world.forge.state().issues[names(kind).epic]
            .body
            .clone()
    }

    fn set_body(host: &Host, kind: ForgeKind, body: String) {
        let mut state = host.looped.world.forge.state();
        state.issues.get_mut(names(kind).epic).expect("epic").body = body;
    }

    fn state_of(run: &Run, step: &str) -> StepState {
        run.table().expect("table").get(step).expect("step").state
    }

    /// Acceptance 3. Both sessions loaded one checkpoint. The first records a
    /// completed child, and the one that started later can't write its older
    /// table over it; once it has loaded that, it keeps the child's end.
    #[test]
    fn a_session_writes_over_no_state_it_never_loaded() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "-"), ("b", "-")]).begun();
            let other = Host::session(&host.looped, 2, None);
            host.finish("a");
            checkpoint(&host, &host.run).expect("the first writes");
            let before = body(&host, kind);
            let first = host.run.read_kept("session").expect("session");
            let first = first.split_whitespace().nth(1).expect("key");
            let time = first.split('-').next().expect("a time");
            // It started later, and then in the same second.
            for key in ["20990101T000000Z-ffff".to_owned(), format!("{time}-ffff")] {
                other
                    .write("session", &format!("2 {key}\n"))
                    .expect("session");
                let why = checkpoint(&host, &other).expect_err("stale");
                assert!(why.contains("a state that this run never loaded"), "{why}");
                assert_eq!(body(&host, kind), before);
            }
            let loaded = Host::session(&host.looped, 2, None);
            assert_eq!(state_of(&loaded, "a"), StepState::Done);
            checkpoint(&host, &loaded).expect("loaded");
            let state = blocks::read_block(&body(&host, kind), "state").expect("state");
            assert!(state.contains("done"), "{state}");
            assert!(checkpoint(&host, &host.run).is_err());
        }
    }

    /// A write whose answer was lost, or after which the session broke off, is
    /// the run's own; what the operator changes beside the state is no revision.
    #[test]
    fn a_run_knows_its_own_state_again() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "-")]).begun();
            for lost in [LostWrite::Applied, LostWrite::Dropped] {
                host.run.log("-", "- a line").expect("log");
                let lists = &host.looped.world.forge;
                lists.state().lost_writes.push_back(lost);
                checkpoint(&host, &host.run).expect("the answer was lost");
            }
            // It broke off between the write and what it keeps of it.
            let kept = host.run.read_kept("revision").expect("revision");
            assert_eq!(kept.lines().count(), 2);
            host.finish("a");
            checkpoint(&host, &host.run).expect("written");
            let written = host.run.read_kept("revision").expect("revision");
            assert_ne!(written, kept);
            host.run
                .write("revision", &format!("{kept}{written}"))
                .expect("revision");
            checkpoint(&host, &host.run).expect("its own write");
            // The browser ends each line its own way.
            let edited = format!("{}\nThe operator's line.\n", body(&host, kind));
            set_body(&host, kind, edited.replace('\n', "\r\n"));
            checkpoint(&host, &host.run).expect("the operator's edit");
            assert!(body(&host, kind).contains("The operator's line."));
            host.run.write("revision", "").expect("revision");
            assert!(checkpoint(&host, &host.run).is_err());
        }
    }

    /// The state folded into comments is the one the run wrote.
    #[test]
    fn a_folded_state_is_known_again() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "-"), ("b", "-")]).begun();
            let long = format!("{}\n{}", "e".repeat(60_000), body(&host, kind));
            set_body(&host, kind, long);
            let mut table = host.run.table().expect("table");
            table.get_mut("a").expect("a").note = "n ".repeat(4_000).trim_end().to_owned();
            host.run.save_table(&table).expect("table");
            for _ in 0..2 {
                let lines = checkpoint(&host, &host.run).expect("checkpoint").join("\n");
                let folded = !lines.contains("fold none");
                assert_eq!(folded, kind == ForgeKind::GitHub, "{lines}");
            }
        }
    }

    /// A copy of the run directory writes nothing; the directory itself does, by
    /// any path to it.
    #[test]
    fn a_copied_run_directory_writes_nothing() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "-")]).begun();
            let name = host.run.dir.file_name().expect("name").to_owned();
            let name = name.into_string().expect("text");
            host.run.log("-", "- a line").expect("log");
            let before = body(&host, kind);
            for copied in ["copied".to_owned(), format!("{name} ")] {
                let dir = host.run.dir.with_file_name(copied);
                copy_tree(&host.run.dir, &dir);
                let copy = Run { dir };
                for _ in 0..2 {
                    let why = checkpoint(&host, &copy).expect_err("a copy");
                    assert!(why.contains("was copied or moved"), "{why}");
                    assert_eq!(body(&host, kind), before);
                }
            }
            let link = host.run.dir.with_file_name("linked");
            std::os::unix::fs::symlink(&host.run.dir, &link).expect("link");
            checkpoint(&host, &Run { dir: link }).expect("the same directory");
            checkpoint(&host, &host.run).expect("its own");
        }
    }

    fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).expect("directory");
        for entry in std::fs::read_dir(from).expect("entries") {
            let path = entry.expect("entry").path();
            let there = to.join(path.file_name().expect("name"));
            if path.is_dir() {
                copy_tree(&path, &there);
            } else {
                std::fs::copy(&path, there).expect("copy");
            }
        }
    }
}
