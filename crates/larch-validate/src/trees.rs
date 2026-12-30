//! The folder in which the validations of a clone run, so that its checkout is free as soon
//! as one is asked.
//!
//! `~/.cache/larch-validate/trees/<name of the clone>-<hash of its path>/` has:
//!
//! - `clone`: the path of the clone. Without it nothing in the folder is touched.
//! - `tree/`: a small repository of its own, on no branch, with its own `target`. It gets
//!   the asked commit at once and never cleans up, so a commit that the clone gives up by
//!   an amend or a rebase stays until its turn.
//!
//! The folder is not inside the clone, since Cargo reads the settings of each directory
//! above it: those of the clone as it is now would apply too, and not only the commit's.

use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::git::Git;
use crate::host::Host;
use crate::queue::{Queue, write_whole};

/// Beside `requests/`.
const TREES: &str = "trees";
const MARK: &str = "clone";
const TREE: &str = "tree";
const TARGET: &str = "target";
/// Ends the name of a folder that is being removed.
const GONE: &str = ".gone";

/// The coverage build of a larch-validate that still ran in the clone itself.
const OLD_BUILD: &str = "target/llvm-cov-target";

/// The addresses of the clone's remote. They are all that is taken over of its settings:
/// where it may not push, its folder may not either.
const ADDRESSES: [&str; 2] = ["remote.origin.url", "remote.origin.pushurl"];

/// `address` without a password or token in it. Git asks its credential helper then.
fn without_secret(address: &str) -> String {
    let Some((scheme, rest)) = address.split_once("://") else {
        return address.to_owned();
    };
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let Some((user, host)) = host.rsplit_once('@') else {
        return address.to_owned();
    };
    let user = user.split(':').next().unwrap_or_default();
    if scheme.starts_with("http") {
        return format!("{scheme}://{host}{path}");
    }
    format!("{scheme}://{user}@{host}{path}")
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
        Err(error) if error.kind() != ErrorKind::NotFound => Err(told(path, &error)),
        _ => Ok(()),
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

/// The folder of `clone`, whether it is there or not.
fn folder(queue: &Queue, clone: &Path) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    clone.hash(&mut hasher);
    let name = clone.file_name().unwrap_or_default().to_string_lossy();
    let name = format!("{name}-{:016x}", hasher.finish());
    queue.root.join(TREES).join(name)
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
    folder(queue, clone).join(TREE)
}

