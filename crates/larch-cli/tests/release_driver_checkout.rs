//! Runs the `/release` fences that decide which source the driver is built from
//! (#9674).
//!
//! The fences come from the skill file, and the real bootstrap decides whether
//! it accepts the driver. Only the network commands and `cargo` are stubbed.

#![cfg(unix)]

use std::{
    env, fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::OnceLock,
};

use larch_test_support::{install_script, write_program};
use tempfile::TempDir;

const OLD: &str = env!("CARGO_PKG_VERSION");
const NEW: &str = "999.0.0";
const RELEASE_FILES: [&str; 3] = [".claude-plugin/plugin.json", "Cargo.toml", "Cargo.lock"];

const DRIVER: &str = "make --silent release-driver-source";
const CUT: &str = "release cut ";
const OPEN_PR: &str = "release open-pr ";
const MERGE: &str = "release merge-candidate ";
const STAGE: &str = "release stage-candidate ";
const ASSETS: &str = "release start-assets ";
const VALIDATE: &str = "release validate-draft";
const FINISH: &str = "release finish";
const START: &str = "make --silent release-begin";
const RESTART_STATE: &str = "release restart-state ";
const CLEAN_UP: &str = "release clean-up ";
const INSTALL: &str = "release install-local ";

/// Stands in for the commands that would reach GitHub or start a job, and
/// records them. Everything else goes through the real bootstrap, which refuses
/// a driver of another version. Every command is also logged with the commit its
/// driver was built at, and `BROKEN` fails in each driver built before the fix.
///
/// `bgjob start` runs its job to the end, and `bgjob wait` reports the result.
/// The forge keeps the release's history in `forge/events`, the commit of the
/// uploaded assets in `forge/assets`, and the pin in `origin`'s `stable`. It
/// refuses a write that the real one would: a second release, assets or a
/// publication for one that is no draft, or another commit than the tagged one.
const LARCH_STUB: &str = r#"#!/usr/bin/env bash
if [ "$LARCH_BINARY" != "$CLAUDE_PLUGIN_ROOT/target/release/larch" ] || [ "$CLAUDE_PLUGIN_ROOT" != "$CHECKOUT_ROOT" ]; then
  printf 'larch with another driver: %s\n' "$LARCH_BINARY" >> "$CALLS"
  exit 1
fi
read -r built < "$LARCH_BINARY.built-at" || exit 1
printf '%s %s\n' "$built" "$*" >> "$CALLS.drivers"
bug() { [ "$command" != "$BROKEN" ] || git cat-file -e "$built:fixed.txt" || exit 1; }
flag() {
  while [ "$#" -gt 1 ] && [ "$1" != "$name" ]; do shift; done
  printf '%s' "$2"
}
forge="$CHECKOUT_ROOT/../forge"
last() {
  said=
  [ ! -f "$forge/events" ] || while read -r event; do said="$event"; done < "$forge/events"
  printf '%s' "$said"
}
assets() { read -r uploaded < "$forge/assets" && printf '%s' "$uploaded"; }
command="$1 $2"
# `release finish` has its bug between the publication and the pin.
[ "$command" = "release finish" ] || bug
if [ "$1 $2" = "ci wait" ]; then printf 'ACTION=%s\n' "$CI_ACTION"; fi
case "$1 $2" in
  "$FAILING") exit 1 ;;
  "release stage")
    git rev-parse --quiet --verify "refs/tags/v$NEW_VERSION" > /dev/null || git tag "v$NEW_VERSION"
    commit="$(git rev-parse "v$NEW_VERSION^{commit}")"
    mkdir -p "$forge"
    [ -n "$(last)" ] || printf 'created %s\n' "$commit" >> "$forge/events"
    [ "$(last)" = "created $commit" ] || exit 1
    printf 'SOURCE_COMMIT=a\nRELEASE_COMMIT=%s\n' "$commit"
    ;;
  "release prebuild") ;;
  "release build-assets")
    commit="$(name=--source-commit flag "$@")"
    [ "$(last)" = "created $commit" ] || exit 1
    printf '%s\n' "$commit" > "$forge/assets"
    ;;
  "release validate-draft")
    commit="$(git rev-parse "v$NEW_VERSION^{commit}")"
    [ "$(last)" = "created $commit" ] && [ "$(assets)" = "$commit" ] || exit 1
    printf 'DRAFT_ASSETS_VALID=true\n'
    ;;
  "release finish")
    commit="$(git rev-parse "v$NEW_VERSION^{commit}")"
    [ "$(assets)" = "$commit" ] || exit 1
    if [ "$(last)" = "created $commit" ]; then printf 'published %s\n' "$commit" >> "$forge/events"; fi
    [ "$(last)" = "published $commit" ] || exit 1
    bug
    git push -q origin "$commit:refs/heads/stable" || exit 1
    printf 'IMMUTABLE_RELEASE_VALID=true\nLATEST=true\n'
    ;;
  "bgjob start")
    printf 'larch %s in=%s\n' "$*" "$(pwd -P)" >> "$CALLS"
    step="$(name=--step flag "$@")"
    job="$(name=--tmpdir flag "$@")/bgjob/$step"
    mkdir -p "$(dirname "$job")"
    while [ "$1" != -- ]; do shift; done
    shift
    rc=0
    "$@" > "$job.stdout.log" 2> "$job.stderr.log" || rc=$?
    printf 'BGJOB_RC=%s\n' "$rc" > "$job.result.env"
    printf 'BGJOB_STATUS=STARTED STEP=%s PGID=1\n' "$step"
    ;;
  "bgjob wait")
    printf 'BGJOB_STATUS=DONE\n'
    read -r result < "$(name=--tmpdir flag "$@")/bgjob/$(name=--step flag "$@").result.env" || exit 1
    printf '%s\n' "$result"
    ;;
  "upgrade-larch release-step7-root") printf 'RESOLVED_ROOT=%s\n' "$INSTALLED_ROOT" ;;
  "upgrade-larch run")
    printf 'larch %s expected=%s\n' "$*" "$LARCH_EXPECTED_STABLE_VERSION" >> "$CALLS"
    printf '%s\n' "$UPGRADE_SAYS" >&2
    exit "$UPGRADE_RC"
    ;;
  "release reconcile-notes")
    printf 'ADDED_PR_COUNT=%s\nADDED_PR_LIST_FILE=x\nPR_LIST_FILE=%s\n' "$ADDED" "$(dirname "$PR_LIST_FILE")/reconciled.tsv"
    ;;
  "release ensure-policy" | "pr create" | "ci wait" | "merge pr")
    printf 'larch %s in=%s\n' "$*" "$(pwd -P)" >> "$CALLS"
    ;;
  *) exec "$CLAUDE_PLUGIN_ROOT/scripts/real-larch.sh" "$@" ;;
