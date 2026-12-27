//! `larch patch` on a real repository and launcher, with a scripted compiler.

#[cfg(test)]
mod patch_commands_tests {
    use super::super::*;
    use crate::release_plugin_runtime::write_runtime_inputs;
    use std::{
        cell::Cell,
        os::unix::fs::symlink,
        process::{Command, Output},
    };

    const LAUNCHER: &str = include_str!("../../../../scripts/larch.sh");
    const VERSION: &str = "61.2.0";
    /// A file of the fixture whose text the scripted executable prints.
    const BUG: &str = "answer.txt";

    struct Scripted {
        missing: Option<String>,
        free: u64,
        fails: bool,
        compiled: Cell<usize>,
    }

    impl Default for Scripted {
        fn default() -> Self {
            Self {
                missing: None,
                free: u64::MAX,
                fails: false,
                compiled: Cell::new(0),
            }
        }
    }

    /// An executable that answers what the launcher asks, and else prints `answer`.
    fn executable(answer: &str) -> String {
        let target = larch_adapters::build_metadata().target();
        format!(
            "#!/bin/sh\ncase \"$*\" in\n--version) echo 'larch {VERSION}' ;;\n'bootstrap self-check') echo '{{\"schema_version\":1,\"version\":\"{VERSION}\",\"target\":\"{target}\"}}' ;;\n*) echo '{answer}' ;;\nesac\n"
        )
    }

    fn write_program(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().expect("parent")).expect("directory");
        fs::write(path, text).expect("program");
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("mode");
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
            Ok(path)
        }

        fn version(&self, _executable: &Path) -> Result<String, String> {
            Ok(format!("larch {VERSION}"))
        }
    }

    /// A clone with a release, two merged fixes and the installed release.
    struct Fixture {
        directory: tempfile::TempDir,
        base: Base,
        fixes: Vec<String>,
        runtime: LarchRuntime,
        cancellation: Cancellation,
        runner: TokioProcessRunner,
    }

    impl Fixture {
        fn new() -> Self {
            let directory = tempfile::tempdir().expect("directory");
            let repo = directory.path().join("repo");
            fs::create_dir(&repo).expect("repository");
            git(&repo, &["init", "--quiet", "--initial-branch=main"]);
            git(&repo, &["config", "user.email", "test@example.invalid"]);
            git(&repo, &["config", "user.name", "Larch Test"]);
            write_runtime_inputs(&repo);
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
            git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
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
            let installed = directory.path().join("installed");
            release_plugin_runtime::generate_projection(&root, &installed)
                .expect("installed release");
            write_program(&installed.join(EXECUTABLE), &executable("division by zero"));
            Self {
                directory,
                base,
                fixes,
                runtime: LarchRuntime::new().expect("runtime"),
                cancellation: Cancellation::new(),
                runner: TokioProcessRunner::default(),
            }
        }

        /// The state directory, by its real path as the launcher wants it.
        fn state(&self) -> PathBuf {
            let state = self.directory.path().join("state");
            fs::create_dir_all(&state).expect("state");
            state.canonicalize().expect("real state")
        }

        fn patches(&self) -> PathBuf {
            self.state().join("larch/patches")
        }

        fn repo(&self) -> PathBuf {
            self.directory.path().join("repo")
        }

        fn installed(&self) -> PathBuf {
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
            build(&worktrees, self.base.clone(), fixes, &self.patches(), host)
        }

        fn one_fix(&self) -> Copy {
            self.adapt(&self.fixes[0], "one half\n");
            self.build(&self.fixes[..1], &Scripted::default())
                .expect("a copy")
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

    fn git(directory: &Path, arguments: &[&str]) -> String {
        let output = Command::new("git") // lint-subprocess-via-runner: ok test-only Git fixture
            .arg("-C")
            .arg(directory)
            .args(arguments)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {arguments:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn stdout(command: &mut Command) -> String {
        let output = command.output().expect("run");
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn refuses(command: &mut Command, why: &str) {
        let Output {
            status,
            stdout,
            stderr,
        } = command.output().expect("run");
        let stderr = String::from_utf8_lossy(&stderr);
        assert_eq!(status.code(), Some(1), "{stderr}");
        assert!(stderr.contains(why), "{stderr}");
        assert!(stdout.is_empty(), "the candidate ran");
    }

    #[test]
    fn a_copy_runs_through_its_own_launcher_beside_an_unchanged_release() {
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
            refuses(&mut fixture.launch(folder), "is missing");
            let mut text = fs::read(&kept).expect("text");
            text.extend(b"# altered\n");
            fs::write(&file, text).expect("alter");
            fs::set_permissions(&file, fs::metadata(&kept).expect("mode").permissions())
                .expect("mode");
            refuses(&mut fixture.launch(folder), "has changed");
            fs::rename(&kept, &file).expect("restore");
        }
        assert_eq!(stdout(&mut fixture.launch(folder)), "one half");
    }

    #[test]
    fn the_launcher_refuses_an_override_and_a_foreign_root() {
        let fixture = Fixture::new();
        let copy = fixture.one_fix();
        let folder = &copy.folder;
        let release = fixture.installed();
        refuses(
            fixture
                .launch(folder)
                .env("LARCH_BINARY", release.join(EXECUTABLE)),
            "LARCH_BINARY must be unset",
        );
        refuses(
            fixture.launch(folder).env("CLAUDE_PLUGIN_ROOT", &release),
            "must be of the same copy",
        );
        refuses(
            fixture.launch(&release).env("CLAUDE_PLUGIN_ROOT", folder),
            "must be of the same copy",
        );
        refuses(
            fixture.launch(folder).env("XDG_STATE_HOME", &release),
            "not in this machine's own patches directory",
        );
        let foreign = fixture.state().join("foreign");
        fs::rename(folder, &foreign).expect("move the copy");
        refuses(
            &mut fixture.launch(&foreign),
            "not in this machine's own patches directory",
        );
        let hook = fixture
            .launch(&foreign)
            .env("LARCH_BOOTSTRAP_NO_INSTALL", "1")
            .output()
            .expect("run");
        assert_eq!(hook.status.code(), Some(97));
        assert!(hook.stdout.is_empty() && hook.stderr.is_empty());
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
            ("hooks/hooks.json", "{}", "{ }"),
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
