//! `clone` (#9169) on both forges, against local bare repositories.
#[cfg(test)]
mod clone_tests {
    use super::super::{World, block_on, names};
    use crate::implement_epic_commands::{
        BriefArgs, CloneArgs, Run,
        clone::{Git, clone_step, clone_verb, printed},
        lift_carry::Lender,
        programs::{handed_on, set_test_programs},
        steps,
    };
    use larch_adapters::{CloneRequest, GitUrl, GixRepository};
    use larch_core::{
        ExternalProcessRunner, ExternalProgram, ProcessCancellation, ProcessError,
        ProcessErrorKind, ProcessFuture, ProcessRequest, RefName, RepositoryRead as _, Revision,
        implement_epic::{
            forge::{ChangeState, ForgeKind},
            table::{StateTable, Step, StepKind},
        },
    };
    use larch_test_support::{
        CLONE_FROM_A_BROKEN_LENDER, FakeProcessRunner, ProcessOutputBuilder, RecordedGit,
        RunFolder, StoredGit, git, git_try, prepared,
    };
    use std::{
        path::{Path, PathBuf},
        sync::{Arc, Mutex},
        time::Duration,
    };
    use tokio::time::sleep;

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// A test world: a run directory with a space in its path, the project's
    /// source repository, and its bare remote behind the fake forge.
    struct Setup {
        world: World,
        run: Run,
        source: Project,
        app: &'static str,
        change: char,
    }

    /// A project's repository and the bare one it is served from.
    struct Project {
        folder: RunFolder,
    }

    impl Project {
        /// One with `main`, `topic` at its commit, and each of `branches`, on the
        /// one before it, with a file of that name.
        fn new(branches: &[(&str, &str)]) -> Self {
            let (folder, ()) = prepared(&format!("clone {branches:?}"), |at| {
                let source = at.join("source");
                git(at, &["init", "-q", "-b", "main", "source"]);
                commit(&source, "a.txt", "a\n");
                git(&source, &["branch", "topic"]);
                for (branch, file) in branches {
                    git(&source, &["checkout", "-q", "-b", branch]);
                    commit(&source, file, "x\n");
                }
                git(&source, &["checkout", "-q", "main"]);
                let served = at.join("served.git").display().to_string();
                let source = source.display().to_string();
                git(at, &["clone", "-q", "--bare", &source, &served]);
            });
            Self { folder }
        }

        fn root(&self) -> PathBuf {
            self.folder.path().join("source")
        }

        fn served(&self) -> PathBuf {
            self.folder.path().join("served.git")
        }

        /// The commit of its `branch`.
        fn head(&self, branch: &str) -> String {
            let name = format!("refs/heads/{branch}");
            git(&self.root(), &["rev-parse", &name])
        }
    }

    /// Serve `source` as `project` on the forge.
    fn serve(world: &World, source: &Project, project: &str) {
        world.forge.add_project(project);
        world
            .forge
            .state()
            .settings
            .get_mut(project)
            .expect("project")
            .clone_url = source.served().display().to_string();
    }

    /// Branches `main`, `topic`, `fmt` on `main`, and `stack` on `fmt`; a step
    /// `s1` on issue `<app>#5` with no PR, and a step `s2` with no issue.
    fn setup(kind: ForgeKind) -> Setup {
        let names = names(kind);
        // No test here asks what git makes of a merge or a comparison.
        set_test_programs(Arc::new(RecordedGit::new("none")));
        let world = World::new(kind, names.epic);
        let source = Project::new(&[("fmt", "fmt.txt"), ("stack", "stack.txt")]);
        serve(&world, &source, names.app);
        let issue = format!("{}#5", names.app);
        world.forge.add_issue(&issue, "Do it", "");
        let dir = world.scratch().join("run dir");
        std::fs::create_dir_all(&dir).expect("run dir");
        let run = Run { dir };
        run.write("epic", &world.run.read("epic")).expect("epic");
        run.write("protocol", "2\n").expect("protocol");
        run.save_table(&StateTable::new(vec![
            Step::new("s1", StepKind::Issue, Some(&issue)),
            Step::new("s2", StepKind::Issue, None),
        ]))
        .expect("table");
        Setup {
            world,
            run,
            source,
            app: names.app,
            change: names.change,
        }
    }

    impl Setup {
        fn pr(&self, number: u32) -> String {
            format!("{}{}{number}", self.app, self.change)
        }

        /// Add PR `number` from `branch` into `base`.
        fn add(&self, number: u32, branch: &str, base: &str) -> String {
            let pr = self.pr(number);
            self.world.forge.add_change(&pr, branch, "f0f0f0f");
            self.world
                .forge
                .state()
                .changes
                .get_mut(&pr)
                .expect("change")
                .base = base.to_owned();
            pr
        }

        /// Another project on the forge whose `branch` has a commit of its
        /// own; the returned source must outlive the test's clones.
        fn add_project(&self, project: &str, branch: &str) -> Project {
            let source = Project::new(&[(branch, "elsewhere.txt")]);
            serve(&self.world, &source, project);
            source
        }

