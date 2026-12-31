//! What a check looks at (#10467): the tree of a commit without any change, the
//! commits by which the check chooses its files, and a digest of the tools and
//! settings that it runs with.

use super::CALLER_ENVIRONMENT;
use crate::changed_files;
use larch_adapters::GixRepository;
use larch_core::{
    ChildEnvironment, Head, ObjectId, RepositoryRead as _, Revision, StatusOptions,
    checked_run::{CheckCommand, Subject},
    hex_lower,
};
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeSet,
    env,
    ffi::OsString,
    fs, io,
    os::unix::{ffi::OsStrExt as _, fs::MetadataExt as _},
    path::{Path, PathBuf},
};

/// What a check gets of the environment that changes no result: its turn in the
/// queue, and where the build output goes.
const NO_SETTINGS: [ChildEnvironment; 2] =
    [ChildEnvironment::Asap, ChildEnvironment::CargoTargetDir];

/// A session's own sockets and terminal. Each session has others, so only
/// whether there is one counts.
const OF_A_SESSION: [ChildEnvironment; 3] = [
    ChildEnvironment::SshAuthSock,
    ChildEnvironment::SshAgentPid,
    ChildEnvironment::GpgTty,
];

/// The commit checked out.
pub(super) fn head_of(repository: &GixRepository) -> Option<ObjectId> {
    match repository.head().ok()? {
        Head::Symbolic { target, .. } | Head::Detached { target } => Some(target),
        Head::Unborn { .. } => None,
    }
}

/// The subject of a check of `words` in `directory` of the checkout at
/// `repo_root`, or `None` when the checkout holds a change, an untracked file, or
/// can't be read. Then no result counts for a tree.
pub(super) fn live(
    repository: &GixRepository,
    repo_root: &Path,
    directory: &Path,
    words: &[String],
) -> Option<Subject> {
    let status = (repository
        .known_local_status(&StatusOptions::default())
        .ok())??;
    if status.is_dirty() {
        return None;
    }
    of_commit(
        repository,
        &head_of(repository)?,
        repo_root,
        directory,
        words,
    )
    .ok()
}

/// The subject that a check of `words` in `directory` has on `commit`.
///
/// # Errors
/// Names the part that can't be told.
pub fn of_commit(
    repository: &GixRepository,
    commit: &ObjectId,
    repo_root: &Path,
    directory: &Path,
    words: &[String],
) -> Result<Subject, String> {
    Ok(Subject {
        tree: tree_of(repository, commit).ok_or("the commit's tree can't be read")?,
        directory: directory
            .to_str()
            .ok_or("the directory's name isn't UTF-8")?
            .to_owned(),
        tools: tools(repo_root, directory)?,
        base: base(repository, commit, words)?,
    })
}

/// The tree of `commit`.
pub fn tree_of(repository: &GixRepository, commit: &ObjectId) -> Option<String> {
    let revision = Revision::new(format!("{}^{{tree}}", commit.to_hex()));
    Some(repository.resolve_revision(&revision).ok()?.to_hex())
}

/// The commits by which a check of `words` on `commit` chooses its files. The
/// checks of Cargo and agent-lint that larch knows take them from the tree. `pre-commit` names commits, also
/// behind another program such as `env`. A make target, or a program that larch
/// doesn't know, may ask what differs from the default branch.
fn base(
    repository: &GixRepository,
    commit: &ObjectId,
    words: &[String],
) -> Result<Option<String>, String> {
    let program = words.first().map(String::as_str);
    if matches!(program, Some("cargo" | "agent-lint")) && CheckCommand::parse(words).is_ok() {
        return Ok(None);
    }
    let mut found = named_commits(repository, commit, words)?;
    if program != Some("pre-commit") {
        found.push(
            match changed_files::default_merge_base(repository, commit) {
                Ok(base) => base.to_hex(),
                // Without a default branch only larch's own check can't choose.
                Err(why) if words == ["make", "rust-check"] => return Err(why.to_string()),
                Err(_) => "none".to_owned(),
            },
        );
    }
    Ok((!found.is_empty()).then(|| found.join(" ")))
}

/// The commits that `--from-ref` and `--to-ref` name in `words`. Behind another
/// program than `pre-commit` the words may mean something else, so what names no
/// commit is told as `none`.
fn named_commits(
    repository: &GixRepository,
    commit: &ObjectId,
    words: &[String],
) -> Result<Vec<String>, String> {
    let mut found = Vec::new();
    for (at, word) in words.iter().enumerate() {
        for option in ["--from-ref", "--to-ref"] {
            let given = match word.strip_prefix(option) {
                Some("") => words.get(at + 1).map(String::as_str),
                Some(rest) => rest.strip_prefix('='),
                None => None,
            };
            let Some(name) = given else { continue };
            // `HEAD` is the commit asked about, whatever is checked out.
            let real = match name.strip_prefix("HEAD") {
                Some(rest) if rest.is_empty() || rest.starts_with(['~', '^', '@']) => {
                    format!("{}{rest}", commit.to_hex())
                }
                _ => name.to_owned(),
            };
            let id = match repository.resolve_revision(&Revision::new(format!("{real}^{{commit}}")))
            {
                Ok(id) => id.to_hex(),
                Err(_) if words[0] != "pre-commit" => "none".to_owned(),
                Err(_) => return Err(format!("{name} names no commit here")),
            };
            found.push(format!("{option}={id}"));
        }
    }
    Ok(found)
}

