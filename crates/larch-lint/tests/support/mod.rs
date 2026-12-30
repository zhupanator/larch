use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{ExitStatus, Output},
};

use assert_cmd::assert::Assert;
use clap::Parser;
use larch_lint::{Git, GitCli, LintError};
use larch_test_support::{RunFolder, git, prepared};

#[derive(Parser)]
#[command(name = "larch-lint-test")]
struct TestCli {
    #[command(flatten)]
    arguments: larch_lint::LintArguments,
}

pub struct LintTestCommand {
    current_dir: PathBuf,
    arguments: Vec<OsString>,
}

impl LintTestCommand {
    pub fn arg(&mut self, argument: impl Into<OsString>) -> &mut Self {
        self.arguments.push(argument.into());
        self
    }

    pub fn args<I, S>(&mut self, arguments: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.arguments.extend(arguments.into_iter().map(Into::into));
        self
    }

    pub fn assert(&self) -> Assert {
        let parsed = TestCli::try_parse_from(
            std::iter::once(OsString::from("larch-lint-test"))
                .chain(self.arguments.iter().cloned()),
        );
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = match parsed {
            Ok(cli) => larch_lint::run_cli_with_io(
                cli.arguments,
                Some(&self.current_dir),
                git_of(&self.current_dir),
                &mut stdout,
                &mut stderr,
            )
            .as_i32(),
            Err(error) => {
                stderr.extend_from_slice(error.to_string().as_bytes());
                error.exit_code()
            }
        };
        Assert::new(Output {
            status: exit_status(code),
            stdout,
            stderr,
        })
    }
}

#[cfg(unix)]
fn exit_status(code: i32) -> ExitStatus {
    use std::os::unix::process::ExitStatusExt as _;

    ExitStatus::from_raw(code << 8)
}

#[cfg(windows)]
fn exit_status(code: i32) -> ExitStatus {
    use std::os::windows::process::ExitStatusExt as _;

    ExitStatus::from_raw(code as u32)
}

/// The file at the top of a folder of [`TempRepo::new`] that keeps its last
/// commit: the paths, each ended by NUL.
const COMMITTED: &str = ".fixture-committed";

/// Git for a folder of [`TempRepo::new`]: each file in it is one that Git lists,
/// and those of the last commit are in the index. It knows no ignored files.
/// `the_plain_listing_is_that_of_git` compares it with Git.
struct PlainFiles;

impl Git for PlainFiles {
    fn repository_root(&self, cwd: &Path) -> Result<PathBuf, LintError> {
        plain_root(cwd).ok_or_else(|| LintError::new("the fixture has no root"))
    }

    fn listed_paths(&self, root: &Path) -> Result<Vec<u8>, LintError> {
        let committed = fs::read(root.join(COMMITTED)).expect("the last commit");
        let files = files_below(root);
        let committed: BTreeSet<&[u8]> = records(&committed).collect();
        let new = records(&files).filter(|path| !committed.contains(path));
        let tagged = committed.iter().map(|path| (b"H ", *path));
        Ok(tagged
            .chain(new.map(|path| (b"? ", path)))
            .flat_map(|(tag, path)| [&tag[..], path, b"\0"].concat())
            .collect())
    }
}

/// The parts that a NUL ends.
fn records(listed: &[u8]) -> impl Iterator<Item = &[u8]> {
    listed
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
}

fn plain_root(cwd: &Path) -> Option<PathBuf> {
    let real = |folder: &Path| folder.join(".git").exists();
    let root = cwd
        .ancestors()
        .find(|folder| real(folder) || folder.join(COMMITTED).is_file())?;
    (!real(root)).then(|| root.to_owned())
}

fn git_of(cwd: &Path) -> &'static dyn Git {
    if plain_root(cwd).is_some() {
        &PlainFiles
    } else {
        &GitCli
    }
}

fn files_below(root: &Path) -> Vec<u8> {
    let mut listed = Vec::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).expect("read fixture folder") {
            let entry = entry.expect("fixture entry");
            let path = entry.path();
            if entry.file_type().expect("fixture entry's kind").is_dir() {
                folders.push(path);
                continue;
            }
            let path = path.strip_prefix(root).expect("below the root");
            if path != Path::new(COMMITTED) {
                listed.extend_from_slice(path.as_os_str().as_encoded_bytes());
                listed.push(0);
            }
        }
    }
    listed
}

