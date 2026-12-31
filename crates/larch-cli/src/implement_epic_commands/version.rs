//! Which larch runs (#9153): the plugin's version, the release identity built
//! into the executable, and larch's stale-plugin rule in Rust.
//!
//! A release executable is built with `LARCH_RELEASE_PROJECTION_COMMIT` (the
//! tagged projection commit the install is fetched from) and
//! `LARCH_RELEASE_SOURCE_COMMIT` (its first parent, the release commit on the
//! main branch) set; any other build has neither, so both read `-`. Only
//! `bin/larch.rs` reads them, and [`set_built`] is given them at the start. Another
//! reader would have to be compiled again for each release (#10227).

use super::bindings::env;
use crate::implement_commit_route_commands::repo_root_of;
use larch_core::implement_epic::version::{self, Stale, UNKNOWN};
use std::path::{Path, PathBuf};

/// The release identity of an executable: its projection and source commits.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Release {
    pub projection: Option<String>,
    pub source: Option<String>,
}

#[cfg(test)]
thread_local! {
    static TEST_RELEASE: std::cell::RefCell<Option<Release>> = const { std::cell::RefCell::new(None) };
}

/// Make this thread's executable report `release`, or its own again with `None`.
#[cfg(test)]
pub fn set_test_release(release: Option<Release>) {
    TEST_RELEASE.with(|slot| *slot.borrow_mut() = release);
}

static BUILT: std::sync::OnceLock<Release> = std::sync::OnceLock::new();

/// Record the commits that the executable was built with, once, at its start.
pub fn set_built(projection: Option<&str>, source: Option<&str>) {
    let release = Release {
        projection: projection.map(str::to_owned),
        source: source.map(str::to_owned),
    };
    assert!(
        BUILT.set(release).is_ok(),
        "the release identity is set twice"
    );
}

impl Release {
    /// The identity this executable was built with.
    #[must_use]
    pub fn built() -> Self {
        #[cfg(test)]
        if let Some(release) = TEST_RELEASE.with(|slot| slot.borrow().clone()) {
            return release;
        }
        BUILT.get().cloned().unwrap_or_default()
    }
}

/// The running larch: its version, projection and source, each `-` when
/// larch can't read it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Identity {
    pub version: String,
    pub projection: String,
    pub source: String,
}

impl Identity {
    /// The larch at the plugin `root` with the executable's `release`.
    #[must_use]
    pub fn read(root: Option<&Path>, release: &Release) -> Self {
        Self {
            version: root.map_or_else(
                || UNKNOWN.to_owned(),
                |root| version::or_unknown(&plugin_version(&plugin_json(root))),
            ),
            projection: version::commit_or_unknown(release.projection.as_deref()),
            source: version::commit_or_unknown(release.source.as_deref()),
        }
    }

    /// The larch this process runs: `CLAUDE_PLUGIN_ROOT`'s plugin and this
    /// executable's release.
    #[must_use]
    pub fn running() -> Self {
        Self::read(
            env("CLAUDE_PLUGIN_ROOT").map(PathBuf::from).as_deref(),
            &Release::built(),
        )
    }

    /// The costs comment's `skill` line.
    #[must_use]
    pub fn line(&self) -> String {
        version::skill_line(&self.version, &self.projection, &self.source)
    }
}

fn plugin_json(root: &Path) -> PathBuf {
    root.join(".claude-plugin/plugin.json")
}

