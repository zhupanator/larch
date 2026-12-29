//! Setups that are built once in a process and copied for each test.

use std::{
    any::Any,
    collections::HashMap,
    fs, io,
    panic::Location,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError},
};

use git2::{Index, IndexTime, Repository};

use crate::RunFolder;

/// A setup as it was built, and what to do in a copy of it.
struct Setup {
    folder: PathBuf,
    /// The files of the repositories that name the folder, from the folder.
    named: Vec<PathBuf>,
    /// The index of each repository with a worktree.
    indexes: Vec<Worktree>,
    returned: Box<dyn Any + Send + Sync>,
}

struct Worktree {
    /// Both from the folder of the setup.
    index: PathBuf,
    top: PathBuf,
    /// The files that were as the index says.
    unchanged: Vec<String>,
}

type Key = (&'static str, u32, String);
type Setups = Mutex<HashMap<Key, Arc<OnceLock<Setup>>>>;

/// A private copy of the folder that `build` fills, and what `build` returned.
///
/// `build` runs once in a process for each `key` of one calling line; all other
/// calls copy its folder, on macOS as one `clonefile`. The repositories in it
/// keep their objects in one pack. In a copy the addresses in their settings
/// lead into the copy, and an unchanged file is unchanged for `git` too. So
/// give the key everything that `build` uses, and return ids, not paths.
///
/// # Panics
/// When the setup can't be built or copied, and when a file outside the
/// repositories' own names the folder, since that name would be wrong in a copy.
#[track_caller]
pub fn prepared<T: Clone + Send + Sync + 'static>(
    key: &str,
    build: impl FnOnce(&Path) -> T,
) -> (RunFolder, T) {
    static SETUPS: LazyLock<Setups> = LazyLock::new(Mutex::default);
    let line = Location::caller();
    let key = (line.file(), line.line(), key.to_owned());
    let setup = Arc::clone(
        SETUPS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(key)
            .or_default(),
    );
    // A build that panics leaves the setup unbuilt, and the next test builds it.
    let setup = setup.get_or_init(|| {
        let folder = RunFolder::new().path().to_owned();
        let returned = Box::new(build(&folder));
        finish(folder, returned).expect("prepare the setup")
    });
    let copy = RunFolder::unmade();
    setup
        .copy_to(&copy, copy_folder)
        .unwrap_or_else(|error| panic!("copy the setup to {}: {error}", copy.display()));
    let returned = setup.returned.downcast_ref::<T>().expect("one type a line");
    (RunFolder::at(copy), returned.clone())
}

fn other(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

/// The ways to write the path of `folder`.
fn spellings(folder: &Path) -> io::Result<Vec<String>> {
    let mut ways = vec![folder.canonicalize()?.display().to_string()];
    let given = folder.display().to_string();
    if !ways.contains(&given) {
        // The longer one first: `/private/var/…` holds `/var/…`.
        ways.push(given);
        ways.sort_by_key(|way| std::cmp::Reverse(way.len()));
    }
    Ok(ways)
}

fn finish(folder: PathBuf, returned: Box<dyn Any + Send + Sync>) -> io::Result<Setup> {
    let ways = spellings(&folder)?;
    let mut found = Found::default();
    look(&folder, Path::new(""), false, &ways, &mut found)?;
    let mut indexes = Vec::new();
    for repository in &found.repositories {
        let repository = Repository::open(folder.join(repository)).map_err(other)?;
        pack(&repository).map_err(other)??;
        indexes.extend(worktree(&repository, &folder)?);
    }
    Ok(Setup {
        folder,
        named: found.named,
        indexes,
        returned,
    })
}

#[derive(Default)]
struct Found {
    repositories: Vec<PathBuf>,
    named: Vec<PathBuf>,
}

/// Look through `at`, a folder of the setup, for repositories and for files
/// that name the setup's folder.
fn look(
    root: &Path,
    at: &Path,
    inside: bool,
    ways: &[String],
    found: &mut Found,
) -> io::Result<()> {
    let here = root.join(at);
    let repository = here.join("HEAD").is_file() && here.join("objects").is_dir();
    if repository {
        found.repositories.push(at.to_owned());
    }
    let inside = inside || repository;
    for entry in fs::read_dir(&here)? {
        let entry = entry?;
        let path = at.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if !(repository && matches!(entry.file_name().to_str(), Some("objects"))) {
                look(root, &path, inside, ways, found)?;
            }
            continue;
        }
        let bytes = if kind.is_symlink() {
            fs::read_link(entry.path())?
                .into_os_string()
                .into_encoded_bytes()
        } else {
            fs::read(entry.path())?
        };
        if !ways.iter().any(|way| holds(&bytes, way.as_bytes())) {
            continue;
        }
        // `.git` is the file that leads from a linked worktree to its repository.
        if kind.is_symlink() || !(inside || entry.file_name() == ".git") {
            return Err(other(format!(
                "{} names the folder of the setup, so a copy of it would be wrong",
                path.display()
            )));
        }
        found.named.push(path);
    }
    Ok(())
}

fn holds(bytes: &[u8], part: &[u8]) -> bool {
    bytes.windows(part.len()).any(|window| window == part)
}

