//! The folder in which the validations of a clone run, so that its checkout is free as soon
//! as one is asked.
//!
//! `~/.cache/larch-validate/trees/<name of the clone>-<hash of its path>/` has:
//!
//! - `clone`: the path of the clone. Without it nothing in the folder is touched.
//! - `tree/`: a small repository of its own, on no branch, with its own `target`.
//! - `pushed/`: another, for `make push-check`, which builds in the `target/push` of the clone.
//!
//! Only who has the turn changes `tree/`. What is asked waits in the request: the commit as a
//! bundle, since an amend or a rebase can take it from the clone, and the addresses of
//! `origin`.
//!
//! The folder is not inside the clone, since Cargo reads the settings of each directory
//! above it: those of the clone as it is now would apply too, and not only the commit's.

use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::checks::BUILD;
use crate::git::Git;
use crate::host::Host;
use crate::push;
use crate::queue::{Queue, Request, try_lock, write_whole};

/// Beside `requests/`.
const TREES: &str = "trees";
const MARK: &str = "clone";
const TREE: &str = "tree";
const PUSHED: &str = "pushed";
const TARGET: &str = "target";
/// What a repository here takes of its clone.
const MAIN: &str = "+refs/remotes/origin/main:refs/remotes/origin/main";
/// Ends the name of a folder that is being removed.
const GONE: &str = ".gone";

/// Between two of ten looks at the lock of a git that may still run. The tests leave one
/// that nobody holds, and no other test may start a program while they wait.
const LOCKED: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 1000 });

/// The build of a larch-validate that still measured coverage: in the folder, or before
/// that in the clone itself.
const OLD_BUILD: &str = "target/llvm-cov-target";

/// In a request: the addresses to fetch from and to push to, and what its commit adds to
/// the `origin/main` of the clone. They are all that is taken over of the clone's settings:
/// where it may not push, its folder may not either.
fn origin_of(request: &Request, commit: &str) -> PathBuf {
    request.path(&format!("origin-{commit}"))
}
fn bundle_of(request: &Request, commit: &str) -> PathBuf {
    request.path(&format!("commit-{commit}"))
}

/// `address` without a password or token in it. Git asks its credential helper then.
fn without_secret(address: &str) -> Result<String, String> {
    if address.contains('?') {
        return Err("the address of origin has a query, which can hold a credential".to_owned());
    }
    let Some((scheme, rest)) = address.split_once("://") else {
        return Ok(address.to_owned());
    };
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let Some((user, host)) = host.rsplit_once('@') else {
        return Ok(address.to_owned());
    };
    if scheme.to_ascii_lowercase().starts_with("http") {
        return Ok(format!("{scheme}://{host}{path}"));
    }
    let user = user.split(':').next().unwrap_or_default();
    Ok(format!("{scheme}://{user}@{host}{path}"))
}

/// The addresses of the clone's `origin` to fetch from and to push to, each with its line's end.
fn origin(git: &Git<'_>, clone: &Path) -> Result<String, String> {
    let mut origin = String::new();
    for of in [
        &["remote", "get-url", "origin"][..],
        &["remote", "get-url", "--push", "origin"],
    ] {
        let address = without_secret(&git.git(of)?)?;
        // A path can be one from the clone.
        let address = if address.contains(':') {
            address
        } else {
            clone.join(address).display().to_string()
        };
        origin = format!("{origin}{address}\n");
    }
    Ok(origin)
}

/// What a request takes with it of its clone.
#[derive(Debug)]
pub struct Asked {
    /// The addresses of `origin` to fetch from and to push to, each with its line's end.
    pub origin: String,
    commit: String,
    bundle: Option<PathBuf>,
}