esac
"#;
/// Puts [`DRIVER_STUB`] below `--target-dir`, as the real build puts the driver,
/// and tells it the version of the source it was built from.
const CARGO_STUB: &str = r#"#!/usr/bin/env bash
head="$(git rev-parse HEAD)"
printf 'cargo %s head=%s\n' "$*" "$head" >> "$CALLS"
while [ "$#" -gt 1 ] && [ "$1" != --target-dir ]; do shift; done
while read -r line; do
  case "$line" in '"version": "'*) version="${line#*: \"}"; version="${version%%\"*}" ;; esac
done < .claude-plugin/plugin.json
ln -f "$DRIVER_STUB" "$2/release/larch"
printf '%s\n' "$version" "$BUILT_LARCH" > "$2/release/larch.build"
printf '%s\n' "$head" > "$2/release/larch.built-at"
"#;
/// The driver, which is this build's larch but for the version it reports. Every
/// build links the same file, which macOS checks once.
const DRIVER_STUB: &str = r#"#!/bin/bash
{ read -r version && read -r larch; } < "$0.build" || exit 1
case "$*" in
  --version) echo "larch $version" ;;
  "bootstrap self-check") "$larch" "$@" | sed 's/"version":"[^"]*"/"version":"'"$version"'"/' ;;
  *) exec "$larch" "$@" ;;
esac
"#;
/// An installed pre-commit hook, reduced to its one compiling check.
const COMMIT_HOOK: &str = r#"#!/usr/bin/env bash
[ "${SKIP:-}" = cargo-clippy ]
"#;

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root")
}

/// The one Bash fence of the release skill that contains `marker`.
fn fence(marker: &str) -> String {
    let skill = fs::read_to_string(workspace().join(".claude/skills/release/SKILL.md"))
        .expect("release skill");
    let found: Vec<&str> = skill
        .split("```bash\n")
        .skip(1)
        .filter_map(|rest| rest.split("```").next())
        .filter(|body| body.contains(marker))
        .collect();
    assert_eq!(found.len(), 1, "fences with {marker:?}");
    found[0].to_owned()
}

/// Every larch crate that the driver links, in order.
fn driver_crates() -> Vec<String> {
    let mut linked = vec!["larch-cli".to_owned()];
    let mut next = 0;
    while let Some(name) = linked.get(next) {
        let path = workspace().join("crates").join(name).join("Cargo.toml");
        let manifest = fs::read_to_string(path).expect("manifest");
        let manifest: toml::Value = toml::from_str(&manifest).expect("TOML");
        let found = manifest.get("dependencies").and_then(toml::Value::as_table);
        let names = found.into_iter().flat_map(toml::Table::keys);
        for dependency in names.filter(|name| name.starts_with("larch-")) {
            if !linked.contains(dependency) {
                linked.push(dependency.clone());
            }
        }
        next += 1;
    }
    linked.sort();
    linked
}

fn write(path: &Path, contents: &str, mode: u32) {
    fs::create_dir_all(path.parent().expect("parent")).expect("directories");
    fs::write(path, contents).expect("file");
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("mode");
}

