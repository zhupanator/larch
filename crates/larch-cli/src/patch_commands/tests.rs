//! `larch patch` on a real repository and launcher, with a scripted compiler.

#[cfg(test)]
pub mod patch_commands_tests {
    use super::super::*;
    use crate::{
        commands::{self, answering},
        programs::Programs,
        release_plugin_runtime::write_runtime_inputs,
        release_worktree::tests::of_worktrees,
    };
    use larch_test_support::{
        AnsweringRunner, ProcessOutputBuilder, RunFolder, git, git_try, prepared,
    };
    use std::{
        cell::{Cell, RefCell},
        os::unix::fs::symlink,
        process::{Command, Output},
        sync::Arc,
    };

    const LAUNCHER: &str = include_str!("../../../../scripts/larch.sh");
    const VERSION: &str = "61.2.0";
    const LARCH_URL: &str = "https://github.com/zhupanator/larch.git";
    /// A file of the fixture whose text the scripted executable prints.
    const BUG: &str = "answer.txt";

    struct Scripted {
        missing: Option<String>,
        free: u64,
        fails: bool,
        /// What the executable's self-check prints, if not the right answer.
        self_check: Option<Result<String, String>>,
        /// A tracked file that the compile changes.
        changes: Option<&'static str>,
        /// What larch's own default branch has. The fixture fills it in.
        merged: RefCell<Vec<String>>,
        compiled: Cell<usize>,
    }

    impl Default for Scripted {
        fn default() -> Self {
            Self {
                missing: None,
                free: u64::MAX,
                fails: false,
                self_check: None,
                changes: None,
                merged: RefCell::default(),
                compiled: Cell::new(0),
            }
        }
    }

    fn self_check(target: &str) -> String {
        larch_core::bootstrap_self_check_of(VERSION, target)
    }

    /// An executable that records each call in `$HOME/calls`, answers what the
    /// launcher asks, and else prints `answer`.
    fn executable(answer: &str) -> String {
        let answers = self_check(larch_adapters::build_metadata().target());
        format!(
            "#!/bin/sh\necho \"$*\" >>\"$HOME/calls\"\ncase \"$*\" in\n--version) echo 'larch {VERSION}' ;;\n'bootstrap self-check') echo '{answers}' ;;\n*) echo '{answer}' ;;\nesac\n"
        )
    }

    /// What the scripted executable of the installation `root` answers to a call, read
    /// from its text. The tests of the launcher run it.
    pub fn answer_at(root: &Path) -> String {
        let path = root.join(EXECUTABLE);
        let mode = fs::metadata(&path).expect("the tool").permissions().mode();
        assert_ne!(mode & 0o100, 0, "no program");
        let text = fs::read_to_string(&path).expect("the tool");
        let (_, answer) = text.rsplit_once("*) echo '").expect("an answer");
        let (answer, _) = answer.split_once('\'').expect("its end");
        assert_eq!(text, executable(answer));
        answer.to_owned()
    }