/// A digest of the files on `PATH`, the programs and libraries of the Rust
/// toolchains, the settings of Cargo, rustup and Git, and the environment of a
/// check in `directory` of the checkout. A tool goes by size and time of change,
/// so an update of any makes another digest. A setting goes by its place, from
/// which it may name programs, and its text. The place of one in the checkout,
/// which Git may ignore, is told from the top, so that a successor's clone with
/// equal ones has the same digest.
fn tools(repo_root: &Path, directory: &Path) -> Result<String, String> {
    let mut digest = Sha256::new();
    digest.update(env!("CARGO_PKG_VERSION"));
    let environment = ChildEnvironment::production()
        .chain(CALLER_ENVIRONMENT)
        .filter(|key| !NO_SETTINGS.contains(key));
    for key in environment {
        add(&mut digest, key.name().as_bytes());
        // One that is set to nothing isn't one that is absent.
        match env::var_os(key.name()) {
            Some(_) if OF_A_SESSION.contains(&key) => digest.update([1]),
            Some(value) => add(&mut digest, value.as_bytes()),
            None => digest.update([0xff]),
        }
    }
    for entry in env::split_paths(&env::var_os("PATH").unwrap_or_default()) {
        add_directory(&mut digest, &entry, None);
    }
    let home = env::var_os("HOME").map_or_default(PathBuf::from);
    let place =
        |name: &str, usual: &str| env::var_os(name).map_or_else(|| home.join(usual), PathBuf::from);
    let rustup = place("RUSTUP_HOME", ".rustup");
    let toolchains = rustup.join("toolchains");
    for toolchain in names(&toolchains) {
        // A linked toolchain can be rebuilt in its place.
        let mut seen = BTreeSet::new();
        for part in ["bin", "lib"] {
            let part = toolchains.join(&toolchain).join(part);
            add_directory(&mut digest, &part, Some(&mut seen));
        }
    }
    let cargo = place("CARGO_HOME", ".cargo");
    let start = repo_root.join(directory);
    let above = start.ancestors().flat_map(|above| {
        [
            ".cargo/config.toml",
            ".cargo/config",
            "rust-toolchain.toml",
            "rust-toolchain",
        ]
        .map(|name| above.join(name))
    });
    for file in above.chain([
        rustup.join("settings.toml"),
        cargo.join("config.toml"),
        cargo.join("config"),
        home.join(".gitconfig"),
        place("XDG_CONFIG_HOME", ".config").join("git/config"),
    ]) {
        if let Some(text) =
            setting(&file).map_err(|error| format!("{}: {error}", file.display()))?
        {
            let place = file.strip_prefix(repo_root).unwrap_or(&file);
            add(&mut digest, place.as_os_str().as_bytes());
            add(&mut digest, &text);
        }
    }
    Ok(hex_lower(&digest.finalize()))
}

/// The text of a settings file, or `None` when there is none.
fn setting(file: &Path) -> io::Result<Option<Vec<u8>>> {
    if !file.try_exists()? {
        return Ok(None);
    }
    if !file.is_file() {
        return Err(io::Error::other("it is no regular file"));
    }
    fs::read(file).map(Some)
}

fn add(digest: &mut Sha256, bytes: &[u8]) {
    digest.update((bytes.len() as u64).to_le_bytes());
    digest.update(bytes);
}

/// The names in `directory`, sorted.
fn names(directory: &Path) -> Vec<OsString> {
    let mut names: Vec<OsString> = fs::read_dir(directory)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name())
        .collect();
    names.sort_unstable();
    names
}

/// The files in `directory`, each by its size and its last change. With `seen`
/// also those below it, links followed and each directory read once, without the
/// source that a toolchain brings.
fn add_directory(
    digest: &mut Sha256,
    directory: &Path,
    mut seen: Option<&mut BTreeSet<(u64, u64)>>,
) {
    for name in names(directory) {
        let path = directory.join(name);
        add(digest, path.as_os_str().as_bytes());
        let Ok(data) = fs::metadata(&path) else {
            continue;
        };
        if data.is_file() {
            for number in [data.ino(), data.size()] {
                digest.update(number.to_le_bytes());
            }
            for number in [data.mtime(), data.mtime_nsec()] {
                digest.update(number.to_le_bytes());
            }
        } else if data.is_dir()
            && !path.ends_with("rustlib/src")
            && let Some(seen) = seen.as_deref_mut()
            && seen.insert((data.dev(), data.ino()))
        {
            add_directory(digest, &path, Some(seen));
        }
    }
}