fn git(directory: &Path, arguments: &[&str]) -> String {
    let output = Command::new("git")
        .args(arguments)
        .current_dir(directory)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn version(directory: &Path) -> String {
    let plugin = fs::read(directory.join(RELEASE_FILES[0])).expect("plugin manifest");
    let plugin: serde_json::Value = serde_json::from_slice(&plugin).expect("plugin JSON");
    plugin["version"].as_str().expect("version").to_owned()
}

/// Stands for the test's own folder in the files of [`Prepared`].
const ROOT: &str = "@ROOT@";

/// A path below the test's own folder, and a file's bytes and mode; a folder has
/// none.
type Entry = (PathBuf, Option<(Vec<u8>, u32)>);

/// `origin.git` and `checkout` of a [`Fixture`], as `git` made them once for all
/// tests of this process. `origin.git` starts no upkeep after a push: the runner's
/// setting against it does not reach the other side of one.
struct Prepared {
    entries: Vec<Entry>,
    release_sha: String,
}

impl Prepared {
    fn get() -> &'static Self {
        static PREPARED: OnceLock<Prepared> = OnceLock::new();
        PREPARED.get_or_init(Self::make)
    }

    fn make() -> Self {
        let temporary = TempDir::new().expect("temporary directory");
        let root = temporary.path().canonicalize().expect("canonical root");
        let checkout = root.join("checkout");
        let hooks = root.join("hooks");
        git(&root, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
        git(&root, &["init", "-q", "-b", "main", "checkout"]);
        for (key, value) in [
            ("user.email", "ci@example.test"),
            ("user.name", "Larch CI"),
            ("commit.gpgsign", "false"),
            ("core.hooksPath", hooks.to_str().expect("path")),
            // A link that another test makes to one of the shared scripts
            // changes the time of its inode, and nothing of the checkout.
            ("core.trustctime", "false"),
            // larch's own Git doesn't get the runner's setting against upkeep.
            ("maintenance.auto", "false"),
        ] {
            git(&checkout, &["config", key, value]);
        }
        let origin = root.join("origin.git");
        git(&origin, &["config", "receive.autogc", "false"]);
        let source = workspace();
        let copy = |path: &str| {
            let contents = fs::read_to_string(source.join(path)).expect("source file");
            write(&checkout.join(path), &contents, 0o644);
        };
        RELEASE_FILES.into_iter().for_each(copy);
        for member in fs::read_dir(source.join("crates")).expect("crates") {
            let name = member.expect("crate").file_name();
            let manifest = format!("crates/{}/Cargo.toml", name.to_string_lossy());
            if source.join(&manifest).is_file() {
                copy(&manifest);
            }
        }
        install_scripts(&checkout);
        write(
            &checkout.join(".gitignore"),
            "/target/\n*.local.rs\n",
            0o644,
        );
        copy("Makefile");
        git(&checkout, &["add", "."]);
        git(&checkout, &["commit", "-qm", "base"]);
        let lagging = git(&checkout, &["rev-parse", "HEAD"]);
        write(&checkout.join("merged.txt"), "merged elsewhere\n", 0o644);
        git(&checkout, &["add", "."]);
        git(&checkout, &["commit", "-qm", "merged elsewhere"]);
        let release_sha = git(&checkout, &["rev-parse", "HEAD"]);
        git(
            &checkout,
            &["remote", "add", "origin", origin.to_str().expect("path")],
        );
        git(&checkout, &["push", "-q", "-u", "origin", "main"]);
        git(&checkout, &["reset", "-q", "--hard", &lagging]);
        let mut entries = Vec::new();
        for part in ["origin.git", "checkout"] {
            Self::read(&root, Path::new(part), &mut entries);
        }
        Self {
            entries,
            release_sha,
        }
    }

    /// Add what is at `path` below `root`. Git's sample hooks are of no use, and
    /// each test installs the scripts itself.
    fn read(root: &Path, path: &Path, entries: &mut Vec<Entry>) {
        if path.ends_with("hooks") || path == Path::new("checkout/scripts") {
            return;
        }
        let at = root.join(path);
        let kind = fs::symlink_metadata(&at).expect("prepared entry");
        if kind.is_dir() {
            entries.push((path.to_owned(), None));
            for entry in fs::read_dir(&at).expect("prepared folder") {
                Self::read(root, &path.join(entry.expect("entry").file_name()), entries);
            }
            return;
        }
        assert!(kind.is_file(), "{}", path.display());
        let mut bytes = fs::read(&at).expect("prepared file");
        if path.ends_with("config") {
            let text = String::from_utf8(bytes).expect("Git configuration");
            bytes = text.replace(root.to_str().expect("path"), ROOT).into_bytes();
        }
        entries.push((path.to_owned(), Some((bytes, kind.permissions().mode()))));
    }

    fn write(&self, root: &Path) {
        for (path, contents) in &self.entries {
            let at = root.join(path);
            let Some((bytes, mode)) = contents else {
                fs::create_dir(at).expect("folder");
                continue;
            };
            if path.ends_with("config") {
                let text = str::from_utf8(bytes).expect("Git configuration");
                fs::write(&at, text.replace(ROOT, root.to_str().expect("path"))).expect("file");
            } else {
                fs::write(&at, bytes).expect("file");
            }
            fs::set_permissions(&at, fs::Permissions::from_mode(*mode)).expect("mode");
        }
    }
}

/// The checkout's two scripts: the stub of larch's entry point, and that itself.
fn install_scripts(checkout: &Path) {
    let source = workspace().join("scripts/larch.sh");
    let bootstrap = fs::read_to_string(source).expect("bootstrap script");
    fs::create_dir(checkout.join("scripts")).expect("scripts");
    install_script(&checkout.join("scripts/real-larch.sh"), &bootstrap);
    install_script(&checkout.join("scripts/larch.sh"), LARCH_STUB);
}

/// An operator's checkout whose local `main` is one commit behind the release.
struct Fixture {
    _root: TempDir,
    root: PathBuf,
    checkout: PathBuf,
    worktree: PathBuf,
    release_sha: String,
}

impl Fixture {
    fn new() -> Self {
        let temporary = TempDir::new().expect("temporary directory");
        let root = temporary.path().canonicalize().expect("canonical root");
        let checkout = root.join("checkout");
        let hooks = root.join("hooks");
        fs::create_dir(&hooks).expect("hooks");
        let prepared = Prepared::get();
        prepared.write(&root);
        install_scripts(&checkout);
        write_program(&hooks.join("pre-commit"), COMMIT_HOOK);
        let stale = "#!/bin/sh\necho stale\n";
        write(&checkout.join("target/release/larch"), stale, 0o755);
        fs::create_dir(root.join("bin")).expect("bin");
        write_program(&root.join("bin/cargo"), CARGO_STUB);
        install_script(&root.join("driver"), DRIVER_STUB);
        write(&root.join("notes/notes.redacted.md"), "notes\n", 0o644);
        write(&root.join("notes/prs.tsv"), "1\tone\n", 0o644);
        Self {
            worktree: root.join(format!("cache/larch/release-worktree/v{NEW}")),
            _root: temporary,
            root,
            checkout,
            release_sha: prepared.release_sha.clone(),
        }
    }

    fn run(&self, script: &str, driver_source: &str) -> Output {
        self.run_with(script, driver_source, &[])
    }

    fn run_with(&self, script: &str, driver_source: &str, extra: &[(&str, &str)]) -> Output {
        let path = env::join_paths(
            std::iter::once(self.root.join("bin"))
                .chain(env::split_paths(&env::var_os("PATH").expect("PATH"))),
        )
        .expect("PATH");
        Command::new("bash")
            .args(["-c", script])
            .current_dir(&self.checkout)
            .env("PATH", path)
            .env("CALLS", self.root.join("calls"))
            .env("NEW_VERSION", NEW)
            .env("REPO", "zhupanator/larch")
            .env("PR_NUMBER", "7")
            .env("RELEASE_SHA", &self.release_sha)
            .env("DRIVER_SOURCE", driver_source)
            .env("CHECKOUT_ROOT", &self.checkout)
            .env("BUILT_LARCH", env!("CARGO_BIN_EXE_larch"))
            .env("DRIVER_STUB", self.root.join("driver"))
            .env("CARGO_TARGET_DIR", self.root.join("elsewhere"))
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env("REAL_PATH", env::var_os("PATH").expect("PATH"))
            .env("BASELINE_TAG", "v1.0.0")
            .env("CI_ACTION", "merge")
            .env("ADDED", "0")
            .env("FAILING", "none")
            .env("BROKEN", "none")
            .env("CURRENT_VERSION", OLD)
            .env("INSTALLED_ROOT", "/installed/larch")
            .env("UPGRADE_SAYS", "")
            .env("UPGRADE_RC", "0")
            .envs(extra.iter().copied())
            .env("NOTES_DIR", self.root.join("notes"))
            .env("PR_LIST_FILE", self.root.join("notes/prs.tsv"))
            .output()
            .expect("bash runs")
    }

    /// Run one fence in its own shell, as the skill does.
    fn succeed(&self, marker: &str) -> String {
        let output = self.run(&fence(marker), &self.release_sha);
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn driver(&self) -> PathBuf {
        self.checkout.join("target/release/larch")
    }

    /// The recorded commands since the last call.
    fn calls(&self) -> Vec<String> {
        let path = self.root.join("calls");
        let calls = fs::read_to_string(&path).unwrap_or_default();
        let _absent = fs::remove_file(path);
        calls.lines().map(str::to_owned).collect()
    }

    /// Drop the build of the driver that only moved the checkout.
    fn forget_first_build(&self) {
        let calls = self.calls();
        assert!(calls[0].starts_with("cargo build "), "{calls:?}");
        let mut rest = calls[1..].join("\n");
        if !rest.is_empty() {
            rest.push('\n');
        }
        fs::write(self.root.join("calls"), rest).expect("calls");
    }

    fn head(&self) -> String {
        git(&self.checkout, &["rev-parse", "HEAD"])
    }

    /// The one build command, which leaves only larch's crates unoptimized.
    fn assert_built_at(&self, call: &str, commit: &str) {
        let unoptimized: Vec<String> = driver_crates()
            .iter()
            .map(|name| format!("--config profile.release.package.{name}.opt-level=0"))
            .collect();
        let unoptimized = unoptimized.join(" ");
        let expected = format!(
            "cargo build --quiet --locked --release --package larch-cli --target-dir {}/target {unoptimized} head={commit}",
            self.checkout.display()
        );
        assert_eq!(call, expected);
    }

    /// The recovery record of the candidate, by file suffix.
    fn record(&self, suffix: &str) -> PathBuf {
        self.root
            .join(format!("cache/larch/release-notes/v{NEW}{suffix}"))
    }

    /// Build the driver and commit the candidate. Returns that commit.
    fn cut(&self) -> String {
        self.succeed(DRIVER);
        self.forget_first_build();
        self.succeed(CUT);
        git(&self.worktree, &["rev-parse", "HEAD"])
    }

    /// Put the release commit on `origin/main`, as the merged PR does.
    fn merge(&self, commit: &str) {
        let target = format!("{commit}:refs/heads/main");
        git(&self.checkout, &["push", "-q", "origin", &target]);
    }
}

#[test]
fn the_release_branch_is_cut_beside_a_checkout_that_keeps_its_driver() {
    let release = Fixture::new();
    let commit = release.cut();

    assert_eq!(release.head(), release.release_sha);
    assert_eq!(version(&release.checkout), OLD);
    assert_eq!(version(&release.worktree), NEW);
    assert_eq!(
        git(&release.worktree, &["rev-parse", "HEAD^"]),
        release.release_sha
    );
    assert_eq!(git(&release.worktree, &["status", "--porcelain"]), "");
    assert_eq!(
        git(&release.worktree, &["diff", "--name-only", "HEAD^"]),
        ".claude-plugin/plugin.json\nCargo.lock\nCargo.toml"
    );
    // The one build is at the release's source, before the driver runs.
    let calls = release.calls();
    assert_eq!(calls.len(), 3, "{calls:?}");
    release.assert_built_at(&calls[0], &release.release_sha);
    assert!(calls[1].starts_with("larch release ensure-policy "));
    assert!(calls[2].contains(&format!("release prebuild --commit {commit} ")));

    // Opening the PR can be repeated without another early build.
    let worktree = format!("in={}", release.worktree.display());
    release.succeed(OPEN_PR);
    let calls = release.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].starts_with("larch pr create ") && calls[0].ends_with(&worktree));

    release.succeed(MERGE);
    let calls = release.calls();
    assert!(calls[0].starts_with("larch ci wait "), "{calls:?}");
    assert!(calls[1].starts_with("larch merge pr ") && calls[1].ends_with(&worktree));
}