        /// Set the project PR `pr`'s branch lives in; `None` for a deleted fork.
        fn set_source(&self, pr: &str, project: Option<&str>) {
            self.world
                .forge
                .state()
                .changes
                .get_mut(pr)
                .expect("change")
                .source_project = project.map(str::to_owned);
        }

        fn merge(&self, pr: &str) {
            self.world
                .forge
                .state()
                .changes
                .get_mut(pr)
                .expect("change")
                .state = ChangeState::Merged;
        }

        fn head(&self, branch: &str) -> String {
            self.source.head(branch)
        }

        fn run_clone(
            &self,
            prs: Option<&str>,
            branch: Option<&str>,
        ) -> Result<Vec<String>, String> {
            block_on(clone_step(
                self.world.dyn_forge(),
                &self.run,
                "s1",
                prs,
                branch,
            ))
        }

        fn clones(&self) -> PathBuf {
            std::path::absolute(self.run.dir.join("steps/s1/clones")).expect("absolute")
        }
    }

    /// Commit `text` as `file` in `clone`.
    fn commit(clone: &Path, file: &str, text: &str) {
        std::fs::write(clone.join(file), text).expect("write");
        git(clone, &["add", "--", file]);
        git(clone, &["commit", "-q", "-m", file]);
    }

    /// The branch of `origin` that `branch` in `clone` tracks, which is there.
    fn upstream(clone: &Path, branch: &str) -> Option<String> {
        let repository = GixRepository::open(clone).expect("clone");
        let name = RefName::new(format!("refs/heads/{branch}"));
        let found = repository.upstream(&name).expect("settings")?;
        let tracking = found.tracking_ref.expect("a tracking ref");
        let tracking = std::str::from_utf8(tracking.as_bytes()).expect("UTF-8");
        repository
            .resolve_revision(&Revision::new(tracking))
            .expect("the tracking ref");
        let branch = tracking.strip_prefix("refs/remotes/origin/");
        Some(branch.expect("a branch of origin").to_owned())
    }

    fn branch_of(clone: &Path) -> String {
        git(clone, &["branch", "--show-current"])
    }

    /// The `cloned` line's directory and commit, checking the line is whole.
    fn cloned(setup: &Setup, line: &str, number: u32) -> (PathBuf, String) {
        let fields: Vec<&str> = line.split('\t').collect();
        assert_eq!(fields.len(), 3, "{line}");
        assert_eq!(fields[0], "cloned");
        let dir = setup.clones().join(format!("s1-{number}"));
        assert_eq!(fields[1], dir.display().to_string());
        assert!(fields[1].contains("run dir"));
        (dir, fields[2].to_owned())
    }

    #[test]
    fn a_stack_checks_out_its_top_and_tracks_the_lower_branch() {
        for kind in KINDS {
            let setup = setup(kind);
            let low = setup.add(12, "fmt", "main");
            let top = setup.add(13, "stack", "fmt");
            setup
                .run
                .save_table(&{
                    let mut table = setup.run.table().expect("table");
                    table.get_mut("s1").expect("s1").mr = vec![low.clone(), top.clone()];
                    table
                })
                .expect("table");
            let lines = setup.run_clone(None, None).expect("clone");
            let (dir, commit) = cloned(&setup, &lines[0], 1);
            assert_eq!(commit, setup.head("stack"));
            assert_eq!(branch_of(&dir), "stack");
            assert_eq!(upstream(&dir, "fmt").as_deref(), Some("fmt"));
            assert_eq!(upstream(&dir, "stack").as_deref(), Some("stack"));
            assert_eq!(
                lines[1..],
                [
                    format!("pr\t{low}\tfmt\tmain\t{}", setup.head("fmt")),
                    format!("pr\t{top}\tstack\tfmt\t{}", setup.head("stack")),
                ]
            );
        }
    }

    #[test]
    fn one_pr_is_checked_out() {
        for kind in KINDS {
            let setup = setup(kind);
            let pr = setup.add(12, "fmt", "main");
            let lines = setup.run_clone(Some(&pr), None).expect("clone");
            let (dir, commit) = cloned(&setup, &lines[0], 1);
            assert_eq!(commit, setup.head("fmt"));
            assert_eq!(branch_of(&dir), "fmt");
            assert_eq!(
                lines[1..],
                [format!("pr\t{pr}\tfmt\tmain\t{}", setup.head("fmt"))]
            );
        }
    }

    #[test]
    fn a_merged_pr_is_not_fetched() {
        for kind in KINDS {
            let setup = setup(kind);
            let low = setup.add(12, "gone", "main");
            let top = setup.add(13, "stack", "main");
            setup.merge(&low);
            let lines = setup
                .run_clone(Some(&format!("{low},{top}")), None)
                .expect("clone");
            let (dir, commit) = cloned(&setup, &lines[0], 1);
            assert_eq!(commit, setup.head("stack"));
            assert_eq!(
                lines[1..],
                [
                    format!("pr\t{low}\tgone\tmain\t-"),
                    format!("pr\t{top}\tstack\tmain\t{}", setup.head("stack")),
                ]
            );
            assert!(
                git_try(&dir, &["rev-parse", "refs/heads/gone"]).is_err(),
                "a merged PR's branch is never fetched"
            );
        }
    }

