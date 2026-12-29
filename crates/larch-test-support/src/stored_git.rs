//! Git repositories prepared once and stored in `test_data/git/`, so that a
//! test starts no `git` to build one. See `docs/rust-testing.md`.

use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fmt::Write as _,
    fs,
    io::{self, Read as _, Write as _},
    path::Path,
    sync::OnceLock,
};

use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};

#[cfg(target_os = "macos")]
use crate::RunFolder;
use crate::{
    filesystem::validate_relative,
    git::{GitFixture, GitFixtureError, GitObjectFormat, GitRepository},
};

mod changes;

/// Stands in a stored file for the workspace that a repository is unpacked for.
const WORKSPACE: &str = "@WORKSPACE@";

/// How many files of a commit a manifest lists; of more it gives the number.
const LISTED: usize = 50;

/// How many bytes of a file that differs are shown.
const SHOWN: usize = 400;

/// A stored scenario: one or more repositories, each a part of its archive.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StoredGit {
    /// `GitFixture::Refs`: the part `repo`.
    Refs,
    /// The same with SHA-256 objects.
    RefsSha256,
    /// `GitFixture::Refs` with the branch `low` on `main` and `up` on `low`
    /// (part `repo`), the bare repository that serves it (`served.git`), and a
    /// step's clone of that as `implement-epic clone` makes it (`clone`).
    ReviewStack,
    /// A project as a whole run's forge serves it: the bare repository
    /// `served.git`, whose `main` holds one commit with a README and the
    /// `Makefile` of a formatter.
    Project,
    /// Heads of pull requests before and after an update, each a branch
    /// `<case>/<name>` (part `repo`), with what `git` answers about them.
    Changes,
}