/// The `version` string of a `plugin.json`, or empty when it can't be read.
fn plugin_version(path: &Path) -> String {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|json| json.get("version")?.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// `check-stale-plugin.sh`'s rule for the installed plugin at `root` and the
/// git working tree holding `workdir`.
#[must_use]
pub fn stale_check(root: &Path, workdir: &Path) -> Stale {
    stale_at(root, repo_root_of(workdir).as_deref())
}

/// The rule for the installed plugin at `root` and the working tree at
/// `tree`: a larch dev clone holds `crates/larch-core/Cargo.toml`.
#[must_use]
pub fn stale_at(root: &Path, tree: Option<&Path>) -> Stale {
    let installed = plugin_json(root);
    if !installed.is_file() {
        return Stale::Skip;
    }
    let Some(tree) = tree.filter(|tree| tree.is_dir()) else {
        return Stale::Skip;
    };
    if !tree.join("crates/larch-core/Cargo.toml").is_file() {
        return Stale::NotADevClone;
    }
    let working = plugin_json(tree);
    if !working.is_file() {
        return Stale::Skip;
    }
    version::stale(&plugin_version(&working), &plugin_version(&installed))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROJECTION: &str = "1111111111111111111111111111111111111111";
    const SOURCE: &str = "2222222222222222222222222222222222222222";

    /// A plugin root whose `plugin.json` says `version`.
    fn plugin(dir: &Path, version: &str) {
        std::fs::create_dir_all(dir.join(".claude-plugin")).expect("plugin dir");
        std::fs::write(
            plugin_json(dir),
            format!("{{\n  \"name\": \"larch\",\n  \"version\": \"{version}\"\n}}\n"),
        )
        .expect("plugin.json");
    }

    #[test]
    fn a_release_build_names_both_commits() {
        let root = tempfile::tempdir().expect("root"); // lint-tempfile-dir: ok a disposable plugin root
        plugin(root.path(), "58.1.0");
        let release = Release {
            projection: Some(PROJECTION.to_owned()),
            source: Some(SOURCE.to_owned()),
        };
        assert_eq!(
            Identity::read(Some(root.path()), &release).line(),
            format!("skill 58.1.0 {PROJECTION} {SOURCE}")
        );
    }

    /// Cargo compiles a target again when what it reads this way changes.
    #[test]
    fn only_the_thin_executable_reads_the_release_commits() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let (mut directories, mut readers) = (vec![crates], Vec::new());
        while let Some(directory) = directories.pop() {
            for entry in std::fs::read_dir(directory).expect("directory") {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    directories.push(path);
                } else if path.extension().is_some_and(|it| it == "rs") {
                    let text = std::fs::read_to_string(&path).expect("source");
                    if !text.contains("LARCH_RELEASE_") {
                        continue;
                    }
                    let compact: String = text.split_whitespace().collect();
                    let reads = compact.split(concat!("env!(", "\"LARCH_RELEASE_")).skip(1);
                    let named = reads.filter_map(|read| Some(read.split_once('"')?.0.to_owned()));
                    readers.extend(named.map(|name| (path.clone(), name)));
                }
            }
        }
        let thin = |path: &Path| path.ends_with("larch-cli/src/bin/larch.rs");
        assert!(readers.iter().all(|(path, _)| thin(path)), "{readers:?}");
        let names: Vec<_> = readers.iter().map(|(_, name)| name.as_str()).collect();
        assert_eq!(names, ["PROJECTION_COMMIT", "SOURCE_COMMIT"]);
    }

    #[test]
    fn a_development_build_records_neither_commit() {
        let root = tempfile::tempdir().expect("root"); // lint-tempfile-dir: ok a disposable plugin root
        plugin(root.path(), "58.1.0");
        assert_eq!(
            Identity::read(Some(root.path()), &Release::built()).line(),
            "skill 58.1.0 - -"
        );
    }

    #[test]
    fn a_version_larch_cannot_read_is_unknown() {
        let root = tempfile::tempdir().expect("root"); // lint-tempfile-dir: ok a disposable plugin root
        assert_eq!(
            Identity::read(Some(root.path()), &Release::default()).line(),
            "skill - - -"
        );
        plugin(root.path(), "58.1");
        assert_eq!(
            Identity::read(Some(root.path()), &Release::default()).version,
            "-"
        );
        assert_eq!(Identity::read(None, &Release::default()).version, "-");
        let bad = Release {
            projection: Some("main".to_owned()),
            source: Some("A".repeat(40)),
        };
        assert_eq!(Identity::read(None, &bad).line(), "skill - - -");
    }

    #[test]
    fn the_stale_rule_runs_on_a_fixture_checkout() {
        let installed = tempfile::tempdir().expect("installed"); // lint-tempfile-dir: ok a disposable plugin root
        let tree = tempfile::tempdir().expect("tree"); // lint-tempfile-dir: ok a disposable checkout
        plugin(installed.path(), "58.1.0");
        plugin(tree.path(), "58.2.0");
        assert_eq!(
            stale_at(installed.path(), Some(tree.path())),
            Stale::NotADevClone
        );
        std::fs::create_dir_all(tree.path().join("crates/larch-core")).expect("crate");
        std::fs::write(tree.path().join("crates/larch-core/Cargo.toml"), "x\n").expect("marker");
        assert_eq!(
            stale_at(installed.path(), Some(tree.path())),
            Stale::WorkingTreeAhead("58.2.0".to_owned(), "58.1.0".to_owned())
        );
        plugin(tree.path(), "58.1.0");
        assert_eq!(
            stale_at(installed.path(), Some(tree.path())),
            Stale::VersionsMatch
        );
        plugin(tree.path(), "58.0.0");
        assert_eq!(
            stale_at(installed.path(), Some(tree.path())),
            Stale::InstalledAhead
        );
        assert_eq!(stale_at(installed.path(), None), Stale::Skip);
        std::fs::remove_file(plugin_json(tree.path())).expect("remove");
        assert_eq!(stale_at(installed.path(), Some(tree.path())), Stale::Skip);
        assert_eq!(stale_at(tree.path(), Some(installed.path())), Stale::Skip);
    }

    #[test]
    fn a_directory_outside_git_is_skipped() {
        let installed = tempfile::tempdir().expect("installed"); // lint-tempfile-dir: ok a disposable plugin root
        plugin(installed.path(), "58.1.0");
        let outside = tempfile::tempdir().expect("outside"); // lint-tempfile-dir: ok a disposable directory
        if repo_root_of(outside.path()).is_none() {
            assert_eq!(stale_check(installed.path(), outside.path()), Stale::Skip);
        }
    }
}