#[test]
fn an_earlier_candidate_and_its_record_are_left_alone() {
    let release = Fixture::new();
    let candidate = release.cut();
    let record = format!("BASELINE_TAG=v1.0.0\nRELEASE_SHA={}\n", release.release_sha);
    let read = |suffix| fs::read_to_string(release.record(suffix)).expect("record");
    assert_eq!(read(".env"), record);
    assert_eq!(read("-prs.tsv"), "1\tone\n");
    assert_eq!(read("-notes.redacted.md"), "notes\n");

    // A second attempt at the same version, after `main` moved.
    write(&release.root.join("notes/prs.tsv"), "2\ttwo\n", 0o644);
    let output = release.run_with(&fence(CUT), "", &[("RELEASE_SHA", &candidate)]);

    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("CANDIDATE_"), "{stdout}");
    assert_eq!(read(".env"), record);
    assert_eq!(read("-prs.tsv"), "1\tone\n");
    let branch = format!("release/v{NEW}");
    assert_eq!(git(&release.checkout, &["rev-parse", &branch]), candidate);
}

#[test]
fn a_candidate_without_its_baseline_or_source_is_not_begun() {
    let release = Fixture::new();
    release.succeed(DRIVER);
    release.calls();
    for (missing, reason) in [
        ("BASELINE_TAG", "the baseline tag is empty"),
        ("RELEASE_SHA", "the release SHA is empty"),
    ] {
        let output = release.run_with(&fence(CUT), "", &[(missing, "")]);
        assert!(!output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains(reason));
    }
    assert_eq!(release.calls(), Vec::<String>::new());
    assert!(!release.worktree.exists());
    assert!(!release.record(".env").parent().expect("parent").exists());
    let branch = format!("release/v{NEW}");
    assert_eq!(git(&release.checkout, &["branch", "--list", &branch]), "");
}

/// A record without its `.env` file is incomplete, so an abandoned candidate's
/// record cannot pass for that of the next one.
#[test]
fn a_failed_copy_leaves_no_complete_record_of_an_abandoned_candidate() {
    let release = Fixture::new();
    release.cut();
    let worktree = release.worktree.to_str().expect("path");
    let remove = ["worktree", "remove", "--force", worktree];
    git(&release.checkout, &remove);
    let branch = format!("release/v{NEW}");
    git(&release.checkout, &["branch", "-q", "-D", &branch]);
    let list = release.record("-prs.tsv");
    fs::remove_file(&list).expect("remove");
    fs::create_dir_all(list.join("in-the-way")).expect("directory");

    let output = release.run(&fence(CUT), "");

    assert!(!output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.ends_with("CANDIDATE_BRANCH_CREATED=true\n"),
        "{stdout}"
    );
    assert!(!release.record(".env").exists());
}

#[test]
fn a_failed_ci_wait_does_not_reach_the_merge() {
    let release = Fixture::new();
    release.cut();
    for extra in [("FAILING", "ci wait"), ("CI_ACTION", "bail")] {
        let _earlier = release.calls();
        let output = release.run_with(&fence(MERGE), "", &[extra]);
        assert!(!output.status.success());
        let calls = release.calls();
        assert!(
            !calls.iter().any(|call| call.contains("merge pr")),
            "{calls:?}"
        );
    }
}

#[test]
fn a_failed_stage_does_not_reach_the_asset_job() {
    let release = Fixture::new();
    release.succeed(DRIVER);
    let _build = release.calls();
    for failing in ["release stage", "release reconcile-notes"] {
        let output = release.run_with(&fence(STAGE), "", &[("FAILING", failing)]);
        assert!(!output.status.success(), "{failing}: {output:?}");
        let output = release.run(&fence(ASSETS), "");
        assert!(!output.status.success(), "{failing}: {output:?}");
        assert_eq!(release.calls(), Vec::<String>::new());
    }

    release.succeed(STAGE);
    release.succeed(ASSETS);
    let calls = release.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let tagged = format!("--source-commit {} ", release.head());
    assert!(calls[0].contains("release build-assets ") && calls[0].contains(&tagged));
}