/// A copy of a folder with the fixture of all rules staged and no commit.
pub struct TempRepo {
    folder: RunFolder,
}

impl TempRepo {
    /// For a test of what a rule says: the lint gets the files from
    /// [`PlainFiles`], and no program of Git runs.
    pub fn new() -> Self {
        let (folder, ()) = prepared("", |root| {
            seed_tracked_tree(root);
            commit_all(root, true);
        });
        Self { folder }
    }

    /// For a test of what Git decides: which folder is the root, and which files
    /// it tracks, ignores or has in its index.
    pub fn with_git() -> Self {
        let (folder, ()) = prepared("", |root| {
            git(root, &["init", "--quiet", "-b", "main"]);
            seed_tracked_tree(root);
            // The tree is staged and its objects are written, so `commit_all`
            // writes only what the test changed. There is no commit yet.
            commit_all(root, false);
            git(root, &["update-ref", "-d", "refs/heads/main"]);
            fs::remove_dir_all(root.join(".git/logs")).expect("logs");
        });
        Self { folder }
    }

    pub fn path(&self) -> &Path {
        self.folder.path()
    }

    pub fn write(&self, relative: &str, contents: &[u8]) {
        write(self.path(), relative, contents);
    }

    pub fn commit_all(&self) {
        commit_all(self.path(), plain_root(self.path()).is_some());
    }

    pub fn command_from(cwd: impl Into<PathBuf>) -> LintTestCommand {
        LintTestCommand {
            current_dir: cwd.into(),
            arguments: Vec::new(),
        }
    }
}

fn commit_all(root: &Path, plain: bool) {
    if plain {
        fs::write(root.join(COMMITTED), files_below(root)).expect("keep the commit");
        return;
    }
    git(root, &["add", "--all"]);
    let mut commit = vec!["-c", "user.email=fixture@example.invalid"];
    commit.extend(["-c", "user.name=Fixture"]);
    commit.extend(["commit", "--quiet", "-m", "fixture"]);
    git(root, &commit);
}

fn write(root: &Path, relative: &str, contents: &[u8]) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture parent");
    }
    fs::write(path, contents).expect("write fixture");
}

fn seed_tracked_tree(root: &Path) {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    for (source_name, destination_prefix) in [
        ("migration-ledger", "crates/larch-lint/migration-ledger"),
        ("policy", "crates/larch-lint/policy"),
        ("config", "crates/larch-lint/config"),
    ] {
        let source = manifest_dir.join(source_name);
        if source.is_dir() {
            copy_tree(root, &source, destination_prefix);
        }
    }
    // Fixture repos use an empty guideline baseline and a short guidelines
    // document so shared CLI tests stay independent of live debt.
    write(
        root,
        "crates/larch-lint/config/guideline-no-exception-baseline.json",
        b"[]\n",
    );
    write(
        root,
        "crates/larch-lint/config/bg-wait-allowlist.txt",
        b"# no retained exceptions\n",
    );
    write(
        root,
        "crates/larch-lint/migration-ledger/static-token-refusal-fanout.toml",
        b"rule = \"static-token-refusal-fanout\"\n",
    );
    write(
        root,
        "crates/larch-lint/config/skill-structure-pins.jsonl",
        b"# fixture manifest\n",
    );
    write(
        root,
        "ARCHITECTURAL_GUIDELINES.md",
        b"### G-Fixture-1: Fixture guidance\n- Why: fixture body.\n- Deviate when: when a fixture needs an exception.\n",
    );
    write(
        root,
        "skills/shared/topology.tsv",
        b"fixture\tfixture authority\tcomposition\tskills/shared/topology-authority.md\n",
    );
    write(
        root,
        "skills/shared/topology-authority.md",
        b"fixture authority\n",
    );
    seed_skill_run_lifecycle_fixture(root);
    seed_inventories(root);
}

