//! Deleting a merged step's clones (#9250) on both forges, and freeing the
//! build output of an open step's ended agents (#9467).
#[cfg(test)]
mod cleanup_tests {
    use super::super::{
        FakeWorkspace, World, block_on, check,
        left_jobs::left_jobs_tests::{leave_in, leave_running, processes},
        lines,
        loop_ledger::loop_ledger_tests::{Loop, finished, value},
        names,
    };
    use crate::implement_epic_commands::{
        BriefArgs, COUNTED_FILE, CleanArgs, Run, TABLES_READ, allowance,
        bindings::{set_test_var, set_test_working_directories},
        checkpoint::checkpoint,
        cleaning::{self, Found, Pass, ROOTS_LISTED, clean_step, clean_step_until, hold_clones},
        clone::claim,
        landing::{land, record_landing},
        leftover,
        programs::set_test_programs,
        recovering::held,
        removing::Entry,
        steps,
        unfinished::{Identity, KEPT_HERE, begin},
    };
    use larch_core::{
        ExternalProcessRunner, HeldFile, ProcessCancellation, ProcessFuture, ProcessRequest,
        implement_epic::{
            ci::Conclusion,
            forge::{ChangeState, ForgeKind},
            handback::{recording::digest, v2::parse_owner_v2},
            ledger::{LedgerRow, render_ledger},
            table::{StateTable, Step, StepKind, StepState, render_list},
        },
    };
    use larch_test_support::{
        CallHook, OnTerm, ProcessOutputBuilder, RecordedGit, git, recorded_merge,
    };
    use std::{
        collections::BTreeMap,
        fmt::Write as _,
        fs,
        path::{Path, PathBuf},
        sync::Arc,
        time::{Duration, Instant},
    };

    const GROUP: &str = "cleanup";
    const HEAD: &str = "abcdef1234abcdef1234abcdef1234abcdef1234";

    const RECORDS: [&str; 6] = [
        "log.md",
        "handback.md",
        "brief-implement.md",
        "findings-1.md",
        "answers-1.md",
        "bgjob-land/status",
    ];

    /// A world with step `s1` in `state` on one PR at [`HEAD`], green CI.
    fn world(kind: ForgeKind, state: StepState) -> (World, String) {
        set_test_programs(Arc::new(RecordedGit::new(GROUP)));
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        world.forge.add_project(n.app);
        let pr = format!("{}{}7", n.app, n.change);
        world.forge.add_change(&pr, "feature", HEAD);
        world
            .forge
            .script_checks(n.app, HEAD, vec![vec![check("test", Conclusion::Success)]]);
        let mut step = Step::new("s1", StepKind::Issue, Some(&format!("{}#2", n.app)));
        step.state = state;
        step.mr = vec![pr.clone()];
        step.head = vec![HEAD.to_owned()];
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
        (world, pr)
    }

    /// What cargo leaves in `clone`: 4096 bytes, and its mark, empty.
    fn build(clone: &Path) {
        fs::create_dir_all(clone.join("target/debug")).expect("target");
        fs::write(clone.join("target/debug/larch"), vec![0_u8; 4096]).expect("binary");
        fs::write(clone.join("target/CACHEDIR.TAG"), "").expect("mark");
    }

    /// One process works on this machine, in `directory`; with none, those that do.
    fn works_in(directory: Option<&Path>) {
        let real = directory.map(|directory| directory.canonicalize().expect("directory"));
        set_test_working_directories(real.map(|directory| vec![directory]));
    }

    /// [`clone_in`] with scratch files, as an agent keeps them.
    fn repo_in(step_dir: &Path, word: &str) -> std::path::PathBuf {
        let clone = clone_in(step_dir, word);
        fs::create_dir_all(clone.join(".git/scratch")).expect("scratch");
        clone
    }