#[test]
fn an_empty_baseline_stages_nothing_and_leaves_no_earlier_stage() {
    let release = Fixture::new();
    release.succeed(DRIVER);
    let tags = || git(&release.checkout, &["tag", "--list"]);
    let refused = || {
        let output = release.run_with(&fence(STAGE), "", &[("BASELINE_TAG", "")]);
        assert!(!output.status.success(), "{output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("the baseline tag is empty"), "{stderr}");
        let output = release.run(&fence(ASSETS), "");
        assert!(!output.status.success(), "{output:?}");
    };
    refused();
    assert_eq!(tags(), "");

    release.succeed(STAGE);
    assert_eq!(tags(), format!("v{NEW}"));
    refused();
}

/// The recorded notes and PR list always cover the same PRs. Otherwise a resumed
/// release would drop the ones that merged during the run.
#[test]
fn recorded_notes_and_pr_list_change_together() {
    let release = Fixture::new();
    release.cut();
    let read = |suffix| fs::read_to_string(release.record(suffix)).expect("record");
    let added = [("ADDED", "1")];
    let reconciled = "1\tone\n2\ttwo\n";
    write(
        &release.root.join("notes/reconciled.tsv"),
        reconciled,
        0o644,
    );

    let output = release.run_with(&fence(STAGE), "", &added);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(read("-notes.redacted.md"), "notes\n");
    assert_eq!(read("-prs.tsv"), "1\tone\n");

    write(&release.root.join("notes/notes.md"), "notes\ntwo\n", 0o644);
    // A list that can't be read any more.
    let list = release.root.join("notes/reconciled.tsv");
    fs::remove_file(&list).expect("remove");
    let _earlier = release.calls();
    let output = release.run(&fence(ASSETS), "");
    assert!(!output.status.success(), "{output:?}");
    assert_eq!(release.calls(), Vec::<String>::new());
    assert_eq!(read("-notes.redacted.md"), "notes\n");
    assert_eq!(read("-prs.tsv"), "1\tone\n");
    write(&list, reconciled, 0o644);

    release.succeed(ASSETS);
    assert_eq!(read("-notes.redacted.md"), "notes\ntwo\n");
    assert_eq!(read("-prs.tsv"), reconciled);
}

#[test]
fn the_driver_is_never_built_from_uncommitted_or_unmerged_source() {
    let release = Fixture::new();
    let head = release.head();
    let refuse = |source: &str, reason: &str| {
        let output = release.run(&fence(DRIVER), source);
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(reason), "{stderr}");
        // Only the driver that refused was built, and it is gone.
        assert_eq!(release.calls().len(), 1);
        assert!(!release.driver().exists());
    };

    write(&release.checkout.join("stray.rs"), "\n", 0o644);
    refuse(&release.release_sha, "uncommitted changes");
    fs::remove_file(release.checkout.join("stray.rs")).expect("remove");

    git(
        &release.checkout,
        &[
            "commit",
            "-q",
            "--no-verify",
            "--allow-empty",
            "-m",
            "local",
        ],
    );
    refuse(&release.head(), "not a commit of origin/main");
    git(&release.checkout, &["reset", "-q", "--hard", &head]);

    // `git status` shows neither an ignored source file nor a hidden change.
    let ignored = release.checkout.join("crates/rule.local.rs");
    write(&ignored, "\n", 0o644);
    refuse(&release.release_sha, "uncommitted changes");
    fs::remove_file(ignored).expect("remove");
    for (hide, show) in [
        ("--assume-unchanged", "--no-assume-unchanged"),
        ("--skip-worktree", "--no-skip-worktree"),
    ] {
        git(&release.checkout, &["update-index", hide, "Makefile"]);
        refuse(&release.release_sha, "Git does not check every file");
        git(&release.checkout, &["update-index", show, "Makefile"]);
    }

    // A hook of the checkout can add source too.
    let hook = release.root.join("hooks/post-checkout");
    write_program(&hook, "#!/bin/sh\ntouch generated.rs\n");
    refuse(&release.release_sha, "uncommitted changes");
    fs::remove_file(hook).expect("remove");
    fs::remove_file(release.checkout.join("generated.rs")).expect("remove");

    // A checkout that fails moves nothing, so nothing is built.
    write_program(
        &release.root.join("bin/git"),
        "#!/usr/bin/env bash\ncase \" $* \" in *\" checkout \"*) exit 1 ;; esac\nPATH=\"$REAL_PATH\" exec git \"$@\"\n",
    );
    refuse(&release.release_sha, "");
}

#[test]
fn a_failed_build_leaves_no_driver_to_run() {
    let release = Fixture::new();
    write_program(
        &release.root.join("bin/cargo"),
        "#!/usr/bin/env bash\nexit 1\n",
    );

    let output = release.run(&fence(DRIVER), &release.release_sha);

    assert!(!output.status.success());
    assert!(!release.driver().exists());
}

#[test]
fn a_resumed_release_rebuilds_the_driver_at_the_chosen_source() {
    let release = Fixture::new();
    let merged = release.cut();
    release.merge(&merged);
    git(&release.checkout, &["checkout", "-q", "main"]);
    let _cut = release.calls();

    for (source, expected) in [(&release.release_sha, OLD), (&merged, NEW)] {
        // A new file: the driver is a link to a shared one.
        let _absent = fs::remove_file(release.driver());
        write(&release.driver(), "replaced\n", 0o755);
        let output = release.run(&fence(DRIVER), source);
        assert!(output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stdout).contains(&format!("DRIVER_READY={source}"))
        );
        let calls = release.calls();
        assert_eq!(calls.len(), 2, "{calls:?}");
        release.assert_built_at(&calls[1], source);
        assert_eq!(release.head(), *source);
        assert_eq!(version(&release.checkout), expected);
        assert_ne!(fs::read(release.driver()).expect("driver"), b"replaced\n");
    }
}

/// Where a bug of the driver stops a release (#9914, acceptance 12): the
/// command that fails, the fences that ended before it, the one it stops, those
/// the skill repeats after the repair, and what the forge holds at the stop.
struct Stop {
    broken: &'static str,
    done: &'static [&'static str],
    stopped: &'static str,
    repeated: &'static [&'static str],
    left: &'static [&'static str],
}