/// Keep all objects in one pack: a copy then has fewer files.
fn pack(repository: &Repository) -> Result<io::Result<()>, git2::Error> {
    let odb = repository.odb()?;
    let mut builder = repository.packbuilder()?;
    builder.set_threads(1);
    let mut objects = Vec::new();
    odb.foreach(|id| {
        objects.push(*id);
        true
    })?;
    if objects.is_empty() {
        return Ok(Ok(()));
    }
    for id in objects {
        builder.insert_object(id, None)?;
    }
    let folder = repository.commondir().join("objects");
    let old = match entries(&folder) {
        Ok(old) => old,
        Err(error) => return Ok(Err(error)),
    };
    let old_packs = match entries(&folder.join("pack")) {
        Ok(old) => old,
        Err(error) => return Ok(Err(error)),
    };
    builder.write(&folder.join("pack"), 0o444)?;
    let name = builder.name()?.unwrap_or_default().to_owned();
    let remove = || -> io::Result<()> {
        for path in old {
            // `ab/` holds loose objects; `info` and `pack` stay.
            if path.file_name().is_some_and(|name| name.len() == 2) {
                fs::remove_dir_all(path)?;
            }
        }
        for path in old_packs {
            if !path.to_string_lossy().contains(&name) {
                fs::remove_file(path)?;
            }
        }
        Ok(())
    };
    Ok(remove())
}

fn entries(folder: &Path) -> io::Result<Vec<PathBuf>> {
    fs::read_dir(folder)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect()
}

/// What `git` compares to tell that a file didn't change.
#[cfg(unix)]
struct Stat {
    ctime: IndexTime,
    mtime: IndexTime,
    dev: u32,
    ino: u32,
    uid: u32,
    gid: u32,
    file_size: u32,
}

#[cfg(unix)]
impl Stat {
    /// The index keeps the low 32 bits of each.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the index stores the low 32 bits"
    )]
    fn of(path: &Path) -> io::Result<Self> {
        use std::os::unix::fs::MetadataExt as _;

        let found = path.symlink_metadata()?;
        Ok(Self {
            ctime: IndexTime::new(found.ctime() as i32, found.ctime_nsec() as u32),
            mtime: IndexTime::new(found.mtime() as i32, found.mtime_nsec() as u32),
            dev: found.dev() as u32,
            ino: found.ino() as u32,
            uid: found.uid(),
            gid: found.gid(),
            file_size: found.size() as u32,
        })
    }

    fn is_of(&self, entry: &git2::IndexEntry) -> bool {
        entry.mtime == self.mtime && entry.ino == self.ino && entry.file_size == self.file_size
    }

    const fn write(&self, entry: &mut git2::IndexEntry) {
        entry.ctime = self.ctime;
        entry.mtime = self.mtime;
        entry.dev = self.dev;
        entry.ino = self.ino;
        entry.uid = self.uid;
        entry.gid = self.gid;
        entry.file_size = self.file_size;
    }
}

fn worktree(repository: &Repository, folder: &Path) -> io::Result<Option<Worktree>> {
    let index = repository.path().join("index");
    let (Some(top), true) = (repository.workdir(), index.exists()) else {
        return Ok(None);
    };
    let real = folder.canonicalize()?;
    let below = |path: &Path| -> io::Result<PathBuf> {
        let path = path.canonicalize()?;
        path.strip_prefix(&real).map(Path::to_owned).map_err(other)
    };
    let mut unchanged = Vec::new();
    for entry in Index::open(&index).map_err(other)?.iter() {
        let path = String::from_utf8(entry.path.clone()).map_err(other)?;
        if Stat::of(&top.join(&path)).is_ok_and(|now| now.is_of(&entry)) {
            unchanged.push(path);
        }
    }
    Ok(Some(Worktree {
        index: below(&index)?,
        top: below(top)?,
        unchanged,
    }))
}

impl Setup {
    fn copy_to(&self, copy: &Path, with: fn(&Path, &Path) -> io::Result<()>) -> io::Result<()> {
        with(&self.folder, copy)?;
        let (old, new) = (spellings(&self.folder)?, spellings(copy)?);
        for file in &self.named {
            let file = copy.join(file);
            let mut text = fs::read_to_string(&file)?;
            for (old, new) in old.iter().zip(&new) {
                text = text.replace(old.as_str(), new);
            }
            fs::write(file, text)?;
        }
        for worktree in &self.indexes {
            worktree.refresh(copy).map_err(other)?;
        }
        Ok(())
    }
}

impl Worktree {
    /// A copied file has another inode, so that `git diff-files` would take it
    /// for changed. Write those of the copy into its index.
    fn refresh(&self, copy: &Path) -> io::Result<()> {
        let mut index = Index::open(&copy.join(&self.index)).map_err(other)?;
        let top = copy.join(&self.top);
        for path in &self.unchanged {
            let path = Path::new(path);
            let mut entry = index
                .get_path(path, 0)
                .ok_or_else(|| other(format!("{} left the index", path.display())))?;
            Stat::of(&top.join(path))?.write(&mut entry);
            index.add(&entry).map_err(other)?;
        }
        index.write().map_err(other)
    }
}