    /// Write `name` in a step directory with `text`, `age` seconds ago.
    fn put_aged(step_dir: &Path, name: &str, text: &str, age: u64) {
        let path = step_dir.join(name);
        fs::write(&path, text).expect(name);
        fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|file| {
                file.set_modified(
                    std::time::SystemTime::now() - std::time::Duration::from_secs(age),
                )
            })
            .expect("time");
    }

    /// The checkpoint's lines on the step's clones.
    fn checkpoint_cleaning(world: &World) -> Vec<String> {
        let outcome = block_on(checkpoint(
            world.dyn_forge(),
            &world.run,
            None,
            false,
            false,
        ))
        .expect("checkpoint");
        outcome
            .lines
            .into_iter()
            .filter(|line| {
                ["removed ", "freed ", "busy ", "kept "]
                    .iter()
                    .any(|word| line.starts_with(word))
            })
            .collect()
    }

    /// A clone whose build output is gone and whose rest is there.
    fn assert_only_build_output_gone(clone: &Path) {
        assert!(!clone.join("target").exists(), "{}", clone.display());
        assert!(clone.join(".git/HEAD").is_file());
        assert!(clone.join(".git/scratch").is_dir());
    }

    /// The forge shows `pr` merged, at the head it has.
    fn merge(world: &World, pr: &str) {
        let mut state = world.forge.state();
        let change = state.changes.get_mut(pr).expect("change");
        change.state = ChangeState::Merged;
        drop(state);
    }

    /// A clone, a new repository, with a build tree under a step directory,
    /// beside its records.
    fn clone_in(step_dir: &Path, word: &str) -> std::path::PathBuf {
        let clone = cleaning::new_clone_dir(step_dir, word).expect("clone dir");
        git(&clone, &["init", "-q"]);
        build(&clone);
        for record in RECORDS {
            let path = step_dir.join(record);
            fs::create_dir_all(path.parent().expect("parent")).expect("record dir");
            if !path.exists() {
                fs::write(&path, "kept\n").expect("record");
            }
        }
        clone
    }

    fn args(world: &World) -> CleanArgs {
        CleanArgs {
            run: world.run.dir.clone(),
            step: "s1".to_owned(),
            prs: Vec::new(),
        }
    }

    fn assert_records_kept(step_dir: &Path) {
        for record in RECORDS {
            assert!(step_dir.join(record).is_file(), "{record} was deleted");
        }
    }

    #[test]
    fn a_merged_step_s_clones_go_and_its_records_stay() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, pr) = world(kind, StepState::Doing);
            let dir = world.run.step_dir("s1").expect("dir");
            let implement = clone_in(&dir, "implement");
            let review = clone_in(&dir, "review");
            assert!(implement.ends_with("clones/implement-1"));
            assert!(
                cleaning::clean(&args(&world)).is_err(),
                "a doing step with an open PR is no merged step"
            );
            assert!(implement.is_dir());
            merge(&world, &pr);
            let mut table = world.run.table().expect("table");
            table.get_mut("s1").expect("s1").state = StepState::Merged;
            world.run.save_table(&table).expect("table");
            let cleaned = lines(cleaning::clean(&args(&world)));
            for clone in [&implement, &review] {
                assert!(cleaned.contains(&removed(clone)), "{cleaned:?}");
                assert_removed(&cleaned, clone);
            }
            assert!(freed(&cleaned) > 8192, "{cleaned:?}");
            assert!(!implement.exists() && !review.exists());
            assert_records_kept(&dir);
            let again = lines(cleaning::clean(&args(&world)));
            assert_eq!(again, ["freed s1 0"]);
        }
    }

    #[test]
    fn a_driver_landing_frees_every_session_s_clones_of_the_step() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, _) = world(kind, StepState::Agreed);
            let dir = world.run.step_dir("s1").expect("dir");
            super::super::reviewed_at(&dir, HEAD);
            let file = format!("{}:{HEAD}:.gitlab-ci.yml", names(kind).app);
            let text = b"test: {}".to_vec();
            world.forge.state().contents.insert(file, text);
            let fix = clone_in(&dir, "fix");
            // An earlier session of the same epic, and a run of another epic.
            let earlier = Run {
                dir: world.scratch().join("earlier"),
            };
            fs::create_dir_all(&earlier.dir).expect("earlier");
            earlier
                .write("epic", &world.run.read("epic"))
                .expect("epic");
            earlier.write("protocol", "2\n").expect("protocol");
            let earlier_dir = earlier.step_dir("s1").expect("dir");
            let old = clone_in(&earlier_dir, "implement");
            let other = Run {
                dir: world.scratch().join("other"),
            };
            fs::create_dir_all(&other.dir).expect("other");
            other.write("epic", "o/other#9\n").expect("epic");
            let foreign = clone_in(&other.step_dir("s1").expect("dir"), "implement");
            let output = block_on(land(
                world.dyn_forge(),
                &world.pace,
                &world.run,
                &FakeWorkspace::default(),
                "s1",
            ))
            .expect("land");
            assert_eq!(output.last().map(String::as_str), Some("merged s1"));
            block_on(record_landing(
                world.dyn_forge(),
                &world.run,
                "s1",
                &output.join("\n"),
            ))
            .expect("record");
            let cleaned = lines(cleaning::clean(&args(&world)));
            for gone in [&fix, &old] {
                assert!(!gone.exists(), "{cleaned:?}");
                assert!(
                    cleaned
                        .iter()
                        .any(|line| line.starts_with(&format!("removed {} ", gone.display())))
                );
            }
            assert!(foreign.is_dir(), "another epic's run is no scratch root");
            assert_records_kept(&dir);
            assert_records_kept(&earlier_dir);
        }
    }

    #[test]
    fn an_owner_landing_cleans_once_its_prs_read_merged() {
        let (world, pr) = world(ForgeKind::GitHub, StepState::Agreed);
        let dir = world.run.step_dir("s1").expect("dir");
        let clone = clone_in(&dir, "implement");
        assert!(cleaning::clean(&args(&world)).is_err());
        assert!(clone.is_dir());
        merge(&world, &pr);
        // The owner that lands its step cleans while it is still listed.
        world.run.write("running", "s1\n").expect("running");
        let cleaned = lines(cleaning::clean(&args(&world)));
        assert!(freed(&cleaned) > 4096, "{cleaned:?}");
        assert!(!clone.exists());
    }

    #[test]
    fn clean_frees_the_clones_the_clone_verb_claims_for_the_step_alone() {
        let (world, pr) = world(ForgeKind::GitHub, StepState::Merged);
        merge(&world, &pr);
        let steps = world.run.dir.join("steps");
        let (claimed, name) = claim(
            &cleaning::clones_dir(&steps.join("s1")).expect("clones"),
            "s1",
        )
        .expect("claim");
        assert_eq!(name, "s1-1");
        git(&claimed, &["init", "-q"]);
        build(&claimed);
        let (decoy, _) = claim(
            &cleaning::clones_dir(&steps.join("s10")).expect("clones"),
            "s10",
        )
        .expect("claim");
        let cleaned = lines(cleaning::clean(&args(&world)));
        assert_removed(&cleaned, &claimed);
        assert!(decoy.is_dir(), "step s10's clone is no clone of s1");
    }

    #[cfg(unix)]
    #[test]
    fn no_path_outside_the_recorded_clone_paths_is_deleted() {
        let (world, pr) = world(ForgeKind::GitHub, StepState::Merged);
        merge(&world, &pr);
        let outside = world.scratch().join("outside");
        fs::create_dir_all(&outside).expect("outside");
        fs::write(outside.join("keep.txt"), "mine").expect("keep");
        // A clone directory that is a symlink out of the run is refused.
        let earlier = world.scratch().join("earlier");
        fs::create_dir_all(earlier.join("steps/s1")).expect("earlier");
        fs::write(earlier.join("epic"), world.run.read("epic")).expect("epic");
        fs::write(earlier.join("protocol"), "2\n").expect("protocol");
        std::os::unix::fs::symlink(&outside, earlier.join("steps/s1/clones")).expect("link");
        // A symlink inside the clones directory goes, but not what it names.
        let dir = world.run.step_dir("s1").expect("dir");
        fs::create_dir_all(dir.join("clones")).expect("clones");
        let link = dir.join("clones/link");
        std::os::unix::fs::symlink(&outside, &link).expect("link");
        // Files beside the clones directory are no clone.
        fs::create_dir_all(dir.join("notes")).expect("notes");
        let cleaned = lines(cleaning::clean(&args(&world)));
        assert!(
            cleaned.contains(&format!(
                "kept {} not a directory of the run",
                earlier.join("steps/s1/clones").display()
            )),
            "{cleaned:?}"
        );
        assert!(fs::symlink_metadata(&link).is_err());
        assert_eq!(
            fs::read_to_string(outside.join("keep.txt")).expect("kept"),
            "mine"
        );
        assert!(dir.join("notes").is_dir());
        let bad = CleanArgs {
            run: world.run.dir.clone(),
            step: "../s1".to_owned(),
            prs: Vec::new(),
        };
        assert!(cleaning::clean(&bad).is_err());
    }

    #[test]
    fn a_busy_clone_is_kept_and_the_next_checkpoint_frees_it() {
        let (world, pr) = world(ForgeKind::GitHub, StepState::Merged);
        merge(&world, &pr);
        let dir = world.run.step_dir("s1").expect("dir");
        let clone = clone_in(&dir, "check");
        works_in(Some(&clone));
        let busy = block_on(clean_step(world.dyn_forge(), &world.run, "s1", &[])).expect("clean");
        works_in(None);
        assert!(
            busy.contains(&format!("busy {} process", clone.display())),
            "{busy:?}"
        );
        assert!(clone.is_dir());
        let outcome = block_on(checkpoint(
            world.dyn_forge(),
            &world.run,
            None,
            false,
            false,
        ))
        .expect("checkpoint");
        assert!(
            outcome
                .lines
                .iter()
                .any(|line| line.starts_with(&format!("removed {} ", clone.display()))),
            "{:?}",
            outcome.lines
        );
        assert!(!clone.exists());
        assert_records_kept(&dir);
    }

    fn kept(clone: &Path, who: &str) -> String {
        format!(
            "kept {} {who} may be at work",
            clone.join("target").display()
        )
    }

    fn removed(clone: &Path) -> String {
        format!("removed {} 4096", clone.join("target").display())
    }

    /// The bytes of the last line, `freed s1 <bytes>`.
    fn freed(cleaned: &[String]) -> u64 {
        let bytes = cleaned
            .last()
            .and_then(|line| line.strip_prefix("freed s1 "));
        bytes.expect("freed").parse().expect("bytes")
    }

    /// The whole clone went.
    fn assert_removed(cleaned: &[String], clone: &Path) {
        let start = format!("removed {} ", clone.display());
        assert!(
            cleaned.iter().any(|line| line.starts_with(&start)),
            "{cleaned:?}"
        );
        assert!(!clone.exists(), "{cleaned:?}");
    }

    /// The whole clone stayed, `why`.
    fn assert_kept(cleaned: &[String], clone: &Path, why: &str) {
        let start = format!("kept {} {why}", clone.display());
        assert!(
            cleaned.iter().any(|line| line.starts_with(&start)),
            "{cleaned:?}"
        );
        assert!(clone.join("target/debug/larch").is_file(), "{cleaned:?}");
        assert!(clone.join(".git/HEAD").is_file(), "{cleaned:?}");
    }

    /// Unpack `archive` in `place`, as `tar -xzf` does.
    fn unpack(archive: &Path, place: &Path) {
        let file = fs::File::open(archive).expect("archive");
        let mut saved = tar::Archive::new(flate2::read::GzDecoder::new(file));
        saved.set_preserve_permissions(true);
        saved.unpack(place).expect("unpacked");
    }

    /// The archive of the clone's work, saved for `why`, unpacked.
    fn unpacked(world: &World, cleaned: &[String], clone: &Path, why: &str) -> PathBuf {
        let name = clone.file_name().expect("name");
        let step_dir = clone
            .parent()
            .and_then(Path::parent)
            .expect("step directory");
        let archive = step_dir.join("leftover").join(name).join("clone.tar.gz");
        let saved = format!("saved {} {} {why}", clone.display(), archive.display());
        assert!(cleaned.contains(&saved), "{cleaned:?}");
        assert!(!clone.exists(), "{cleaned:?}");
        let back = world.scratch().join("back");
        fs::create_dir_all(&back).expect("back");
        unpack(&archive, &back);
        back.join(name)
    }

    /// A clean clone whose one commit is on its remote branch, which ignores
    /// `target` and `notes`, with build output.
    fn pushed_in(step_dir: &Path, word: &str) -> PathBuf {
        let clone = repo_in(step_dir, word);
        fs::write(clone.join(".gitignore"), "/target\n/notes\n").expect("ignore");
        commit(&clone, "one");
        git(&clone, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        clone
    }

    /// Step `s1` merged, on the forge too, and its directory.
    fn merged_world() -> (World, PathBuf) {
        let (world, pr) = world(ForgeKind::GitHub, StepState::Merged);
        merge(&world, &pr);
        let dir = world.run.step_dir("s1").expect("dir");
        (world, dir)
    }

    #[test]
    fn a_checkpoint_frees_an_ended_owners_build_output_alone() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, _) = world(kind, StepState::Review);
            let dir = world.run.step_dir("s1").expect("dir");
            let clone = repo_in(&dir, "s1");
            let fix = repo_in(&dir, "fix");
            let earlier = Run {
                dir: world.scratch().join("earlier"),
            };
            fs::create_dir_all(&earlier.dir).expect("earlier");
            earlier
                .write("epic", &world.run.read("epic"))
                .expect("epic");
            earlier.write("protocol", "2\n").expect("protocol");
            let earlier_dir = earlier.step_dir("s1").expect("dir");
            let old = repo_in(&earlier_dir, "s1");
            // The earlier session's owner handed nothing back, and owner 2
            // here is newer than its predecessor's hand-back.
            fs::remove_file(earlier_dir.join("handback.md")).expect("handback");
            put_aged(&earlier_dir, "brief-own.md", "brief\n", 90);
            put_aged(&dir, "brief-own.md", "brief\n", 90);
            put_aged(&dir, "handback.md", "kept\n", 60);
            put_aged(&dir, "brief-own-2.md", "brief\n", 30);
            // Every clone was made after these briefs.
            world.run.write("running", "s1\n").expect("running");
            assert_eq!(
                checkpoint_cleaning(&world),
                [kept(&old, "its owner"), "freed s1 0".to_owned()]
            );
            // Given up, the owner may still be at work: kept, and said.
            world.run.write("running", "").expect("running");
            let given_up = checkpoint_cleaning(&world);
            assert_eq!(given_up.len(), 4, "{given_up:?}");
            for path in [&clone, &fix] {
                assert!(given_up.contains(&kept(path, "its owner")), "{given_up:?}");
                assert!(path.join("target/debug/larch").is_file());
            }
            // Handed back for good, but a fixer of it may still run, in its
            // own clone or its owner's: its log says so, or cannot be read.
            put_aged(&dir, "handback.md", &handback("escalate"), 10);
            for log in [&b"- 2026-01-02T00:00:00Z start: s1 fix 2\n"[..], b"\xff\n"] {
                fs::write(dir.join("log.md"), log).expect("log");
                let open = checkpoint_cleaning(&world);
                assert!(open.contains(&kept(&fix, "a fixer")), "{open:?}");
                assert!(open.contains(&kept(&clone, "a fixer")), "{open:?}");
                assert!(fix.join("target/debug/larch").is_file());
                assert!(clone.join("target/debug/larch").is_file());
            }
            fs::write(dir.join("log.md"), "").expect("log");
            assert_eq!(
                checkpoint_cleaning(&world),
                [
                    kept(&old, "its owner"),
                    removed(&fix),
                    removed(&clone),
                    "freed s1 8192".to_owned(),
                ]
            );
            assert_only_build_output_gone(&clone);
            assert_only_build_output_gone(&fix);
            assert!(old.join("target/debug/larch").is_file());
            assert_records_kept(&dir);
            // An earlier session's owner that handed back ended too.
            fs::write(earlier_dir.join("handback.md"), "kept\n").expect("handback");
            assert_eq!(
                checkpoint_cleaning(&world),
                [removed(&old), "freed s1 4096".to_owned()]
            );
            assert_only_build_output_gone(&old);
            assert_eq!(checkpoint_cleaning(&world), [""; 0]);
        }
    }

    /// An owner's hand-back in form.
    fn handback(verdict: &str) -> String {
        let (escalate, next, left) = if verdict == "more" {
            ("none", "first review", "the review")
        } else {
            ("stuck no way on", "-", "none")
        };
        format!(
            "step: s1\nverdict: {verdict}\nmr: -\nhead: -\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: -\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 0\nblocking: -\nother: -\ncapped: 0\ndecided_alone: 0\nescalate: {escalate}\nfound: none\nnext: {next}\nleft: {left}\n"
        )
    }

    /// An owner that hands back `more` leaves its successor what it built:
    /// kept between the two and while the successor works, and freed once an
    /// owner hands back for good.
    #[test]
    fn a_checkpoint_keeps_the_build_output_a_successor_goes_on_with() {
        let (world, _) = world(ForgeKind::GitHub, StepState::Doing);
        let dir = world.run.step_dir("s1").expect("dir");
        let clone = repo_in(&dir, "s1");
        put_aged(&dir, "brief-own.md", "brief\n", 90);
        world.run.write("running", "").expect("running");
        // One out of form ends no step either.
        for text in [handback("more"), "back\n".to_owned()] {
            fs::write(dir.join("handback.md"), text).expect("handback");
            assert_eq!(
                checkpoint_cleaning(&world),
                [kept(&clone, "a successor"), "freed s1 0".to_owned()]
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(dir.join("brief-own-2.md"), "brief\n").expect("brief");
        world.run.write("running", "s1\n").expect("running");
        assert_eq!(checkpoint_cleaning(&world), [""; 0]);
        assert!(clone.join("target/debug/larch").is_file());
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(dir.join("handback.md"), handback("escalate")).expect("handback");
        world.run.write("running", "").expect("running");
        assert_eq!(
            checkpoint_cleaning(&world),
            [removed(&clone), "freed s1 4096".to_owned()]
        );
        assert_only_build_output_gone(&clone);
    }

    /// A step whose name starts as a fixer's clone does keeps its owner's
    /// build output for the successor too.
    #[test]
    fn a_step_named_like_a_fixer_keeps_its_owners_build_output() {
        for name in ["fix", "fix-1", "fix-parser"] {
            let (world, _) = world(ForgeKind::GitHub, StepState::Doing);
            let mut table = world.run.table().expect("table");
            let mut step = table.get("s1").expect("s1").clone();
            step.name = name.to_owned();
            table = StateTable::new(vec![step]);
            world.run.save_table(&table).expect("table");
            let dir = world.run.step_dir(name).expect("dir");
            let clone = repo_in(&dir, name);
            put_aged(&dir, "brief-own.md", "brief\n", 90);
            // Its clone was handed to round 1's fixer, whose work was taken in.
            put_aged(
                &dir,
                "brief-fix-1.md",
                &format!("in the clone at {}. When\n", clone.display()),
                80,
            );
            if name != "fix" {
                put_aged(&dir, "fixer-1.md", "round\n", 70);
                put_aged(&dir, "answers-1.md", "kept\n", 70);
            }
            let text = handback("more").replace("step: s1", &format!("step: {name}"));
            fs::write(dir.join("handback.md"), text).expect("handback");
            world.run.write("running", "").expect("running");
            assert_eq!(
                checkpoint_cleaning(&world),
                [kept(&clone, "a successor"), format!("freed {name} 0")],
                "{name}"
            );
        }
    }

    /// Briefing a successor frees its predecessor's fixers' clones, and in an
    /// earlier session's run its own, with no hand-back of the predecessor's;
    /// in this run the predecessor's own waits for the successor.
    #[test]
    fn a_checkpoint_frees_a_replaced_owners_build_output() {
        let (world, _) = world(ForgeKind::GitHub, StepState::Doing);
        let dir = world.run.step_dir("s1").expect("dir");
        let earlier = Run {
            dir: world.scratch().join("earlier"),
        };
        fs::create_dir_all(&earlier.dir).expect("earlier");
        earlier
            .write("epic", &world.run.read("epic"))
            .expect("epic");
        earlier.write("protocol", "2\n").expect("protocol");
        let earlier_dir = earlier.step_dir("s1").expect("dir");
        let old = repo_in(&earlier_dir, "s1");
        let first = repo_in(&dir, "s1");
        let fix = repo_in(&dir, "fix");
        for step_dir in [&dir, &earlier_dir] {
            fs::remove_file(step_dir.join("handback.md")).expect("handback");
            put_aged(step_dir, "brief-own.md", "brief\n", 90);
        }
        world.run.write("running", "s1\n").expect("running");
        assert_eq!(
            checkpoint_cleaning(&world),
            [kept(&old, "its owner"), "freed s1 0".to_owned()]
        );
        // Its fixer may still push: the fixer's clone alone waits.
        fs::write(
            dir.join("log.md"),
            "- 2026-01-02T00:00:00Z start: s1 fix 2\n",
        )
        .expect("log");
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(dir.join("brief-own-2.md"), "brief\n").expect("brief");
        std::thread::sleep(std::time::Duration::from_millis(20));
        let successor = repo_in(&dir, "s1");
        fs::remove_file(dir.join("handback.md")).expect("handback");
        assert_eq!(
            checkpoint_cleaning(&world),
            [
                kept(&fix, "a fixer"),
                removed(&old),
                "freed s1 4096".to_owned(),
            ]
        );
        assert!(first.join("target/debug/larch").is_file());
        assert_only_build_output_gone(&old);
        fs::write(dir.join("log.md"), "").expect("log");
        assert_eq!(
            checkpoint_cleaning(&world),
            [removed(&fix), "freed s1 4096".to_owned()]
        );
        assert!(successor.join("target/debug/larch").is_file());
    }

    /// A newer brief a symlink leads to, through an earlier session's step
    /// directory or as a brief file, does not end the owner at work.
    #[cfg(unix)]
    #[test]
    fn a_symlinked_brief_ends_no_owner_at_work() {
        let (world, _) = world(ForgeKind::GitHub, StepState::Doing);
        let dir = world.run.step_dir("s1").expect("dir");
        let clone = repo_in(&dir, "s1");
        fs::remove_file(dir.join("handback.md")).expect("handback");
        put_aged(&dir, "brief-own.md", "brief\n", 90);
        world.run.write("running", "s1\n").expect("running");
        std::thread::sleep(std::time::Duration::from_millis(20));
        let outside = world.scratch().join("outside");
        fs::create_dir_all(outside.join("clones")).expect("outside");
        fs::write(outside.join("brief-own.md"), "newer\n").expect("brief");
        let earlier = world.scratch().join("earlier");
        fs::create_dir_all(earlier.join("steps")).expect("earlier");
        fs::write(earlier.join("epic"), world.run.read("epic")).expect("epic");
        fs::write(earlier.join("protocol"), "2\n").expect("protocol");
        let link = earlier.join("steps/s1");
        std::os::unix::fs::symlink(&outside, &link).expect("link");
        assert_eq!(
            checkpoint_cleaning(&world),
            [
                format!("kept {} not a directory of the run", link.display()),
                "freed s1 0".to_owned(),
            ]
        );
        assert!(clone.join("target/debug/larch").is_file());
        fs::remove_file(&link).expect("unlink");
        std::os::unix::fs::symlink(outside.join("brief-own.md"), dir.join("brief-own-2.md"))
            .expect("link");
        assert_eq!(checkpoint_cleaning(&world), [""; 0]);
        assert!(clone.join("target/debug/larch").is_file());
    }

    /// While the owner works, a checkpoint frees an ended fixer's clone that
    /// `fixer-check` left busy, and no other.
    #[test]
    fn a_checkpoint_frees_an_ended_fixers_build_output_while_its_owner_works() {
        let (world, _) = world(ForgeKind::GitHub, StepState::Review);
        let dir = world.run.step_dir("s1").expect("dir");
        let own = repo_in(&dir, "s1");
        let ended = repo_in(&dir, "fix");
        let refused = repo_in(&dir, "fix");
        let carried = repo_in(&dir, "fix");
        let retried = repo_in(&dir, "fix");
        let brief = |clone: &Path| format!("a fresh clone at {}, an empty\n", clone.display());
        fs::remove_file(dir.join("handback.md")).expect("handback");
        put_aged(&dir, "brief-own.md", "brief\n", 90);
        world.run.write("running", "s1\n").expect("running");
        // Round 1 was taken in; round 2's answers were not; round 3's brief,
        // carried in, names an earlier session's clone of the same number;
        // round 4 got a second fixer after a first one's hand-back.
        put_aged(&dir, "brief-fix-1.md", &brief(&ended), 80);
        put_aged(&dir, "brief-fix-2.md", &brief(&refused), 80);
        put_aged(
            &dir,
            "brief-fix-3.md",
            "a fresh clone at /x/earlier/steps/s1/clones/fix-3, an empty\n",
            80,
        );
        assert!(carried.ends_with("steps/s1/clones/fix-3"));
        put_aged(&dir, "brief-fix-4-2.md", &brief(&retried), 60);
        for round in 1..=4 {
            put_aged(&dir, &format!("fixer-{round}.md"), "round\n", 70);
            if round != 2 {
                put_aged(&dir, &format!("answers-{round}.md"), "kept\n", 70);
            }
        }
        works_in(Some(&ended));
        let busy = checkpoint_cleaning(&world);
        works_in(None);
        assert_eq!(
            busy,
            [
                format!("busy {} process", ended.join("target").display()),
                "freed s1 0".to_owned(),
            ]
        );
        assert_eq!(
            checkpoint_cleaning(&world),
            [removed(&ended), "freed s1 4096".to_owned()]
        );
        assert_only_build_output_gone(&ended);
        for clone in [&own, &refused, &carried, &retried] {
            assert!(clone.join("target/debug/larch").is_file());
        }
    }

    #[test]
    fn an_ended_owners_clone_a_process_works_in_keeps_its_build_output() {
        let (world, _) = world(ForgeKind::GitHub, StepState::Agreed);
        let dir = world.run.step_dir("s1").expect("dir");
        let clone = repo_in(&dir, "s1");
        put_aged(&dir, "brief-own.md", "brief\n", 30);
        fs::write(dir.join("handback.md"), handback("escalate")).expect("handback");
        // The process works beside `target`, not in it.
        works_in(Some(&clone.join(".git")));
        let busy = checkpoint_cleaning(&world);
        works_in(None);
        assert_eq!(
            busy,
            [
                format!("busy {} process", clone.join("target").display()),
                "freed s1 0".to_owned(),
            ]
        );
        assert!(clone.join("target/debug/larch").is_file());
        assert_eq!(
            checkpoint_cleaning(&world),
            [removed(&clone), "freed s1 4096".to_owned()]
        );
        assert_only_build_output_gone(&clone);
    }

    #[cfg(unix)]
    #[test]
    fn a_clone_with_no_build_output_of_its_own_is_left_alone() {
        let (world, _) = world(ForgeKind::GitHub, StepState::Agreed);
        let dir = world.run.step_dir("s1").expect("dir");
        let outside = world.scratch().join("outside");
        fs::create_dir_all(&outside).expect("outside");
        git(&outside, &["init", "-q"]);
        build(&outside);
        let empty = |step_dir: &Path| {
            let clone = cleaning::new_clone_dir(step_dir, "s1").expect("clone");
            git(&clone, &["init", "-q"]);
            clone
        };
        // No `target`; a `target` cargo did not mark; one the repo tracks a
        // file in, marked or not; a `target` linked out of the clone; and a
        // clone linked out of the run.
        empty(&dir);
        let unmarked = empty(&dir);
        fs::create_dir_all(unmarked.join("target")).expect("target");
        fs::write(unmarked.join("target/app.jar"), "jar").expect("jar");
        let tracked = empty(&dir);
        build(&tracked);
        fs::write(tracked.join("target/list.txt"), "source").expect("source");
        git(&tracked, &["add", "-f", "target/list.txt"]);
        // Tracked as `Target/`, which a file system that folds case puts in
        // the same directory.
        let folded = empty(&dir);
        build(&folded);
        fs::create_dir_all(folded.join("Target")).expect("target");
        fs::write(folded.join("Target/list.txt"), "source").expect("source");
        git(&folded, &["add", "-f", "Target/list.txt"]);
        let linked = empty(&dir);
        std::os::unix::fs::symlink(outside.join("target"), linked.join("target")).expect("link");
        std::os::unix::fs::symlink(&outside, dir.join("clones/s1-9")).expect("link");
        put_aged(&dir, "brief-own.md", "brief\n", 30);
        fs::write(dir.join("handback.md"), handback("escalate")).expect("handback");
        assert_eq!(checkpoint_cleaning(&world), [""; 0]);
        assert!(unmarked.join("target/app.jar").is_file());
        assert!(tracked.join("target/list.txt").is_file());
        assert!(folded.join("Target/list.txt").is_file());
        assert!(folded.join("target/debug/larch").is_file());
        assert!(fs::symlink_metadata(linked.join("target")).is_ok());
        assert!(outside.join("target/debug/larch").is_file());
        // A symlink beside build output stays, as what it names does.
        build(&unmarked);
        std::os::unix::fs::symlink(&outside, unmarked.join("target/link")).expect("link");
        let freed = checkpoint_cleaning(&world);
        assert!(!unmarked.join("target/debug").exists(), "{freed:?}");
        // What cargo did not make stays, with cargo's mark.
        for name in ["app.jar", "link"] {
            let kept = format!(
                "kept {} nothing shows that cargo made it",
                unmarked.join("target").join(name).display()
            );
            assert!(freed.contains(&kept), "{freed:?}");
        }
        assert!(unmarked.join("target/app.jar").is_file());
        assert!(outside.join("target/debug/larch").is_file());
    }

    #[test]
    fn worker_briefs_name_a_new_clone_directory_each() {
        let (world, _) = world(ForgeKind::GitHub, StepState::Doing);
        world.run.write("protocol", "2\n").expect("protocol");
        let dir = world.run.step_dir("s1").expect("dir");
        // Two fixers of round 1, past the fixer limit (#9212: protocol 1's
        // implementer is gone).
        fs::write(
            dir.join("findings-1.md"),
            "## 1. blocking: a\nsettled: blocking\n",
        )
        .expect("findings");
        fs::write(dir.join("decisions-1.md"), "").expect("decisions");
        fs::write(
            dir.join("log.md"),
            "- 2026-01-02T00:00:00Z note: context fixer 150000 2: s1 own\n",
        )
        .expect("log");
        let template = world.scratch().join("fixer.md");
        fs::write(&template, "Clone into {{clone}}.\n").expect("template");
        let brief = BriefArgs {
            run: world.run.dir.clone(),
            step: "s1".to_owned(),
            work: None,
            role: "fixer".to_owned(),
            template,
            why: None,
            number: Some(1),
            context_file: None,
            findings_file: None,
            values: Vec::new(),
            size: None,
            reviewer: None,
        };
        for (clone, file) in [("fix-1", "brief-fix-1.md"), ("fix-2", "brief-fix-1-2.md")] {
            lines(steps::brief_at(&brief, Some("/tmp/x/larch/58.1.0")));
            let path = dir.join("clones").join(clone);
            assert!(path.is_dir(), "{clone}");
            let filled =
                super::super::expanded(&fs::read_to_string(dir.join(file)).expect("brief"));
            assert_eq!(filled, format!("Clone into {}.\n", path.display()));
        }
    }

    /// Commit everything in `clone`.
    fn commit(clone: &Path, message: &str) {
        git(clone, &["add", "-A"]);
        git(clone, &["commit", "-q", "-m", message]);
    }

    /// Put the changes of `clone` in a commit that only `refs/stash` names.
    fn stash(clone: &Path) {
        git(clone, &["commit", "-q", "-am", "stash"]);
        git(clone, &["update-ref", "refs/stash", "HEAD"]);
        git(clone, &["reset", "-q", "--hard", "HEAD~1"]);
    }

    /// Write the file that `clone`, one of [`worked_in`], ignores.
    fn ignored(clone: &Path) {
        fs::create_dir(clone.join("notes")).expect("notes");
        fs::write(clone.join("notes/mine"), "ignored\n").expect("file");
    }

    /// A clone with an unpushed commit, a stash, a staged, a modified, an
    /// untracked file, a link and build output.
    fn worked_in(step_dir: &Path, word: &str) -> std::path::PathBuf {
        let clone = repo_in(step_dir, word);
        fs::write(clone.join(".gitignore"), "/target\n/notes\n").expect("ignore");
        fs::write(clone.join("a.txt"), "one\n").expect("file");
        commit(&clone, "one");
        fs::write(clone.join("a.txt"), "stashed\n").expect("file");
        stash(&clone);
        fs::write(clone.join("staged.txt"), "staged\n").expect("file");
        git(&clone, &["add", "staged.txt"]);
        fs::write(clone.join("staged.txt"), "staged, then changed\n").expect("file");
        fs::write(clone.join("a.txt"), "changed\n").expect("file");
        fs::write(clone.join("new.txt"), "untracked\n").expect("file");
        std::os::unix::fs::symlink("/nowhere/at/all", clone.join("link")).expect("link");
        clone
    }

    /// Leave a merge that conflicts open in `clone`, one of [`worked_in`].
    fn conflict(clone: &Path) {
        commit(clone, "mine");
        git(clone, &["checkout", "-q", "-b", "other", "HEAD~1"]);
        fs::write(clone.join("a.txt"), "theirs\n").expect("file");
        commit(clone, "theirs");
        git(clone, &["checkout", "-q", "main"]);
        assert!(!recorded_merge(GROUP, clone, &["merge", "-q", "other"]));
    }

    /// All that holds the state of a clone's work: each file, with git's own,
    /// but for build output.
    fn work(clone: &Path) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
        fn read(top: &Path, below: &Path, found: &mut BTreeMap<PathBuf, (u32, Vec<u8>)>) {
            use std::os::unix::{ffi::OsStrExt as _, fs::PermissionsExt as _};
            for entry in fs::read_dir(top.join(below)).expect("folder") {
                let below = below.join(entry.expect("entry").file_name());
                let path = top.join(&below);
                let kind = fs::symlink_metadata(&path).expect("metadata");
                let bytes = if kind.is_dir() {
                    if below == Path::new("target") {
                        continue;
                    }
                    read(top, &below, found);
                    Vec::new()
                } else if kind.is_symlink() {
                    let to = fs::read_link(&path).expect("link");
                    to.as_os_str().as_bytes().to_vec()
                } else if !kind.is_file() {
                    // A pipe, which nothing writes to.
                    continue;
                } else {
                    fs::read(&path).expect("file")
                };
                found.insert(below, (kind.permissions().mode(), bytes));
            }
        }
        let mut found = BTreeMap::new();
        read(clone, Path::new(""), &mut found);
        for name in ["a.txt", "staged.txt", "new.txt", "notes/mine", "link"] {
            assert!(found.contains_key(Path::new(name)), "{name}");
        }
        found
    }

    /// The first gap of #9995: a clone with work of its own kept everything.
    #[test]
    fn a_merged_steps_own_work_is_saved_and_its_clone_goes() {
        use std::os::unix::fs::PermissionsExt as _;
        let (world, pr) = world(ForgeKind::GitHub, StepState::Merged);
        merge(&world, &pr);
        let dir = world.run.step_dir("s1").expect("dir");
        for number in 1..=2 {
            let clone = worked_in(&dir, "s1");
            fs::remove_dir_all(clone.join("target")).expect("target");
            if number == 2 {
                conflict(&clone);
            }
            ignored(&clone);
            let before = work(&clone);
            build(&clone);
            let cleaned = lines(cleaning::clean(&args(&world)));
            assert!(!clone.exists(), "{cleaned:?}");
            // A second save never takes the first one's place.
            let place = dir.join("leftover").join(["s1-1", "s1-1.2"][number - 1]);
            let archive = place.join("clone.tar.gz");
            let mode =
                |path: &Path| fs::metadata(path).expect("saved").permissions().mode() & 0o777;
            assert_eq!(
                [mode(&dir.join("leftover")), mode(&place), mode(&archive)],
                [0o700, 0o700, 0o600]
            );
            assert!(
                cleaned.contains(&format!(
                    "saved {} {} uncommitted changes",
                    clone.display(),
                    archive.display()
                )),
                "{cleaned:?}"
            );
            let back = world.scratch().join(format!("back-{number}"));
            fs::create_dir(&back).expect("back");
            unpack(&archive, &back);
            let restored = back.join("s1-1");
            assert_eq!(work(&restored), before);
            assert!(!restored.join("target").exists());
        }
        assert_eq!(
            fs::read_dir(dir.join("leftover")).expect("saved").count(),
            2
        );
        assert_records_kept(&dir);
    }

    /// A clone that can't be saved, judged, or whose merge is not shown keeps
    /// its source and loses its build output, when git's index tells it apart.
    #[test]
    fn a_clone_that_must_stay_keeps_its_source_alone() {
        let (world, pr) = world(ForgeKind::GitLab, StepState::Merged);
        let dir = world.run.step_dir("s1").expect("dir");
        let clone = worked_in(&dir, "s1");
        ignored(&clone);
        let tracked = repo_in(&dir, "s1");
        fs::write(tracked.join("target/list.txt"), "source").expect("source");
        git(&tracked, &["add", "-f", "target/list.txt"]);
        // The PR has not merged on the forge, whatever the state says.
        let kept = block_on(clean_step(world.dyn_forge(), &world.run, "s1", &[])).expect("clean");
        assert!(kept[0].starts_with("kept s1 "), "{kept:?}");
        assert_only_build_output_gone(&clone);
        assert!(tracked.join("target/debug/larch").is_file());
        fs::remove_dir_all(&tracked).expect("tracked");

        // A pipe can't be saved.
        merge(&world, &pr);
        let before = work(&clone);
        build(&clone);
        let pipe = clone.join("pipe");
        nix::unistd::mkfifo(&pipe, nix::sys::stat::Mode::S_IRWXU).expect("pipe");
        let kept = lines(cleaning::clean(&args(&world)));
        let why = format!(
            "kept {} uncommitted changes, which can't be saved: {} is no file",
            clone.display(),
            pipe.display()
        );
        assert!(kept.iter().any(|line| line.starts_with(&why)), "{kept:?}");
        assert_only_build_output_gone(&clone);
        assert_eq!(work(&clone), before);
        fs::remove_file(&pipe).expect("pipe");

        // Nor what another repository holds a part of.
        let lender = world.scratch().join("lender");
        fs::create_dir(&lender).expect("lender");
        git(&lender, &["init", "-q"]);
        fs::create_dir_all(clone.join(".git/objects/info")).expect("info");
        let alternates = clone.join(".git/objects/info/alternates");
        fs::write(
            &alternates,
            format!("{}\n", lender.join(".git/objects").display()),
        )
        .expect("alternates");
        let kept = lines(cleaning::clean(&args(&world)));
        assert!(
            kept.iter().any(|line| line.contains("to another place")),
            "{kept:?}"
        );
        assert!(clone.join("new.txt").is_file());
        fs::remove_file(&alternates).expect("alternates");
        assert!(!dir.join("leftover").exists());

        // A clean clone with a ref that can't be read is not judged.
        git(&clone, &["reset", "-q", "--hard", "HEAD"]);
        fs::remove_dir_all(clone.join("notes")).expect("notes");
        for name in ["new.txt", "link"] {
            fs::remove_file(clone.join(name)).expect(name);
        }
        assert_eq!(git(&clone, &["status", "--porcelain"]), "");
        build(&clone);
        fs::write(clone.join(".git/refs/heads/broken"), "no commit\n").expect("ref");
        let kept = lines(cleaning::clean(&args(&world)));
        assert!(
            kept.iter()
                .any(|line| line.contains("its git state can't be read")),
            "{kept:?}"
        );
        assert_only_build_output_gone(&clone);

        // With no index to read, nothing shows what git tracks in `target`.
        build(&clone);
        fs::write(clone.join(".git/index"), "broken").expect("index");
        let kept = lines(cleaning::clean(&args(&world)));
        assert!(
            kept.iter()
                .any(|line| line.contains("what git tracks in it can't be read")),
            "{kept:?}"
        );
        assert!(clone.join("target/debug/larch").is_file());
    }

    /// The third gap of #9995. A dropped step's clones go at a checkpoint,
    /// unless an agent of it may still be at work.
    #[test]
    fn a_checkpoint_deletes_a_dropped_steps_clones() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, _) = world(kind, StepState::Dropped);
            let dir = world.run.step_dir("s1").expect("dir");
            let clone = repo_in(&dir, "s1");
            let mut lists = world.run.lists().expect("lists");
            lists.running = vec!["s1".to_owned()];
            world.run.save_lists(&lists).expect("lists");
            checkpoint_cleaning(&world);
            assert!(clone.join("target/debug/larch").is_file());
            lists.running.clear();
            world.run.save_lists(&lists).expect("lists");
            let cleaned = checkpoint_cleaning(&world);
            assert!(!clone.exists(), "{cleaned:?}");
            assert_records_kept(&dir);
        }
    }

    /// Each step of `steps` in the world's table after `s1`, with no issue.
    fn add_steps(run: &Run, steps: &[(String, StepState)]) {
        let mut table = run.table().expect("table");
        for (name, state) in steps {
            let mut step = Step::new(name, StepKind::Issue, None);
            step.state = *state;
            table.steps.push(step);
        }
        run.save_table(&table).expect("table");
    }

    /// Parsing the state and listing the runs each grow with the run, so one of
    /// either for each step would make a checkpoint grow with the square.
    #[test]
    fn a_cleaning_reads_the_run_no_oftener_for_steps_without_clones() {
        let reads = |count: usize| {
            let (world, pr) = world(ForgeKind::GitHub, StepState::Merged);
            merge(&world, &pr);
            world.run.write("protocol", "2\n").expect("protocol");
            let states = [StepState::Todo, StepState::Done, StepState::Dropped];
            let steps: Vec<_> = (2..count + 2)
                .map(|n| (format!("s{n}"), states[n % 3]))
                .collect();
            add_steps(&world.run, &steps);
            let dir = world.run.step_dir("s1").expect("dir");
            let clone = repo_in(&dir, "s1");
            let counted = |work: &dyn Fn()| {
                let before = (TABLES_READ.get(), ROOTS_LISTED.get());
                work();
                (TABLES_READ.get() - before.0, ROOTS_LISTED.get() - before.1)
            };
            let checkpoint = counted(&|| {
                checkpoint_cleaning(&world);
            });
            assert!(!clone.exists(), "the one with a clone is cleaned");

            let runs = world.run.dir.parent().expect("root");
            let epic = world.run.epic();
            run_of(&world.run.dir, &epic, 2, "2026-01-02T00:00:00Z");
            let looped = runs.join("loop");
            ends_session_2(&looped, Some(&world.run.dir));
            let clone = repo_in(&dir, "s1");
            let end = counted(&|| {
                assert_eq!(cleaning::clean_at_end(&looped, &epic), ["left nothing"]);
            });
            assert!(!clone.exists());
            (checkpoint, end)
        };
        let few = reads(3);
        assert!(few.0.0 > 0 && few.0.1 > 0 && few.1.0 > 0 && few.1.1 > 0);
        assert_eq!(reads(30), few);
    }

    /// While a checkpoint cleans `s1`, another process changes the run, and
    /// `s2`, whose build output could have gone before, stays.
    #[test]
    fn a_checkpoint_heeds_what_changed_while_it_cleaned_another_step() {
        type Change = fn(&Run, &Path);
        // Of the run and the directory of `s2`, and why its build output stays.
        let changes: [(Change, Option<&str>); 5] = [
            (|_, _| {}, None),
            (
                |run, dir| {
                    let text = fs::read_to_string(dir.join("handback.md")).expect("text");
                    let given = parse_owner_v2(&text, "s2").expect("hand-back");
                    let of = Identity {
                        digest: &digest(text.as_bytes()),
                        text: &text,
                        shown: false,
                    };
                    begin(run, dir, &given, &[], &of).expect("begun");
                },
                Some(""),
            ),
            (
                |run, _| {
                    // An earlier session broke off, and no agent of it is read.
                    let looped = run.dir.with_file_name("loop");
                    run_of(&run.dir, &run.epic(), 2, "2026-01-02T00:00:00Z");
                    let mut of_run = run.read("run.tsv");
                    let _ = writeln!(of_run, "loop\t{}", looped.display());
                    run.write("run.tsv", &of_run).expect("run.tsv");
                    ends_session_2(&looped, None);
                    let ledger = looped.join("sessions.tsv");
                    let rows = fs::read_to_string(&ledger).expect("ledger");
                    fs::write(&ledger, rows.replacen("\tnext\t", "\tbroken\t", 1)).expect("ledger");
                    let (held, _) = held(run).expect("holds");
                    assert!(held.contains("s2"));
                },
                Some(""),
            ),
            (
                |_, dir| {
                    let log = "- 2026-01-02T00:00:00Z start: s2 fix 2\n";
                    fs::write(dir.join("log.md"), log).expect("log");
                },
                Some("a fixer"),
            ),
            (
                |_, dir| fs::remove_file(dir.join("handback.md")).expect("hand-back"),
                Some("its owner"),
            ),
        ];
        for (change, stays) in changes {
            let (world, pr) = world(ForgeKind::GitHub, StepState::Merged);
            merge(&world, &pr);
            world.run.write("protocol", "2\n").expect("protocol");
            world.run.write(KEPT_HERE, "").expect("mark");
            add_steps(&world.run, &[("s2".to_owned(), StepState::Review)]);
            let first = repo_in(&world.run.step_dir("s1").expect("dir"), "s1");
            let dir = world.run.step_dir("s2").expect("dir");
            let second = repo_in(&dir, "s2");
            put_aged(&dir, "brief-own.md", "brief\n", 90);
            let done = handback("escalate").replace("step: s1", "step: s2");
            put_aged(&dir, "handback.md", &done, 10);
            fs::write(dir.join("log.md"), "").expect("log");
            // The forge is asked for `s1`'s PR once its cleaning has begun.
            let (there, run, of_second) = (first, world.run.clone(), dir);
            world.forge.state().before.insert(
                "read_change".to_owned(),
                CallHook(Box::new(move || {
                    assert!(there.is_dir());
                    change(&run, &of_second);
                })),
            );
            let cleaned = checkpoint_cleaning(&world);
            assert!(world.forge.state().before.is_empty());
            let target = second.join("target");
            assert_eq!(target.exists(), stays.is_some(), "{cleaned:?}");
            if let Some(who) = stays.filter(|who| !who.is_empty()) {
                assert!(cleaned.contains(&kept(&second, who)), "{cleaned:?}");
            }
        }
    }

    /// A clone of `s2` made while a checkpoint cleans `s1` goes too, and a run
    /// made then counts as well: a fixer at work there keeps the clones of all
    /// runs. Only when no run known before has a clone of `s2` does one in the
    /// new run wait for the next checkpoint.
    #[test]
    fn a_checkpoint_heeds_a_clone_or_run_made_while_it_cleaned_another_step() {
        let start = "- 2026-01-02T00:00:00Z start: s2 fix 2\n";
        for (known, new_run, log, stays) in [
            (true, true, start, true),
            (true, true, "", false),
            (false, true, "", true),
            (false, false, "", false),
        ] {
            let (world, pr) = world(ForgeKind::GitHub, StepState::Merged);
            merge(&world, &pr);
            add_steps(&world.run, &[("s2".to_owned(), StepState::Dropped)]);
            let first = repo_in(&world.run.step_dir("s1").expect("dir"), "s1");
            let clone_of = |run: &Path| run.join("steps/s2/clones/s2-1");
            let later = if new_run {
                world.run.dir.with_file_name("later")
            } else {
                world.run.dir.clone()
            };
            let (own, new) = (clone_of(&world.run.dir), clone_of(&later));
            if known {
                fs::create_dir_all(&own).expect("clone");
            }
            let (made, epic) = (new.clone(), world.run.read("epic"));
            world.forge.state().before.insert(
                "read_change".to_owned(),
                CallHook(Box::new(move || {
                    fs::create_dir_all(&made).expect("clone");
                    fs::write(later.join("steps/s2/log.md"), log).expect("log");
                    fs::write(later.join("epic"), epic).expect("epic");
                    fs::write(later.join("protocol"), "2\n").expect("protocol");
                })),
            );
            let cleaned = checkpoint_cleaning(&world);
            assert!(!first.exists(), "{cleaned:?}");
            assert_eq!(own.exists(), known && stays, "{cleaned:?}");
            assert_eq!(new.exists(), stays, "{cleaned:?}");
            checkpoint_cleaning(&world);
            assert_eq!(new.exists(), !log.is_empty());
        }
    }

    /// The files of session `n`'s run in `root`.
    fn run_of(root: &Path, epic: &str, n: u32, started: &str) {
        fs::create_dir_all(root).expect("run");
        fs::write(root.join("epic"), format!("{epic}\n")).expect("epic");
        fs::write(root.join("protocol"), "2\n").expect("protocol");
        fs::write(root.join("session"), format!("{n} id-{n}\n")).expect("session");
        fs::write(
            root.join("run.tsv"),
            format!("epic\t{epic}\nsession\t{n}\nid\tid-{n}\nstarted\t{started}\n"),
        )
        .expect("run.tsv");
    }

    /// A loop directory whose last session is 2, which handed back from `run`,
    /// or not at all.
    fn ends_session_2(looped: &Path, run: Option<&Path>) {
        fs::create_dir_all(looped).expect("loop");
        let rows = [1, 2].map(|n| LedgerRow {
            session: n,
            id: format!("id-{n}"),
            loop_id: "id-1".to_owned(),
            launched: "2026-01-01T00:00:00.000Z".to_owned(),
            continuation: "epic".to_owned(),
            verdict: "next".to_owned(),
            why: "a reason".to_owned(),
        });
        fs::write(looped.join("sessions.tsv"), render_ledger(&rows)).expect("ledger");
        let handback = looped.join("session-2.md");
        if let Some(run) = run {
            fs::write(
                &handback,
                format!(
                    "session: 2\nverdict: next\nrun: {}\ncontinuation: /c\nsummary: none\nwhy: a reason\n",
                    run.display()
                ),
            )
            .expect("hand-back");
        } else {
            let _ = fs::remove_file(&handback);
        }
    }

    /// The second gap of #9995: the loop's end cleans finished steps in every
    /// session's run directory, and names what stays.
    #[test]
    fn the_loops_end_cleans_finished_steps_and_names_what_stays() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, pr) = world(kind, StepState::Merged);
            merge(&world, &pr);
            let mut table = world.run.table().expect("table");
            for (name, state) in [
                ("s2", StepState::Dropped),
                ("s3", StepState::Done),
                ("s4", StepState::Doing),
            ] {
                let mut step = Step::new(name, StepKind::Issue, None);
                step.state = state;
                table.steps.push(step);
            }
            world.run.save_table(&table).expect("table");
            let epic = world.run.epic();
            let runs = world.run.dir.parent().expect("root");
            let earlier = runs.join("earlier");
            run_of(&world.run.dir, &epic, 2, "2026-01-02T00:00:00Z");
            run_of(&earlier, &epic, 1, "2026-01-01T00:00:00Z");
            let looped = runs.join("loop");
            ends_session_2(&looped, Some(&world.run.dir));
            let ended = || cleaning::clean_at_end(&looped, &epic);
            let outside = world.scratch().join("outside");
            fs::create_dir_all(&outside).expect("outside");
            build(&outside);
            for root in [&world.run.dir, &earlier] {
                for step in ["s1", "s2", "s3"] {
                    let dir = root.join("steps").join(step);
                    fs::create_dir_all(&dir).expect("step");
                    repo_in(&dir, step);
                    std::os::unix::fs::symlink(&outside, dir.join("clones/link")).expect("link");
                }
            }
            let open = clone_in(&world.run.step_dir("s4").expect("dir"), "s4");
            let busy = earlier.join("steps/s2/clones/s2-1");
            let processes = processes();
            let place = fs::canonicalize(&busy).expect("the clone");
            let pid = processes.start(&place, OnTerm::Ends);
            let left = ended();
            assert_eq!(processes.directories(), [place], "it was stopped");
            processes.end(pid);
            assert_eq!(left.len(), 3, "{left:?}");
            assert!(left[0].starts_with("left 2 "), "{left:?}");
            for (clone, why) in [(&busy, "busy process"), (&open, "its step s4 is doing")] {
                let start = format!("left-clone {} ", clone.display());
                assert!(
                    left.iter()
                        .any(|line| line.starts_with(&start) && line.ends_with(why)),
                    "{left:?}"
                );
                assert!(clone.join("target/debug/larch").is_file());
            }
            table.steps[3].state = StepState::Dropped;
            world.run.save_table(&table).expect("table");
            fs::remove_dir_all(open.join("target")).expect("target");
            assert!(open.is_dir());
            assert_eq!(ended(), ["left nothing"]);
            for root in [&world.run.dir, &earlier] {
                for step in ["s1", "s2", "s3"] {
                    assert_records_kept(&root.join("steps").join(step));
                }
            }
            assert!(outside.join("target/debug/larch").is_file());
            // Larch never deletes what an agent that fell silent left.
            let silent = clone_in(&world.scratch().join("silent"), "app");
            let aside = earlier.join("steps/s1/clones-left");
            fs::create_dir_all(&aside).expect("aside");
            fs::rename(silent, aside.join("app-1")).expect("left");
            let left = ended();
            let start = format!("left-clone {} ", aside.join("app-1").display());
            assert!(left[0].starts_with("left 1 "), "{left:?}");
            assert!(left[1].starts_with(&start), "{left:?}");
            assert!(left[1].contains("fell silent"), "{left:?}");
            fs::remove_dir_all(&aside).expect("aside");
            // What can't be looked into is never nothing.
            let clones = earlier.join("steps/s1/clones");
            fs::remove_dir_all(&clones).expect("clones");
            std::os::unix::fs::symlink(&outside, &clones).expect("link");
            assert!(ended()[0].starts_with("left 1 "));
        }
    }

    /// A clone that a job the finished step's own agent left works in is freed
    /// once that job is stopped. A dropped step's too.
    #[test]
    fn a_finished_steps_own_leftover_job_is_stopped_and_its_clone_goes() {
        for state in [StepState::Merged, StepState::Dropped] {
            let (world, pr) = world(ForgeKind::GitHub, state);
            merge(&world, &pr);
            let registry = world.scratch().join("registry");
            set_test_var("LARCH_BGJOB_REGISTRY_ROOT", &registry.display().to_string());
            set_test_var("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", "0.05");
            let dir = world.run.step_dir("s1").expect("dir");
            let clone = repo_in(&dir, "s1");
            let _left = leave_in(&dir, &registry, "ci", &clone);
            let cleaned = lines(cleaning::clean(&args(&world)));
            assert!(!clone.exists(), "{cleaned:?}");
            assert_eq!(cleaned[0], "stopped s1 ci", "{cleaned:?}");
        }
    }

    /// Only the run of the session that ended tells which steps are over: not
    /// an older one of the same second, and none when that run can't be read.
    #[test]
    fn the_loops_end_reads_the_state_of_the_session_that_ended_alone() {
        let (world, _) = merged_world();
        let epic = world.run.epic();
        let runs = world.run.dir.parent().expect("root");
        let (looped, older) = (runs.join("loop"), runs.join("zz-older"));
        let started = "2026-01-02T00:00:00Z";
        run_of(&world.run.dir, &epic, 2, started);
        run_of(&older, &epic, 1, started);
        let older = Run { dir: older };
        older
            .save_table(&world.run.table().expect("table"))
            .expect("table");
        let mut table = world.run.table().expect("table");
        table.get_mut("s1").expect("s1").state = StepState::Doing;
        world.run.save_table(&table).expect("table");
        let clone = repo_in(&older.step_dir("s1").expect("dir"), "s1");
        for run in [Some(world.run.dir.as_path()), None] {
            ends_session_2(&looped, run);
            let left = cleaning::clean_at_end(&looped, &epic);
            assert!(left[1].ends_with("its step s1 is doing"), "{left:?}");
            assert!(clone.join("target/debug/larch").is_file());
        }
        // Two runs of the session itself, of one second.
        let twin = runs.join("twin");
        run_of(&twin, &epic, 2, started);
        let left = cleaning::clean_at_end(&looped, &epic);
        assert!(
            left[1].ends_with("session 2 left two runs of one time"),
            "{left:?}"
        );
        fs::remove_dir_all(&twin).expect("twin");
        fs::write(world.run.dir.join("run.tsv"), b"\xff\n").expect("run.tsv");
        for run in [Some(world.run.dir.as_path()), None] {
            ends_session_2(&looped, run);
            let left = cleaning::clean_at_end(&looped, &epic);
            assert!(
                left[1].contains("the state of its step can't be told"),
                "{left:?}"
            );
            assert!(clone.join("target/debug/larch").is_file());
        }
    }

    /// With no hand-back, a run that may be a newer one of the session keeps
    /// every clone: one that lost what tells its session or its time, whose
    /// records contradict each other, or that the session's own record names and
    /// nothing shows.
    #[test]
    fn the_loops_end_takes_no_older_run_for_one_that_lost_its_records() {
        let (world, _) = merged_world();
        let epic = world.run.epic();
        let runs = world.run.dir.parent().expect("root");
        let looped = runs.join("loop");
        run_of(&world.run.dir, &epic, 2, "2026-01-02T00:00:00Z");
        ends_session_2(&looped, None);
        fs::write(looped.join("epic"), format!("{epic}\n")).expect("epic");
        let clone = repo_in(&world.run.step_dir("s1").expect("dir"), "s1");
        let newer = runs.join("newer");
        let start = "2026-01-03T00:00:00Z";
        let whole = format!("epic\t{epic}\nsession\t2\nid\tid-2\nstarted\t{start}\n");
        for tsv in [
            None,
            Some(whole.replace("started\t", "stopped\t")),
            Some(whole.replace(start, "soon")),
            Some(whole.replace("session\t2", "session\t")),
            Some(whole.replace("session\t2", "session\t1")),
            Some(whole.replace("id-2", "")),
            Some(whole.replace(&epic, "o/other#9")),
            Some(whole.replace("id-2", "id-")),
            Some(format!("{whole}id\tid-9\n")),
            Some(format!("{whole}started\t2026-01-01T00:00:00Z\n")),
        ] {
            run_of(&newer, &epic, 2, start);
            match &tsv {
                Some(tsv) => fs::write(newer.join("run.tsv"), tsv).expect("run.tsv"),
                None => fs::remove_file(newer.join("run.tsv")).expect("run.tsv"),
            }
            let left = cleaning::clean_at_end(&looped, &epic);
            assert!(
                left[1].contains("the state of its step can't be told"),
                "{tsv:?}: {left:?}"
            );
            assert!(clone.join("target/debug/larch").is_file());
        }
        // Nor is one with no `epic` file passed over.
        run_of(&newer, &epic, 2, start);
        fs::remove_file(newer.join("epic")).expect("epic");
        let left = cleaning::clean_at_end(&looped, &epic);
        assert_eq!(left.len(), 3, "{left:?}");
        assert!(clone.is_dir());
        // Nor one the session's record names.
        fs::remove_dir_all(&newer).expect("newer");
        let record = allowance::issued_path(&looped, 2);
        fs::create_dir_all(record.parent().expect("parent")).expect("record");
        fs::write(
            &record,
            format!(
                "limit\tnone\nrun\t{}\nrun\t{}\n",
                world.run.dir.display(),
                newer.display()
            ),
        )
        .expect("record");
        let left = cleaning::clean_at_end(&looped, &epic);
        assert!(left[1].ends_with("newer is gone"), "{left:?}");
        assert!(clone.is_dir());
        fs::remove_file(&record).expect("record");
        // The start of another session that was cut short is none.
        fs::create_dir_all(&newer).expect("newer");
        fs::write(newer.join("epic"), format!("{epic}\n")).expect("epic");
        fs::write(newer.join("session"), "1 id-1\n").expect("session");
        assert_eq!(cleaning::clean_at_end(&looped, &epic), ["left nothing"]);
        assert!(!clone.exists());
    }

    /// A run a link beside the loop leads to is no run of the epic there,
    /// whatever its records say, and nothing beside it goes.
    #[test]
    fn the_loops_end_follows_no_link_to_a_run() {
        let (world, _) = merged_world();
        let epic = world.run.epic();
        let started = "2026-01-02T00:00:00Z";
        let away = world.scratch().join("away");
        let run = Run {
            dir: away.join("run"),
        };
        run_of(&run.dir, &epic, 2, started);
        for name in ["state.tsv", "protocol"] {
            run.write(name, &world.run.read(name)).expect(name);
        }
        let clone = repo_in(&run.step_dir("s1").expect("dir"), "s1");
        let runs = world.scratch().join("runs");
        let looped = runs.join("loop");
        fs::create_dir_all(&looped).expect("loop");
        let link = runs.join("run");
        std::os::unix::fs::symlink(&run.dir, &link).expect("link");
        let inside = runs.join("earlier");
        run_of(&inside, &epic, 1, "2026-01-01T00:00:00Z");
        let earlier = Run { dir: inside };
        let beside = repo_in(&earlier.step_dir("s1").expect("dir"), "s1");
        for named in [Some(link.as_path()), Some(run.dir.as_path()), None] {
            ends_session_2(&looped, named);
            let left = cleaning::clean_at_end(&looped, &epic);
            assert_eq!(left.len(), 2, "{left:?}");
            assert!(
                left[1].contains("the state of its step can't be told"),
                "{left:?}"
            );
            for clone in [&clone, &beside] {
                assert!(clone.join("target/debug/larch").is_file(), "{left:?}");
            }
        }
    }

    /// A run that lost its `epic` file is no reason to say that nothing is
    /// left, nor is one whose `run.tsv` can't tell its epic.
    #[test]
    fn the_loops_end_names_a_run_it_can_not_place() {
        let (world, _) = merged_world();
        let epic = world.run.epic();
        let runs = world.run.dir.parent().expect("root");
        let looped = runs.join("loop");
        run_of(&world.run.dir, &epic, 2, "2026-01-02T00:00:00Z");
        ends_session_2(&looped, Some(&world.run.dir));
        assert_eq!(cleaning::clean_at_end(&looped, &epic), ["left nothing"]);
        let lost = runs.join("lost");
        run_of(&lost, &epic, 1, "2026-01-01T00:00:00Z");
        fs::remove_file(lost.join("epic")).expect("epic");
        let left = cleaning::clean_at_end(&looped, &epic);
        assert_eq!(left[0], "left 1 0");
        assert!(left[1].contains("with no `epic` file"), "{left:?}");
        fs::write(lost.join("run.tsv"), b"\xff\n").expect("run.tsv");
        assert_eq!(cleaning::clean_at_end(&looped, &epic)[0], "left 1 0");
        run_of(&lost, "o/other#9", 1, "2026-01-01T00:00:00Z");
        fs::remove_file(lost.join("epic")).expect("epic");
        assert_eq!(cleaning::clean_at_end(&looped, &epic), ["left nothing"]);
    }

    /// An ignored file is work too, and so is what cargo didn't make in an
    /// ignored `target`. Build output alone is none.
    #[test]
    fn ignored_files_of_a_clean_clone_are_saved() {
        let (world, dir) = merged_world();
        let (noted, foreign, built) = (
            pushed_in(&dir, "noted"),
            pushed_in(&dir, "foreign"),
            pushed_in(&dir, "built"),
        );
        fs::create_dir(noted.join("notes")).expect("notes");
        fs::write(noted.join("notes/mine"), "ignored\n").expect("file");
        fs::write(foreign.join("target/mine.md"), "mine\n").expect("file");
        let cleaned = lines(cleaning::clean(&args(&world)));
        for (clone, file) in [(&noted, "notes/mine"), (&foreign, "target/mine.md")] {
            let back = unpacked(&world, &cleaned, clone, "files git ignores");
            assert!(back.join(file).is_file());
            assert!(!back.join("target/debug").exists());
        }
        assert_removed(&cleaned, &built);
        assert!(!dir.join("leftover/built-1").exists());
        assert!(!cleaned.iter().any(|line| line.starts_with("kept ")));
    }

    /// A git whose own diff misses each change of a file, as it does when neither
    /// the length nor the second of the file tells it (#10218).
    struct Unseeing;

    impl ExternalProcessRunner for Unseeing {
        fn run<'a>(
            &'a self,
            request: ProcessRequest,
            cancellation: &'a dyn ProcessCancellation,
        ) -> ProcessFuture<'a> {
            let words = request.arguments();
            if words.iter().any(|word| word == "diff")
                && words.iter().any(|word| word == "--name-only")
            {
                let ended = Ok(ProcessOutputBuilder::success().build());
                return Box::pin(std::future::ready(ended));
            }
            Box::pin(async move { RecordedGit::new(GROUP).run(request, cancellation).await })
        }
    }

    /// #10178: what larch's own look at the files shows counts too.
    #[test]
    fn a_change_that_gits_diff_misses_is_no_clean_clone() {
        let (world, dir) = merged_world();
        set_test_programs(Arc::new(Unseeing));
        let clone = repo_in(&dir, "s1");
        fs::write(clone.join("a.txt"), "one\n").expect("file");
        commit(&clone, "one");
        git(&clone, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        fs::write(clone.join("a.txt"), "two\n").expect("file");
        let cleaned = lines(cleaning::clean(&args(&world)));
        let back = unpacked(&world, &cleaned, &clone, "uncommitted changes");
        let saved = fs::read_to_string(back.join("a.txt")).expect("the change");
        assert_eq!(saved, "two\n");
    }

    /// With no index, nothing shows what git tracks in `target`.
    #[test]
    fn a_clone_that_lost_its_index_is_kept_whole() {
        let (world, dir) = merged_world();
        let clone = pushed_in(&dir, "s1");
        fs::remove_file(clone.join(".git/index")).expect("index");
        let cleaned = lines(cleaning::clean(&args(&world)));
        let why = "its git state can't be read: its index is missing";
        assert_kept(&cleaned, &clone, why);
        // With no ref either, a HEAD that names a commit the clone doesn't have
        // is no new repository's.
        git(&clone, &["update-ref", "-d", "refs/remotes/origin/main"]);
        git(&clone, &["update-ref", "-d", "refs/heads/main"]);
        fs::write(clone.join(".git/HEAD"), format!("{}\n", "1".repeat(40))).expect("HEAD");
        let cleaned = lines(cleaning::clean(&args(&world)));
        assert_kept(&cleaned, &clone, why);
        // Nor is one whose HEAD can't be read.
        fs::write(clone.join(".git/HEAD"), "ref: \n").expect("HEAD");
        let cleaned = lines(cleaning::clean(&args(&world)));
        assert_kept(&cleaned, &clone, "its git state can't be read");
        assert!(!dir.join("leftover").exists());
    }

    /// Give the object of the committed file `name` the time of now, as `git` does
    /// when it writes an object that is there: also in `other`, a clone that
    /// shares the file, where it is no older than the clone then.
    fn renew(clone: &Path, name: &str, other: &Path) {
        use std::os::unix::fs::MetadataExt as _;
        let id = git(clone, &["rev-parse", &format!("HEAD:{name}")]);
        let (folder, rest) = id.split_at(2);
        let below = Path::new(".git/objects").join(folder).join(rest);
        fs::File::open(clone.join(&below))
            .and_then(|object| object.set_modified(std::time::SystemTime::now()))
            .expect("object");
        let about = |path: &Path| fs::metadata(path).expect("metadata");
        let shared = about(&other.join(&below));
        assert_eq!(shared.ino(), about(&clone.join(&below)).ino());
        let cloned = about(&other.join(".git/logs/HEAD"));
        assert!(shared.modified().expect("time") >= cloned.modified().expect("time"));
    }

    /// A clone with no index in which no work was done since it was made goes
    /// (#10116), also one that lost its files. One that shows anything else
    /// stays.
    #[test]
    fn a_clone_untouched_since_it_was_made_is_deleted() {
        let (world, dir) = merged_world();
        let source = pushed_in(&world.scratch().join("source"), "s1");
        // On no branch, but each clone gets its object. It has the same files.
        git(&source, &["checkout", "-q", "--detach"]);
        git(&source, &["commit", "-q", "--amend", "-m", "two"]);
        let made = git(&source, &["rev-parse", "HEAD"]);
        git(&source, &["checkout", "-q", "main"]);
        let source = source.to_str().expect("path");
        let clones = dir.join("clones");
        fs::create_dir_all(&clones).expect("clones");
        let bare = |name: &str| {
            git(&clones, &["clone", "-q", "--no-checkout", source, name]);
            let clone = clones.join(name);
            assert!(!clone.join(".git/index").exists());
            clone
        };
        let lose_files = |clone: &Path| {
            fs::remove_file(clone.join(".git/index")).expect("index");
            for name in leftover::names_in(clone).expect("names") {
                if name != ".git" {
                    fs::remove_file(clone.join(name)).expect("file");
                }
            }
        };
        let checked_out = |name: &str| {
            git(&clones, &["clone", "-q", source, name]);
            clones.join(name)
        };
        let (lost, staged) = (checked_out("lost"), checked_out("staged"));
        // The source renews an object that its clones hold as well.
        renew(Path::new(source), ".gitignore", &lost);
        lose_files(&lost);
        fs::write(staged.join("new.md"), "mine\n").expect("file");
        git(&staged, &["add", "new.md"]);
        lose_files(&staged);
        let (untouched, filed, moved, unlogged, ahead) = (
            bare("seed"),
            bare("filed"),
            bare("moved"),
            bare("unlogged"),
            bare("ahead"),
        );
        fs::write(filed.join("notes.md"), "mine\n").expect("file");
        // It was checked out, and its files and index were lost.
        git(&moved, &["checkout", "-q", "-b", "work"]);
        lose_files(&moved);
        fs::remove_file(unlogged.join(".git/logs/HEAD")).expect("log");
        // A commit on another branch leaves HEAD's log alone.
        git(&ahead, &["update-ref", "refs/heads/other", &made]);
        let cleaned = lines(cleaning::clean(&args(&world)));
        for (clone, name) in [(&untouched, "seed"), (&lost, "lost")] {
            assert_removed(&cleaned, clone);
            assert!(!dir.join("leftover").join(name).exists(), "{cleaned:?}");
        }
        for clone in [&filed, &moved, &unlogged, &staged] {
            let kept = format!(
                "kept {} its git state can't be read: its index is missing",
                clone.display()
            );
            assert!(cleaned.contains(&kept), "{cleaned:?}");
            assert!(clone.join(".git/HEAD").is_file(), "{cleaned:?}");
        }
        let back = unpacked(
            &world,
            &cleaned,
            &ahead,
            "commits not pushed on refs/heads/other",
        );
        assert_eq!(git(&back, &["rev-parse", "refs/heads/other"]), made);
    }

    /// Of a directory in `target` that only its profiles tell from another's,
    /// the profiles go alone when something else is in it.
    #[test]
    fn a_directory_with_profiles_keeps_what_cargo_did_not_make() {
        let (world, _) = world(ForgeKind::GitHub, StepState::Agreed);
        let dir = world.run.step_dir("s1").expect("dir");
        let (mixed, triple) = (repo_in(&dir, "s1"), repo_in(&dir, "s1"));
        for clone in [&mixed, &triple] {
            let below = clone.join("target/mine");
            fs::create_dir_all(below.join("debug/.fingerprint")).expect("profile");
            fs::write(below.join("CACHEDIR.TAG"), "").expect("mark");
        }
        let notes = mixed.join("target/mine/notes.md");
        fs::write(&notes, "mine\n").expect("notes");
        put_aged(&dir, "brief-own.md", "brief\n", 30);
        fs::write(dir.join("handback.md"), handback("escalate")).expect("handback");
        let cleaned = checkpoint_cleaning(&world);
        let kept = format!("kept {} nothing shows that cargo made it", notes.display());
        assert!(cleaned.contains(&kept), "{cleaned:?}");
        assert!(notes.is_file());
        assert!(!mixed.join("target/mine/debug").exists(), "{cleaned:?}");
        assert!(!mixed.join("target/debug").exists(), "{cleaned:?}");
        assert!(!triple.join("target").exists(), "{cleaned:?}");
    }

    /// A link to a directory with a profile's files makes the directory it is in
    /// no target triple's: what is beside the link stays.
    #[test]
    fn a_link_to_a_profile_shows_no_build_output_beside_it() {
        let (world, _) = world(ForgeKind::GitHub, StepState::Agreed);
        let dir = world.run.step_dir("s1").expect("dir");
        let clone = repo_in(&dir, "s1");
        let outside = world.scratch().join("outside");
        fs::create_dir_all(outside.join(".fingerprint")).expect("profile");
        let mine = clone.join("target/mine");
        let notes = mine.join("debug/notes.md");
        fs::create_dir_all(mine.join("debug")).expect("debug");
        fs::write(&notes, "mine\n").expect("notes");
        std::os::unix::fs::symlink(&outside, mine.join("link")).expect("link");
        put_aged(&dir, "brief-own.md", "brief\n", 30);
        fs::write(dir.join("handback.md"), handback("escalate")).expect("handback");
        let cleaned = checkpoint_cleaning(&world);
        let kept = format!("kept {} nothing shows that cargo made it", mine.display());
        assert!(cleaned.contains(&kept), "{cleaned:?}");
        assert!(notes.is_file(), "{cleaned:?}");
        assert!(!clone.join("target/debug").exists(), "{cleaned:?}");
        assert!(outside.join(".fingerprint").is_dir());
    }

    /// A clone another worktree depends on stays, with nothing of its own too.
    /// `tests/implement_epic_cleanup.rs` has a worktree that git made.
    #[test]
    fn a_clean_clone_with_a_linked_worktree_keeps_its_repository() {
        let (world, dir) = merged_world();
        let clone = pushed_in(&dir, "s1");
        fs::create_dir_all(clone.join(".git/worktrees/linked")).expect("worktree");
        let cleaned = lines(cleaning::clean(&args(&world)));
        let kept = format!("kept {} .git/worktrees/linked ties", clone.display());
        assert!(
            cleaned.iter().any(|line| line.starts_with(&kept)),
            "{cleaned:?}"
        );
        assert_only_build_output_gone(&clone);
    }

    /// An agent between two commands has no process in the clone: its clone,
    /// build output and job stay while it may be at work, landed step or not.
    #[test]
    fn a_landed_step_an_agent_may_work_on_keeps_its_clones_and_jobs() {
        let (world, dir) = merged_world();
        let registry = world.scratch().join("registry");
        set_test_var("LARCH_BGJOB_REGISTRY_ROOT", &registry.display().to_string());
        set_test_var("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", "0.05");
        let clone = pushed_in(&dir, "s1");
        let _left = leave_in(&dir, &registry, "ci", &clone);
        let log = "- 2026-01-02T00:00:00Z start: s1 fix 2\n";
        for (fixes, running, why) in [
            (log, &b""[..], "a fixer may be at work"),
            ("", b"s1\n", "its owner may be at work"),
            ("", b"\xff\n", "the list of owners at work can't be read"),
        ] {
            fs::write(dir.join("log.md"), fixes).expect("log");
            fs::write(world.run.dir.join("running"), running).expect("running");
            let cleaned = lines(cleaning::clean(&args(&world)));
            assert_kept(&cleaned, &clone, why);
            assert_eq!(cleaned.len(), 2, "{cleaned:?}");
        }
        fs::write(world.run.dir.join("running"), "").expect("running");
        let cleaned = lines(cleaning::clean(&args(&world)));
        assert_eq!(cleaned[0], "stopped s1 ci", "{cleaned:?}");
        assert_removed(&cleaned, &clone);
    }

    /// What a job writes until it ends is judged with the rest.
    #[test]
    fn what_a_stopped_job_writes_last_is_saved() {
        let (world, dir) = merged_world();
        let registry = world.scratch().join("registry");
        set_test_var("LARCH_BGJOB_REGISTRY_ROOT", &registry.display().to_string());
        set_test_var("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", "10");
        let clone = pushed_in(&dir, "s1");
        let late = clone.join("late.txt");
        let on_term = OnTerm::EndsAfter(Box::new(|| fs::write(late, "late\n").expect("late")));
        let _left = leave_running(&dir, &registry, "ci", &clone, on_term);
        let cleaned = lines(cleaning::clean(&args(&world)));
        assert_eq!(cleaned[0], "stopped s1 ci", "{cleaned:?}");
        let back = unpacked(&world, &cleaned, &clone, "uncommitted changes");
        assert_eq!(
            fs::read_to_string(back.join("late.txt")).expect("late"),
            "late\n"
        );
    }

    /// A lock on a ref is a write under way, and a place of locks that can't be
    /// read may hold one.
    #[test]
    fn a_clone_git_may_be_writing_to_is_kept() {
        use std::os::unix::fs::PermissionsExt as _;
        let (world, dir) = merged_world();
        let clone = pushed_in(&dir, "s1");
        let lock = clone.join(".git/refs/heads/x.lock");
        fs::write(&lock, "").expect("lock");
        let cleaned = lines(cleaning::clean(&args(&world)));
        assert_kept(&cleaned, &clone, "a git write may be under way: ");
        fs::remove_file(&lock).expect("lock");
        let refs = clone.join(".git/refs/heads");
        let mode = |mode| fs::set_permissions(&refs, fs::Permissions::from_mode(mode));
        mode(0o000).expect("mode");
        let readable = fs::read_dir(&refs).is_ok();
        let cleaned = lines(cleaning::clean(&args(&world)));
        if !readable {
            mode(0o755).expect("mode");
            assert_kept(&cleaned, &clone, "whether it is being written to");
        }
        // Nor may one whose entries can be listed but not looked at.
        for (place, lock) in [
            (
                clone.join(".git/refs"),
                clone.join(".git/refs/heads/x.lock"),
            ),
            (
                clone.join("target/debug"),
                clone.join("target/debug/.cargo-lock"),
            ),
        ] {
            fs::write(&lock, "").expect("lock");
            let mode = |mode| fs::set_permissions(&place, fs::Permissions::from_mode(mode));
            mode(0o444).expect("mode");
            let hidden = fs::read_dir(&place).is_ok() && fs::symlink_metadata(&lock).is_err();
            if hidden {
                let cleaned = lines(cleaning::clean(&args(&world)));
                mode(0o755).expect("mode");
                assert_kept(&cleaned, &clone, "whether it is being written to");
            }
            mode(0o755).expect("mode");
            fs::remove_file(&lock).expect("lock");
        }
        let cleaned = lines(cleaning::clean(&args(&world)));
        assert_removed(&cleaned, &clone);
    }

    /// Only a directory of that name shows a profile: beside a file `.fingerprint`
    /// the build lock of a target triple's profile is still seen.
    #[test]
    fn a_held_build_lock_beside_a_file_named_fingerprint_keeps_the_clone() {
        let (world, dir) = merged_world();
        let clone = pushed_in(&dir, "s1");
        let triple = clone.join("target/triple");
        fs::create_dir_all(triple.join("debug")).expect("triple");
        fs::write(triple.join(".fingerprint"), "").expect("file");
        let held = fs::File::create(triple.join("debug/.cargo-lock")).expect("lock");
        let held = HeldFile::lock(held).expect("held");
        let cleaned = lines(cleaning::clean(&args(&world)));
        assert_kept(&cleaned, &clone, "a build may be under way: ");
        drop(held);
        fs::remove_dir_all(&triple).expect("triple");
        let cleaned = lines(cleaning::clean(&args(&world)));
        assert_removed(&cleaned, &clone);
    }

    /// A cleaning waits for another of the same clones only so long, and past
    /// its time it starts nothing and asks the forge nothing. One that has ended
    /// holds up no other, though a child process was forked during it: the copies
    /// of its open files stand for those of a child between `fork` and `exec`.
    #[test]
    fn a_cleaning_out_of_time_names_what_it_left() {
        let (world, pr) = world(ForgeKind::GitHub, StepState::Merged);
        let dir = world.run.step_dir("s1").expect("dir");
        let clone = pushed_in(&dir, "s1");
        let clean = |wait| {
            let until = Instant::now() + Duration::from_millis(wait);
            block_on(clean_step_until(
                world.dyn_forge(),
                &world.run,
                "s1",
                &[],
                Some(until),
            ))
            .expect("clean")
        };
        let other = fs::File::open(dir.join("clones")).expect("clones");
        let other = HeldFile::lock(other).expect("lock");
        let _forked = other.try_clone().expect("copy");
        let cleaned = clean(200);
        assert_kept(&cleaned, &clone, "another cleaning is at work on it");
        drop(other);
        let ended = hold_clones(&world.run, "s1", None);
        assert_eq!(ended.roots.len(), 1);
        let (_, held) = ended.roots.first_key_value().expect("root");
        let held = held.as_ref().expect("held");
        let _forked_too = held.try_clone().expect("copy");
        drop(ended);
        // Its PR is not merged, which only the forge tells.
        let cleaned = clean(0);
        assert_kept(&cleaned, &clone, "no time was left for it");
        assert_eq!(cleaned.len(), 2, "{cleaned:?}");
        merge(&world, &pr);
        assert_removed(&clean(100_000), &clone);
    }

    /// Past the time given, a clone whose merge is not shown keeps its build
    /// output and the job in it.
    #[test]
    fn past_its_time_a_cleaning_stops_no_job() {
        let (world, dir) = merged_world();
        let registry = world.scratch().join("registry");
        set_test_var("LARCH_BGJOB_REGISTRY_ROOT", &registry.display().to_string());
        set_test_var("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", "0.05");
        let clone = pushed_in(&dir, "s1");
        let _left = leave_in(&dir, &registry, "ci", &clone);
        let builds = |until| {
            let mut pass = Pass::new(&world.run, "s1");
            pass.settled = true;
            pass.until = until;
            let mut found = Found::default();
            let entry = Entry::find(&world.run.dir, &clone).expect("clone");
            found.entries.push(entry);
            pass.remove_builds(found);
            pass.lines
        };
        let cleaned = builds(Some(Instant::now()));
        assert_eq!(
            cleaned,
            [format!("kept {} no time was left for it", clone.display())]
        );
        assert!(clone.join("target/debug/larch").is_file());
        let cleaned = builds(None);
        assert_eq!(cleaned, ["stopped s1 ci".to_owned(), removed(&clone)]);
    }

    /// What comes into a clone once it was judged to hold nothing of its own
    /// stays, in the place of its deleted build output or anywhere else, and so
    /// does what comes into build output.
    #[test]
    fn what_comes_after_the_judgement_is_not_deleted() {
        let (world, dir) = merged_world();
        for replaced in ["target", "notes"] {
            let clone = pushed_in(&dir, "s1");
            let entry = Entry::find(&world.run.dir, &clone).expect("clone");
            let mut pass = Pass::new(&world.run, "s1");
            let target = entry.part("target".as_ref()).expect("target");
            let mine = clone.join("target/mine.md");
            fs::write(&mine, "mine\n").expect("file");
            let kept = pass.remove(&target).expect_err("kept");
            assert!(kept.ends_with("it changed meanwhile"), "{kept}");
            fs::remove_file(&mine).expect("file");

            let judged = block_on(pass.judge(&entry, &[]));
            assert!(!clone.join("target").exists(), "{:?}", pass.lines);
            let seen = leftover::listing(&clone).expect("listing");
            let opened = entry.open().expect("open");
            // Marked as build output, which it is not.
            build(&clone);
            let place = clone.join(replaced);
            if replaced != "target" {
                fs::rename(clone.join("target"), &place).expect("place");
            }
            fs::write(place.join("debug/mine"), "mine\n").expect("file");
            let kept = pass.finish(&entry, judged).expect_err("kept");
            assert_eq!(
                kept,
                format!("kept {} it changed meanwhile", clone.display())
            );
            // One that comes later still ends the deletion under way.
            opened.remove(Some(&seen)).expect_err("kept");
            assert!(place.join("debug/mine").is_file());
            fs::remove_dir_all(&clone).expect("clone");
        }
    }

    /// What takes the place of a directory once it was found is not deleted in
    /// its stead, whether it is a directory or a link, or stands above it.
    #[test]
    fn only_the_directory_that_was_found_is_deleted() {
        let (world, _) = world(ForgeKind::GitHub, StepState::Merged);
        let dir = world.run.step_dir("s1").expect("dir");
        let outside = world.scratch().join("outside");
        for part in ["", "target", "s1-1/target"] {
            fs::create_dir_all(outside.join(part)).expect("outside");
            fs::write(outside.join(part).join("mine"), "mine").expect("file");
        }
        let clone = clone_in(&dir, "s1");
        for (moved, to) in [
            (clone.join("target"), outside.join("target")),
            (clone.clone(), outside.clone()),
            (dir.join("clones"), outside.clone()),
        ] {
            let whole = Entry::find(&world.run.dir, &clone).expect("clone");
            let target = whole.part("target".as_ref()).expect("target");
            let aside = world.scratch().join("aside");
            fs::rename(&moved, &aside).expect("aside");
            std::os::unix::fs::symlink(&to, &moved).expect("link");
            assert!(target.open().is_err(), "{}", moved.display());
            fs::remove_file(&moved).expect("link");
            // A directory with all that was in it is another one too.
            fs::create_dir(&moved).expect("directory");
            for entry in fs::read_dir(&aside).expect("aside") {
                let entry = entry.expect("entry");
                fs::rename(entry.path(), moved.join(entry.file_name())).expect("move");
            }
            let why = target.open().err().expect("another");
            assert!(why.ends_with("another directory took its place"), "{why}");
            fs::remove_dir(&aside).expect("aside");
        }
        assert!(clone.join("target/debug/larch").is_file());
        assert!(outside.join("s1-1/target/mine").is_file());
        // Once opened, it is what was found that goes.
        let target = Entry::find(&world.run.dir, &clone)
            .and_then(|whole| whole.part("target".as_ref()))
            .expect("target");
        let opened = target.open().expect("open");
        std::os::unix::fs::symlink(&outside, clone.join("target/link")).expect("link");
        opened.remove(None).expect("remove");
        assert!(!clone.join("target").exists());
        assert!(outside.join("mine").is_file());
    }

    /// Every file under a run directory but those of its clones.
    fn records(run: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut found = BTreeMap::new();
        let mut pending = vec![run.to_path_buf()];
        while let Some(dir) = pending.pop() {
            for entry in fs::read_dir(&dir).expect("directory") {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    if !path.ends_with("clones") {
                        pending.push(path);
                    }
                } else {
                    let text = fs::read(&path).expect("record");
                    found.insert(path, text);
                }
            }
        }
        found
    }

    /// The state of a loop's run: `s1` on a PR merged on the forge, `s2`
    /// dropped and `s3` as given.
    fn save_steps(looped: &Loop, run: &Path, s1: StepState, s3: StepState) {
        let n = names(looped.world.dyn_forge().kind());
        let mut steps = Vec::new();
        for (name, state) in [("s1", s1), ("s2", StepState::Dropped), ("s3", s3)] {
            let mut step = Step::new(name, StepKind::Issue, None);
            step.state = state;
            if name == "s1" {
                step.mr = vec![format!("{}{}7", n.app, n.change)];
                step.head = vec![HEAD.to_owned()];
            }
            steps.push(step);
        }
        Run::open(run)
            .and_then(|run| run.save_table(&StateTable::new(steps)))
            .expect("table");
    }

    /// Start session `n` of the loop and give each step a clone in its run.
    fn session(looped: &Loop, n: u32, limit: Option<&str>) -> (PathBuf, Vec<PathBuf>) {
        let printed = looped
            .start_limited(&looped.scratch(), Some("2"), &[], None, limit)
            .expect("loop-start");
        let limit = limit.map(|_| value(&printed, "limit"));
        let run = looped.run_limited(n, value(&printed, "id"), limit).0;
        let clones = ["s1", "s2", "s3"].map(|step| {
            let dir = run.join("steps").join(step);
            fs::create_dir_all(&dir).expect("step");
            repo_in(&dir, step)
        });
        (run, clones.to_vec())
    }

    fn new_loop(kind: ForgeKind) -> Loop {
        set_test_programs(Arc::new(RecordedGit::new(GROUP)));
        let looped = Loop::new(kind);
        let n = names(kind);
        looped.world.forge.add_project(n.app);
        let pr = format!("{}{}7", n.app, n.change);
        looped.world.forge.add_change(&pr, "feature", HEAD);
        merge(&looped.world, &pr);
        looped
    }

    fn continuation(run: &Path) -> String {
        let file = run.join("continue.md");
        let open = run.join("steps/s3");
        fs::write(
            &file,
            format!(
                "#### Where the run stands\ns3 is at work in {}\n#### First\nx\n#### Instructions\nx\n",
                open.display()
            ),
        )
        .expect("continuation");
        file.display().to_string()
    }

    /// The lines of `loop-end` on what stays, which keeps every record.
    fn end_keeping_records(looped: &Loop, runs: &[&Path]) -> (Vec<String>, Vec<String>) {
        let before: Vec<_> = runs.iter().map(|run| records(run)).collect();
        let ended = looped.end_as(false).expect("loop-end");
        let after: Vec<_> = runs.iter().map(|run| records(run)).collect();
        for (was, is) in before.iter().zip(&after) {
            let changed: Vec<_> = (was.keys().chain(is.keys()))
                .filter(|path| was.get(*path) != is.get(*path))
                .collect();
            assert!(changed.is_empty(), "{changed:?}: {ended:?}");
        }
        let (left, other) = ended
            .into_iter()
            .partition(|line| line.starts_with("left ") || line.starts_with("left-clone "));
        (other, left)
    }

    /// Acceptance 6 of #9995: a whole epic over two sessions leaves no clone
    /// and every record, whether or not its exit criteria were checked.
    #[test]
    fn a_done_epic_leaves_no_clone_in_any_sessions_run() {
        for (kind, criteria) in [
            (ForgeKind::GitHub, ""),
            (ForgeKind::GitLab, "## Exit criteria\n\n- [ ] Not checked\n"),
        ] {
            let looped = new_loop(kind);
            looped
                .world
                .forge
                .state()
                .issues
                .get_mut(looped.epic)
                .expect("epic")
                .body
                .push_str(criteria);
            let (first, clones) = session(&looped, 1, None);
            save_steps(&looped, &first, StepState::Merged, StepState::Doing);
            looped.hand_back(1, "next", &first, &continuation(&first), "none");
            let (ended, left) = end_keeping_records(&looped, &[&first]);
            assert!(ended[0].starts_with("start\t"), "{ended:?}");
            assert!(!clones[0].exists() && !clones[1].exists(), "{left:?}");
            assert!(clones[2].join("target/debug/larch").is_file(), "{left:?}");
            assert!(left[0].starts_with("left 1 "), "{left:?}");

            // The newest run is the one started last.
            let started = "2026-01-01T00:00:00Z";
            let tsv = fs::read_to_string(first.join("run.tsv")).expect("run.tsv");
            let tsv: Vec<String> = tsv
                .lines()
                .map(|line| match line.split_once('\t') {
                    Some(("started", _)) => format!("started\t{started}"),
                    _ => line.to_owned(),
                })
                .collect();
            fs::write(first.join("run.tsv"), tsv.join("\n") + "\n").expect("run.tsv");
            let (second, more) = session(&looped, 2, None);
            save_steps(&looped, &second, StepState::Merged, StepState::Doing);
            let summary = finished(&second).display().to_string();
            save_steps(&looped, &second, StepState::Done, StepState::Done);
            looped.hand_back(2, "done", &second, "none", &summary);
            let (ended, left) = end_keeping_records(&looped, &[&first, &second]);
            assert!(ended[0].starts_with("done"), "{ended:?}");
            assert_eq!(left, ["left nothing"]);
            for clone in clones.iter().chain(&more) {
                assert!(!clone.exists(), "{}", clone.display());
            }
        }
    }

    /// Acceptance 7 of #9995: a loop that ends before the epic does keeps an
    /// open step's clones and cleans the others.
    #[test]
    fn a_loop_that_ends_early_keeps_an_open_steps_clones() {
        for (kind, verdict, limit) in [
            (ForgeKind::GitHub, "blocked", None),
            (ForgeKind::GitLab, "limit", Some("1")),
        ] {
            let looped = new_loop(kind);
            let (run, clones) = session(&looped, 1, limit);
            save_steps(&looped, &run, StepState::Merged, StepState::Doing);
            if limit.is_some() {
                let counted = render_list(&["s1".to_owned()]);
                fs::write(run.join(COUNTED_FILE), counted).expect("counted");
            }
            looped.hand_back(1, verdict, &run, &continuation(&run), "none");
            let (ended, left) = end_keeping_records(&looped, &[&run]);
            assert!(ended[0].contains(verdict), "{ended:?}");
            assert!(!clones[0].exists() && !clones[1].exists(), "{left:?}");
            assert!(clones[2].join("target/debug/larch").is_file());
            assert_eq!(left.len(), 2, "{left:?}");
            assert!(left[1].ends_with("its step s3 is doing"), "{left:?}");
        }
    }
}