fn seed_inventories(root: &Path) {
    write(
        root,
        "crates/larch-lint/data/reserved-skill-names.toml",
        ["claude-code", "codex", "cursor"]
            .iter()
            .fold("schema_version = 1\n".to_owned(), |inventory, host| {
                inventory
                    + &format!(
                        "[[hosts]]\nid = \"{host}\"\nscope = \"fixture\"\nchecked = 2026-01-01\nsources = [\"fixture\"]\nmatching = \"exact\"\ncommands = [\"fixture\"]\nbundled = []\naliases = {{}}\n"
                    )
            })
            .as_bytes(),
    );
    write(
        root,
        "README.md",
        b"<table>\n<tr><td><a href=\"docs/skills.md#design\"><code>/design</code></a></td></tr>\n<tr><td><a href=\"docs/skills.md#review\"><code>/review</code></a></td></tr>\n</table>\n",
    );
    write(root, "docs/skills.md", b"### `/design`\n\n### `/review`\n");
    write(
        root,
        "scripts/lint-readability-preamble.tsv",
        b"__metadata__\tmetadata-min-count\t0\t\nskills/design/SKILL.md\tskill-exempt\t0\tfixture\t\nskills/review/SKILL.md\tskill-exempt\t0\tfixture\t\n",
    );
    write(root, "hooks/hooks.json", b"{\"hooks\": {}}\n");
    write(
        root,
        "crates/larch-cli/tests/clean_install.rs",
        b"const CLEAN_INSTALL_CASES: &[CleanInstallCase] = &[CleanInstallCase::new(\"clean-install-fixture-run\", \"fixture\", \"run\")];\n",
    );
    write(
        root,
        "crates/larch-lint/data/command-registry.toml",
        b"schema_version = 3\n\n[[commands]]\ndomain = \"fixture\"\nverb = \"run\"\nmachine_stdout = false\nowner = \"rust\"\nplanning_issue = 7661\nmigration_issue = 7661\n",
    );
    // The all-rule fixture must carry a structurally valid GitHub matrix: the
    // #7685 closure guard consumes it fail-closed even when this fixture has
    // no #7685-owned command.
    write(
        root,
        "crates/larch-adapters/src/github/mod.rs",
        b"pub fn fixture_owner() {}\n",
    );
    write(
        root,
        "docs/github-service-inventory.md",
        b"<!-- github-service-ownership:start -->\n```text\noperation\tadapter_owner\tcurrent_owner\tplanning_issues\timplementation_parity\tconsumer_cutover\tpython_removal\tcommands\nactions\tcrates/larch-adapters/src/github/mod.rs\trust\t#7661\tcomplete\tcomplete\tcomplete\tfixture run\nattestations\tcrates/larch-adapters/src/github/mod.rs\trust\t#7661\tcomplete\tcomplete\tcomplete\tfixture run\ncomments\tcrates/larch-adapters/src/github/mod.rs\trust\t#7661\tcomplete\tcomplete\tcomplete\tfixture run\nissue-dependencies\tcrates/larch-adapters/src/github/mod.rs\trust\t#7661\tcomplete\tcomplete\tcomplete\tfixture run\nissue-sub-issues\tcrates/larch-adapters/src/github/mod.rs\trust\t#7661\tcomplete\tcomplete\tcomplete\tfixture run\nissues\tcrates/larch-adapters/src/github/mod.rs\trust\t#7661\tcomplete\tcomplete\tcomplete\tfixture run\nlabels\tcrates/larch-adapters/src/github/mod.rs\trust\t#7661\tcomplete\tcomplete\tcomplete\tfixture run\npull-requests\tcrates/larch-adapters/src/github/mod.rs\trust\t#7661\tcomplete\tcomplete\tcomplete\tfixture run\nreleases\tcrates/larch-adapters/src/github/mod.rs\trust\t#7661\tcomplete\tcomplete\tcomplete\tfixture run\nrepository-metadata\tcrates/larch-adapters/src/github/mod.rs\trust\t#7661\tcomplete\tcomplete\tcomplete\tfixture run\n```\n<!-- github-service-ownership:end -->\n",
    );
    write(
        root,
        "crates/larch-core/src/report/timing.rs",
        b"pub const TIMING_TASK_KINDS_ALLOWED: [&str; 1] = [\"fixture-kind\"];\n",
    );
    write(
        root,
        "scripts/residual-bash-paths.txt",
        b"# residual paths\n",
    );
    for path in [
        "skills/shared/reviewer-templates.md",
        "agents/code-reviewer.md",
        "agents/reviewer-structure.md",
        "agents/reviewer-correctness.md",
        "agents/reviewer-testing.md",
        "agents/reviewer-security.md",
        "agents/reviewer-edge-cases.md",
        "agents/reviewer-plan-fidelity.md",
        "agents/reviewer-code-robustness.md",
        "docs/review-agents.md",
    ] {
        write(
        root,
            path,
            b"**MANDATORY: READ ENTIRE FILE before composing fixture text: `${CLAUDE_PLUGIN_ROOT}/skills/shared/readability-style.md`.**\n`code-quality` / `risk-integration` / `correctness` / `architecture` / `security`\n",
        );
    }
}