/// Have the folder of `clone` with its mark. One that is there without it is somebody's.
fn have_folder(queue: &Queue, clone: &Path) -> Result<(), String> {
    let _lock = queue.lock()?;
    let folder = folder(queue, clone);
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
    // A start that was killed leaves the mark's draft at most.
    let draft = format!("{MARK}.");
    if !inside.all(|one| one.is_ok_and(|one| one.file_name().to_string_lossy().starts_with(&draft)))
    {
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
    /// `arguments` begin with the command.
    fn ask(&self, arguments: &[&str]) -> Result<(Option<i32>, String), String> {
        let work = format!("--work-tree={}", self.tree.display());
        let repository = format!("--git-dir={}/.git", self.tree.display());
        let own = [&repository, &work, "-c", "core.hooksPath=/dev/null"];
        let all = [&own[..], &["-c", "protocol.version=2"], arguments].concat();
        Git::new(self.host, &self.tree).ask("git", &all)
    }

    fn git(&self, arguments: &[&str]) -> Result<String, String> {
        match self.ask(arguments)? {
            (Some(0), text) => Ok(text.trim_end().to_owned()),
            // Not the arguments: a remote's address can hold a credential.
            (_, text) => Err(format!("git {} failed: {}", arguments[0], text.trim())),
        }
    }

    /// Have the repository, with `commit` and `origin/main` of `clone`.
    fn fetch(&self, clone: &Path, commit: &str) -> Result<(), String> {
        have_directory(&self.tree)?;
        // It also mends one whose first `init` was killed.
        self.git(&["init", "--quiet", "--template="])?;
        // What no branch leads to must stay, however long its request waits.
        let mut settings = vec![("gc.auto", "0".to_owned())];
        for name in ADDRESSES {
            let found = Git::new(self.host, clone).ask("git", &["config", "--get", name])?;
            settings.push((name, without_secret(found.1.trim_end())));
        }
        for (name, value) in settings {
            let (_, now) = self.ask(&["config", "--local", "--get", name])?;
            if now.trim_end() == value {
                continue;
            }
            if value.is_empty() {
                self.git(&["config", "--unset-all", name])?;
            } else {
                self.git(&["config", name, &value])?;
            }
        }
        let clone = clone.display().to_string();
        self.git(&[
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            &clone,
            commit,
            "+refs/remotes/origin/main:refs/remotes/origin/main",
        ])
        .map(drop)
    }

    /// Bring the files to `commit`, with nothing beside them but `target`.
    fn moves(&self, commit: &str) -> Result<(), String> {
        if !is_directory(&self.tree.join(".git")) {
            return Err("it has no repository".to_owned());
        }
        // Nobody else works here, so it is of a git that was killed.
        remove(&self.tree.join(".git/index.lock"))?;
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

fn own<'a>(host: &'a dyn Host, queue: &Queue, clone: &Path) -> Own<'a> {
    Own {
        host,
        tree: tree(queue, clone),
    }
}

/// Give `commit` of `clone` to its folder. This doesn't touch the files there, which a
/// validation can be reading.
pub fn keep(host: &dyn Host, queue: &Queue, clone: &Path, commit: &str) -> Result<(), String> {
    have_folder(queue, clone)?;
    own(host, queue, clone).fetch(clone, commit)
}

/// Bring the folder of `clone` to `commit`. It takes `program`, which its test programs are
/// listed with. The caller has the turn, so nobody else works there. It says why it had to
/// make the repository anew, if it had to.
pub fn prepare(
    host: &dyn Host,
    queue: &Queue,
    clone: &Path,
    commit: &str,
    program: &Path,
) -> Result<Option<String>, String> {
    have_folder(queue, clone)?;
    let own = own(host, queue, clone);
    have_directory(&own.tree)?;
    let fetched = || own.fetch(clone, commit).and_then(|()| own.moves(commit));
    let anew = if own.moves(commit).is_err()
        && let Err(why) = fetched()
    {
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
    have_directory(&target)?;
    have_directory(&tools)?;
    let copy = tools.join("larch-validate");
    // A new file: macOS ends a program whose file was written over.
    remove(&copy)?;
    fs::copy(program, &copy).map_err(|error| told(&copy, &error))?;
    Ok(anew)
}

/// Remove the coverage build in the clone itself, once its folder has one.
pub fn remove_old_build(queue: &Queue, clone: &Path) -> Result<bool, String> {
    let old = clone.join(OLD_BUILD);
    let stands = is_directory(&tree(queue, clone).join(OLD_BUILD).join("debug"));
    if !stands || !is_directory(&clone.join(TARGET)) || !is_directory(&old) {
        return Ok(false);
    }
    remove(&old).map(|()| true)
}

/// Remove a folder that has its mark. The mark goes last, so that a removal that is broken
/// off can go on later.
fn discard(folder: &Path) -> Result<(), String> {
    remove(&folder.join(TREE))?;
    remove(folder)
}

/// Remove the folder of `clone`, unless a validation of the clone is under way or waits.
/// The caller has the turn.
pub fn remove_of(queue: &Queue, clone: &Path) -> Result<bool, String> {
    let folder = folder(queue, clone);
    let mut gone = folder.clone().into_os_string();
    gone.push(GONE);
    let gone = PathBuf::from(gone);
    if clone_of(&gone).is_some() {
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
        let own = folder(queue, &clone);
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
        commits: [String; 2],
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
            run(&main, &["config", "remote.origin.url", "/nowhere"]);
            run(
                &main,
                &["worktree", "add", "--quiet", "-b", "b", "../clone"],
            );
            let one = run(&clone, &["rev-parse", "HEAD"]);
            fs::write(clone.join("a"), "2").expect("file");
            run(&clone, &["commit", "--quiet", "--all", "--message", "Two"]);
            let two = run(&clone, &["rev-parse", "HEAD"]);
            Self {
                queue: Queue::open(home.join("state")).expect("queue"),
                _home: directory,
                home,
                clone,
                commits: [one, two],
            }
        }

        fn prepare(&self, commit: &str) -> Result<Option<String>, String> {
            let program = std::env::current_exe().expect("a program");
            prepare(&HOST, &self.queue, &self.clone, commit, &program)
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
    fn no_secret_of_an_address_is_taken_over() {
        for (address, taken) in [
            ("https://github.com/o/r.git", "https://github.com/o/r.git"),
            ("https://token@github.com/o/r", "https://github.com/o/r"),
            (
                "https://u:token@github.com/o/r@1",
                "https://github.com/o/r@1",
            ),
            ("ssh://git:x@github.com/o/r", "ssh://git@github.com/o/r"),
            ("git@github.com:o/r.git", "git@github.com:o/r.git"),
            ("/a/path@1", "/a/path@1"),
        ] {
            assert_eq!(without_secret(address), taken);
        }
    }

    #[test]
    fn a_folder_has_the_commit_alone_whatever_was_left_in_it() {
        let _alone = starts();
        let scene = Scene::new();
        let [one, two] = &scene.commits;
        let tree = tree(&scene.queue, &scene.clone);
        fs::write(scene.clone.join("a"), "an edit").expect("file");
        assert_eq!(scene.prepare(one), Ok(None));
        assert_eq!(scene.a(), "1");
        let edit = fs::read_to_string(scene.clone.join("a"));
        assert_eq!(edit.expect("a"), "an edit");
        let url = run(&tree, &["config", "--local", "remote.origin.url"]);
        assert_eq!(url, "/nowhere");
        assert!(!tree.join(".git/hooks").exists());

        // The build stays and the rest goes. Some of it takes a new repository.
        let build = tree.join("target/llvm-cov-target/debug");
        fs::create_dir_all(&build).expect("directory");
        let git = tree.join(".git");
        let elsewhere = scene.home.join("elsewhere");
        fs::create_dir(&elsewhere).expect("directory");
        fs::write(elsewhere.join("larch-validate"), "theirs").expect("file");
        let tools = tree.join("target/validate");
        let harm: [(bool, &dyn Fn()); 7] = [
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
        let theirs = fs::read_to_string(elsewhere.join("larch-validate"));
        assert_eq!(theirs.expect("a file"), "theirs");
    }

    #[test]
    fn an_asked_commit_outlives_an_amend_and_the_clean_up_of_the_clone() {
        let _alone = starts();
        let scene = Scene::new();
        let two = &scene.commits[1];
        keep(&HOST, &scene.queue, &scene.clone, two).expect("kept");
        assert!(!tree(&scene.queue, &scene.clone).join("a").exists());
        let amend = ["commit", "--quiet", "--amend", "--message", "Other"];
        run(&scene.clone, &amend);
        run(&scene.clone, &["reflog", "expire", "--expire=now", "--all"]);
        run(&scene.clone, &["gc", "--quiet", "--prune=now"]);
        let (there, _) = ask(&scene.clone, &["cat-file", "-e", two]);
        assert_ne!(there, Some(0), "git kept it");
        assert_eq!(scene.prepare(two), Ok(None));
        assert_eq!(scene.a(), "2");
    }

    #[test]
    fn only_a_marked_folder_whose_clone_is_gone_and_asks_nothing_is_removed() {
        let _alone = starts();
        let scene = Scene::new();
        let (queue, clone) = (&scene.queue, &scene.clone);
        let folder = folder(queue, clone);
        let trees = queue.root.join(TREES);
        fs::create_dir_all(folder.join("somebody's")).expect("directory");
        let why = scene.prepare(&scene.commits[0]).expect_err("no mark");
        assert!(why.contains("is not marked"), "{why}");
        fs::rename(folder.join("somebody's"), trees.join("somebody's")).expect("moved");
        assert_eq!(scene.prepare(&scene.commits[0]), Ok(None));

        // The build of an older larch-validate goes once this one has its own.
        let old = clone.join(OLD_BUILD);
        fs::create_dir_all(&old).expect("directory");
        assert_eq!(remove_old_build(queue, clone), Ok(false));
        fs::create_dir_all(folder.join(TREE).join(OLD_BUILD).join("debug")).expect("directory");
        assert_eq!(remove_old_build(queue, clone), Ok(true));
        assert!(!old.exists() && clone.join("a").exists());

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