impl Asked {
    /// Take `commit` of `clone`, which is its `HEAD`.
    pub fn take(host: &dyn Host, clone: &Path, commit: &str) -> Result<Self, String> {
        const MAIN: &str = "refs/remotes/origin/main";
        let git = Git::new(host, clone);
        let origin = origin(&git, clone)?;
        let (code, _) = git.ask("git", &["merge-base", "--is-ancestor", commit, MAIN])?;
        if code == Some(0) {
            return Ok(Self {
                origin,
                commit: commit.to_owned(),
                bundle: None,
            });
        }
        let name = format!("target/validate/asked.{}", std::process::id());
        let asked = Self {
            origin,
            commit: commit.to_owned(),
            bundle: Some(clone.join(&name)),
        };
        git.git(&["bundle", "create", "--quiet", &name, "HEAD", "--not", MAIN])?;
        let holds = git.git(&["bundle", "list-heads", &name])?;
        if holds != format!("{commit} HEAD") {
            return Err("the checkout moved meanwhile".to_owned());
        }
        Ok(asked)
    }

    /// Give it to `request`, beside an earlier commit's, which counts until the request is
    /// this one's.
    pub fn give(&self, request: &Request) -> Result<(), String> {
        write_whole(&origin_of(request, &self.commit), &self.origin)?;
        if let Some(bundle) = &self.bundle {
            let path = bundle_of(request, &self.commit);
            let new = request.path("commit.new");
            fs::copy(bundle, &new)
                .and_then(|_| fs::rename(&new, &path))
                .map_err(|error| told(&path, &error))?;
        }
        Ok(())
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        if let Some(bundle) = &self.bundle {
            let _ = fs::remove_file(bundle);
        }
    }
}

fn told(path: &Path, error: &std::io::Error) -> String {
    format!("{}: {error}", path.display())
}

/// Whether this is a directory, and no link to one.
fn is_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|found| found.is_dir())
}

/// Remove what is at `path`. Of a link it removes the link.
fn remove(path: &Path) -> Result<(), String> {
    let removed = match fs::symlink_metadata(path) {
        Err(error) => Err(error),
        Ok(found) if found.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
    };
    match removed {
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(())
        }
        Err(error) => Err(told(path, &error)),
        Ok(()) => Ok(()),
    }
}

/// Have a directory at `path`, in the place of a link or file.
fn have_directory(path: &Path) -> Result<(), String> {
    if !is_directory(path) {
        remove(path)?;
        fs::create_dir(path).map_err(|error| told(path, &error))?;
    }
    Ok(())
}

/// Remove the links in `directory`. Neither Cargo nor a check makes one there, and a
/// clean-up would follow it.
fn remove_links(directory: &Path) -> Result<(), String> {
    for entry in fs::read_dir(directory).map_err(|error| told(directory, &error))? {
        let entry = entry.map_err(|error| told(directory, &error))?;
        if entry.file_type().is_ok_and(|kind| kind.is_symlink()) {
            remove(&entry.path())?;
        }
    }
    Ok(())
}

/// The repository of every folder. Another process may remove one meanwhile.
pub fn all(state: &Path) -> Vec<PathBuf> {
    let folders = fs::read_dir(state.join(TREES))
        .into_iter()
        .flatten()
        .flatten();
    folders.map(|folder| folder.path().join(TREE)).collect()
}

/// The folder of `clone`, whether it is there or not.
fn folder(state: &Path, clone: &Path) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    clone.hash(&mut hasher);
    let name = clone.file_name().unwrap_or_default().to_string_lossy();
    let name = format!("{name}-{:016x}", hasher.finish());
    state.join(TREES).join(name)
}

/// The clone that `folder` belongs to.
fn clone_of(folder: &Path) -> Option<PathBuf> {
    let mark = folder.join(MARK);
    let is_file = fs::symlink_metadata(&mark).is_ok_and(|found| found.is_file());
    let path = PathBuf::from(is_file.then(|| fs::read_to_string(&mark).ok())??);
    (path.is_absolute() && is_directory(folder)).then_some(path)
}