fn seed_skill_run_lifecycle_fixture(root: &Path) {
    write(
        root,
        "skills/shared/run-lifecycle.md",
        b"lifecycle-start lifecycle-finalize lifecycle-failure lifecycle-cancel lifecycle-early-return\n",
    );
    write(
        root,
        "skills/shared/run-lifecycle-ownership.tsv",
        b"skill\tstart_owner\tterminal_owner\tno_archive_exception\n*\tskills/shared/run-lifecycle.md\tskills/shared/run-lifecycle.md\t-\n",
    );
    write(root, ".claude/skills/.keep", b"fixture\n");
    for (skill, path) in [
        ("review", "skills/review/SKILL.md"),
        ("design", "skills/design/SKILL.md"),
    ] {
        write(
        root,
            path,
            format!(
                "---\nname: {skill}\n---\n# larch-run-lifecycle: shared-v1 skill={skill}\nallowed-tools: Bash\n**MANDATORY: Follow the complete shared lifecycle contract in `${{CLAUDE_PLUGIN_ROOT}}/skills/shared/run-lifecycle.md` with declared skill `{skill}`.**\ncode-quality / risk-integration / correctness / architecture / security\n"
            )
            .as_bytes(),
        );
    }
    write(
        root,
        "crates/larch-cli/src/plan_prompt_commands.rs",
        b"const FOCUS_AREAS: &str = \"code-quality / risk-integration / correctness / architecture / security\";\n",
    );
}

fn copy_tree(root: &Path, source_dir: &Path, destination_prefix: &str) {
    let mut entries: Vec<_> = fs::read_dir(source_dir)
        .unwrap_or_else(|error| panic!("read {}: {error}", source_dir.display()))
        .map(|entry| entry.expect("directory entry"))
        .collect();
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let metadata = entry.metadata().expect("entry metadata");
        if !metadata.is_file() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name == "skill-structure-pins.jsonl" {
            continue;
        }
        let contents = fs::read(entry.path()).expect("read seeded file");
        write(root, &format!("{destination_prefix}/{name}"), &contents);
    }
}

/// The tests of the rules get their files from [`PlainFiles`], so it must say what
/// Git says of the same files, but for those that Git ignores.
#[test]
fn the_plain_listing_is_that_of_git() {
    let [mut plain, real] = [
        (TempRepo::new(), &PlainFiles as &dyn Git),
        (TempRepo::with_git(), &GitCli),
    ]
    .map(|(repository, git)| {
        let root = repository.path().canonicalize().expect("fixture root");
        let listed = || {
            let listed = git.listed_paths(&root).expect("list the files");
            let mut listed: Vec<_> = records(&listed)
                .map(|record| String::from_utf8(record.to_vec()).expect("UTF-8 path"))
                .collect();
            listed.sort();
            listed
        };
        let staged = listed();
        repository.write("docs/a b.md", b"committed\n");
        repository.write("docs/gone.md", b"committed\n");
        repository.write("docs/kept.log", b"committed, then ignored\n");
        repository.commit_all();
        fs::remove_file(root.join("docs/gone.md")).expect("remove a committed file");
        repository.write(".gitignore", b"*.log\n");
        repository.write("docs/ignored.log", b"ignored\n");
        repository.write(".hidden/new.md", b"untracked\n");
        fs::create_dir(root.join("empty")).expect("empty folder");
        std::os::unix::fs::symlink("docs", root.join("link")).expect("link to a folder");
        assert_eq!(git.repository_root(&root.join("empty")), Ok(root.clone()));
        [staged, listed()]
    });
    let ignored = plain[1]
        .iter()
        .position(|record| record == "? docs/ignored.log");
    plain[1].remove(ignored.expect("the plain listing ignores no file"));
    assert_eq!(plain, real);
    for record in [
        "H docs/a b.md",
        "H docs/gone.md",
        "H docs/kept.log",
        "? .gitignore",
        "? .hidden/new.md",
        "? link",
    ] {
        assert!(real[1].iter().any(|found| found == record), "{record}");
    }
}
