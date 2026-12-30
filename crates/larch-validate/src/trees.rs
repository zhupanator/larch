//! The folder in which the validations of a clone run, so that its checkout is free as soon
//! as one is asked.
//!
//! `~/.cache/larch-validate/trees/<name of the clone>-<hash of its path>/` has:
//!
//! - `clone`: the path of the clone. Nothing is ever removed of a folder without it.
//! - `tree/`: a git worktree of the clone, on no branch, with its own `target`.
//! - `target/`: that `target`, for the moment in which the worktree is made anew.
//!
//! It is not inside the clone, since Cargo reads the settings of each directory above it:
//! those of the clone as it is now would apply too, and not only the commit's.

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

/// The coverage build of a larch-validate that still ran in the clone itself.
const OLD_BUILD: &str = "target/llvm-cov-target";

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

/// The worktree in which `clone` validates.
pub fn tree(queue: &Queue, clone: &Path) -> PathBuf {
    folder(queue, clone).join(TREE)
}

/// Bring the worktree of `clone` to `commit`, with nothing beside it but its `target`.
/// It takes `program`, which its test programs are listed with. The caller has the turn,
/// so nobody else works there.
pub fn prepare(
    host: &dyn Host,
    queue: &Queue,
    clone: &Path,
    commit: &str,
    program: &Path,
) -> Result<PathBuf, String> {
    let folder = folder(queue, clone);
    let (tree, kept) = (folder.join(TREE), folder.join(TARGET));
    fs::create_dir_all(&folder).map_err(|error| told(&folder, &error))?;
    match clone_of(&folder) {
        Some(other) if other != clone => {
            return Err(format!("{} is of {}", folder.display(), other.display()));
        }
        Some(_) => {}
        None => write_whole(&folder.join(MARK), &clone.display().to_string())?,
    }
    let git = Git::new(host, clone);
    if !git.moves(&tree, commit) {
        // What it has built is worth minutes.
        let target = tree.join(TARGET);
        if is_directory(&tree) && is_directory(&target) {
            remove(&kept)?;
            fs::rename(&target, &kept).map_err(|error| told(&target, &error))?;
        }
        remove(&tree)?;
        git.add_tree(&tree, commit)?;
        if is_directory(&kept) {
            fs::rename(&kept, &target).map_err(|error| told(&target, &error))?;
        }
    }
    let own = tree.join("target/validate/larch-validate");
    let parent = own.parent().unwrap_or(&tree);
    fs::create_dir_all(parent).map_err(|error| told(parent, &error))?;
    // A new file: macOS ends a program whose file was written over.
    remove(&own)?;
    fs::copy(program, &own).map_err(|error| told(&own, &error))?;
    Ok(tree)
}

/// Remove the coverage build in the clone itself, once its worktree has one.
pub fn remove_old_build(queue: &Queue, clone: &Path) -> Result<bool, String> {
    let old = clone.join(OLD_BUILD);
    let stands = is_directory(&tree(queue, clone).join(OLD_BUILD).join("debug"));
    if !stands || !is_directory(&old) {
        return Ok(false);
    }
    remove(&old).map(|()| true)
}

/// Remove the folder of `clone`, with git's record of its worktree, unless a validation of
/// the clone is under way or waits.
pub fn remove_of(host: &dyn Host, queue: &Queue, clone: &Path) -> Result<bool, String> {
    let folder = folder(queue, clone);
    if clone_of(&folder).as_deref() != Some(clone) {
        return Ok(false);
    }
    if queue.has_live_of(clone)? {
        return Err("a validation of this clone runs or waits".to_owned());
    }
    let tree = folder.join(TREE);
    // Of a clone that is gone, the repository can still be there: it was a worktree itself.
    let repository = Git::common_of(&tree);
    remove(&folder)?;
    if let Some(repository) = repository.filter(|one| one.is_dir()) {
        Git::new(host, &repository).forget_tree(&tree)?;
    }
    Ok(true)
}