/// Where `clone` validates.
pub fn tree(queue: &Queue, clone: &Path) -> PathBuf {
    folder(&queue.root, clone).join(TREE)
}

/// Have the folder of `clone` with its mark. One that is there without it is somebody's.
fn have_folder(queue: &Queue, clone: &Path) -> Result<(), String> {
    let _lock = queue.lock()?;
    let folder = folder(&queue.root, clone);
    let trees = queue.root.join(TREES);
    for one in [&trees, &folder] {
        match fs::create_dir(one) {
            Err(error) if error.kind() != ErrorKind::AlreadyExists => {
                return Err(told(one, &error));
            }
            _ if is_directory(one) => {}
            _ => return Err(format!("{} is no directory", one.display())),
        }
    }
    if clone_of(&folder).as_deref() == Some(clone) {
        return Ok(());
    }
    let mut inside = fs::read_dir(&folder).map_err(|error| told(&folder, &error))?;
    // One that was killed leaves the mark's draft at most.
    let draft = |one: &fs::DirEntry| {
        let name = one.file_name().to_string_lossy().into_owned();
        name.starts_with(&format!("{MARK}.")) && one.file_type().is_ok_and(|kind| kind.is_file())
    };
    if !inside.all(|one| one.is_ok_and(|one| draft(&one))) {
        return Err(format!(
            "{} is not marked as the folder of {}; look at it and remove it",
            folder.display(),
            clone.display()
        ));
    }
    write_whole(&folder.join(MARK), &clone.display().to_string())
}

/// The repository in a folder. Each command names it, so that git never takes one further
/// up for a broken one.
struct Own<'a> {
    host: &'a dyn Host,
    tree: PathBuf,
}

impl Own<'_> {
    fn git(&self, arguments: &[&str]) -> Result<String, String> {
        let work = format!("--work-tree={}", self.tree.display());
        let repository = format!("--git-dir={}/.git", self.tree.display());
        let own = [&repository, &work, "-c", "core.hooksPath=/dev/null"];
        let all = [&own[..], &["-c", "protocol.version=2"], arguments].concat();
        Git::new(self.host, &self.tree).git(&all)
    }

    /// Have the repository, empty or as it was left, with these addresses of `origin`.
    fn begin(&self, origin: &str) -> Result<(), String> {
        let repository = self.tree.join(".git");
        // Each of them would lead git to another repository.
        let leads = ["commondir", "objects/info/alternates"];
        if !is_directory(&repository) || leads.iter().any(|one| repository.join(one).exists()) {
            remove(&repository)?;
        }
        have_directory(&repository)?;
        // It also mends one whose first `init` was killed.
        self.git(&["init", "--quiet", "--template="])?;
        self.git(&["config", "gc.auto", "0"])?;
        for (name, address) in ["url", "pushurl"].iter().zip(origin.lines()) {
            self.git(&["config", &format!("remote.origin.{name}"), address])?;
        }
        Ok(())
    }

    fn take(&self, from: &Path, what: &str) -> Result<(), String> {
        let fetch = ["fetch", "--quiet", "--no-tags", "--no-write-fetch-head"];
        self.git(&[&fetch[..], &[&from.display().to_string(), what]].concat())?;
        Ok(())
    }

    /// Have the repository, with the `commit` of `request` and the `origin/main` of `clone`.
    fn fetch(&self, clone: &Path, request: &Request, commit: &str) -> Result<(), String> {
        let origin = origin_of(request, commit);
        let origin = fs::read_to_string(&origin).map_err(|error| told(&origin, &error))?;
        self.begin(&origin)?;
        self.take(clone, MAIN)?;
        let bundle = bundle_of(request, commit);
        if bundle.exists() {
            self.take(&bundle, "HEAD")?;
        }
        Ok(())
    }

    /// Take away the lock of a git that was killed.
    fn unlock(&self) -> Result<(), String> {
        if !is_directory(&self.tree.join(".git")) {
            return Ok(());
        }
        let lock = self.tree.join(".git/index.lock");
        // One that a killed worker had started can go on for some seconds.
        for _ in 0..10 {
            if lock.exists() {
                self.host.sleep(LOCKED);
            }
        }
        remove(&lock)
    }

    /// Bring the files to `commit`, with nothing beside them but `target`.
    fn moves(&self, commit: &str) -> Result<(), String> {
        self.git(&["checkout", "--quiet", "--detach", "--force", commit])?;
        self.git(&["clean", "--quiet", "-ffdx", "--exclude=/target"])?;
        let head = self.git(&["rev-parse", "HEAD"])?;
        let changes = self.git(&["status", "--porcelain", "--untracked-files=normal"])?;
        // `status` tells nothing of a file that is marked as unchanged or as left out.
        let files = self.git(&["ls-files", "-v"])?;
        if head != commit || !changes.is_empty() || !files.lines().all(|one| one.starts_with("H "))
        {
            return Err(format!("it is not as {commit} after a checkout"));
        }
        Ok(())
    }
}