/// A scenario made anew: the bytes of each of its files, by name.
pub type Generated = Vec<(&'static str, Vec<u8>)>;

struct Entry {
    path: String,
    contents: Contents,
}

#[derive(Eq, PartialEq)]
enum Contents {
    Directory,
    File {
        bytes: Vec<u8>,
        mode: u32,
        /// Whether the bytes name the workspace.
        placed: bool,
    },
}

impl Contents {
    /// The kind, mode, size and first bytes, to tell one from another.
    fn summary(&self) -> String {
        match self {
            Self::Directory => "a folder".to_owned(),
            Self::File { bytes, mode, .. } => format!(
                "mode {mode:o}, {} bytes \"{}\"",
                bytes.len(),
                bytes[..bytes.len().min(SHOWN)].escape_ascii()
            ),
        }
    }
}

impl StoredGit {
    pub const ALL: [Self; 5] = [
        Self::Refs,
        Self::RefsSha256,
        Self::ReviewStack,
        Self::Project,
        Self::Changes,
    ];

    /// The scenario's folder in `test_data/git/`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Refs => "refs",
            Self::RefsSha256 => "refs-sha256",
            Self::ReviewStack => "review-stack",
            Self::Project => "project",
            Self::Changes => "changes",
        }
    }

    /// The stored archive.
    #[must_use]
    pub const fn archive(self) -> &'static [u8] {
        match self {
            Self::Refs => include_bytes!("../../../test_data/git/refs/repository.tar"),
            Self::RefsSha256 => include_bytes!("../../../test_data/git/refs-sha256/repository.tar"),
            Self::ReviewStack => {
                include_bytes!("../../../test_data/git/review-stack/repository.tar")
            }
            Self::Project => include_bytes!("../../../test_data/git/project/repository.tar"),
            Self::Changes => include_bytes!("../../../test_data/git/changes/repository.tar"),
        }
    }

    /// The stored manifest, which says what the archive holds.
    #[must_use]
    pub const fn manifest(self) -> &'static str {
        match self {
            Self::Refs => include_str!("../../../test_data/git/refs/manifest.txt"),
            Self::RefsSha256 => include_str!("../../../test_data/git/refs-sha256/manifest.txt"),
            Self::ReviewStack => include_str!("../../../test_data/git/review-stack/manifest.txt"),
            Self::Project => include_str!("../../../test_data/git/project/manifest.txt"),
            Self::Changes => include_str!("../../../test_data/git/changes/manifest.txt"),
        }
    }

    /// What `git` answered about the stored repository: the lines that
    /// `answers` in `stored_git/changes.rs` lists, none for another scenario.
    #[must_use]
    pub const fn answers(self) -> &'static str {
        match self {
            Self::Changes => include_str!("../../../test_data/git/changes/answers.txt"),
            Self::Refs | Self::RefsSha256 | Self::ReviewStack | Self::Project => "",
        }
    }

    /// The parts of the archive.
    #[must_use]
    pub const fn parts(self) -> &'static [&'static str] {
        match self {
            Self::Refs | Self::RefsSha256 | Self::Changes => &["repo"],
            Self::ReviewStack => &["repo", "served.git", "clone"],
            Self::Project => &["served.git"],
        }
    }

    /// Write a private copy of `part` to `directory`, new or empty. Its paths
    /// to the other parts lead to those of `workspace`.
    ///
    /// # Errors
    /// Refuses an unknown part, a damaged archive and a file that is there
    /// already, and returns filesystem errors.
    ///
    /// # Panics
    /// On macOS as [`crate::RunFolder::new`] does.
    pub fn unpack(self, part: &str, directory: &Path, workspace: &Path) -> io::Result<()> {
        static READ: [OnceLock<Result<Vec<Entry>, String>>; StoredGit::ALL.len()] =
            [const { OnceLock::new() }; StoredGit::ALL.len()];
        let entries = READ[self as usize]
            .get_or_init(|| read_archive(self.archive()).map_err(|error| error.to_string()))
            .as_ref()
            .map_err(|error| invalid(format!("{}: {error}", self.name())))?;
        if !self.parts().contains(&part) {
            return Err(invalid(format!("{} has no part {part}", self.name())));
        }
        // Where the clone fails, it has made nothing, and the files are written.
        #[cfg(target_os = "macos")]
        if fs::symlink_metadata(directory)
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        {
            let made = self.made(entries, part)?;
            fs::create_dir_all(directory.parent().unwrap_or(directory))?;
            if rustix::fs::fclonefileat(
                fs::File::open(made)?,
                rustix::fs::CWD,
                directory,
                rustix::fs::CloneFlags::NOFOLLOW,
            )
            .is_ok()
            {
                return write_part(entries, part, directory, workspace, Some(true));
            }
        }
        write_part(entries, part, directory, workspace, None)
    }

    /// The folder of `part` that this process clones, without the files that
    /// name the workspace.
    #[cfg(target_os = "macos")]
    fn made(self, entries: &[Entry], part: &str) -> io::Result<std::path::PathBuf> {
        use std::{
            path::PathBuf,
            sync::{Mutex, PoisonError},
        };

        static MADE: Mutex<BTreeMap<(&str, String), PathBuf>> = Mutex::new(BTreeMap::new());
        let key = (self.name(), part.to_owned());
        let mut made = MADE.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(folder) = made.get(&key) {
            return Ok(folder.clone());
        }
        let folder = RunFolder::unmade();
        write_part(entries, part, &folder, Path::new(""), Some(false))?;
        made.insert(key, folder.clone());
        drop(made);
        Ok(folder)
    }

    /// Build the scenario with the installed `git`: its files.
    /// Only `store-git` calls it.
    ///
    /// # Errors
    /// Returns filesystem and `git` errors.
    pub fn generate(self) -> Result<Generated, GitFixtureError> {
        let format = match self {
            Self::RefsSha256 => GitObjectFormat::Sha256,
            Self::Refs | Self::ReviewStack | Self::Project | Self::Changes => GitObjectFormat::Sha1,
        };
        let repository = GitRepository::initialize(format)?;
        if self != Self::Project {
            repository.setup(GitFixture::Refs)?;
        }
        match self {
            Self::Refs | Self::RefsSha256 => {}
            Self::ReviewStack => build_review_stack(&repository)?,
            Self::Project => build_project(&repository)?,
            Self::Changes => changes::build(&repository)?,
        }
        let mut manifest = format!(
            "The git repositories in repository.tar, written by `make store-git`.\n\
             Paths in {WORKSPACE} are those of the test that unpacks it.\n"
        );
        let mut entries = Vec::new();
        for part in self.parts() {
            let directory = repository.workspace_root().join(part);
            describe(&repository, part, &directory, &mut manifest)?;
            clear_index_dates(&repository, &directory)?;
            collect(
                &directory,
                part,
                &repository.workspace_root().display().to_string(),
                &mut entries,
            )?;
        }
        entries.sort_by(|one, other| one.path.cmp(&other.path));
        let mut files = vec![
            ("repository.tar", write_archive(&entries)?),
            ("manifest.txt", manifest.into_bytes()),
        ];
        if self == Self::Changes {
            files.push(("answers.txt", changes::answers(&repository)?.into_bytes()));
        }
        Ok(files)
    }
}