    #[test]
    fn with_every_pr_merged_the_default_branch() {
        for kind in KINDS {
            let setup = setup(kind);
            let low = setup.add(12, "fmt", "main");
            let top = setup.add(13, "stack", "fmt");
            setup.merge(&low);
            setup.merge(&top);
            let lines = setup
                .run_clone(Some(&format!("{low},{top}")), None)
                .expect("clone");
            let (dir, commit) = cloned(&setup, &lines[0], 1);
            assert_eq!(commit, setup.head("main"));
            assert_eq!(branch_of(&dir), "main");
            assert_eq!(
                lines[1..],
                [
                    format!("pr\t{low}\tfmt\tmain\t-"),
                    format!("pr\t{top}\tstack\tfmt\t-"),
                ]
            );
        }
    }

    #[test]
    fn with_no_pr_the_default_or_named_branch_alone() {
        for kind in KINDS {
            let setup = setup(kind);
            let lines = setup.run_clone(None, None).expect("clone");
            assert_eq!(lines.len(), 1, "{lines:?}");
            let (_, commit) = cloned(&setup, &lines[0], 1);
            assert_eq!(commit, setup.head("main"));
            let lines = setup.run_clone(None, Some("topic")).expect("clone");
            assert_eq!(lines.len(), 1, "{lines:?}");
            let (dir, commit) = cloned(&setup, &lines[0], 2);
            assert_eq!(commit, setup.head("topic"));
            assert_eq!(branch_of(&dir), "topic");
        }
    }

    #[test]
    fn named_prs_replace_the_state_and_bad_items_claim_nothing() {
        for kind in KINDS {
            let setup = setup(kind);
            let pr = setup.add(12, "fmt", "main");
            let lines = setup.run_clone(Some(&pr), None).expect("clone");
            assert_eq!(lines.len(), 2, "{lines:?}");
            let other = if kind == ForgeKind::GitHub { '!' } else { '#' };
            for bad in [format!("{pr},12"), format!("{}{other}12", setup.app)] {
                let error = setup.run_clone(Some(&bad), None).expect_err("refused");
                assert!(error.contains("change reference"), "{error}");
            }
            assert!(
                !setup.clones().join("s1-2").exists(),
                "no directory claimed"
            );
        }
    }

    #[test]
    fn a_step_with_no_issue_is_refused() {
        for kind in KINDS {
            let setup = setup(kind);
            let error = block_on(clone_step(
                setup.world.dyn_forge(),
                &setup.run,
                "s2",
                None,
                None,
            ))
            .expect_err("refused");
            assert_eq!(error, "step s2 has no issue, so no project to clone");
        }
    }

    #[test]
    fn a_gone_branch_or_an_unnamed_one_is_refused() {
        for kind in KINDS {
            let setup = setup(kind);
            let gone = setup.add(12, "gone", "main");
            let error = setup.run_clone(Some(&gone), None).expect_err("refused");
            assert!(
                error.starts_with("git cannot check out gone: \""),
                "{error}"
            );
            assert!(setup.clones().join("s1-1").is_dir(), "a failed clone stays");
            let unnamed = setup.add(13, "", "main");
            let error = setup.run_clone(Some(&unnamed), None).expect_err("refused");
            assert!(error.contains("no source branch"), "{error}");
            let unread = setup.pr(99);
            let error = setup.run_clone(Some(&unread), None).expect_err("refused");
            assert!(
                error.starts_with(&format!("cannot read {unread}")),
                "{error}"
            );
            let lower_gone = setup.add(14, "gone", "main");
            let top = setup.add(15, "stack", "gone");
            let error = setup
                .run_clone(Some(&format!("{lower_gone},{top}")), None)
                .expect_err("refused");
            assert!(error.starts_with("git cannot fetch gone: \""), "{error}");
            assert!(setup.clones().join("s1-2").is_dir(), "the next number");
        }
    }

    /// Two unmerged PRs in two projects that both have a branch `fmt`: the
    /// lower PR's `fmt` comes from its own project, untracked.
    #[test]
    fn each_branch_is_read_from_its_prs_own_project() {
        for kind in KINDS {
            let setup = setup(kind);
            let lib_project = names(kind).lib;
            let lib = setup.add_project(lib_project, "fmt");
            let low = format!("{lib_project}{}3", setup.change);
            setup.world.forge.add_change(&low, "fmt", "f0f0f0f");
            let top = setup.add(4, "stack", "main");
            let lib_fmt = lib.head("fmt");
            assert_ne!(lib_fmt, setup.head("fmt"), "each project has its own fmt");
            let lines = setup
                .run_clone(Some(&format!("{low},{top}")), None)
                .expect("clone");
            let (dir, commit) = cloned(&setup, &lines[0], 1);
            assert_eq!(commit, setup.head("stack"));
            assert_eq!(
                lines[1..],
                [
                    format!("pr\t{low}\tfmt\tmain\t{lib_fmt}"),
                    format!("pr\t{top}\tstack\tmain\t{}", setup.head("stack")),
                ]
            );
            assert_eq!(
                upstream(&dir, "fmt"),
                None,
                "a branch of another project is untracked"
            );
            assert_eq!(upstream(&dir, "stack").as_deref(), Some("stack"));
        }
    }