/// The job a fence starts, and what its output must say beside `BGJOB_RC=0`.
fn job(marker: &str) -> Option<(&'static str, &'static [&'static str])> {
    match marker {
        ASSETS => Some(("release-assets", &[])),
        VALIDATE => Some(("release-validate-draft", &["DRAFT_ASSETS_VALID=true"])),
        FINISH => Some((
            "release-finish",
            &["IMMUTABLE_RELEASE_VALID=true", "LATEST=true"],
        )),
        _ => None,
    }
}

/// Before the candidate merges.
const BEFORE_THE_MERGE: Stop = Stop {
    broken: "ci wait",
    done: &[OPEN_PR],
    stopped: MERGE,
    repeated: &[OPEN_PR, MERGE, STAGE, ASSETS, VALIDATE, FINISH],
    left: &[],
};
/// After the merge, before the tag.
const BEFORE_THE_TAG: Stop = Stop {
    broken: "release stage",
    done: &[OPEN_PR, MERGE],
    stopped: STAGE,
    repeated: &[STAGE, ASSETS, VALIDATE, FINISH],
    left: &[],
};
/// With a draft.
const WITH_A_DRAFT: Stop = Stop {
    broken: "release validate-draft",
    done: &[OPEN_PR, MERGE, STAGE, ASSETS],
    stopped: VALIDATE,
    repeated: &[STAGE, ASSETS, VALIDATE, FINISH],
    left: &["created"],
};
/// After the publication, before `stable` moved.
const BEFORE_THE_PIN: Stop = Stop {
    broken: "release finish",
    done: &[OPEN_PR, MERGE, STAGE, ASSETS, VALIDATE],
    stopped: FINISH,
    repeated: &[FINISH],
    left: &["created", "published"],
};

impl Fixture {
    /// Run the fence with `marker`, and the wait for the job it starts, while
    /// the driver has the bug `broken`. A merge fence that ends puts the
    /// candidate on `origin/main`.
    fn step(&self, marker: &str, broken: &str) -> bool {
        let output = self.run_with(&fence(marker), "", &[("BROKEN", broken)]);
        if output.status.success() && marker == MERGE {
            self.on_main(|other| {
                let checkout = self.checkout.to_str().expect("path");
                let branch = format!("release/v{NEW}");
                git(other, &["fetch", "-q", checkout, &branch]);
                git(other, &["merge", "-q", "--no-edit", "FETCH_HEAD"]);
            });
        }
        let Some((name, wanted)) = job(marker).filter(|_| output.status.success()) else {
            return output.status.success();
        };
        let started = format!("BGJOB_STATUS=STARTED STEP={name} ");
        assert!(String::from_utf8_lossy(&output.stdout).contains(&started));
        let wait = self.succeed(&format!("bgjob wait \\\n  --step {name} "));
        assert!(wait.starts_with("BGJOB_STATUS=DONE\n"), "{wait}");
        let read = |suffix| {
            let path = self.root.join(format!("notes/bgjob/{name}.{suffix}"));
            fs::read_to_string(path).expect("job file")
        };
        let said = read("stdout.log");
        read("result.env") == "BGJOB_RC=0\n"
            && wanted.iter().all(|want| said.lines().any(|line| line == *want))
    }

    /// The release's history on the fake forge.
    fn events(&self) -> Vec<String> {
        let events = fs::read_to_string(self.root.join("forge/events"));
        events.unwrap_or_default().lines().map(str::to_owned).collect()
    }

    /// The commit that `origin`'s `stable` names.
    fn pin(&self) -> String {
        git(&self.root.join("origin.git"), &["rev-parse", "stable"])
    }

    /// Change `origin/main` from a clone of its own. Returns its new commit.
    fn on_main(&self, change: impl Fn(&Path)) -> String {
        let other = self.root.join("other");
        if other.exists() {
            git(&other, &["pull", "-q", "--ff-only"]);
        } else {
            let mut clone = vec!["clone", "-q"];
            for setting in [
                "user.email=ci@example.test",
                "user.name=Larch CI",
                "commit.gpgsign=false",
            ] {
                clone.extend(["-c", setting]);
            }
            clone.extend(["origin.git", "other"]);
            git(&self.root, &clone);
        }
        change(&other);
        git(&other, &["push", "-q", "origin", "main"]);
        git(&other, &["rev-parse", "HEAD"])
    }

    /// Every larch command so far, each after the commit of its driver.
    fn drivers(&self) -> Vec<(String, String)> {
        fs::read_to_string(self.root.join("calls.drivers"))
            .expect("drivers")
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(built, command)| (built.to_owned(), command.to_owned()))
            .collect()
    }
}

/// The values that `flag` was given in `commands`.
fn values<'a>(commands: &'a [(String, String)], flag: &str) -> Vec<&'a str> {
    commands
        .iter()
        .filter_map(|(_, command)| {
            let mut words = command.split(' ').skip_while(|word| *word != flag);
            words.nth(1)
        })
        .collect()
}

/// A driver whose bug stopped a release at `stop` is repaired, and finishes the
/// same release.
fn assert_repaired_driver_finishes(stop: &Stop) {
    let broken = stop.broken;
    let release = Fixture::new();
    let earlier = release.head();
    git(
        &release.checkout,
        &["push", "-q", "origin", "HEAD:refs/heads/stable"],
    );
    release.cut();
    for marker in stop.done {
        assert!(release.step(marker, broken), "{broken}: {marker}");
    }
    assert!(!release.step(stop.stopped, broken), "{broken}");
    let before = release.drivers().len();
    let _earlier = release.calls();
    let tag = ["tag", "--list", "--format=%(objectname)"];
    let tagged = git(&release.checkout, &tag);
    let history = |events: &[&str], commit: &str| -> Vec<String> {
        events.iter().map(|event| format!("{event} {commit}")).collect()
    };
    assert_eq!(release.events(), history(stop.left, &tagged), "{broken}");
    assert_eq!(release.pin(), earlier, "{broken}");

    let fix = release.on_main(|other| {
        write(&other.join("fixed.txt"), "the fix\n", 0o644);
        git(other, &["add", "."]);
        git(other, &["commit", "-qm", "fix the driver"]);
    });
    let output = release.run(&fence(DRIVER), &fix);
    assert!(output.status.success(), "{broken}: {output:?}");
    release.assert_built_at(&release.calls()[1], &fix);
    // The bug is still in every driver but the one built from the fix.
    for marker in stop.repeated {
        assert!(release.step(marker, broken), "{broken}: {marker}");
    }

    let commands = release.drivers();
    assert!(commands.len() > before);
    // The driver that moves the checkout is the old one, and it runs nothing else.
    let moves = |command: &str| command.starts_with("release driver-source ");
    for (built, command) in commands[before..].iter().filter(|(_, command)| !moves(command)) {
        assert_eq!(*built, fix, "{broken}: {command}");
    }
    assert!(values(&commands, "--version").iter().all(|given| *given == NEW));
    assert!(values(&commands, "--pr").iter().all(|given| *given == "7"));
    let count = |start: &str| {
        let found = commands.iter().filter(|(_, command)| command.starts_with(start));
        found.count()
    };
    // One candidate, cut once.
    assert_eq!(count("release set-version"), 1, "{broken}");
    assert_eq!(count("release prebuild"), 1, "{broken}");
    let branches = ["for-each-ref", "--format=%(refname:short)", "refs/heads/release"];
    assert_eq!(git(&release.checkout, &branches), format!("release/v{NEW}"));
    // `/release` alone merges it, once and without the admin bypass.
    let merges: Vec<_> = commands
        .iter()
        .filter(|(_, command)| command.starts_with("merge pr"))
        .collect();
    assert_eq!(merges.len(), 1, "{broken}: {merges:?}");
    assert!(merges[0].1.ends_with(" --no-admin-fallback"), "{merges:?}");
    let admin = |(_, command): &(String, String)| command.contains("--admin ");
    assert!(!commands.iter().any(admin), "{broken}");
    // A tag that was there is the one published.
    let published = git(&release.checkout, &tag);
    assert!(tagged.is_empty() || tagged == published, "{broken}");
    // It was created and published once, and then `stable` moved to it.
    let once = history(&["created", "published"], &published);
    assert_eq!(release.events(), once, "{broken}");
    assert_eq!(release.pin(), published, "{broken}");
}

