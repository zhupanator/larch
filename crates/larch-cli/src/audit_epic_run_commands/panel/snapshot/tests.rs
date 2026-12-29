//! The snapshot and the reviewers' clones (#9237). `tests/audit_epic_run_panel.rs`
//! has them made by the installed `git`, also under a hook's environment.

#[cfg(test)]
pub mod snapshot_tests {
    use super::super::{Sources, Tree, resolve, take, tree_of};
    use crate::implement_epic_commands::programs::set_test_programs;
    use larch_adapters::runtime::LarchRuntime;
    use larch_core::{
        ProcessOutput,
        audit_epic_run::panel::{Origin, SNAPSHOT_FILE, Snapshot},
    };
    use larch_test_support::{AnsweringRunner, AskedCommand, RunFolder, git, prepared};
    use std::{
        env, fs,
        path::{Path, PathBuf},
        process::Command,
        sync::Arc,
    };

    /// Does what `git` does for the snapshot and the clones. A fetch by id finds
    /// what upstream's `main` leads to, and a tag of it.
    pub fn answer_git(asked: &AskedCommand) -> Option<ProcessOutput> {
        Some(match asked.line().strip_prefix(&["git"])? {
            ["clone", "--shared", "--no-checkout", from, to] => {
                asked.git(&["clone", "--no-checkout", from, to])
            }
            ["init", "--initial-branch", "snapshot"] => asked.git(&["init", "-b", "snapshot"]),
            arguments @ (["checkout", "--detach", _] | ["remote", "add", "origin", _]) => {
                asked.git(arguments)
            }
            ["fetch", "--no-tags", "--quiet", "origin", spec] => {
                let id = spec.strip_suffix(":refs/remotes/origin/snapshot")?;
                // A server knows whole ids alone.
                let whole = id.len() == 40 && id.bytes().all(|byte| byte.is_ascii_hexdigit());
                assert!(whole, "{spec}");
                // With the tags of what `main` has.
                let main = "+refs/heads/main:refs/larch/main";
                let fetched = asked.git(&["fetch", "-q", "origin", main]);
                if !fetched.status().success() {
                    return Some(fetched);
                }
                asked.git(&["update-ref", "refs/remotes/origin/snapshot", id])
            }
            _ => return None,
        })
    }

    fn write(root: &Path, name: &str, text: &str) {
        let path = root.join(name);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(path, text).expect("file");
    }

    /// A larch development checkout at `checkout`, an installed release at
    /// `plugin`, a directory outside both at `cwd`, and a run's `panel`.
    struct World {
        dir: RunFolder,
        /// The checkout's first commit, which its `HEAD` is past.
        first: String,
    }

    impl World {
        fn new() -> Self {
            set_test_programs(Arc::new(AnsweringRunner::new(answer_git)));
            let (dir, first) = prepared("", |dir| {
                for name in ["checkout", "plugin", "cwd", "panel/codex", "panel/opus"] {
                    fs::create_dir_all(dir.join(name)).expect("dirs");
                }
                let checkout = dir.join("checkout");
                git(&checkout, &["init", "-q", "-b", "main"]);
                write(&checkout, "crates/larch-core/Cargo.toml", "[package]\n");
                let plugin = dir.join("plugin");
                for root in [&checkout, &plugin] {
                    write(root, "skills/implement-epic/SKILL.md", "first\n");
                    write(root, "docs/implement-epic.md", "doc\n");
                }
                git(&checkout, &["add", "-A"]);
                git(&checkout, &["commit", "-q", "-m", "first"]);
                let first = git(&checkout, &["rev-parse", "HEAD"]);
                write(&checkout, "skills/implement-epic/SKILL.md", "second\n");
                git(&checkout, &["commit", "-q", "-a", "-m", "second"]);
                first
            });
            Self { dir, first }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        /// The installed release cut from `source`, run outside any checkout,
        /// with the checkout standing in for upstream.
        fn sources(&self, source: &str) -> Sources {
            Sources {
                root: self.path("plugin"),
                cwd: self.path("cwd"),
                version: "58.2.0".to_owned(),
                source: source.to_owned(),
                upstream: self.path("checkout").display().to_string(),
            }
        }

        fn take(&self, sources: &Sources) -> Snapshot {
            block_on(take(&self.path("panel"), sources)).expect("snapshot")
        }

        fn tree(&self, reviewer: &str, snapshot: &Snapshot) -> Result<Tree, String> {
            let panel = self.path("panel");
            block_on(tree_of(&panel, &panel.join(reviewer), snapshot))
        }
    }

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        LarchRuntime::current_thread()
            .expect("runtime")
            .block_on(future)
    }