/// What differs between two archives, a line for each file or folder: `stored`
/// is the one kept, `new` the one just made.
///
/// # Errors
/// Refuses a damaged archive.
pub fn archive_differences(stored: &[u8], new: &[u8]) -> io::Result<Vec<String>> {
    let (stored, mut new) = (by_path(stored)?, by_path(new)?);
    let mut lines = Vec::new();
    for (path, kept) in &stored {
        match new.remove(path) {
            None => lines.push(format!("{path}: only in the stored archive")),
            Some(made) if made != *kept => lines.push(format!(
                "{path}: stored {}, new {}",
                kept.summary(),
                made.summary()
            )),
            Some(_) => {}
        }
    }
    lines.extend(
        new.keys()
            .map(|path| format!("{path}: only in the new archive")),
    );
    Ok(lines)
}

fn by_path(archive: &[u8]) -> io::Result<BTreeMap<String, Contents>> {
    Ok(read_archive(archive)?
        .into_iter()
        .map(|entry| (entry.path, entry.contents))
        .collect())
}

fn invalid(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// The files and folders of an archive.
fn read_archive(bytes: &[u8]) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in tar::Archive::new(bytes).entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        validate_relative(&path)?;
        let path = path
            .to_str()
            .ok_or_else(|| invalid("a stored path is not UTF-8".to_owned()))?
            .to_owned();
        let contents = match entry.header().entry_type() {
            tar::EntryType::Directory => Contents::Directory,
            tar::EntryType::Regular => {
                let mode = entry.header().mode()?;
                let mut bytes = Vec::new();
                entry.read_to_end(&mut bytes)?;
                let placed = std::str::from_utf8(&bytes).is_ok_and(|text| text.contains(WORKSPACE));
                Contents::File {
                    bytes,
                    mode,
                    placed,
                }
            }
            other => return Err(invalid(format!("{path} is stored as {other:?}"))),
        };
        entries.push(Entry { path, contents });
    }
    Ok(entries)
}

/// Write the entries of `part` to `directory`: all, or with `named` only the files
/// that name the workspace, or all but them.
fn write_part(
    entries: &[Entry],
    part: &str,
    directory: &Path,
    workspace: &Path,
    named: Option<bool>,
) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    for entry in entries {
        // By components, so that `repo//a` leaves no absolute path.
        let Ok(relative) = Path::new(&entry.path).strip_prefix(part) else {
            continue;
        };
        validate_relative(relative)?;
        let placed = matches!(entry.contents, Contents::File { placed: true, .. });
        if named.is_some_and(|named| named != placed) {
            continue;
        }
        let path = directory.join(relative);
        match &entry.contents {
            Contents::Directory => fs::create_dir(path)?,
            Contents::File {
                bytes,
                mode,
                placed,
            } => {
                let mut options = fs::OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                std::os::unix::fs::OpenOptionsExt::mode(&mut options, *mode);
                let mut file = options.open(path)?;
                if *placed {
                    let text = String::from_utf8_lossy(bytes)
                        .replace(WORKSPACE, &workspace.display().to_string());
                    file.write_all(text.as_bytes())?;
                } else {
                    file.write_all(bytes)?;
                }
            }
        }
    }
    Ok(())
}

fn write_archive(entries: &[Entry]) -> io::Result<Vec<u8>> {
    let mut archive = tar::Builder::new(Vec::new());
    for entry in entries {
        // A new header holds no date, owner or name of the host.
        let mut header = tar::Header::new_ustar();
        let bytes: &[u8] = match &entry.contents {
            Contents::Directory => {
                header.set_entry_type(tar::EntryType::Directory);
                header.set_mode(0o755);
                &[]
            }
            Contents::File { bytes, mode, .. } => {
                header.set_mode(*mode);
                bytes
            }
        };
        header.set_mtime(0);
        header.set_uid(0);
        header.set_gid(0);
        header.set_size(bytes.len() as u64);
        archive.append_data(&mut header, &entry.path, bytes)?;
    }
    archive.into_inner()
}

/// What of a git directory belongs to one host or one run, or is only a sample.
fn left_out(directory: &str, name: &str) -> bool {
    let in_git = directory.contains(".git");
    in_git && Path::new(name).extension() == Some(OsStr::new("lock"))
        || directory.strip_suffix(".git").is_some()
            && matches!(
                name,
                "logs" | "hooks" | "branches" | "description" | "COMMIT_EDITMSG" | "FETCH_HEAD"
            )
}