#[test]
fn a_repaired_driver_finishes_the_same_release_after_a_stop_before_the_merge() {
    assert_repaired_driver_finishes(&BEFORE_THE_MERGE);
}

#[test]
fn a_repaired_driver_finishes_the_same_release_after_a_stop_before_the_tag() {
    assert_repaired_driver_finishes(&BEFORE_THE_TAG);
}

#[test]
fn a_repaired_driver_finishes_the_same_release_after_a_stop_with_a_draft() {
    assert_repaired_driver_finishes(&WITH_A_DRAFT);
}

#[test]
fn a_repaired_driver_finishes_the_same_release_after_a_stop_before_the_pin() {
    assert_repaired_driver_finishes(&BEFORE_THE_PIN);
}

/// What the skill tells a session that goes on with a stopped release. The
/// tests above follow it, and `run_lifecycle.rs` tries the two run records.
#[test]
fn a_resumed_release_is_told_to_keep_its_source_and_its_lifecycle() {
    let skill = fs::read_to_string(workspace().join(".claude/skills/release/SKILL.md"))
        .expect("release skill");
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let (_, rest) = skill.split_once("\n## Driver source\n").expect("section");
    let (source, steps) = rest.split_once("\n## ").expect("next section");
    let (source, steps) = (words(source), words(steps));
    for rule in [
        "If the driver itself is at fault, merge the fix and use that `main` commit instead.",
        "A session that resumes a run which has not ended keeps that run's lifecycle: after `DRIVER_READY` it goes on with the kept `CONTEXT_FILE`, its `RUN_ID`, and its repository root, and starts no other.",
        "only when that run has ended or its context file is lost.",
    ] {
        assert!(source.contains(rule), "{rule}");
    }
    assert_eq!(source.matches("start command").count(), 1);
    for rule in [
        "Then repeat the stage fence and all that follows it",
        "Run the `## Driver source` fence, then only the two Step 6 fences above",
    ] {
        assert!(steps.contains(rule), "{rule}");
    }
}

#[test]
fn approval_is_skipped_only_when_the_arguments_say_so() {
    let release = Fixture::new();
    for (arguments, skip) in [
        ("", "false"),
        ("--bump minor", "false"),
        ("--dry-run", "false"),
        ("--skip-approve", "true"),
        ("--bump minor -s", "true"),
    ] {
        let extra = [("ARGUMENTS", arguments), ("FAILING", "run-log lifecycle-start")];
        let output = release.run_with(&fence(START), "", &extra);
        let said = String::from_utf8_lossy(&output.stdout);
        let wanted = format!("SKIP_APPROVE={skip}\n");
        assert!(said.ends_with(&wanted), "{arguments}: {output:?}");
        // A lifecycle that did not start fails the step.
        assert!(!output.status.success(), "{arguments}: {output:?}");
    }
    let started = |release: &Fixture| {
        let drivers = release.drivers();
        drivers.iter().filter(|(_, command)| command.starts_with("run-log")).count()
    };
    let before = started(&release);
    for refused in [
        "--bump minor --lifecycle-parent-context /tmp/context",
        "--approve",
        "--fast",
        "--bump=",
        "--bump huge",
        "--repo=",
        "--bump minor --bump minor",
        "--repo a/b --repo=c/d",
    ] {
        let output = release.run_with(&fence(START), "", &[("ARGUMENTS", refused)]);
        assert!(!output.status.success(), "{refused}: {output:?}");
        assert_eq!(started(&release), before, "{refused}");
    }
}