    fn commit(sha: &str, origin: Origin, dirty: bool) -> Snapshot {
        Snapshot::Commit {
            sha: sha.to_owned(),
            origin,
            dirty,
        }
    }

    /// The text of the skill the reviewer reads.
    fn skill(tree: &Tree) -> String {
        fs::read_to_string(tree.clone.join("skills/implement-epic/SKILL.md")).expect("skill")
    }

    #[test]
    fn the_release_commit_is_read_from_the_checkout_the_audit_runs_in() {
        let world = World::new();
        let mut sources = world.sources(&world.first);
        sources.cwd = world.path("checkout/skills");
        sources.upstream = "/nowhere".to_owned();
        let snapshot = world.take(&sources);
        assert_eq!(snapshot, commit(&world.first, Origin::Checkout, false));
        let tree = world.tree("codex", &snapshot).expect("tree");
        assert_eq!((tree.head.as_str(), tree.shipped), (&*world.first, false));
        assert_eq!(skill(&tree), "first\n");
        // Another reviewer's clone is its own, and a later call takes the record.
        let other = world.tree("opus", &snapshot).expect("tree");
        assert_ne!(other.clone, tree.clone);
        assert_eq!(world.take(&world.sources("-")), snapshot);
    }

    #[test]
    fn an_installed_checkout_is_reviewed_at_its_head_without_its_edits() {
        let world = World::new();
        let head = git(&world.path("checkout"), &["rev-parse", "HEAD"]);
        write(&world.path("checkout"), "docs/new.md", "uncommitted\n");
        let mut sources = world.sources("-");
        sources.root = world.path("checkout");
        let snapshot = world.take(&sources);
        assert_eq!(snapshot, commit(&head, Origin::Checkout, true));
        let tree = world.tree("codex", &snapshot).expect("tree");
        assert_eq!(skill(&tree), "second\n");
        assert!(!tree.clone.join("docs/new.md").exists());
    }

    /// The checkout, installed as the plugin, with one of its marker files
    /// deleted and its skill edited, neither committed.
    fn edited_checkout(world: &World) -> Sources {
        let checkout = world.path("checkout");
        fs::remove_file(checkout.join("crates/larch-core/Cargo.toml")).expect("removed");
        write(&checkout, "skills/implement-epic/SKILL.md", "edited\n");
        let mut sources = world.sources("-");
        sources.root = checkout;
        sources
    }

    #[test]
    fn an_installed_checkout_is_known_by_its_commit_not_its_files() {
        let world = World::new();
        let head = git(&world.path("checkout"), &["rev-parse", "HEAD"]);
        let snapshot = world.take(&edited_checkout(&world));
        assert_eq!(snapshot, commit(&head, Origin::Checkout, true));
        let tree = world.tree("codex", &snapshot).expect("tree");
        assert_eq!(skill(&tree), "second\n");
        // The audit may run in such a checkout too.
        let _ = fs::remove_file(world.path("panel").join(SNAPSHOT_FILE));
        let mut sources = world.sources(&world.first);
        sources.cwd = world.path("checkout/skills");
        sources.upstream = "/nowhere".to_owned();
        let snapshot = world.take(&sources);
        assert_eq!(snapshot, commit(&world.first, Origin::Checkout, true));
    }

    #[test]
    fn an_installed_checkout_that_gives_no_commit_is_refused_not_copied() {
        // An unreadable status, and an unreadable commit.
        for (broken, reason) in [("index", "status"), ("HEAD", "HEAD")] {
            let world = World::new();
            let sources = edited_checkout(&world);
            let file = sources.root.join(".git").join(broken);
            let whole = fs::read(&file).expect(broken);
            write(&sources.root, &format!(".git/{broken}"), "broken\n");
            // `git clone` doesn't read the index, which `git_try` does.
            set_test_programs(Arc::new(AnsweringRunner::new(move |asked| {
                fs::write(&file, &whole).expect("whole");
                let done = answer_git(asked);
                fs::write(&file, "broken\n").expect("broken");
                done
            })));
            let panel = world.path("panel");
            let why = block_on(take(&panel, &sources)).expect_err(broken);
            assert!(
                why.contains("uncommitted text is not reviewed") && why.contains(reason),
                "{broken}: {why}"
            );
            assert!(!panel.join("shipped").exists(), "{broken}");
            assert!(!panel.join(SNAPSHOT_FILE).exists(), "{broken}");
        }
    }