/// Where `make push-check` looks at what `clone` has pushed.
pub fn pushed(state: &Path, clone: &Path) -> PathBuf {
    folder(state, clone).join(PUSHED)
}

/// Bring that to `commit`, which the clone has. The caller holds the lock of the clone's
/// push-check, so nobody else works there. Git leaves a file alone that doesn't change, so
/// the next build is a short one.
pub fn prepare_pushed(
    host: &dyn Host,
    queue: &Queue,
    clone: &Path,
    commit: &str,
) -> Result<PathBuf, String> {
    have_folder(queue, clone)?;
    let own = Own {
        host,
        tree: pushed(&queue.root, clone),
    };
    // Tests ask their checkout which repository it is.
    let origin = origin(&Git::new(host, clone), clone)?;
    let bring = || {
        have_directory(&own.tree)?;
        own.unlock()?;
        own.begin(&origin)?;
        own.take(clone, MAIN)?;
        own.take(clone, commit)?;
        own.moves(commit)
    };
    if bring().is_err() {
        remove(&own.tree)?;
        bring()?;
    }
    Ok(own.tree)
}

/// Bring the folder of `clone` to `commit`, which `request` holds. It takes `program`, which
/// its test programs are listed with. The caller has the turn, so nobody else works there. It says why it had to
/// make the repository anew, if it had to.
pub fn prepare(
    host: &dyn Host,
    queue: &Queue,
    clone: &Path,
    request: &Request,
    commit: &str,
    program: &Path,
) -> Result<Option<String>, String> {
    have_folder(queue, clone)?;
    let own = Own {
        host,
        tree: tree(queue, clone),
    };
    have_directory(&own.tree)?;
    own.unlock()?;
    let fetched = || {
        own.fetch(clone, request, commit)
            .and_then(|()| own.moves(commit))
    };
    let anew = if let Err(why) = fetched() {
        // All but what it has built, which is worth minutes.
        for one in fs::read_dir(&own.tree).map_err(|error| told(&own.tree, &error))? {
            let one = one.map_err(|error| told(&own.tree, &error))?;
            if one.file_name() != TARGET {
                remove(&one.path())?;
            }
        }
        fetched()?;
        Some(why)
    } else {
        None
    };
    let target = own.tree.join(TARGET);
    let tools = target.join("validate");
    let build = own.tree.join(BUILD);
    for one in [&target, &tools, &build] {
        have_directory(one)?;
        remove_links(one)?;
    }
    let debug = build.join("debug");
    if debug.exists() {
        remove_links(&debug)?;
    }
    let copy = tools.join("larch-validate");
    // A new file: macOS ends a program whose file was written over.
    remove(&copy)?;
    fs::copy(program, &copy).map_err(|error| told(&copy, &error))?;
    Ok(anew)
}