    /// A project git refuses as a remote name, `<owner>/x.lock`, still has its
    /// branch fetched, from a remote named `project-1`.
    #[test]
    fn a_project_git_refuses_as_a_remote_name_is_fetched() {
        for kind in KINDS {
            let setup = setup(kind);
            let owner = setup.app.split('/').next().expect("owner");
            let refused = format!("{owner}/x.lock");
            let other = setup.add_project(&refused, "fmt");
            let low = format!("{refused}{}3", setup.change);
            setup.world.forge.add_change(&low, "fmt", "f0f0f0f");
            let top = setup.add(4, "stack", "main");
            let other_fmt = other.head("fmt");
            let lines = setup
                .run_clone(Some(&format!("{low},{top}")), None)
                .expect("clone");
            let (dir, _) = cloned(&setup, &lines[0], 1);
            assert_eq!(lines[1], format!("pr\t{low}\tfmt\tmain\t{other_fmt}"));
            let remotes = GixRepository::open(&dir).expect("clone").remotes();
            let names = remotes.expect("remotes").into_iter().map(|one| one.name);
            let mut names: Vec<_> = names.collect();
            names.sort();
            assert_eq!(names, [&b"origin"[..], b"project-1"]);
        }
    }

    /// A fork PR's branch is read from the fork, which is cloned, though the
    /// PR's own project has a branch of the same name.
    #[test]
    fn a_fork_prs_branch_is_read_from_the_fork() {
        for kind in KINDS {
            let setup = setup(kind);
            let owner = setup.app.split('/').next().expect("owner");
            let fork_project = format!("{owner}/fork");
            let fork = setup.add_project(&fork_project, "fmt");
            let pr = setup.add(12, "fmt", "main");
            setup.set_source(&pr, Some(&fork_project));
            let fork_fmt = fork.head("fmt");
            assert_ne!(fork_fmt, setup.head("fmt"), "each project has its own fmt");
            let lines = setup.run_clone(Some(&pr), None).expect("clone");
            let (dir, commit) = cloned(&setup, &lines[0], 1);
            assert_eq!(commit, fork_fmt);
            assert_eq!(lines[1..], [format!("pr\t{pr}\tfmt\tmain\t{fork_fmt}")]);
            assert_eq!(upstream(&dir, "fmt").as_deref(), Some("fmt"));
        }
    }

    /// Rule 8: an unmerged PR whose fork is deleted names no branch to read,
    /// so it is refused with exit 1 before any directory is claimed.
    #[test]
    fn a_pr_of_a_deleted_fork_is_refused_and_nothing_cloned() {
        for kind in KINDS {
            let setup = setup(kind);
            let pr = setup.add(12, "fmt", "main");
            setup.set_source(&pr, None);
            let error = setup.run_clone(Some(&pr), None).expect_err("refused");
            assert_eq!(
                error,
                format!("the forge names no source project for {pr}, as for a deleted fork")
            );
            let args = CloneArgs {
                run: setup.run.dir.clone(),
                step: "s1".to_owned(),
                prs: Some(pr),
                branch: None,
            };
            assert!(clone_verb(&args).is_err(), "exit 1");
            assert!(!setup.clones().exists(), "nothing cloned");
        }
    }

    #[test]
    fn numbers_are_claimed_in_turn_and_never_shared() {
        for kind in KINDS {
            let setup = setup(kind);
            cloned(&setup, &setup.run_clone(None, None).expect("first")[0], 1);
            cloned(&setup, &setup.run_clone(None, None).expect("second")[0], 2);
            std::fs::remove_dir_all(setup.clones().join("s1-1")).expect("delete");
            cloned(&setup, &setup.run_clone(None, None).expect("third")[0], 1);
            let spawn = || {
                let forge = Arc::clone(&setup.world.forge);
                let run = setup.run.clone();
                std::thread::spawn(handed_on(move || {
                    block_on(clone_step(forge.as_ref(), &run, "s1", None, None))
                        .expect("clone")
                        .remove(0)
                }))
            };
            let threads = [spawn(), spawn()];
            let mut dirs: Vec<String> = threads
                .into_iter()
                .map(|thread| thread.join().expect("thread"))
                .map(|line| line.split('\t').nth(1).expect("dir").to_owned())
                .collect();
            dirs.sort();
            dirs.dedup();
            assert_eq!(dirs.len(), 2, "{dirs:?}");
        }
    }