    #[test]
    fn the_release_commit_is_fetched_from_upstream_by_its_id() {
        let world = World::new();
        let snapshot = world.take(&world.sources(&world.first));
        assert_eq!(snapshot, commit(&world.first, Origin::Upstream, false));
        assert_eq!(
            fs::read_to_string(world.path("panel").join(SNAPSHOT_FILE)).expect("record"),
            format!("snapshot commit {} upstream\n", world.first)
        );
        // The commit that was asked for, not only the one that is recorded.
        assert_eq!(
            git(
                &world.path("panel/source"),
                &["rev-parse", "refs/remotes/origin/snapshot"]
            ),
            world.first
        );
        let tree = world.tree("codex", &snapshot).expect("tree");
        assert_eq!(skill(&tree), "first\n");
        // A clone moved off the snapshot is refused, not read.
        git(
            &tree.clone,
            &["commit", "-q", "--allow-empty", "-m", "moved"],
        );
        let why = world.tree("codex", &snapshot).err().expect("moved");
        assert!(why.contains("not at the snapshot's"), "{why}");
    }

    #[test]
    fn with_no_commit_to_be_had_the_shipped_text_is_read() {
        let world = World::new();
        let checkout = world.path("checkout");
        git(&checkout, &["tag", "-a", "-m", "t", "tagged", &world.first]);
        let tag = git(&checkout, &["rev-parse", "tagged"]);
        let absent = "1".repeat(40);
        for (source, reason) in [
            ("-", "no source commit is known"),
            (absent.as_str(), "git cannot fetch"),
            (tag.as_str(), "resolves to another commit"),
        ] {
            let _ = fs::remove_file(world.path("panel").join(SNAPSHOT_FILE));
            let _ = fs::remove_dir_all(world.path("panel/codex/clone"));
            let snapshot = world.take(&world.sources(source));
            let Snapshot::Shipped { version, why } = &snapshot else {
                panic!("{source}: {snapshot:?}");
            };
            assert_eq!(version, "58.2.0");
            assert!(why.contains(reason), "{why:?} lacks {reason:?}");
            let tree = world.tree("codex", &snapshot).expect("tree");
            assert!(tree.shipped && tree.head.starts_with("shipped:58.2.0:"));
            assert_eq!(skill(&tree), "first\n");
            assert!(resolve(&tree.clone, "HEAD").is_err());
        }
    }
    /// The tests above, run again in a process whose environment names another
    /// repository: they pass only if no read of the snapshot turns to it.
    #[test]
    fn the_repository_the_callers_environment_names_is_never_read() {
        let _starts = larch_unit_test_starts::starting_programs();
        const NAME: &str = "the_repository_the_callers_environment_names_is_never_read";
        let other = RunFolder::new();
        git(other.path(), &["init", "-q", "-b", "main"]);
        write(other.path(), "other.txt", "other\n");
        git(other.path(), &["add", "-A"]);
        git(other.path(), &["commit", "-q", "-m", "other"]);
        let (_, module) = module_path!().split_once("::").expect("a crate's module");
        let mut command = Command::new(env::current_exe().expect("test executable")); // lint-subprocess-via-runner: ok test-only child with an environment of its own
        command.args([module, "--skip", NAME]);
        let git_dir = other.path().join(".git");
        command
            .env("GIT_DIR", &git_dir)
            .env("GIT_WORK_TREE", other.path())
            .env("GIT_INDEX_FILE", git_dir.join("index"));
        let output = command.output().expect("the tests above");
        let both = [output.stdout, output.stderr].concat();
        let text = String::from_utf8_lossy(&both);
        assert!(output.status.success(), "{text}");
        assert!(!text.contains(" 0 passed"), "{text}");
    }
}