/// Remove the builds with coverage of the clone, once its folder has a larch without. Nothing
/// here uses them any more, so it doesn't matter whether that build is whole.
pub fn remove_old_build(queue: &Queue, clone: &Path) -> Result<bool, String> {
    let own = tree(queue, clone);
    if !own.join(BUILD).join("debug/larch").is_file() {
        return Ok(false);
    }
    let mut removed = false;
    for root in [clone, &own] {
        let old = root.join(OLD_BUILD);
        if [root, &root.join(TARGET), &old]
            .into_iter()
            .all(is_directory)
        {
            remove(&old)?;
            removed = true;
        }
    }
    Ok(removed)
}

/// Remove a folder that has its mark. The mark goes last, so that a removal that is broken
/// off can go on later.
fn discard(folder: &Path) -> Result<(), String> {
    remove(&folder.join(TREE))?;
    remove(folder)
}

/// Remove the folder of `clone`, unless a validation of the clone is under way or waits, or
/// a push-check runs.
/// The caller has the turn.
pub fn remove_of(queue: &Queue, clone: &Path) -> Result<bool, String> {
    let folder = folder(&queue.root, clone);
    let mut gone = folder.clone().into_os_string();
    gone.push(GONE);
    let gone = PathBuf::from(gone);
    if clone_of(&gone).as_deref() == Some(clone) {
        discard(&gone)?;
    }
    {
        // No request comes between the look and the new name.
        let _lock = queue.lock()?;
        if clone_of(&folder).as_deref() != Some(clone) {
            return Ok(false);
        }
        if queue.has_live_of(clone)? {
            return Err("a validation of this clone runs or waits".to_owned());
        }
        let pushes = clone.join(push::DIRECTORY);
        let pushes = is_directory(&pushes)
            .then(|| try_lock(&pushes.join("lock")))
            .transpose()?;
        if matches!(pushes, Some(None)) {
            return Err("a push-check of this clone runs".to_owned());
        }
        fs::rename(&folder, &gone).map_err(|error| told(&folder, &error))?;
    }
    discard(&gone).map(|()| true)
}