/// Add what `directory` holds to `entries`, under `stored`.
fn collect(
    directory: &Path,
    stored: &str,
    workspace: &str,
    entries: &mut Vec<Entry>,
) -> io::Result<()> {
    for found in fs::read_dir(directory)? {
        let found = found?;
        let name = found
            .file_name()
            .into_string()
            .map_err(|name| invalid(format!("{} is not UTF-8", name.display())))?;
        if left_out(stored, &name) {
            continue;
        }
        let path = format!("{stored}/{name}");
        let kind = found.file_type()?;
        let contents = if kind.is_dir() {
            collect(&found.path(), &path, workspace, entries)?;
            Contents::Directory
        } else if kind.is_file() {
            stored_file(&found.path(), &path, workspace)?
        } else {
            return Err(invalid(format!("{path} is neither a file nor a folder")));
        };
        entries.push(Entry { path, contents });
    }
    Ok(())
}

fn stored_file(file: &Path, path: &str, workspace: &str) -> io::Result<Contents> {
    let mut bytes = fs::read(file)?;
    let mut mode = 0o644;
    if path.contains("/objects/pack/") {
        return Err(invalid(format!("{path}: only loose objects are stored")));
    } else if path.contains("/objects/") && !path.contains("/objects/info/") {
        // Compressed bytes differ from one git to another, so store them plain.
        let mut plain = Vec::new();
        ZlibDecoder::new(bytes.as_slice()).read_to_end(&mut plain)?;
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::none());
        encoder.write_all(&plain)?;
        bytes = encoder.finish()?;
        mode = 0o444;
    } else if path.ends_with(".git/info/exclude") {
        // The host's template of git gives it, its mode too.
        return Ok(Contents::File {
            bytes: Vec::new(),
            mode,
            placed: false,
        });
    } else if let Ok(text) = std::str::from_utf8(&bytes) {
        bytes = text.replace(workspace, WORKSPACE).into_bytes();
    }
    #[cfg(unix)]
    if std::os::unix::fs::PermissionsExt::mode(&fs::metadata(file)?.permissions()) & 0o100 != 0 {
        mode = 0o755;
    }
    Ok(Contents::File {
        bytes,
        mode,
        placed: false,
    })
}

/// Write the index again without the dates, sizes and inodes of its files,
/// as `git read-tree` leaves it: git then compares the contents.
fn clear_index_dates(repository: &GitRepository, directory: &Path) -> Result<(), GitFixtureError> {
    let index = directory.join(".git/index");
    if !index.exists() {
        return Ok(());
    }
    let staged = repository.checked_at(directory, ["ls-files", "--stage", "-z"])?;
    fs::remove_file(index)?;
    let written = repository.run_with_input(
        directory,
        ["update-index", "-z", "--index-info"],
        &staged.stdout,
    )?;
    if written.success() {
        Ok(())
    } else {
        Err(GitFixtureError::Git(written))
    }
}

/// A git config with its sections, and the settings in each, in one order: the
/// order in which `git` writes them differs from one version to another. The
/// values of one key keep theirs.
#[must_use]
pub fn sorted_config(text: &str) -> String {
    let mut sections: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut section = "";
    for line in text.lines() {
        if line.starts_with('[') {
            section = line;
            sections.entry(section).or_default();
        } else {
            sections.entry(section).or_default().push(line);
        }
    }
    let mut sorted = String::new();
    for (section, mut settings) in sections {
        settings.sort_by_key(|line| line.split('=').next().unwrap_or_default().trim());
        for line in std::iter::once(section).chain(settings) {
            if !line.is_empty() {
                let _ = writeln!(sorted, "{line}");
            }
        }
    }
    sorted
}