#[test]
fn a_release_started_by_a_skill_is_a_run_of_its_own_below_it() {
    let release = Fixture::new();
    let origin = "https://github.com/zhupanator/larch.git";
    git(&release.checkout, &["remote", "set-url", "origin", origin]);
    let (home, state) = (release.root.join("home"), release.root.join("state"));
    let path = |path: &Path| path.to_str().expect("path").to_owned();
    let (home, state, driver) = (path(&home), path(&state), path(&release.driver()));
    let run = |script: &str, context: &str| {
        let output = release.run_with(
            script,
            "",
            &[
                ("HOME", &home),
                ("XDG_STATE_HOME", &state),
                ("LARCH_LOGS_URI", ""),
                ("LARCH_STORAGE_BASE_URI", ""),
                ("WORKTREE_LARCH", &driver),
                ("CLAUDE_PROJECT_DIR", release.checkout.to_str().expect("path")),
                ("LIFECYCLE_PARENT_CONTEXT", context),
            ],
        );
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let value = |said: &str, key: &str| {
        let key = format!("{key}=");
        let found = said.lines().find_map(|line| line.strip_prefix(&key));
        found.unwrap_or_else(|| panic!("no {key} in {said}")).to_owned()
    };
    let manifest = |said: &str| {
        let path = Path::new(&value(said, "RUN_DIR")).join("manifest.json");
        fs::read_to_string(path).expect("manifest")
    };

    let parent = run(
        "\"$BUILT_LARCH\" run-log lifecycle-start --repo-root \"$PWD\" --skill run-and-debug",
        "",
    );
    let parent_id = value(&parent, "RUN_ID");
    let child = run(&fence(START), &value(&parent, "CONTEXT_FILE"));
    assert_ne!(value(&child, "RUN_ID"), parent_id);
    assert!(manifest(&child).contains(&parent_id));
    // The build comes before the lifecycle, which the built driver starts.
    release.assert_built_at(&release.calls()[0], &release.head());
    assert_eq!(release.drivers().len(), 2);

    // Typed by the operator, it has no parent.
    let typed = run(&fence(START), "");
    assert!(!manifest(&typed).contains(&parent_id));
}

#[test]
fn the_restart_state_is_printed_for_a_later_shell() {
    let release = Fixture::new();
    release.succeed(DRIVER);
    let none = "MARKETPLACE_RECONCILED=false\nNEW_VERSION_INSTALLED=false\nRESTART_REQUIRED=false\n";
    assert_eq!(release.succeed(RESTART_STATE), none);
    let state = "MARKETPLACE_RECONCILED=false\nNEW_VERSION_INSTALLED=true\nRESTART_REQUIRED=true\n";
    write(&release.root.join("notes/release-step7.env"), state, 0o644);

    assert_eq!(release.succeed(RESTART_STATE), state);
    // A new session has the directory, and may have no PR list.
    fs::remove_file(release.root.join("notes/prs.tsv")).expect("PR list");
    assert_eq!(release.succeed(RESTART_STATE), state);
    for (kept, reason) in [
        (state.replace("NEW_VERSION_INSTALLED=true", "NEW_VERSION_INSTALLED="), "is empty"),
        (state.replace("NEW_VERSION_INSTALLED=true\n", ""), "is missing"),
        (format!("{state}{state}"), "more than once"),
    ] {
        write(&release.root.join("notes/release-step7.env"), &kept, 0o644);
        let output = release.run(&fence(RESTART_STATE), "");
        assert!(!output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains(reason));
    }
}

/// A release that is out goes on when the local install can't be refreshed, and
/// what the upgrade said it changed is kept even when it then failed.
#[test]
fn the_local_install_is_refreshed_or_warned_about_and_its_state_is_kept() {
    let release = Fixture::new();
    release.succeed(DRIVER);
    release.calls();
    let state = release.root.join("notes/release-step7.env");
    let install = |extra: &[(&str, &str)]| {
        let output = release.run_with(&fence(INSTALL), "", extra);
        let said = String::from_utf8_lossy(&output.stdout).into_owned();
        (output.status.success(), said)
    };
    let rows = |installed: bool, root: &str| {
        format!(
            "MARKETPLACE_RECONCILED=false\nNEW_VERSION_INSTALLED={installed}\nRESTART_REQUIRED={installed}\nRESOLVED_ROOT={root}\n"
        )
    };
    let installed = ("UPGRADE_SAYS", "LARCH_NEW_VERSION_INSTALLED=true");
    let root = "/installed/larch";
    let warning = "Warning: working-tree upgrade-larch failed";

    let (done, said) = install(&[installed]);
    assert!(done && !said.contains("Warning"), "{said}");
    assert_eq!(fs::read_to_string(&state).expect("state"), rows(true, root));
    let upgrade = format!("larch upgrade-larch run --plugin-root {root} expected={NEW}");
    assert_eq!(release.calls(), [upgrade]);

    // The upgrade fails after it changed the installed version.
    let (done, said) = install(&[installed, ("UPGRADE_RC", "1")]);
    assert!(done && said.contains(warning), "{said}");
    assert_eq!(fs::read_to_string(&state).expect("state"), rows(true, root));

    let (done, said) = install(&[("FAILING", "upgrade-larch run")]);
    assert!(done && said.contains(warning), "{said}");
    assert_eq!(fs::read_to_string(&state).expect("state"), rows(false, root));

    // No root to upgrade: the lookup failed, or its answer is empty or repeated.
    release.calls();
    for lookup in [
        ("FAILING", "upgrade-larch release-step7-root"),
        ("INSTALLED_ROOT", ""),
        ("INSTALLED_ROOT", "/a\nRESOLVED_ROOT=/b"),
    ] {
        let (done, said) = install(&[lookup, installed]);
        assert!(done && said.contains("no unambiguous installed"), "{said}");
        assert_eq!(fs::read_to_string(&state).expect("state"), rows(false, ""));
    }
    assert_eq!(release.calls(), Vec::<String>::new());

    // A resumed release may have no PR list in its new directory.
    fs::remove_file(release.root.join("notes/prs.tsv")).expect("PR list");
    fs::remove_file(&state).expect("state");
    let (done, said) = install(&[installed]);
    assert!(done && !said.contains("Warning"), "{said}");
    assert_eq!(fs::read_to_string(&state).expect("state"), rows(true, root));
    let kept = release.succeed(RESTART_STATE);
    assert!(kept.contains("RESTART_REQUIRED=true\n"), "{kept}");

    // State that can't be kept fails the step.
    fs::remove_file(&state).expect("state");
    fs::create_dir_all(state.join("in-the-way")).expect("directory");
    assert!(!install(&[installed]).0);
}

#[test]
fn cleanup_removes_the_worktree_and_branch_and_then_needs_no_driver() {
    let release = Fixture::new();
    let merged = release.cut();
    release.merge(&merged);
    write(&release.worktree.join("target/left"), "ignored\n", 0o644);

    let stdout = release.succeed(CLEAN_UP);

    assert!(
        stdout.ends_with(
            "CLEANUP_SUCCESS=true\nCURRENT_BRANCH=main\nBRANCH_DELETED=true\nCLEANUP_RC=0\n"
        ),
        "{stdout}"
    );
    assert!(!release.worktree.exists());
    assert_eq!(
        git(&release.checkout, &["branch", "--list", "release/*"]),
        ""
    );
    assert_eq!(release.head(), merged);
    // This is why the skill finishes its driver commands before the cleanup.
    assert_eq!(version(&release.checkout), NEW);
    let refused = release.run(
        "CLAUDE_PLUGIN_ROOT=\"$PWD\" LARCH_BINARY=\"$PWD/target/release/larch\" scripts/larch.sh kv get --key A",
        "",
    );
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("not an executable for plugin version")
    );
}

#[test]
fn cleanup_handles_a_vanished_worktree_and_keeps_uncommitted_work() {
    let release = Fixture::new();
    let merged = release.cut();
    release.merge(&merged);
    fs::remove_dir_all(&release.worktree).expect("purged temporary directory");
    assert!(release.succeed(CLEAN_UP).contains("BRANCH_DELETED=true"));

    let release = Fixture::new();
    let merged = release.cut();
    release.merge(&merged);
    write(&release.worktree.join("repair.rs"), "work\n", 0o644);
    let output = release.run(&fence(CLEAN_UP), "");
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("was not removed"));
    assert!(String::from_utf8_lossy(&output.stdout).contains("BRANCH_DELETED=false"));
    assert!(release.worktree.join("repair.rs").exists());
}

/// Cargo cannot see a file added to a directory that `automod::dir!` lists. An
/// executable without the new module would then count as fresh.
#[test]
fn cargo_watches_every_module_directory_of_the_driver() {
    let mut watched = 0;
    for member in fs::read_dir(workspace().join("crates")).expect("crates") {
        let member = member.expect("crate").path();
        let Ok(library) = fs::read_to_string(member.join("src/lib.rs")) else {
            continue;
        };
        for rest in library.split("automod::dir!(\"").skip(1) {
            let directory = rest.split('"').next().expect("directory");
            let script = fs::read_to_string(member.join("build.rs")).expect("build script");
            assert!(script.contains(&format!("cargo:rerun-if-changed={directory}\"")));
            watched += 1;
        }
    }
    assert!(watched > 0);
}
