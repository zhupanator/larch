//! What a check looks at (#10467): the tree of a commit without any change, and
//! a digest of the tools and settings that it runs with.

use super::CALLER_ENVIRONMENT;
use larch_adapters::GixRepository;
use larch_core::{
    ChildEnvironment, RepositoryRead as _, Revision, StatusOptions, checked_run::Subject,
};
use sha2::{Digest as _, Sha256};
use std::{
    env,
    ffi::OsString,
    fs,
    os::unix::{ffi::OsStrExt as _, fs::MetadataExt as _},
    path::{Path, PathBuf},
};

/// What else of the environment can change what a check does. The rest of what a
/// child gets names a session or a terminal.
const SETTINGS: [ChildEnvironment; 5] = [
    ChildEnvironment::Path,
    ChildEnvironment::Home,
    ChildEnvironment::Lang,
    ChildEnvironment::LcAll,
    ChildEnvironment::LcCtype,
];

/// The subject of a check in `directory` of the checkout, or `None` when the
/// checkout holds a change, an untracked file, or can't be read. Then no result
/// counts for a tree.
pub(super) fn subject(repository: &GixRepository, directory: &Path) -> Option<Subject> {
    let status = repository
        .known_local_status(&StatusOptions::default())
        .ok()??;
    if status.is_dirty() {
        return None;
    }
    Some(Subject {
        tree: tree_of(repository, "HEAD")?,
        directory: directory.to_str()?.to_owned(),
        tools: tools(),
    })
}

/// The tree of the commit that `revision` names.
pub(super) fn tree_of(repository: &GixRepository, revision: &str) -> Option<String> {
    let revision = Revision::new(format!("{revision}^{{tree}}"));
    let tree = repository.resolve_revision(&revision).ok()?;
    Some(tree.to_hex())
}

/// A digest of the executables on `PATH`, the Rust toolchains, the settings that
/// the tools read from the home directory, and the environment of a check. It
/// goes by size and time of change, so an update of any tool makes another one.
pub(super) fn tools() -> String {
    let mut digest = Sha256::new();
    digest.update(env!("CARGO_PKG_VERSION"));
    let target = ChildEnvironment::CargoTargetDir;
    for key in SETTINGS.iter().chain(&CALLER_ENVIRONMENT) {
        // Where the build output goes changes no result.
        if *key != target {
            add(&mut digest, key.name().as_bytes());
            add(
                &mut digest,
                env::var_os(key.name()).unwrap_or_default().as_bytes(),
            );
        }
    }
    let path = env::var_os("PATH").unwrap_or_default();
    for directory in env::split_paths(&path) {
        add_directory(&mut digest, &directory);
    }
    let home = env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let place =
        |name: &str, usual: &str| env::var_os(name).map_or_else(|| home.join(usual), PathBuf::from);
    let rustup = place("RUSTUP_HOME", ".rustup");
    add_directory(&mut digest, &rustup.join("toolchains"));
    add_directory(&mut digest, &rustup.join("update-hashes"));
    let cargo = place("CARGO_HOME", ".cargo");
    for file in [
        rustup.join("settings.toml"),
        cargo.join("config.toml"),
        cargo.join("config"),
        home.join(".gitconfig"),
        place("XDG_CONFIG_HOME", ".config").join("git/config"),
    ] {
        add_file(&mut digest, &file);
    }
    digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn add(digest: &mut Sha256, bytes: &[u8]) {
    digest.update((bytes.len() as u64).to_le_bytes());
    digest.update(bytes);
}

fn add_directory(digest: &mut Sha256, directory: &Path) {
    let mut names: Vec<OsString> = fs::read_dir(directory)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name())
        .collect();
    names.sort_unstable();
    for name in names {
        add_file(digest, &directory.join(name));
    }
}

/// The file that `path` leads to, by its size and its last change.
fn add_file(digest: &mut Sha256, path: &Path) {
    add(digest, path.as_os_str().as_bytes());
    if let Ok(data) = fs::metadata(path) {
        // A directory's own time also changes with files that no tool reads.
        if data.is_file()
            || path
                .parent()
                .is_some_and(|parent| parent.ends_with("toolchains"))
        {
            for number in [data.ino(), data.size()] {
                digest.update(number.to_le_bytes());
            }
            for number in [data.mtime(), data.mtime_nsec()] {
                digest.update(number.to_le_bytes());
            }
        }
    }
}