/// Remove the folders of clones that are gone. It says which.
pub fn remove_left(host: &dyn Host, queue: &Queue) -> Vec<String> {
    let entries = fs::read_dir(queue.root.join(TREES));
    let gone = entries
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let folder = entry.ok()?.path();
            let clone = clone_of(&folder)?;
            // Not a folder that somebody moved or named themselves.
            (folder == self::folder(queue, &clone)).then_some(clone)
        })
        .filter(|clone| {
            let found = fs::symlink_metadata(clone);
            found.is_err_and(|error| error.kind() == ErrorKind::NotFound)
        });
    gone.filter_map(|clone| match remove_of(host, queue, &clone) {
        Ok(true) => Some(format!("removed the folder of {}", clone.display())),
        Ok(false) => None,
        Err(why) => Some(format!("kept the folder of {}: {why}", clone.display())),
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::starts;
    use crate::host::{CALL, Machine};
    use crate::queue::Class;
    use std::process::Command;

    fn run(at: &Path, arguments: &[&str]) -> String {
        let ended = Command::new("git")
            .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(arguments)
            .current_dir(at)
            .output()
            .expect("git");
        assert!(ended.status.success(), "{arguments:?}: {ended:?}");
        String::from_utf8(ended.stdout)
            .expect("text")
            .trim()
            .to_owned()
    }

    /// It needs a real git: what is tested is what git leaves and refuses.
    #[test]
    fn a_folder_has_the_commit_alone_and_goes_with_its_clone() {
        let _alone = starts();
        let home = tempfile::tempdir().expect("home");
        let home = home.path().canonicalize().expect("home");
        let queue = Queue::open(home.join("state")).expect("queue");
        let host = Machine {
            own_groups: true,
            answer_within: CALL,
        };
        let (main, clone) = (home.join("main"), home.join("clone"));
        fs::create_dir(&main).expect("directory");
        run(&main, &["init", "--quiet"]);
        fs::write(main.join(".gitignore"), "target\n").expect("file");
        fs::write(main.join("a"), "1").expect("file");
        run(&main, &["add", "."]);
        run(&main, &["commit", "--quiet", "--message", "One"]);
        run(
            &main,
            &["worktree", "add", "--quiet", "-b", "b", "../clone"],
        );
        let one = run(&clone, &["rev-parse", "HEAD"]);
        fs::write(clone.join("a"), "2").expect("file");
        run(&clone, &["commit", "--quiet", "--all", "--message", "Two"]);
        let two = run(&clone, &["rev-parse", "HEAD"]);
        fs::write(clone.join("a"), "an edit").expect("file");

        let program = std::env::current_exe().expect("a program");
        let to = |commit: &str| prepare(&host, &queue, &clone, commit, &program);
        let tree = to(&one).expect("a tree");
        let state = |tree: &Path| {
            let a = fs::read_to_string(tree.join("a")).expect("a");
            (
                a,
                run(tree, &["status", "--porcelain"]),
                run(tree, &["branch", "--show-current"]),
            )
        };
        let clean = |a: &str| (a.to_owned(), String::new(), String::new());
        assert_eq!(state(&tree), clean("1"));
        assert_eq!(fs::read_to_string(clone.join("a")).expect("a"), "an edit");

        // Whatever a killed run has left, the build stays and the rest goes.
        let build = tree.join("target/llvm-cov-target/debug");
        fs::create_dir_all(&build).expect("directory");
        let git_dir = PathBuf::from(run(&tree, &["rev-parse", "--absolute-git-dir"]));
        let harm: [&dyn Fn(); 5] = [
            &|| fs::write(tree.join("a"), "left").expect("file"),
            &|| fs::write(tree.join("new"), "left").expect("file"),
            &|| fs::write(git_dir.join("index.lock"), "").expect("file"),
            &|| fs::remove_file(tree.join(".git")).expect("gone"),
            &|| fs::remove_dir_all(&git_dir).expect("gone"),
        ];
        for harm in harm {
            harm();
            assert_eq!(to(&two).as_ref(), Ok(&tree));
            assert_eq!(state(&tree), clean("2"));
            assert!(build.exists() && !tree.join("new").exists());
        }
        // A link in the place of the tree is removed, and not what it leads to.
        let elsewhere = home.join("elsewhere");
        fs::rename(&tree, &elsewhere).expect("moved");
        std::os::unix::fs::symlink(&elsewhere, &tree).expect("a link");
        assert_eq!(to(&two).as_ref(), Ok(&tree));
        assert!(is_directory(&tree) && elsewhere.join("a").exists());

        // The build of an older larch-validate goes once this one has its own.
        let old = clone.join(OLD_BUILD);
        fs::create_dir_all(&old).expect("directory");
        assert_eq!(remove_old_build(&queue, &clone), Ok(false));
        fs::create_dir_all(&build).expect("directory");
        assert_eq!(remove_old_build(&queue, &clone), Ok(true));
        assert!(!old.exists() && clone.join("a").exists());

        // Its folder stays while the clone is there, and while a request of it lives.
        let trees = tree.parent().and_then(Path::parent).expect("trees");
        fs::create_dir(trees.join("somebody's")).expect("directory");
        assert!(remove_left(&host, &queue).is_empty() && tree.exists());
        let (request, alive) = queue.add("x", Class::Validation, 0).expect("request");
        write_whole(&request.path("clone"), &clone.display().to_string()).expect("clone");
        fs::remove_dir_all(&clone).expect("gone");
        assert!(remove_left(&host, &queue)[0].starts_with("kept the folder"));
        drop(alive);
        assert!(remove_left(&host, &queue)[0].starts_with("removed the folder"));
        assert!(!tree.exists() && trees.join("somebody's").exists());
        let records = run(&main, &["worktree", "list", "--porcelain"]);
        assert!(!records.contains("/trees/"), "{records}");
    }
}