/// Add to `manifest` what a reviewer can read of the repository `part`.
fn describe(
    repository: &GitRepository,
    part: &str,
    directory: &Path,
    manifest: &mut String,
) -> Result<(), GitFixtureError> {
    let git = |arguments: &[&str]| -> Result<String, GitFixtureError> {
        let output = repository.checked_at(directory, arguments)?;
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    };
    // What a git adds for the host's file system.
    for key in ["core.ignorecase", "core.precomposeunicode"] {
        repository.run_at(directory, ["config", "--unset", key])?;
    }
    let config = if directory.join(".git").is_dir() {
        directory.join(".git/config")
    } else {
        directory.join("config")
    };
    fs::write(&config, sorted_config(&fs::read_to_string(&config)?))?;
    let mut section = |title: &str, text: &str| {
        let _ = writeln!(manifest, "\n{part}: {title}");
        for line in text.lines() {
            let _ = writeln!(manifest, "  {line}");
        }
    };
    section("HEAD", &git(&["symbolic-ref", "HEAD"])?);
    section(
        "refs",
        &git(&["for-each-ref", "--format=%(objectname) %(refname)"])?,
    );
    section(
        "commits, each with its parents",
        &git(&[
            "log",
            "--all",
            "--topo-order",
            "--format=%H [%P] %an <%ae> %aI: %s",
        ])?,
    );
    for commit in git(&["rev-list", "--all", "--topo-order"])?.lines() {
        let mut files = git(&["ls-tree", "-r", commit])?;
        let count = files.lines().count();
        if count > LISTED {
            files = format!("{count} files\n");
        }
        section(&format!("files of {commit}"), &files);
    }
    if directory.join(".git").is_dir() {
        section("index", &git(&["ls-files", "--stage"])?);
        section("status", &git(&["status", "--porcelain", "--branch"])?);
    }
    let workspace = repository.workspace_root().display().to_string();
    section(
        "config",
        &git(&["config", "--local", "--list"])?.replace(&workspace, WORKSPACE),
    );
    Ok(())
}

/// The makefile of the stored project. Its `make fmt`, the formatter of a reformat
/// block, rewrites the README.
pub const FORMATTER: &str = "fmt:\n\tprintf 'Formatted.\\n' > README.md\n";

fn build_project(repository: &GitRepository) -> Result<(), GitFixtureError> {
    repository.write("README.md", b"# A project\n")?;
    repository.write("Makefile", FORMATTER.as_bytes())?;
    repository.checked(["add", "README.md", "Makefile"])?;
    repository.checked(["commit", "--quiet", "-m", "Start"])?;
    let root = repository.root().display().to_string();
    let served = repository.workspace_root().join("served.git");
    let served = served.display().to_string();
    repository.checked([
        "clone",
        "--quiet",
        "--bare",
        "-c",
        "receive.autogc=false",
        &root,
        &served,
    ])?;
    Ok(())
}