/// Remove the folders of clones that are gone, and what a removal has left. It says which.
/// The caller has the turn.
pub fn remove_left(queue: &Queue) -> Vec<String> {
    let trees = queue.root.join(TREES);
    if !is_directory(&trees) {
        return Vec::new();
    }
    let mut said = Vec::new();
    for entry in fs::read_dir(trees).into_iter().flatten().flatten() {
        let found = entry.path();
        let Some(clone) = clone_of(&found) else {
            continue;
        };
        let own = folder(&queue.root, &clone);
        let removed = if found == own {
            let there = fs::symlink_metadata(&clone);
            if !there.is_err_and(|error| error.kind() == ErrorKind::NotFound) {
                continue;
            }
            remove_of(queue, &clone)
        } else if found.as_os_str().to_string_lossy() == format!("{}{GONE}", own.display()) {
            discard(&found).map(|()| true)
        } else {
            // Somebody moved or named it themselves.
            continue;
        };
        match removed {
            Ok(true) => said.push(format!("removed the folder of {}", clone.display())),
            Ok(false) => {}
            Err(why) => said.push(format!("kept the folder of {}: {why}", clone.display())),
        }
    }
    said
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::starts;
    use crate::host::{CALL, Machine, Step};
    use crate::queue::Class;

    fn ask(at: &Path, arguments: &[&str]) -> (Option<i32>, String) {
        let user = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
        let all = [
            &["git"],
            &user[..],
            &["-c", "commit.gpgsign=false"],
            arguments,
        ]
        .concat();
        HOST.capture(&Step::new("git", at, &all)).expect("git")
    }

    fn run(at: &Path, arguments: &[&str]) -> String {
        let (code, text) = ask(at, arguments);
        assert_eq!(code, Some(0), "{arguments:?}: {text}");
        text.trim().to_owned()
    }

    /// A clone that is a linked worktree itself, with the commits One and Two on its branch.
    struct Scene {
        _home: tempfile::TempDir,
        home: PathBuf,
        queue: Queue,
        clone: PathBuf,
    }

    const HOST: Machine = Machine {
        own_groups: true,
        answer_within: CALL,
    };

    impl Scene {
        fn new() -> Self {
            let directory = tempfile::tempdir().expect("home");
            let home = directory.path().canonicalize().expect("home");
            let (main, clone) = (home.join("main"), home.join("clone"));
            fs::create_dir(&main).expect("directory");
            run(&main, &["init", "--quiet"]);
            fs::write(main.join(".gitignore"), "target\n").expect("file");
            fs::write(main.join("a"), "1").expect("file");
            run(&main, &["add", "."]);
            run(&main, &["commit", "--quiet", "--message", "One"]);
            run(&main, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
            run(
                &main,
                &["config", "remote.origin.url", "https://u:token@localhost/x"],
            );
            run(
                &main,
                &["worktree", "add", "--quiet", "-b", "b", "../clone"],
            );
            fs::write(clone.join("a"), "2").expect("file");
            run(&clone, &["commit", "--quiet", "--all", "--message", "Two"]);
            Self {
                queue: Queue::open(home.join("state")).expect("queue"),
                _home: directory,
                home,
                clone,
            }
        }

        /// A request for what the clone is at.
        fn ask(&self) -> Request {
            let commit = run(&self.clone, &["rev-parse", "HEAD"]);
            fs::create_dir_all(self.clone.join("target/validate")).expect("directory");
            let asked = Asked::take(&HOST, &self.clone, &commit).expect("asked");
            let (request, _) = self
                .queue
                .add(&commit, Class::Validation, 0)
                .expect("request");
            asked.give(&request).expect("given");
            request
        }

        fn prepare(&self, request: &Request) -> Result<Option<String>, String> {
            let program = std::env::current_exe().expect("a program");
            let commit = &request.identity;
            prepare(&HOST, &self.queue, &self.clone, request, commit, &program)
        }

        /// What `a` holds in the folder, once that is whole and on no branch.
        fn a(&self) -> String {
            let tree = tree(&self.queue, &self.clone);
            assert_eq!(run(&tree, &["status", "--porcelain"]), "");
            assert_eq!(run(&tree, &["branch", "--show-current"]), "");
            fs::read_to_string(tree.join("a")).expect("a")
        }
    }

    #[test]
    fn what_was_pushed_is_there_whatever_the_clone_does() {
        let _alone = starts();
        let scene = Scene::new();
        let two = run(&scene.clone, &["rev-parse", "HEAD"]);
        fs::write(scene.clone.join("a"), "an edit").expect("file");
        let prepare = |commit: &str| {
            let tree = prepare_pushed(&HOST, &scene.queue, &scene.clone, commit).expect("a tree");
            assert_eq!(tree, pushed(&scene.queue.root, &scene.clone));
            fs::read_to_string(tree.join("a")).expect("a")
        };
        assert_eq!(prepare(&two), "2");
        let tree = pushed(&scene.queue.root, &scene.clone);
        let origin = run(&tree, &["remote", "get-url", "origin"]);
        assert_eq!(origin, "https://localhost/x", "without its login");
        let written = || fs::metadata(tree.join("a")).and_then(|a| a.modified());
        let first = written().expect("a time");
        fs::write(tree.join("left"), "").expect("file");
        run(
            &scene.clone,
            &[
                "commit",
                "--quiet",
                "--amend",
                "--all",
                "--message",
                "Three",
            ],
        );
        assert_eq!(
            prepare(&two),
            "2",
            "an amend takes it from the branch alone"
        );
        assert_eq!(
            written().expect("a time"),
            first,
            "Cargo builds little again"
        );
        assert!(!tree.join("left").exists());
        fs::write(tree.join(".git/HEAD"), "broken").expect("file");
        assert_eq!(
            prepare(&run(&scene.clone, &["rev-parse", "HEAD"])),
            "an edit"
        );

        let marks = scene.clone.join(push::DIRECTORY);
        fs::create_dir_all(&marks).expect("directory");
        let runs = try_lock(&marks.join("lock")).expect("a lock");
        assert!(remove_of(&scene.queue, &scene.clone).is_err() && tree.exists());
        drop(runs);
        assert_eq!(remove_of(&scene.queue, &scene.clone), Ok(true));
        assert!(!tree.exists());
    }

    #[test]
    fn no_secret_of_an_address_is_taken_over() {
        for (address, taken) in [
            ("https://github.com/o/r.git", "https://github.com/o/r.git"),
            ("HTTPS://token@github.com/o/r", "HTTPS://github.com/o/r"),
            ("https://token@github.com/o/r", "https://github.com/o/r"),
            (
                "https://u:token@github.com/o/r@1",
                "https://github.com/o/r@1",
            ),
            ("ssh://git:x@github.com/o/r", "ssh://git@github.com/o/r"),
            ("git@github.com:o/r.git", "git@github.com:o/r.git"),
            ("/a/path@1", "/a/path@1"),
        ] {
            assert_eq!(without_secret(address).as_deref(), Ok(taken));
        }
        assert!(without_secret("https://localhost/x?key=1").is_err());
    }

    #[test]
    fn a_folder_has_the_commit_alone_whatever_was_left_in_it() {
        let _alone = starts();
        let scene = Scene::new();
        let tree = tree(&scene.queue, &scene.clone);
        let two = &scene.ask();
        run(&scene.clone, &["checkout", "--quiet", "--detach", "HEAD~1"]);
        // This one is on `origin/main` already.
        let one = &scene.ask();
        let bundled = |request: &Request| bundle_of(request, &request.identity).exists();
        assert!(bundled(two) && !bundled(one));
        run(&scene.clone, &["checkout", "--quiet", "b"]);
        fs::write(scene.clone.join("a"), "an edit").expect("file");
        assert_eq!(scene.prepare(one), Ok(None));
        assert_eq!(scene.a(), "1");
        let edit = fs::read_to_string(scene.clone.join("a"));
        assert_eq!(edit.expect("a"), "an edit");
        for name in ["url", "pushurl"] {
            let url = run(
                &tree,
                &["config", "--local", &format!("remote.origin.{name}")],
            );
            assert_eq!(url, "https://localhost/x");
        }
        assert!(!tree.join(".git/hooks").exists());

        // The build stays and the rest goes. Some of it takes a new repository.
        let build = tree.join(BUILD).join("debug");
        fs::create_dir_all(&build).expect("directory");
        let git = tree.join(".git");
        let elsewhere = scene.home.join("elsewhere");
        fs::create_dir(&elsewhere).expect("directory");
        fs::write(elsewhere.join("larch-validate"), "theirs").expect("file");
        let tools = tree.join("target/validate");
        let harm: [(bool, &dyn Fn()); 8] = [
            (false, &|| fs::write(tree.join("a"), "left").expect("file")),
            (false, &|| {
                fs::write(tree.join("new"), "left").expect("file");
            }),
            (false, &|| {
                fs::write(git.join("index.lock"), "").expect("file");
            }),
            (false, &|| {
                fs::remove_dir_all(&tools).expect("gone");
                std::os::unix::fs::symlink(&elsewhere, &tools).expect("a link");
            }),
            (false, &|| fs::remove_dir_all(&git).expect("gone")),
            (false, &|| {
                fs::remove_dir_all(&git).expect("gone");
                fs::copy(scene.clone.join(".git"), &git).expect("a file");
            }),
            (true, &|| fs::write(git.join("config"), "[").expect("file")),
            (true, &|| {
                run(&tree, &["update-index", "--skip-worktree", "a"]);
                fs::remove_file(tree.join("a")).expect("gone");
            }),
        ];
        for (case, (anew, harm)) in harm.into_iter().enumerate() {
            harm();
            let prepared = scene.prepare(two).expect("a tree");
            assert_eq!(prepared.is_some(), anew, "{case}: {prepared:?}");
            assert_eq!(scene.a(), "2", "{case}");
            assert!(build.exists() && !tree.join("new").exists(), "{case}");
        }
        assert_eq!(run(&scene.clone, &["branch", "--show-current"]), "b");
        let theirs = fs::read_to_string(elsewhere.join("larch-validate"));
        assert_eq!(theirs.expect("a file"), "theirs");
    }

    #[test]
    fn an_asked_commit_outlives_an_amend_and_the_clean_up_of_the_clone() {
        let _alone = starts();
        let scene = Scene::new();
        let two = &scene.ask();
        let amend = ["commit", "--quiet", "--amend", "--message", "Other"];
        run(&scene.clone, &amend);
        run(&scene.clone, &["reflog", "expire", "--expire=now", "--all"]);
        run(&scene.clone, &["gc", "--quiet", "--prune=now"]);
        let (there, _) = ask(&scene.clone, &["cat-file", "-e", &two.identity]);
        assert_ne!(there, Some(0), "git kept it");
        assert_eq!(scene.prepare(two), Ok(None));
        assert_eq!(scene.a(), "2");
        // Nor does it go with the folder's repository.
        fs::write(tree(&scene.queue, &scene.clone).join(".git/config"), "[").expect("file");
        assert!(scene.prepare(two).expect("a tree").is_some());
        assert_eq!(scene.a(), "2");
    }

    #[test]
    fn only_a_marked_folder_whose_clone_is_gone_and_asks_nothing_is_removed() {
        let _alone = starts();
        let scene = Scene::new();
        let (queue, clone) = (&scene.queue, &scene.clone);
        let folder = folder(&queue.root, clone);
        let trees = queue.root.join(TREES);
        fs::create_dir_all(folder.join("somebody's")).expect("directory");
        let asked = scene.ask();
        let why = scene.prepare(&asked).expect_err("no mark");
        assert!(why.contains("is not marked"), "{why}");
        fs::rename(folder.join("somebody's"), trees.join("somebody's")).expect("moved");
        assert_eq!(scene.prepare(&asked), Ok(None));

        // The build of an older larch-validate goes once this one has its own.
        let old = [clone.join(OLD_BUILD), folder.join(TREE).join(OLD_BUILD)];
        for old in &old {
            fs::create_dir_all(old).expect("directory");
        }
        assert_eq!(remove_old_build(queue, clone), Ok(false));
        let debug = folder.join(TREE).join(BUILD).join("debug");
        fs::create_dir_all(&debug).expect("directory");
        assert_eq!(remove_old_build(queue, clone), Ok(false));
        fs::write(debug.join("larch"), "").expect("file");
        assert_eq!(remove_old_build(queue, clone), Ok(true));
        assert!(!old.iter().any(|old| old.exists()) && clone.join("a").exists());
        assert!(debug.join("larch").exists());
        assert_eq!(remove_old_build(queue, clone), Ok(false));

        assert!(remove_left(queue).is_empty() && folder.exists());
        let (request, alive) = queue.add("x", Class::Validation, 0).expect("request");
        write_whole(&request.path("clone"), &clone.display().to_string()).expect("clone");
        fs::remove_dir_all(clone).expect("gone");
        assert!(remove_left(queue)[0].starts_with("kept the folder"));
        drop(alive);
        assert!(folder.exists());
        // A removal that was broken off goes on, and nothing without the mark goes.
        let left = trees.join(format!("{}{GONE}", folder.display()));
        fs::rename(&folder, &left).expect("moved");
        assert!(remove_left(queue)[0].starts_with("removed the folder"));
        assert!(!left.exists() && trees.join("somebody's").exists());
    }
}