    fn write_program(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().expect("parent")).expect("directory");
        fs::write(path, text).expect("program");
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("mode");
    }

    fn copy_tree(from: &Path, to: &Path) {
        fs::create_dir_all(to).expect("directory");
        for entry in fs::read_dir(from).expect("entries") {
            let path = entry.expect("entry").path();
            let to = to.join(path.file_name().expect("name"));
            if path.is_dir() {
                copy_tree(&path, &to);
            } else {
                fs::copy(&path, &to).expect("file");
            }
        }
    }

    /// `larch patch use` with these arguments: its lines.
    pub fn use_with(folder: Option<&Path>, epic: &str, pace: &Pace) -> Result<Vec<String>, String> {
        let args = UseArgs {
            folder: folder.map(Path::to_owned),
            epic: Some(epic.to_owned()),
            undo: folder.is_none(),
            give_up: false,
            words: None,
        };
        used(&args, pace).map(|outcome| outcome.lines)
    }

    impl Host for Scripted {
        fn missing(&self) -> Option<String> {
            self.missing.clone()
        }

        fn free(&self, _directory: &Path) -> Result<u64, String> {
            Ok(self.free)
        }

        fn compile(&self, worktree: &Path) -> Result<PathBuf, String> {
            self.compiled.set(self.compiled.get() + 1);
            if self.fails {
                return Err("error[E0308]: mismatched types".to_owned());
            }
            let answer = fs::read_to_string(worktree.join(BUG)).expect("answer");
            let path = worktree.join("target/release/larch");
            write_program(&path, &executable(answer.trim()));
            if let Some(name) = self.changes {
                fs::write(worktree.join(name), "changed by the build\n").expect("change");
            }
            Ok(path)
        }

        fn reported(&self, executable: &Path, arguments: &[&str]) -> Result<String, String> {
            match arguments {
                ["--version"] => Ok(format!("larch {VERSION}")),
                ["bootstrap", "self-check"] => {
                    let Some(printed) = self.self_check.clone() else {
                        return Ok(self_check(larch_adapters::build_metadata().target()));
                    };
                    // How a wrong answer is read is part of its test.
                    let line = format!("{}\n", printed?);
                    let (reported, asked) = answering(
                        move |_| commands::printed(0, &line),
                        || release_build::reported(executable, arguments),
                    );
                    let executable = executable.to_str().expect("text");
                    assert_eq!(asked, [[executable, "bootstrap", "self-check"]]);
                    reported
                }
                _ => Err(format!("unexpected call {arguments:?}")),
            }
        }

        fn merged(&self, commit: &str) -> Result<bool, String> {
            Ok(self.merged.borrow().iter().any(|merged| merged == commit))
        }
    }

    /// A clone with a release, two merged fixes and the installed release.
    pub struct Fixture {
        directory: RunFolder,
        /// The patches directory by a path with a link in it.
        linked: Option<PathBuf>,
        base: Base,
        fixes: Vec<String>,
        runtime: LarchRuntime,
        cancellation: Cancellation,
        runner: Programs,
    }

    impl Fixture {
        fn new() -> Self {
            Self::with(None)
        }

        /// The release and its copies hold this checkout's `/implement-epic`,
        /// and the copies are below `state` (#9917).
        pub fn for_epics(state: &Path) -> Self {
            let skill = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/implement-epic");
            let mut fixture = Self::with(Some(&skill));
            fixture.linked = Some(state.join("larch/patches"));
            fixture
        }

        /// The commits its release and its copies are of.
        pub fn release(&self) -> Release {
            Release {
                projection: Some(self.base.projection.clone()),
                source: Some(self.base.source.clone()),
            }
        }

        fn with(skill: Option<&Path>) -> Self {
            let key = if skill.is_some() { "with a skill" } else { "" };
            let (directory, (base, fixes)) =
                prepared(key, |directory| build_release(directory, skill));
            Self {
                directory,
                linked: None,
                base,
                fixes,
                runtime: LarchRuntime::new().expect("runtime"),
                cancellation: Cancellation::new(),
                runner: Programs::asking(Arc::new(AnsweringRunner::git_in_process(of_worktrees))),
            }
        }

        /// The state directory, by its real path as the launcher wants it.
        fn state(&self) -> PathBuf {
            let state = self.directory.path().join("state");
            fs::create_dir_all(&state).expect("state");
            state.canonicalize().expect("real state")
        }

        fn patches(&self) -> PathBuf {
            self.linked
                .clone()
                .unwrap_or_else(|| self.state().join("larch/patches"))
        }

        fn repo(&self) -> PathBuf {
            self.directory.path().join("repo")
        }

        pub fn installed(&self) -> PathBuf {
            let path = self.directory.path().join("installed");
            path.canonicalize().expect("installed release")
        }

        /// Commit `text` as the scripted executable's answer, adapting `fix`.
        fn adapt(&self, fix: &str, text: &str) {
            fs::write(self.repo().join(BUG), text).expect("adapted");
            self.commit(&format!(
            "Adapt a fix\n\nRegression-test: cargo test answer\n(cherry picked from commit {fix})"
        ));
        }

        fn commit(&self, message: &str) {
            git(&self.repo(), &["add", "--all"]);
            git(
                &self.repo(),
                &["commit", "--quiet", "--allow-empty", "-m", message],
            );
        }

        fn build(&self, fixes: &[String], host: &Scripted) -> Result<Copy, String> {
            let repo = self.repo();
            let worktrees = Worktrees {
                repo_root: &repo,
                runtime: &self.runtime,
                cancellation: &self.cancellation,
                runner: &self.runner,
            };
            host.merged.replace(self.fixes.clone());
            build(&worktrees, self.base.clone(), fixes, &self.patches(), host)
        }

        pub fn one_fix(&self) -> Copy {
            self.adapt(&self.fixes[0], "one half\n");
            self.build(&self.fixes[..1], &Scripted::default())
                .expect("a copy")
        }

        /// A copy with a second fix too, once [`Self::one_fix`] was built.
        pub fn both_fixes(&self) -> Copy {
            self.adapt(&self.fixes[1], "one half, rounded\n");
            self.build(&self.fixes, &Scripted::default())
                .expect("another copy")
        }

        fn refused(&self, fixes: &[String], host: &Scripted, why: &str) {
            let error = self.build(fixes, host).expect_err("refused");
            assert!(error.contains(why), "{error}");
            let left: Vec<_> = kept(&self.patches())
                .expect("kept")
                .into_iter()
                .map(|(name, _)| name)
                .collect();
            assert_eq!(left, Vec::<String>::new());
            let worktrees = git(&self.repo(), &["worktree", "list", "--porcelain"]);
            assert_eq!(worktrees.matches("worktree ").count(), 1, "{worktrees}");
        }

        /// The calls of any executable since the last time, by a launcher too.
        fn calls(&self) -> String {
            let path = self.directory.path().join("calls");
            let calls = fs::read_to_string(&path).unwrap_or_default();
            let _ = fs::remove_file(&path);
            calls
        }

        /// `command` is refused for `why`, and no executable ran at all.
        fn refuses(&self, command: &mut Command, why: &str) {
            self.calls();
            let Output {
                status,
                stdout,
                stderr,
            } = command.output().expect("run");
            let stderr = String::from_utf8_lossy(&stderr);
            assert_eq!(status.code(), Some(1), "{stderr}");
            assert!(stderr.contains(why), "{stderr}");
            assert!(stdout.is_empty(), "the candidate ran");
            assert_eq!(self.calls(), "", "the candidate ran");
        }

        /// Run `root`'s own launcher, with nothing in its environment that could
        /// install a release.
        fn launch(&self, root: &Path) -> Command {
            let mut command = Command::new("/bin/bash"); // lint-subprocess-via-runner: ok test runs the tracked launcher against a fixture copy
            command
                .arg(root.join("scripts/larch.sh"))
                .arg("anything")
                .env_clear()
                .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
                .env("HOME", self.directory.path())
                .env("XDG_STATE_HOME", self.state())
                .env("CLAUDE_PLUGIN_ROOT", root);
            command
        }
    }

    /// What a [`Fixture`] begins with in `directory`: its base and the merged fixes.
    fn build_release(directory: &Path, skill: Option<&Path>) -> (Base, Vec<String>) {
        let repo = directory.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);
        write_runtime_inputs(&repo);
        if let Some(skill) = skill {
            copy_tree(skill, &repo.join("skills/implement-epic"));
        }
        fs::write(
            repo.join(".claude-plugin/plugin.json"),
            format!("{{\n  \"name\": \"larch\",\n  \"version\": \"{VERSION}\"\n}}\n"),
        )
        .expect("manifest");
        write_program(&repo.join("scripts/larch.sh"), LAUNCHER);
        fs::write(repo.join(".gitignore"), "/target/\n/plugin/\n").expect("ignore file");
        fs::write(repo.join(BUG), "division by zero\n").expect("bug");
        git(&repo, &["add", "--all"]);
        git(&repo, &["commit", "--quiet", "-m", "release"]);
        let source = git(&repo, &["rev-parse", "HEAD"]);
        let mut fixes = Vec::new();
        for number in 1..=2 {
            fs::write(repo.join(format!("later-{number}")), "later\n").expect("later");
            git(&repo, &["add", "--all"]);
            git(&repo, &["commit", "--quiet", "-m", "a merged fix"]);
            fixes.push(git(&repo, &["rev-parse", "HEAD"]));
        }
        git(&repo, &["remote", "add", "origin", LARCH_URL]);
        git(&repo, &["checkout", "--quiet", "--detach", &source]);
        let root = RepositoryRoot::resolve(Some(&repo)).expect("root");
        release_plugin_runtime::generate_projection(&root, &root.path().join("plugin"))
            .expect("projection");
        git(&repo, &["add", "--force", "plugin"]);
        git(&repo, &["commit", "--quiet", "-m", "projection"]);
        let base = Base {
            version: VERSION.to_owned(),
            projection: git(&repo, &["rev-parse", "HEAD"]),
            source,
        };
        let installed = directory.join("installed");
        release_plugin_runtime::generate_projection(&root, &installed).expect("installed release");
        write_program(&installed.join(EXECUTABLE), &executable("division by zero"));
        (base, fixes)
    }

    fn stdout(command: &mut Command) -> String {
        let output = command.output().expect("run");
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    #[test]
    fn a_copy_runs_through_its_own_launcher_beside_an_unchanged_release() {
        let _starts = larch_unit_test_starts::starting_programs();
        let fixture = Fixture::new();
        let before = copy::inventory(&fixture.installed()).expect("release");
        let first = fixture.one_fix();
        assert_eq!(stdout(&mut fixture.launch(&first.folder)), "one half");
        assert_eq!(
            stdout(&mut fixture.launch(&fixture.installed())),
            "division by zero"
        );

        fixture.adapt(&fixture.fixes[1], "one half, rounded\n");
        let second = fixture
            .build(&fixture.fixes, &Scripted::default())
            .expect("a second copy");
        assert_eq!(
            stdout(&mut fixture.launch(&second.folder)),
            "one half, rounded"
        );
        assert_eq!(stdout(&mut fixture.launch(&first.folder)), "one half");
        let merged: Vec<_> = second
            .manifest
            .fixes
            .iter()
            .map(|fix| &fix.merged)
            .collect();
        assert_eq!(merged, [&fixture.fixes[0], &fixture.fixes[1]]);
        assert_eq!(
            copy::inventory(&fixture.installed()).expect("release"),
            before
        );
    }

    #[test]
    fn sessions_on_a_copy_and_on_the_release_run_side_by_side_under_two_accounts() {
        let _starts = larch_unit_test_starts::starting_programs();
        let fixture = Fixture::new();
        let copy = fixture.one_fix();
        let release = fixture.installed();
        let mut running = Vec::new();
        for account in ["claude-private", "claude-corporate"] {
            for (root, answer) in [(&copy.folder, "one half"), (&release, "division by zero")] {
                for _ in 0..4 {
                    let child = fixture
                        .launch(root)
                        .env("CLAUDE_CONFIG_DIR", fixture.directory.path().join(account))
                        .stdout(std::process::Stdio::piped())
                        .spawn()
                        .expect("start");
                    running.push((child, answer));
                }
            }
        }
        for (child, answer) in running {
            let output = child.wait_with_output().expect("run");
            assert!(output.status.success(), "{output:?}");
            assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), answer);
        }
    }

    #[test]
    fn use_prints_the_exact_call_and_what_to_read_or_restart_for() {
        let _starts = larch_unit_test_starts::starting_programs();
        let fixture = Fixture::new();
        let repo = fixture.repo();
        let skill = repo.join("skills/new/SKILL.md");
        write_program(&skill, "---\nname: new\n---\nText.\n");
        fs::write(repo.join("LICENSE"), "another license\n").expect("changed text");
        let copy = fixture.one_fix();
        let folder = copy.folder.display();
        let found = in_place(&copy.folder, &fixture.patches()).expect("in its place");
        let lines = use_lines(&found);
        let run = format!(
            "run\tenv -u LARCH_BINARY CLAUDE_PLUGIN_ROOT='{folder}' '{folder}'/scripts/larch.sh"
        );
        assert!(
            lines[0] == format!("patch\t{}", copy.manifest.id),
            "{lines:?}"
        );
        for line in [
            format!("base\t{VERSION}\t{}", fixture.base.projection),
            format!("folder\t{folder}"),
            run.clone(),
            format!("read\t{folder}/LICENSE"),
            format!("loaded-at-start\t{folder}/skills/new/SKILL.md"),
            format!("restart\tclaude --plugin-dir '{folder}'"),
        ] {
            assert!(lines.contains(&line), "{line}: {lines:?}");
        }
        let call = run.strip_prefix("run\t").expect("call");
        let mut shell = fixture.launch(&fixture.installed());
        let mut printed = Command::new("/bin/bash"); // lint-subprocess-via-runner: ok test runs the printed launcher call
        printed.args(["-c", call]).env_clear();
        for (name, value) in shell.env("LARCH_BINARY", "/nowhere").get_envs() {
            printed.env(name, value.expect("value"));
        }
        assert_eq!(stdout(&mut printed), "one half");

        let elsewhere = in_place(&fixture.installed(), &fixture.patches()).expect_err("no copy");
        assert!(elsewhere.contains("is no copy in"), "{elsewhere}");
    }

    #[test]
    fn the_same_source_is_built_once() {
        let fixture = Fixture::new();
        let first = fixture.one_fix();
        let host = Scripted::default();
        let again = fixture.build(&fixture.fixes[..1], &host).expect("the copy");
        assert_eq!(again.manifest, first.manifest);
        assert_eq!(host.compiled.get(), 0);
    }

    #[test]
    fn an_unfit_source_is_refused_and_leaves_no_folder() {
        let fixture = Fixture::new();
        let one = &fixture.fixes[..1];
        let host = Scripted::default();
        fixture.refused(one, &host, "no local commit adapts");
        fixture.adapt(&fixture.fixes[0], "one half\n");
        fs::write(fixture.repo().join("stray"), "").expect("stray file");
        fixture.refused(one, &host, "uncommitted or untracked");
        fs::remove_file(fixture.repo().join("stray")).expect("remove");
        fixture.refused(&fixture.fixes[1..], &host, "which no --fix names");
        fixture.refused(&fixture.fixes, &host, "no local commit adapts");
        let released = [fixture.base.source.clone()];
        fixture.refused(&released, &host, "already");
        let local = [git(&fixture.repo(), &["rev-parse", "HEAD"])];
        fixture.refused(&local, &host, "is not merged");
        fixture.refused(&["main".to_owned()], &host, "not a full commit ID");
        fixture.commit("Something else");
        fixture.refused(one, &host, "is unexplained");
        git(&fixture.repo(), &["checkout", "--quiet", "main"]);
        fixture.refused(one, &host, "is not based on the installed release");
        assert_eq!(host.compiled.get(), 0);
    }

    #[test]
    fn only_larchs_own_repository_says_what_is_merged() {
        let fixture = Fixture::new();
        let repo = fixture.repo();
        let host = Scripted::default();
        // A fork's default branch holds a commit that larch never merged.
        fixture.commit("only in a fork");
        let foreign = git(&repo, &["rev-parse", "HEAD"]);
        git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git(
            &repo,
            &["checkout", "--quiet", "--detach", &fixture.base.projection],
        );
        fixture.adapt(&foreign, "one half\n");
        fixture.refused(&[foreign], &host, "is not merged into the default branch");
        let one = &fixture.fixes[..1];
        git(
            &repo,
            &["checkout", "--quiet", "--detach", &fixture.base.projection],
        );
        fixture.adapt(&one[0], "one half\n");
        for url in [
            "https://github.com/someone/larch.git",
            // Its name before the move, which anyone may take once it is free.
            "https://github.com/zhupanov/larch.git",
            "https://example.invalid/zhupanator/larch.git",
            "https://example.invalid/mirror@github.com/zhupanator/larch.git",
            "https://example.invalid?@github.com/zhupanator/larch.git",
            "https://example.invalid#@github.com/zhupanator/larch.git",
        ] {
            git(&repo, &["remote", "set-url", "origin", url]);
            fixture.refused(one, &host, "`origin` is not zhupanator/larch");
        }
        git(&repo, &["remote", "remove", "origin"]);
        fixture.refused(one, &host, "`origin` is not zhupanator/larch");
        assert_eq!(host.compiled.get(), 0);
    }

    #[test]
    fn files_that_are_not_in_the_source_commit_never_reach_a_copy() {
        let mut fixture = Fixture::new();
        let repo = fixture.repo();
        fixture.adapt(&fixture.fixes[0], "one half\n");
        let one = &fixture.fixes[..1].to_vec();
        let changing = Scripted {
            changes: Some("LICENSE"),
            ..Scripted::default()
        };
        fixture.refused(one, &changing, "changed during the build");
        assert_eq!(changing.compiled.get(), 1);

        let host = Scripted::default();
        // As a hook of the checkout may do (`tests/release_worktree_git.rs`).
        let git_with_a_hook = Programs::asking(Arc::new(AnsweringRunner::new(|asked| {
            let line = asked.line();
            let arguments = line.strip_prefix(&["git"])?;
            of_worktrees(arguments).then_some(())?;
            git_try(&asked.directory, arguments).expect("git");
            if let ["worktree", "add", _, path, _] = arguments {
                fs::write(Path::new(path).join("LICENSE"), "changed\n").expect("the hook");
            }
            Some(ProcessOutputBuilder::success().build())
        })));
        let git_alone = std::mem::replace(&mut fixture.runner, git_with_a_hook);
        fixture.refused(one, &host, "changed at its checkout");
        fixture.runner = git_alone;
        for (set, unset) in [
            ("--assume-unchanged", "--no-assume-unchanged"),
            ("--skip-worktree", "--no-skip-worktree"),
        ] {
            git(&repo, &["update-index", set, "LICENSE"]);
            fixture.refused(one, &host, "Git does not check");
            git(&repo, &["update-index", unset, "LICENSE"]);
        }
        assert_eq!(host.compiled.get(), 0);
    }

    #[test]
    fn a_local_commit_that_changes_the_projection_is_refused() {
        let fixture = Fixture::new();
        let repo = fixture.repo();
        fs::write(repo.join("LICENSE"), "another license\n").expect("changed text");
        fixture.adapt(&fixture.fixes[0], "one half\n");
        let root = RepositoryRoot::resolve(Some(&repo)).expect("root");
        fs::remove_dir_all(repo.join("plugin")).expect("old projection");
        release_plugin_runtime::generate_projection(&root, &root.path().join("plugin"))
            .expect("projection");
        git(&repo, &["add", "--force", "plugin"]);
        fixture.commit(&format!(
            "Regenerate\n\n(cherry picked from commit {})",
            fixture.fixes[0]
        ));
        let host = Scripted::default();
        fixture.refused(&fixture.fixes[..1], &host, "changes `plugin/`");
        assert_eq!(host.compiled.get(), 0);
    }

    #[test]
    fn an_executable_that_fails_its_self_check_is_not_published() {
        let fixture = Fixture::new();
        fixture.adapt(&fixture.fixes[0], "one half\n");
        // The launcher compares all but the final newlines.
        let spaced = self_check(larch_adapters::build_metadata().target()) + " ";
        for (answer, why) in [
            (Ok(self_check("another-target")), "another-target"),
            (Ok(spaced), "answers `bootstrap self-check` with"),
            (Err("self-check failed: 1".to_owned()), "self-check failed"),
        ] {
            let host = Scripted {
                self_check: Some(answer),
                ..Scripted::default()
            };
            fixture.refused(&fixture.fixes[..1], &host, why);
            assert_eq!(host.compiled.get(), 1);
        }
        let right = Scripted {
            self_check: Some(Ok(self_check(larch_adapters::build_metadata().target()))),
            ..Scripted::default()
        };
        fixture.build(&fixture.fixes[..1], &right).expect("a copy");
    }

    #[test]
    fn an_unusable_copy_is_named_before_a_new_one_is_compiled() {
        let fixture = Fixture::new();
        let copy = fixture.one_fix();
        fs::remove_file(copy.folder.join("LICENSE")).expect("damage");
        let host = Scripted::default();
        let error = fixture
            .build(&fixture.fixes[..1], &host)
            .expect_err("refused");
        let folder = copy.folder.parent().expect("folder").display();
        assert!(
            error.contains(&format!("{folder} (LICENSE is missing)")),
            "{error}"
        );
        assert_eq!(host.compiled.get(), 0);
        fs::remove_dir_all(copy.folder.parent().expect("folder")).expect("remove");
        fixture.build(&fixture.fixes[..1], &host).expect("a copy");
    }

    #[test]
    fn an_unusable_copy_of_another_source_stays_and_blocks_no_build() {
        let fixture = Fixture::new();
        let damaged = fixture.one_fix();
        fs::remove_file(damaged.folder.join("LICENSE")).expect("damage");
        fixture.adapt(&fixture.fixes[1], "both halves\n");
        let host = Scripted::default();
        let copy = fixture.build(&fixture.fixes, &host).expect("a copy");
        assert_eq!(host.compiled.get(), 1);
        assert_ne!(copy.folder, damaged.folder);
        assert!(damaged.folder.join(MANIFEST).is_file());
        in_place(&copy.folder, &fixture.patches()).expect("in its place");
    }

    #[test]
    fn a_copy_that_no_longer_says_its_source_is_never_replaced() {
        let fixture = Fixture::new();
        let damaged = fixture.one_fix();
        fs::remove_file(damaged.folder.join(MANIFEST)).expect("damage");
        let error = fixture
            .build(&fixture.fixes[..1], &Scripted::default())
            .expect_err("refused");
        assert!(error.contains("is never replaced"), "{error}");
        assert!(damaged.folder.join("LICENSE").is_file());
        assert!(!damaged.folder.join(MANIFEST).exists());
    }

    #[test]
    fn a_copy_below_a_linked_state_directory_is_built_used_and_listed() {
        let _starts = larch_unit_test_starts::starting_programs();
        let mut fixture = Fixture::new();
        let linked = fixture.directory.path().join("linked");
        symlink(fixture.state(), &linked).expect("link");
        fixture.linked = Some(linked.join("larch/patches"));
        let copy = fixture.one_fix();
        let found = in_place(&copy.folder, &fixture.patches()).expect("in its place");
        assert_eq!(found.manifest, copy.manifest);
        let lines = list_lines(&fixture.patches(), &|_| None).expect("list");
        assert!(lines[0].starts_with("patch\t"), "{lines:?}");
        assert_eq!(
            stdout(fixture.launch(&copy.folder).env("XDG_STATE_HOME", &linked)),
            "one half"
        );
        fixture.linked = Some(linked.join("none"));
        let none = list_lines(&fixture.patches(), &|_| None).expect("list");
        assert_eq!(none, Vec::<String>::new());
    }

    #[test]
    fn a_fix_without_its_regression_test_is_refused() {
        let fixture = Fixture::new();
        fixture.commit(&format!(
            "Adapt\n\n(cherry picked from commit {})",
            fixture.fixes[0]
        ));
        fixture.refused(&fixture.fixes[..1], &Scripted::default(), TEST_LINE);
    }

    #[test]
    fn a_machine_that_cannot_build_says_what_is_missing() {
        let fixture = Fixture::new();
        fixture.adapt(&fixture.fixes[0], "one half\n");
        let one = &fixture.fixes[..1];
        let no_cargo = Scripted {
            missing: Some("no Rust toolchain".to_owned()),
            ..Scripted::default()
        };
        fixture.refused(one, &no_cargo, "no Rust toolchain");
        let full = Scripted {
            free: 5 << 20,
            ..Scripted::default()
        };
        fixture.refused(one, &full, "too little disk");
        let broken = Scripted {
            fails: true,
            ..Scripted::default()
        };
        fixture.refused(one, &broken, "mismatched types");
    }

    #[test]
    fn use_refuses_a_file_that_is_changed_missing_extra_or_linked() {
        let fixture = Fixture::new();
        let copy = fixture.one_fix();
        let folder = &copy.folder;
        let whole = || copy::verify(folder, folder).map(|_| ());
        whole().expect("unchanged");
        let license = folder.join("LICENSE");
        let text = fs::read(&license).expect("license");
        let mode = fs::metadata(&license).expect("mode").permissions();

        fs::write(&license, "other").expect("change");
        assert_eq!(whole(), Err("LICENSE has changed".to_owned()));
        fs::write(&license, &text).expect("restore");
        fs::set_permissions(&license, fs::Permissions::from_mode(0o777)).expect("mode");
        assert_eq!(whole(), Err("LICENSE has changed".to_owned()));
        fs::set_permissions(&license, mode).expect("restore");
        fs::remove_file(&license).expect("remove");
        assert_eq!(whole(), Err("LICENSE is missing".to_owned()));
        symlink(fixture.repo().join("LICENSE"), &license).expect("link");
        assert_eq!(
            whole(),
            Err("LICENSE is a link or no plain file".to_owned())
        );
        fs::remove_file(&license).expect("remove");
        fs::hard_link(fixture.repo().join("LICENSE"), &license).expect("hard link");
        assert_eq!(
            whole(),
            Err("LICENSE is a link or no plain file".to_owned())
        );
        fs::remove_file(&license).expect("remove");
        fs::copy(fixture.repo().join("LICENSE"), &license).expect("restore");
        whole().expect("restored");
        fs::write(folder.join("extra"), "").expect("extra");
        assert_eq!(whole(), Err("extra is no file of this copy".to_owned()));
        fs::remove_file(folder.join("extra")).expect("remove");
        fs::create_dir(folder.join("empty")).expect("extra directory");
        assert_eq!(
            whole(),
            Err("empty is no directory of this copy".to_owned())
        );
    }

    #[test]
    fn the_launcher_refuses_changed_evidence_before_it_runs_the_copy() {
        let _starts = larch_unit_test_starts::starting_programs();
        let fixture = Fixture::new();
        let copy = fixture.one_fix();
        let folder = &copy.folder;
        for file in [
            folder.with_file_name(RECEIPT),
            folder.join(MANIFEST),
            folder.join(EXECUTABLE),
        ] {
            let kept = file.with_extension("kept");
            fs::copy(&file, &kept).expect("keep");
            fs::remove_file(&file).expect("remove");
            fixture.refuses(&mut fixture.launch(folder), "is missing");
            let mut text = fs::read(&kept).expect("text");
            text.extend(b"# altered\n");
            fs::write(&file, text).expect("alter");
            fs::set_permissions(&file, fs::metadata(&kept).expect("mode").permissions())
                .expect("mode");
            fixture.refuses(&mut fixture.launch(folder), "has changed");
            fs::rename(&kept, &file).expect("restore");
        }
        let receipt = folder.with_file_name(RECEIPT);
        let text = fs::read_to_string(&receipt).expect("receipt");
        for altered in [
            text.trim_end().to_owned(),
            format!("{text}\n"),
            format!("{text}\n\n"),
        ] {
            fs::write(&receipt, altered).expect("alter");
            fixture.refuses(&mut fixture.launch(folder), "has changed");
        }
        fs::write(&receipt, &text).expect("restore");
        for mode in [0o644, 0o400, 0o700] {
            fs::set_permissions(&receipt, fs::Permissions::from_mode(mode)).expect("mode");
            fixture.refuses(&mut fixture.launch(folder), "is not private");
        }
        fs::set_permissions(&receipt, fs::Permissions::from_mode(0o600)).expect("mode");
        assert_eq!(fixture.calls(), "");
        assert_eq!(stdout(&mut fixture.launch(folder)), "one half");
        assert_eq!(
            fixture.calls(),
            "--version\nbootstrap self-check\nanything\n"
        );
    }

    #[test]
    fn the_launcher_refuses_an_override_and_a_foreign_root() {
        let _starts = larch_unit_test_starts::starting_programs();
        let fixture = Fixture::new();
        let copy = fixture.one_fix();
        let folder = &copy.folder;
        let release = fixture.installed();
        fixture.refuses(
            fixture
                .launch(folder)
                .env("LARCH_BINARY", release.join(EXECUTABLE)),
            "LARCH_BINARY must be unset",
        );
        fixture.refuses(
            fixture.launch(folder).env("CLAUDE_PLUGIN_ROOT", &release),
            "must be of the same copy",
        );
        fixture.refuses(
            fixture.launch(&release).env("CLAUDE_PLUGIN_ROOT", folder),
            "must be of the same copy",
        );
        fixture.refuses(
            fixture.launch(folder).env("XDG_STATE_HOME", &release),
            "not in this machine's own patches directory",
        );
        // From a release, also when the copy has lost its evidence.
        let mut from_release = fixture.launch(&release);
        from_release.env("LARCH_BINARY", folder.join(EXECUTABLE));
        fixture.refuses(&mut from_release, "LARCH_BINARY must be unset");
        for file in [folder.with_file_name(RECEIPT), folder.join(MANIFEST)] {
            let kept = file.with_extension("kept");
            fs::rename(&file, &kept).expect("lose");
            fixture.refuses(&mut from_release, "LARCH_BINARY must be unset");
            fs::rename(&kept, &file).expect("restore");
        }
        for (directory, script) in [
            (folder.clone(), "scripts/larch.sh"),
            (folder.join("scripts"), "./larch.sh"),
            (folder.join("scripts"), "larch.sh"),
        ] {
            let launch = |root: &Path| {
                let mut command = Command::new("/bin/bash"); // lint-subprocess-via-runner: ok test runs the copy's launcher by a relative path
                command.args([script, "anything"]).current_dir(&directory);
                for (name, value) in fixture.launch(root).get_envs() {
                    command.env(name, value.expect("value"));
                }
                command.env_remove("LARCH_BINARY");
                command
            };
            fixture.refuses(&mut launch(&release), "must be of the same copy");
            assert_eq!(stdout(&mut launch(folder)), "one half");
        }
        let foreign = fixture.state().join("foreign");
        fs::rename(folder, &foreign).expect("move the copy");
        fixture.refuses(
            &mut fixture.launch(&foreign),
            "not in this machine's own patches directory",
        );
        fixture.calls();
        let hook = fixture
            .launch(&foreign)
            .env("LARCH_BOOTSTRAP_NO_INSTALL", "1")
            .output()
            .expect("run");
        assert_eq!(hook.status.code(), Some(97));
        assert!(hook.stdout.is_empty() && hook.stderr.is_empty());
        assert_eq!(fixture.calls(), "");
    }

    #[test]
    fn what_claude_code_loads_at_its_start_is_told_from_what_can_be_read() {
        let directory = tempfile::tempdir().expect("directory");
        let write = |side: &str, name: &str, text: &str| {
            let path = directory.path().join(side).join(name);
            fs::create_dir_all(path.parent().expect("parent")).expect("directory");
            fs::write(path, text).expect("file");
        };
        for (name, old, new) in [
            (
                "skills/a/SKILL.md",
                "---\nname: a\n---\nold",
                "---\nname: a\n---\nnew",
            ),
            (
                "skills/b/SKILL.md",
                "---\nname: b\n---\n",
                "---\nname: c\n---\n",
            ),
            (
                "hooks/hooks.json",
                r#"{"command": "\"${CLAUDE_PLUGIN_ROOT}/skills/a/scripts/stop.sh\""}"#,
                "{ }",
            ),
            ("skills/a/scripts/stop.sh", "old", "new"),
            ("skills/a/scripts/other.sh", "old", "new"),
            ("docs/same.md", "same", "same"),
        ] {
            write("old", name, old);
            write("new", name, new);
        }
        write("old", "agents/gone.md", "gone");
        let found = changed(&directory.path().join("old"), &directory.path().join("new"));
        let wanted = [
            ("agents/gone.md", Change::Restart),
            ("hooks/hooks.json", Change::Restart),
            ("skills/a/SKILL.md", Change::Read),
            ("skills/a/scripts/other.sh", Change::Read),
            ("skills/a/scripts/stop.sh", Change::Restart),
            ("skills/b/SKILL.md", Change::Restart),
        ];
        let wanted = wanted.map(|(name, change)| (name.to_owned(), change));
        assert_eq!(found.expect("changed"), BTreeMap::from(wanted));
    }

    #[test]
    fn a_list_says_included_only_on_proof_and_keeps_every_copy() {
        let fixture = Fixture::new();
        let copy = fixture.one_fix();
        let row = |known: &str| format!("fix\t{}\t{known}\tcargo test answer", fixture.fixes[0]);
        for (history, known) in [
            (Some(true), "included"),
            (Some(false), "unknown"),
            (None, "unknown"),
        ] {
            let lines = list_lines(&fixture.patches(), &|_| history).expect("list");
            assert_eq!(lines[1], row(known));
            assert_eq!(lines.len(), 2);
        }
        fs::remove_file(copy.folder.join("LICENSE")).expect("damage");
        let lines = list_lines(&fixture.patches(), &|_| None).expect("list");
        assert_eq!(
            lines,
            [format!(
                "unusable\t{}\tLICENSE is missing",
                copy.manifest.id
            )]
        );
        assert!(copy.folder.exists());
    }
}