fn build_review_stack(repository: &GitRepository) -> Result<(), GitFixtureError> {
    let commit = |branch: &str, files: &[&str]| -> Result<(), GitFixtureError> {
        repository.checked(["checkout", "--quiet", "-b", branch])?;
        for file in files {
            repository.write(file, format!("{file}\n").as_bytes())?;
            repository.checked(["add", "--", file])?;
        }
        repository.checked(["commit", "--quiet", "-m", files[0]])?;
        Ok(())
    };
    commit("low", &["low.txt"])?;
    commit("up", &["up.txt", "other.txt"])?;
    repository.checked(["checkout", "--quiet", "main"])?;
    let workspace = repository.workspace_root();
    let root = repository.root().display().to_string();
    let served = workspace.join("served.git").display().to_string();
    let clone = workspace.join("clone").display().to_string();
    repository.checked(["clone", "--quiet", "--bare", &root, &served])?;
    // The commands of `clone_step` in larch-cli. A test there compares the two.
    repository.checked(["clone", "--quiet", &served, &clone])?;
    let clone = Path::new(&clone);
    repository.checked_at(clone, ["checkout", "--quiet", "-B", "up", "origin/up"])?;
    repository.checked_at(
        clone,
        [
            "fetch",
            "--quiet",
            "--no-tags",
            "origin",
            "+refs/heads/low:refs/heads/low",
        ],
    )?;
    repository.checked_at(
        clone,
        ["branch", "--quiet", "--set-upstream-to=origin/low", "low"],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TestWorkspace;

    /// An archive with one entry, whose path the writer doesn't check.
    fn archive_of(path: &str, kind: tar::EntryType) -> Vec<u8> {
        let mut header = tar::Header::new_ustar();
        header.as_mut_bytes()[..path.len()].copy_from_slice(path.as_bytes());
        header.set_entry_type(kind);
        header.set_mode(0o644);
        header.set_size(0);
        header.set_cksum();
        let mut archive = tar::Builder::new(Vec::new());
        archive.append(&header, io::empty()).expect("append");
        archive.into_inner().expect("archive")
    }

    #[test]
    fn a_path_that_leaves_the_folder_is_refused() {
        assert_eq!(
            read_archive(&archive_of("repo/a", tar::EntryType::Regular))
                .expect("a confined path")
                .len(),
            1
        );
        for path in ["../a", "repo/../../a", "/etc/a"] {
            assert!(
                read_archive(&archive_of(path, tar::EntryType::Regular)).is_err(),
                "{path}"
            );
        }
        for kind in [tar::EntryType::Symlink, tar::EntryType::Link] {
            assert!(read_archive(&archive_of("repo/a", kind)).is_err());
        }
    }

    #[test]
    fn a_repeated_separator_after_the_part_stays_in_the_folder() {
        let workspace = TestWorkspace::new().expect("workspace");
        let copy = workspace.root().join("copy");
        let outside = workspace.root().join("outside");
        let write = |path: String| {
            let contents = Contents::Directory;
            write_part(
                &[Entry { path, contents }],
                "repo",
                &copy,
                workspace.root(),
                None,
            )
        };
        // The absolute path is one below the folder, where its parent is missing.
        write(format!("repo/{}", outside.display())).expect_err("no parent");
        assert!(!outside.exists());
        write("repo//a".to_owned()).expect("a confined path");
        assert!(copy.join("a").is_dir());
    }

    #[test]
    fn a_config_is_stored_alike_whatever_order_git_wrote() {
        let one =
            "[core]\n\tbare = false\n\tfilemode = true\n[extensions]\n\tobjectformat = sha256\n";
        let other =
            "[extensions]\n\tobjectformat = sha256\n[core]\n\tfilemode = true\n\tbare = false\n";
        assert_eq!(sorted_config(other), one);
        assert_eq!(sorted_config(one), one);
        // A setting of another value is still another config.
        let changed = other.replace("filemode = true", "filemode = false");
        assert_ne!(sorted_config(&changed), one);
        let fetches = "[remote \"o\"]\n\tfetch = b\n\tfetch = a\n";
        assert_eq!(sorted_config(fetches), fetches);
    }

    #[test]
    fn a_difference_names_its_file() {
        let entry = |path: &str, bytes: &[u8]| Entry {
            path: path.to_owned(),
            contents: Contents::File {
                bytes: bytes.to_vec(),
                mode: 0o644,
                placed: false,
            },
        };
        let archive = |entries: &[Entry]| write_archive(entries).expect("archive");
        let stored = archive(&[entry("repo/a", b"one"), entry("repo/b", b"\n")]);
        let new = archive(&[
            entry("repo/a", b"one"),
            entry("repo/b", b""),
            entry("repo/c", b""),
        ]);
        assert_eq!(
            archive_differences(&stored, &new).expect("read"),
            [
                "repo/b: stored mode 644, 1 bytes \"\\n\", new mode 644, 0 bytes \"\"",
                "repo/c: only in the new archive"
            ]
        );
        assert_eq!(
            archive_differences(&stored, &stored).expect("read"),
            [""; 0]
        );
    }

    /// The template on GitHub's runners has an executable one.
    #[cfg(unix)]
    #[test]
    fn the_hosts_exclude_file_is_stored_empty_and_plain() {
        let workspace = TestWorkspace::new().expect("workspace");
        let file = workspace
            .write("repo/.git/info/exclude", "# host\n")
            .expect("write");
        fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("mode");
        let stored = stored_file(&file, "repo/.git/info/exclude", "/").expect("read");
        assert_eq!(stored.summary(), "mode 644, 0 bytes \"\"");
    }

    #[test]
    fn a_file_that_is_there_is_not_written_over() {
        let workspace = TestWorkspace::new().expect("workspace");
        let file = workspace.write("copy/tracked.txt", "mine").expect("write");
        StoredGit::Refs
            .unpack("repo", &workspace.root().join("copy"), workspace.root())
            .expect_err("refused");
        assert_eq!(fs::read(file).expect("read"), b"mine");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_is_there_is_not_followed() {
        let workspace = TestWorkspace::new().expect("workspace");
        let (link, target) = (workspace.root().join("copy"), workspace.root().join("away"));
        std::os::unix::fs::symlink(&target, &link).expect("link");
        StoredGit::Refs
            .unpack("repo", &link, workspace.root())
            .expect_err("refused");
        assert_eq!(fs::read_link(link).expect("the link"), target);
        fs::symlink_metadata(target).expect_err("nothing is made there");
    }

    #[test]
    fn an_unknown_part_is_refused() {
        let workspace = TestWorkspace::new().expect("workspace");
        StoredGit::Refs
            .unpack("clone", &workspace.root().join("copy"), workspace.root())
            .expect_err("refused");
    }
}