/// Copy a folder with its dates: as one clone where the file system can, which
/// costs a small part of what single files cost.
fn copy_folder(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    if rustix::fs::fclonefileat(
        fs::File::open(from)?,
        rustix::fs::CWD,
        to,
        rustix::fs::CloneFlags::empty(),
    )
    .is_ok()
    {
        return Ok(());
    }
    copy_files(from, to)
}

/// [`copy_folder`] on Linux and on a volume without clones.
fn copy_files(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let (path, target) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_files(&path, &target)?;
        } else if kind.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(fs::read_link(&path)?, &target)?;
        } else {
            copy_file(&path, &target)?;
        }
    }
    fs::set_permissions(to, fs::metadata(from)?.permissions())
}

fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    fs::copy(from, to)?;
    let kept = fs::metadata(from)?;
    // Not every copy keeps the date, and a read-only file can't be opened to set it.
    if fs::metadata(to)?.modified()? != kept.modified()? {
        let mut open = kept.permissions();
        #[cfg(unix)]
        std::os::unix::fs::PermissionsExt::set_mode(&mut open, 0o600);
        fs::set_permissions(to, open)?;
        fs::File::options()
            .write(true)
            .open(to)?
            .set_modified(kept.modified()?)?;
        fs::set_permissions(to, kept.permissions())?;
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use std::{
        os::unix::fs::PermissionsExt as _,
        sync::{
            Barrier,
            atomic::{AtomicUsize, Ordering},
        },
        thread,
    };

    use super::*;
    use crate::git;

    /// What a volume without clones, another volume and Linux get.
    #[test]
    fn a_copy_of_single_files_is_like_a_clone() {
        let folder = RunFolder::new().path().to_owned();
        git(&folder, &["init", "-q", "repo"]);
        let repo = folder.join("repo");
        fs::write(repo.join("run"), "run").expect("write");
        fs::set_permissions(repo.join("run"), fs::Permissions::from_mode(0o755)).expect("mode");
        std::os::unix::fs::symlink("run", repo.join("link")).expect("link");
        fs::create_dir(repo.join("empty")).expect("folder");
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "first"]);
        git(
            &repo,
            &["remote", "add", "origin", &repo.display().to_string()],
        );
        let date = fs::metadata(repo.join("run")).expect("run").modified();
        let setup = finish(folder, Box::new(())).expect("setup");
        for with in [copy_folder, copy_files] {
            let copy = RunFolder::unmade();
            setup.copy_to(&copy, with).expect("copy");
            let copied = copy.join("repo");
            let run = fs::metadata(copied.join("run")).expect("run");
            assert_eq!(run.permissions().mode() & 0o777, 0o755);
            assert_eq!(run.modified().ok(), date.as_ref().ok().copied());
            assert_eq!(
                fs::read_link(copied.join("link")).expect("link"),
                Path::new("run")
            );
            assert!(copied.join("empty").is_dir());
            let url = git(&copied, &["remote", "get-url", "origin"]);
            assert_eq!(url, copied.display().to_string());
            let index = Index::open(&copied.join(".git/index")).expect("index");
            for entry in index.iter() {
                let path = copied.join(std::str::from_utf8(&entry.path).expect("path"));
                let stat = Stat::of(&path).expect("stat");
                assert!(stat.is_of(&entry), "{}", path.display());
            }
            assert_eq!(git(&copied, &["status", "--porcelain"]), "");
        }
    }

    #[test]
    fn a_folder_that_is_there_is_no_copy() {
        let (from, to) = (RunFolder::new(), RunFolder::new());
        assert!(copy_folder(from.path(), to.path()).is_err());
    }

    /// Tests that ask at the same moment wait for one build. One that panics
    /// fails its own test alone, and another then builds the setup.
    #[test]
    fn a_setup_is_built_once_however_many_ask() {
        let (builds, together) = (AtomicUsize::new(0), Barrier::new(8));
        let ask = || {
            together.wait();
            prepared("shared", |at| {
                let build = builds.fetch_add(1, Ordering::SeqCst);
                fs::write(at.join("file"), "text").expect("write");
                assert!(build > 0, "the first build fails");
                build
            })
        };
        let given: Vec<_> = thread::scope(|scope| {
            #[expect(
                clippy::needless_collect,
                reason = "all start before the first is waited for"
            )]
            let asked: Vec<_> = (0..8).map(|_| scope.spawn(ask)).collect();
            asked
                .into_iter()
                .map(thread::ScopedJoinHandle::join)
                .collect()
        });
        assert_eq!(builds.load(Ordering::SeqCst), 2);
        let copies: Vec<_> = given.into_iter().filter_map(Result::ok).collect();
        assert_eq!(copies.len(), 7);
        let mut paths: Vec<_> = copies.iter().map(|(copy, _)| copy.path()).collect();
        paths.sort();
        paths.dedup();
        assert_eq!(paths.len(), 7);
        for (copy, build) in &copies {
            assert_eq!(*build, 1);
            assert_eq!(
                fs::read_to_string(copy.path().join("file")).expect("file"),
                "text"
            );
        }
    }
}