    #[test]
    fn a_timed_out_clone_shows_the_reason_and_all_that_git_printed() {
        let stderr = "Cloning into 'app'...\n\nwarning: slow remote\nReceiving objects: 7%\n";
        let refused = |output| {
            let late = ProcessError::new(ProcessErrorKind::TimedOut, "process timed out", output);
            let git = Git::run_by(FakeProcessRunner::new([Err(late)]), &std::env::temp_dir());
            let request = CloneRequest {
                url: GitUrl::new("https://github.com/o/app.git").expect("url"),
                directory: None,
                mirror: false,
                shared: false,
                reference: None,
            };
            let cli = git.cli().expect("cli");
            printed(
                &block_on(cli.clone_repository(request, &git.cancellation)).expect_err("timed out"),
            )
        };
        let captured = ProcessOutputBuilder::failure(1).stderr(stderr).build();
        assert_eq!(
            refused(Some(captured)),
            "process timed out; Cloning into 'app'...; warning: slow remote; Receiving objects: 7%"
        );
        let silent = ProcessOutputBuilder::failure(1).build();
        assert_eq!(refused(Some(silent)), "process timed out");
        assert_eq!(refused(None), "process timed out");
    }

    #[test]
    fn the_verb_refuses_with_exit_one() {
        let setup = setup(ForgeKind::GitHub);
        let args = CloneArgs {
            run: setup.run.dir,
            step: "s2".to_owned(),
            prs: None,
            branch: None,
        };
        assert!(clone_verb(&args).is_err());
        let args = CloneArgs {
            step: "s1".to_owned(),
            ..args
        };
        let outcome = clone_verb(&args).expect("clone");
        assert_eq!(outcome.code, 0);
        assert_eq!(outcome.lines.len(), 1);
    }

    /// A clone that borrows: the lender, what is cloned, and where to.
    #[derive(Clone, Debug, Eq, PartialEq)]
    struct Borrows {
        lender: PathBuf,
        url: PathBuf,
        directory: PathBuf,
    }

    /// Git that notes the clones that borrow, and with `refuses` ends one as git
    /// does where the lender lacks an object.
    struct Lending {
        refuses: bool,
        borrows: Mutex<Vec<Borrows>>,
    }

    impl Lending {
        fn given(refuses: bool) -> Arc<Self> {
            let lending = Arc::new(Self {
                refuses,
                borrows: Mutex::default(),
            });
            set_test_programs(lending.clone());
            lending
        }

        /// The clones that borrowed since the last look.
        fn taken(&self) -> Vec<Borrows> {
            std::mem::take(&mut *self.borrows.lock().expect("borrows"))
        }
    }

    impl ExternalProcessRunner for Lending {
        fn run<'a>(
            &'a self,
            request: ProcessRequest,
            cancellation: &'a dyn ProcessCancellation,
        ) -> ProcessFuture<'a> {
            let words = request.arguments();
            if words.iter().any(|word| word == "--reference-if-able") {
                let ExternalProgram::Git(operation) = request.program() else {
                    panic!("{:?} borrows nothing", request.program());
                };
                assert_eq!(operation.subcommand(), "clone");
                // `--dissociate`: it needs no lender later.
                let [flag, lender, alone, url, directory] = words else {
                    panic!("another form of a clone that borrows: {words:?}");
                };
                assert_eq!(
                    (flag, alone),
                    (&"--reference-if-able".into(), &"--dissociate".into())
                );
                assert_eq!(request.stdin(), b"");
                let at = request.working_directory();
                self.borrows.lock().expect("borrows").push(Borrows {
                    lender: at.join(lender),
                    url: url.into(),
                    directory: at.join(directory),
                });
                if self.refuses {
                    let ended =
                        ProcessOutputBuilder::failure(128).stderr(CLONE_FROM_A_BROKEN_LENDER);
                    return Box::pin(std::future::ready(Ok(ended.build())));
                }
            }
            Box::pin(async move { RecordedGit::new("none").run(request, cancellation).await })
        }
    }

    /// A step's next clone copies the objects a sibling has. What that spares,
    /// and that it needs the sibling no more, `larch-test-support` checks with
    /// git in `tests/recorded_git.rs`.
    #[test]
    fn a_next_clone_copies_its_siblings_objects() {
        for kind in KINDS {
            let setup = setup(kind);
            let lending = Lending::given(false);
            let pr = setup.add(12, "fmt", "main");
            let lines = setup.run_clone(Some(&pr), None).expect("clone");
            let (first, commit) = cloned(&setup, &lines[0], 1);
            assert_eq!(lending.taken(), []);
            let lines = setup.run_clone(Some(&pr), None).expect("clone");
            let (directory, next) = cloned(&setup, &lines[0], 2);
            assert_eq!(next, commit);
            let borrows = Borrows {
                lender: first,
                url: setup.source.served(),
                directory,
            };
            assert_eq!(lending.taken(), [borrows]);
        }
    }

    /// #10100: the first clone of a step copies the objects that a clone of
    /// another run has.
    #[test]
    fn a_first_clone_copies_the_objects_of_another_run() {
        for kind in KINDS {
            let setup = setup(kind);
            let lending = Lending::given(false);
            let pr = setup.add(12, "fmt", "main");
            let lines = setup.run_clone(Some(&pr), None).expect("clone");
            let (first, commit) = cloned(&setup, &lines[0], 1);
            let elsewhere = setup.world.scratch().join("another run/steps/s7/clones");
            std::fs::create_dir_all(&elsewhere).expect("clones");
            let lender = elsewhere.join("s7-1");
            std::fs::rename(&first, &lender).expect("another run's");
            let lines = setup.run_clone(Some(&pr), None).expect("clone");
            let (directory, next) = cloned(&setup, &lines[0], 1);
            assert_eq!(next, commit);
            let mut borrows = lending.taken();
            for one in &mut borrows {
                one.lender = one.lender.canonicalize().expect("lender");
            }
            let expected = Borrows {
                lender: lender.join(".git").canonicalize().expect("lender"),
                url: setup.source.served(),
                directory,
            };
            assert_eq!(borrows, [expected]);
        }
    }

    /// A git that adds to its pack every 100 s, `writes` times, then ends, or
    /// `hangs` until it is stopped. It keeps to its request's limit.
    struct SlowGit {
        pack: PathBuf,
        writes: usize,
        hangs: bool,
    }

    impl ExternalProcessRunner for SlowGit {
        fn run<'a>(
            &'a self,
            request: ProcessRequest,
            cancellation: &'a dyn ProcessCancellation,
        ) -> ProcessFuture<'a> {
            let ended = |kind| Err(ProcessError::new(kind, "ended", None));
            Box::pin(async move {
                let work = async {
                    for number in 1..=self.writes {
                        sleep(Duration::from_secs(100)).await;
                        std::fs::write(&self.pack, "x".repeat(number)).expect("pack");
                    }
                    if self.hangs {
                        std::future::pending::<()>().await;
                    }
                };
                tokio::select! {
                    () = work => Ok(ProcessOutputBuilder::success().build()),
                    () = cancellation.cancelled() => ended(ProcessErrorKind::Cancelled),
                    () = sleep(request.timeout()) => ended(ProcessErrorKind::TimedOut),
                }
            })
        }
    }

    /// #10100: a clone that goes on is never cut off, however slow, and one
    /// that stopped ends 10 minutes later. The clock is the test's.
    #[test]
    fn a_slow_clone_goes_on_and_a_stalled_one_ends() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .expect("runtime");
        for (writes, hangs) in [(30, false), (30, true), (0, true)] {
            let clones = tempfile::tempdir().expect("clones"); // lint-tempfile-dir: ok a disposable clone per case
            let packs = clones.path().join("s1-1/.git/objects/pack");
            std::fs::create_dir_all(&packs).expect("packs");
            let slow = SlowGit {
                pack: packs.join("tmp_pack_1"),
                writes,
                hangs,
            };
            let git = Git::run_by(slow, clones.path());
            let (ended, took) = runtime.block_on(async {
                let start = tokio::time::Instant::now();
                let ended = git
                    .clone_into("https://forge.test/a/b.git", "s1-1", "a/b", None)
                    .await;
                (ended, start.elapsed().as_secs())
            });
            let moved = 100 * writes as u64;
            if hangs {
                let why = ended.expect_err("stalled");
                assert_eq!(why, "git cannot clone a/b: it wrote nothing for 600 s");
                assert!((moved + 600..=moved + 620).contains(&took), "{took}");
            } else {
                ended.expect("slow, not stalled");
                assert_eq!(took, moved);
            }
        }
    }

    /// Which clone lends came from the order of the directories, which differs
    /// between file systems (#10146).
    #[test]
    fn of_several_finished_clones_the_first_by_name_lends() {
        let scratch = tempfile::tempdir().expect("scratch");
        let served = scratch.path().join("served.git").display().to_string();
        let runs = scratch.path().join("runs");
        for place in [
            "r2/steps/a1/clones/a1-1",
            "r1/steps/s2/clones/s2-1",
            "r1/steps/s1/clones/s1-3",
            "r1/steps/s1/clones/s1-2",
        ] {
            StoredGit::ReviewStack
                .unpack("clone", &runs.join(place), scratch.path())
                .expect("a clone");
        }
        let lender = Lender::find(&runs, &served).expect("a lender");
        assert_eq!(
            lender.repository(),
            runs.join("r1/steps/s1/clones/s1-2/.git")
        );
    }

    /// A sibling that lacks an object fails the clone that borrows from it;
    /// a plain one in the next directory takes its place.
    #[test]
    fn a_broken_sibling_costs_a_directory_alone() {
        for kind in KINDS {
            let setup = setup(kind);
            let lending = Lending::given(true);
            let pr = setup.add(12, "fmt", "main");
            let lines = setup.run_clone(Some(&pr), None).expect("clone");
            let (first, commit) = cloned(&setup, &lines[0], 1);
            let lines = setup.run_clone(Some(&pr), None).expect("clone");
            let (dir, next) = cloned(&setup, &lines[0], 3);
            assert_eq!(next, commit);
            assert!(!dir.join(".git/objects/info/alternates").exists());
            let borrows = Borrows {
                lender: first,
                url: setup.source.served(),
                directory: setup.clones().join("s1-2"),
            };
            assert_eq!(lending.taken(), [borrows]);
        }
    }

    /// Round `round`'s next fixer brief, its owner handing over `given`.
    fn fixer_brief(
        setup: &Setup,
        round: u32,
        prs: &str,
        given: &Path,
    ) -> Result<Vec<String>, String> {
        let dir = setup.run.step_dir("s1").expect("dir");
        let put = |name: &str, text: &str| std::fs::write(dir.join(name), text).expect("file");
        setup.run.write("protocol", "2\n").expect("protocol");
        put(
            &format!("findings-{round}.md"),
            "## 1. blocking: a\nsettled: blocking\n",
        );
        put(&format!("decisions-{round}.md"), "");
        put(
            "log.md",
            "- 2026-01-02T00:00:00Z note: context fixer 150000 2: s1 own\n",
        );
        let template = setup.world.scratch().join("fix.md");
        std::fs::write(&template, "In {{clone}}\n{{pr_lines}}\n").expect("template");
        steps::brief_at(
            &BriefArgs {
                run: setup.run.dir.clone(),
                step: "s1".to_owned(),
                work: None,
                role: "fixer".to_owned(),
                template,
                why: None,
                number: Some(round),
                context_file: None,
                findings_file: None,
                values: vec![format!("prs={prs}"), format!("clone={}", given.display())],
                size: None,
                reviewer: None,
            },
            Some("/tmp/x/larch/58.1.0"),
        )
        .map(|outcome| outcome.lines)
    }

    /// The clone [`fixer_brief`] names, and its lines.
    fn fixer_clone(setup: &Setup, round: u32, prs: &str, given: &Path) -> (PathBuf, Vec<String>) {
        let lines = fixer_brief(setup, round, prs, given).expect("brief");
        let brief = std::fs::read_to_string(lines[0].strip_prefix("brief ").expect("brief"))
            .expect("the brief");
        let clone = super::super::expanded(&brief)
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("In "))
            .expect("clone")
            .to_owned();
        (PathBuf::from(clone), lines)
    }

    /// A round's first fixer works in the clone its owner hands over; its
    /// second one, and one whose owner's clone is in doubt, in a new one.
    #[test]
    fn a_first_fixer_gets_its_owners_clone_and_a_doubt_a_new_one() {
        for kind in KINDS {
            let setup = setup(kind);
            let low = setup.add(12, "fmt", "main");
            let top = setup.add(13, "stack", "fmt");
            let at = |pr: &str, head: String| {
                let mut state = setup.world.forge.state();
                state.changes.get_mut(pr).expect("change").head = head;
            };
            at(&low, setup.head("fmt"));
            at(&top, setup.head("stack"));
            let prs = format!("{low},{top}");
            let lines = setup.run_clone(Some(&prs), None).expect("clone");
            let own = std::fs::canonicalize(cloned(&setup, &lines[0], 1).0).expect("clone");
            // Untracked output, as a build's, is no doubt.
            std::fs::write(own.join("built"), "x").expect("built");

            let (clone, lines) = fixer_clone(&setup, 1, &prs, &own);
            assert_eq!(clone, own);
            assert_eq!(lines.len(), 6, "{lines:?}");
            assert!(!setup.clones().join("fix-1").exists());

            let mut round = 1;
            let mut fresh = |given: &Path, why: &str| {
                let (clone, lines) = fixer_clone(&setup, round, &prs, given);
                round += 1;
                assert_ne!(clone, own, "{why}");
                assert!(
                    std::fs::read_dir(&clone).expect("dir").next().is_none(),
                    "{why}"
                );
                let last = lines.last().expect("line");
                assert!(
                    last.starts_with("clone fresh: ") && last.contains(why),
                    "{why}: {last}"
                );
            };
            fresh(&own, "second fixer");
            fresh(&setup.source.root(), "no clone of the step's owner");
            fresh(
                &setup.clones().join("fix-1"),
                "no clone of the step's owner",
            );
            std::fs::write(own.join("fmt.txt"), "half\n").expect("edit");
            fresh(&own, "uncommitted changes");
            git(&own, &["checkout", "--", "fmt.txt"]);
            std::fs::write(own.join(".git/MERGE_HEAD"), "").expect("merge");
            fresh(&own, "MERGE_HEAD");
            std::fs::remove_file(own.join(".git/MERGE_HEAD")).expect("merge");
            git(&own, &["checkout", "-q", "--detach"]);
            fresh(&own, "no open PR's branch");
            git(&own, &["checkout", "-q", "stack"]);
            // The lower branch counts too, not HEAD's alone.
            at(&low, setup.head("main"));
            fresh(&own, "head");
            at(&low, setup.head("fmt"));
            setup.set_source(&top, None);
            fresh(&own, "told apart");
            setup.set_source(&top, Some(setup.app));
            let staged = own.join(".git/scratch/review-check-1-codex-1");
            std::fs::create_dir_all(&staged).expect("staged");
            fresh(&own, "a reviewer's");
            std::fs::remove_dir_all(own.join(".git/scratch")).expect("staged");
            // A scratch directory that cannot be listed tells nothing.
            std::fs::write(own.join(".git/scratch"), "").expect("scratch");
            fresh(&own, "no directory");
            std::fs::remove_file(own.join(".git/scratch")).expect("scratch");
            // An earlier session's clone of the same name is not this run's.
            let earlier = setup.world.scratch().join("earlier/steps/s1/clones/s1-1");
            std::fs::create_dir_all(earlier.join(".git")).expect("earlier");
            fresh(&earlier, "no clone of the step's owner");
            // A failed fixer pushed part of its work and left half an edit.
            commit(&own, "part.txt", "part\n");
            // Committed and not pushed, then pushed with the edit left.
            fresh(&own, "head");
            git(&own, &["push", "-q", "origin", "stack:stack"]);
            at(&top, git(&own, &["rev-parse", "HEAD"]));
            std::fs::write(own.join("part.txt"), "half\n").expect("edit");
            fresh(&own, "uncommitted changes");
            git(&own, &["checkout", "--", "part.txt"]);
            // The next round's first fixer gets the clone, pushes half its
            // work and fails; the round's second starts at what was pushed.
            assert_eq!(fixer_clone(&setup, round, &prs, &own).0, own);
            commit(&own, "part.txt", "more\n");
            git(&own, &["push", "-q", "origin", "stack:stack"]);
            let pushed = git(&own, &["rev-parse", "HEAD"]);
            at(&top, pushed.clone());
            std::fs::write(own.join("part.txt"), "half\n").expect("edit");
            let (second, lines) = fixer_clone(&setup, round, &prs, &own);
            assert_ne!(second, own);
            assert!(lines[0].ends_with("-2.md"), "{lines:?}");
            let url = git(&own, &["remote", "get-url", "origin"]);
            git(&second, &["clone", "-q", "-b", "stack", &url, "."]);
            assert_eq!(git(&second, &["rev-parse", "HEAD"]), pushed);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_scratch_tells_nothing() {
        let setup = setup(ForgeKind::GitHub);
        let pr = setup.add(12, "fmt", "main");
        let lines = setup.run_clone(Some(&pr), None).expect("clone");
        let own = cloned(&setup, &lines[0], 1).0;
        let scratch = own.join(".git/scratch");
        let elsewhere = setup.world.scratch().join("elsewhere");
        for (round, there) in [(1, false), (2, true)] {
            if there {
                std::fs::create_dir(&elsewhere).expect("elsewhere");
            }
            let _ = std::fs::remove_file(&scratch);
            std::os::unix::fs::symlink(&elsewhere, &scratch).expect("link");
            let (_, lines) = fixer_clone(&setup, round, &pr, &own);
            assert!(lines[6].contains("no directory"), "{lines:?}");
        }
    }

    /// No symlink stands for the owner's clone or the clones' directory.
    #[cfg(unix)]
    #[test]
    fn a_symlink_is_no_owners_clone() {
        let setup = setup(ForgeKind::GitHub);
        let pr = setup.add(12, "fmt", "main");
        setup
            .world
            .forge
            .state()
            .changes
            .get_mut(&pr)
            .expect("change")
            .head = setup.head("fmt");
        let lines = setup.run_clone(Some(&pr), None).expect("clone");
        let own = cloned(&setup, &lines[0], 1).0;
        let link = setup.clones().join("s1-9");
        std::os::unix::fs::symlink(&own, &link).expect("link");
        let (clone, lines) = fixer_clone(&setup, 1, &pr, &link);
        assert_ne!(clone, own);
        assert!(
            lines[6].contains("no clone of the step's owner"),
            "{lines:?}"
        );
        let moved = setup.world.scratch().join("moved");
        std::fs::rename(setup.clones(), &moved).expect("move");
        std::os::unix::fs::symlink(&moved, setup.clones()).expect("link");
        let refused = fixer_brief(&setup, 2, &pr, &own).expect_err("refused");
        assert!(refused.contains("no directory of the run"), "{refused}");
        assert!(!moved.join("fix-2").exists(), "nothing is made through it");
        let refused = setup.run_clone(Some(&pr), None).expect_err("refused");
        assert!(refused.contains("no directory of the run"), "{refused}");
        assert!(!moved.join("s1-2").exists(), "nor cloned");
    }

    /// A stack across two projects is handed over whole, and the branch with
    /// no upstream is pushed by name to its own project's remote.
    #[test]
    fn a_cross_project_stack_is_handed_over_and_pushed_by_name() {
        for kind in KINDS {
            let setup = setup(kind);
            let project = names(kind).lib;
            let lib = setup.add_project(project, "fmt");
            let low = format!("{project}{}3", setup.change);
            let fmt = lib.head("fmt");
            setup.world.forge.add_change(&low, "fmt", &fmt);
            let top = setup.add(4, "stack", "main");
            setup
                .world
                .forge
                .state()
                .changes
                .get_mut(&top)
                .expect("change")
                .head = setup.head("stack");
            let prs = format!("{low},{top}");
            let lines = setup.run_clone(Some(&prs), None).expect("clone");
            let own = std::fs::canonicalize(cloned(&setup, &lines[0], 1).0).expect("clone");
            assert_eq!(fixer_clone(&setup, 1, &prs, &own).0, own);
            git(&own, &["checkout", "-q", "fmt"]);
            commit(&own, "more.txt", "more\n");
            git(&own, &["push", "-q", "project-1", "fmt:fmt"]);
            let served = lib.served();
            assert_eq!(
                git(&served, &["rev-parse", "refs/heads/fmt"]),
                git(&own, &["rev-parse", "HEAD"])
            );
        }
    }
}
