//! The one owner of "which files did this change touch" (#9970).
//!
//! A list from here is complete. Whatever keeps Git from establishing it is an
//! error with its reason and its remedy, so that no caller can take "unknown"
//! for "nothing changed".

use std::{collections::BTreeSet, fmt, fs, io};

use larch_adapters::GixRepository;
use larch_core::{
    GitPath, Head, ObjectId, Reference, RepositoryRead, RepositoryStatus, Revision, StatusOptions,
};

use crate::hook_commands::repository_path;

const RECORDED_DEFAULT: &str = "refs/remotes/origin/HEAD";
const ORIGIN_REFS: &str = "refs/remotes/origin/";
/// The default branch of a clone that records none.
const ORIGIN_MAIN: &str = "refs/remotes/origin/main";
/// The default branch of a repository that knows no branch of `origin`.
const LOCAL_MAIN: &str = "refs/heads/main";

/// Why the list of changed files is unknown.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ChangedFilesError {
    /// No repository could be opened.
    Repository,
    /// `HEAD` can't be read.
    Head,
    /// The base the caller gave names no commit here.
    BaseNotFound(String),
    /// The caller gave no base, and the default branch can't be told.
    DefaultBranchUnknown,
    /// The base and `HEAD` have no common commit here.
    NoMergeBase(String),
    /// The trees of the merge base and `HEAD` can't be compared.
    TreeComparison,
    /// The state of the working tree can't be read.
    Status,
    /// A changed file that is still there has this name, given lossily, which
    /// isn't UTF-8.
    NameNotUtf8(String),
}

impl ChangedFilesError {
    /// The reason as one machine-readable token.
    #[must_use]
    pub const fn token(&self) -> &'static str {
        match self {
            Self::Repository => "changed-files-no-repository",
            Self::Head => "changed-files-head-unreadable",
            Self::BaseNotFound(_) => "changed-files-base-not-found",
            Self::DefaultBranchUnknown => "changed-files-default-branch-unknown",
            Self::NoMergeBase(_) => "changed-files-no-merge-base",
            Self::TreeComparison => "changed-files-tree-comparison-failed",
            Self::Status => "changed-files-status-unreadable",
            Self::NameNotUtf8(_) => "changed-files-name-not-utf8",
        }
    }
}

impl fmt::Display for ChangedFilesError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the changed files are unknown: ")?;
        match self {
            Self::Repository => formatter
                .write_str("no Git repository could be opened. Run this inside a Git work tree."),
            Self::Head => formatter
                .write_str("HEAD can't be read. Run `git fsck` and repair what it reports."),
            Self::BaseNotFound(base) => write!(
                formatter,
                "the base {base:?} names no commit here. Fetch it, or give a base that exists."
            ),
            Self::DefaultBranchUnknown => formatter.write_str(
                "the default branch can't be told. Run `git remote set-head origin --auto`, or give the base.",
            ),
            Self::NoMergeBase(base) => write!(
                formatter,
                "{base:?} and HEAD have no common commit here. In a shallow clone run `git fetch --unshallow`; otherwise give the base this branch started from."
            ),
            Self::TreeComparison => formatter.write_str(
                "the trees of the merge base and HEAD can't be compared. Run `git fsck`, then `git fetch` for a missing object.",
            ),
            Self::Status => formatter.write_str(
                "the working tree's status can't be read. Run `git status` and repair what it reports; a sparse index needs `git sparse-checkout reapply --no-sparse-index`.",
            ),
            Self::NameNotUtf8(name) => write!(
                formatter,
                "the file name {name:?} isn't UTF-8. Rename the file, and commit the rename if HEAD holds the file."
            ),
        }
    }
}

/// Every path changed since the merge base with `base`: committed, staged,
/// unstaged, conflicted and untracked. With no `base`, the default branch.
///
/// # Errors
/// Returns why the list can't be established completely.
pub fn all_changed_paths(
    repository: &GixRepository,
    base: Option<&str>,
) -> Result<Vec<String>, ChangedFilesError> {
    // The status first: comparing trees reads the index too, and would blame
    // the trees for an index that can't be read.
    let status = worktree_status(repository)?;
    let mut paths = committed_names(repository, base)?;
    paths.extend(tracked_names(repository, &status)?);
    paths.extend(names(repository, &status.untracked)?);
    Ok(paths.into_iter().collect())
}

/// Every path committed since the merge base with `base`.
///
/// # Errors
/// Returns why the list can't be established completely.
pub fn committed_paths(
    repository: &GixRepository,
    base: Option<&str>,
) -> Result<Vec<String>, ChangedFilesError> {
    Ok(committed_names(repository, base)?.into_iter().collect())
}

/// Every tracked path that differs from `HEAD`: staged, unstaged or conflicted.
///
/// # Errors
/// Returns why the list can't be established completely.
pub fn tracked_worktree_paths(
    repository: &GixRepository,
) -> Result<Vec<String>, ChangedFilesError> {
    let status = worktree_status(repository)?;
    Ok(tracked_names(repository, &status)?.into_iter().collect())
}

/// The paths as text. A replaced name would name no file, so one that isn't
/// UTF-8 is refused while its file is still there. Once the change has removed
/// the file, none is left to skip, and the replaced name is listed.
fn names<'a>(
    repository: &GixRepository,
    paths: impl IntoIterator<Item = &'a GitPath>,
) -> Result<BTreeSet<String>, ChangedFilesError> {
    paths
        .into_iter()
        .map(|path| {
            let name = String::from_utf8_lossy(path.as_bytes()).into_owned();
            if std::str::from_utf8(path.as_bytes()).is_err() && still_there(repository, path) {
                return Err(ChangedFilesError::NameNotUtf8(name));
            }
            Ok(name)
        })
        .collect()
}

/// Whether `HEAD`, the index or the working tree may hold `path`: only its
/// absence from all three, told for sure, is a no.
fn still_there(repository: &GixRepository, path: &GitPath) -> bool {
    let in_head = match repository.head() {
        Ok(Head::Symbolic { target, .. } | Head::Detached { target }) => {
            !matches!(repository.blob_id_at_commit(&target, path), Ok(None))
        }
        Ok(Head::Unborn { .. }) => false,
        Err(_) => true,
    };
    in_head
        || repository
            .tracked_paths()
            .map_or(true, |tracked| tracked.contains(path))
        || repository.location().work_dir.is_some_and(|root| {
            !matches!(
                fs::symlink_metadata(repository_path(&root).join(repository_path(path))),
                Err(error) if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                )
            )
        })
}

fn worktree_status(repository: &GixRepository) -> Result<RepositoryStatus, ChangedFilesError> {
    // The lenient reader: a configured filter such as Git LFS doesn't make the
    // names unknown.
    repository
        .local_status(&StatusOptions {
            include_untracked: true,
            ..StatusOptions::default()
        })
        .map_err(|_| ChangedFilesError::Status)
}

fn tracked_names(
    repository: &GixRepository,
    status: &RepositoryStatus,
) -> Result<BTreeSet<String>, ChangedFilesError> {
    let entries = status
        .tree_to_index
        .entries()
        .iter()
        .chain(status.index_to_worktree.entries());
    names(
        repository,
        entries
            // A rename changes its old path too.
            .flat_map(|entry| entry.source_path.iter().chain([&entry.path]))
            .chain(status.unmerged.iter().map(|entry| &entry.path)),
    )
}

fn committed_names(
    repository: &GixRepository,
    base: Option<&str>,
) -> Result<BTreeSet<String>, ChangedFilesError> {
    let head = match repository.head().map_err(|_| ChangedFilesError::Head)? {
        Head::Symbolic { target, .. } | Head::Detached { target } => target,
        // No commit yet. A given base must exist, and shares no commit with it.
        Head::Unborn { .. } => {
            return if base.is_some() {
                let (base_name, _) = resolve_base(repository, base)?;
                Err(ChangedFilesError::NoMergeBase(base_name))
            } else {
                Ok(BTreeSet::new())
            };
        }
    };
    let (base_name, base_id) = resolve_base(repository, base)?;
    let merge_base = repository
        .merge_base(&base_id, &head)
        .map_err(|_| ChangedFilesError::NoMergeBase(base_name))?;
    let old = commit_tree(repository, &merge_base)?;
    let new = commit_tree(repository, &head)?;
    let changed = repository
        .tree_changed_names(&old, &new)
        .map_err(|_| ChangedFilesError::TreeComparison)?;
    names(repository, &changed)
}

/// The merge base of `commit` with the default branch.
///
/// # Errors
/// Returns why it can't be established.
pub fn default_merge_base(
    repository: &GixRepository,
    commit: &ObjectId,
) -> Result<ObjectId, ChangedFilesError> {
    let (name, base) = resolve_base(repository, None)?;
    repository
        .merge_base(&base, commit)
        .map_err(|_| ChangedFilesError::NoMergeBase(name))
}

/// The last commit of `commit`'s history that the default branch of `origin`
/// accepted, or `None` where no branch of `origin` is known: a local branch is no
/// word of anybody but its author.
///
/// # Errors
/// Returns why it can't be established.
pub fn accepted_base(
    repository: &GixRepository,
    commit: &ObjectId,
) -> Result<Option<ObjectId>, ChangedFilesError> {
    let references = repository
        .references()
        .map_err(|_| ChangedFilesError::DefaultBranchUnknown)?;
    if !knows_origin(&references) {
        return Ok(None);
    }
    default_merge_base(repository, commit).map(Some)
}

fn knows_origin(references: &[Reference]) -> bool {
    (references.iter())
        .any(|reference| (reference.name.as_bytes()).starts_with(ORIGIN_REFS.as_bytes()))
}

fn commit_tree(
    repository: &GixRepository,
    commit: &ObjectId,
) -> Result<ObjectId, ChangedFilesError> {
    repository
        .resolve_revision(&Revision::new(
            format!("{}^{{tree}}", commit.to_hex()).into_bytes(),
        ))
        .map_err(|_| ChangedFilesError::TreeComparison)
}

fn resolve_base(
    repository: &GixRepository,
    given: Option<&str>,
) -> Result<(String, ObjectId), ChangedFilesError> {
    let resolve = |name: &str| {
        repository
            .resolve_revision(&Revision::new(format!("{name}^{{commit}}").into_bytes()))
            .map(|id| (name.to_owned(), id))
    };
    if let Some(base) = given {
        return resolve(base).map_err(|_| ChangedFilesError::BaseNotFound(base.to_owned()));
    }
    if let Ok(recorded) = resolve(RECORDED_DEFAULT) {
        return Ok(recorded);
    }
    // A record that leads nowhere says the default branch isn't known here, so
    // no other branch may stand in for it.
    let references = repository
        .references()
        .map_err(|_| ChangedFilesError::DefaultBranchUnknown)?;
    let recorded = references
        .iter()
        .any(|reference| reference.name.as_bytes() == RECORDED_DEFAULT.as_bytes());
    if recorded {
        return Err(ChangedFilesError::DefaultBranchUnknown);
    }
    // The local `main` says nothing about an `origin` whose branches are known
    // and hold no `main`.
    let unrecorded = if knows_origin(&references) {
        ORIGIN_MAIN
    } else {
        LOCAL_MAIN
    };
    resolve(unrecorded).map_err(|_| ChangedFilesError::DefaultBranchUnknown)
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use larch_test_support::{RunFolder, git, index_info, merge_conflicts, prepared};

    use super::*;

    fn commit(repo: &Path, name: &str, content: &str) {
        fs::write(repo.join(name), content).expect("write");
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "-q", "-m", name]);
    }

    /// `main` with one commit, and `feature` checked out at it.
    fn feature_repo() -> RunFolder {
        let build = |root: &Path| {
            git(root, &["init", "-q", "-b", "main"]);
            commit(root, "base.txt", "base\n");
            git(root, &["checkout", "-q", "-b", "feature"]);
        };
        prepared("", build).0
    }

    fn all(repo: &Path, base: Option<&str>) -> Result<Vec<String>, ChangedFilesError> {
        all_changed_paths(&GixRepository::discover(repo).expect("repository"), base)
    }

    #[test]
    fn an_unchanged_checkout_is_an_empty_list() {
        let repo = feature_repo();
        assert_eq!(all(repo.path(), None), Ok(Vec::new()));
    }

    #[test]
    fn committed_staged_unstaged_and_untracked_files_are_listed() {
        let repo = feature_repo();
        let root = repo.path();
        commit(root, "committed.txt", "c\n");
        fs::write(root.join("staged.txt"), "s\n").expect("write");
        git(root, &["add", "staged.txt"]);
        fs::write(root.join("base.txt"), "edited\n").expect("write");
        fs::write(root.join("untracked.txt"), "u\n").expect("write");
        assert_eq!(
            all(root, None).expect("list"),
            ["base.txt", "committed.txt", "staged.txt", "untracked.txt"]
        );
        let repository = GixRepository::discover(root).expect("repository");
        assert_eq!(
            committed_paths(&repository, Some("main")).expect("list"),
            ["committed.txt"]
        );
        assert_eq!(
            tracked_worktree_paths(&repository).expect("list"),
            ["base.txt", "staged.txt"]
        );
    }

    #[test]
    fn a_conflicted_file_is_listed() {
        let repo = feature_repo();
        let root = repo.path();
        commit(root, "base.txt", "ours\n");
        git(root, &["checkout", "-q", "-b", "other", "main"]);
        commit(root, "base.txt", "theirs\n");
        // What `git merge feature` leaves.
        assert!(merge_conflicts(root, "other", "feature"));
        let mut lines = vec![format!("0 {} 0\tbase.txt", "0".repeat(40))];
        for (stage, branch) in [(1, "main"), (2, "other"), (3, "feature")] {
            let id = git(root, &["rev-parse", &format!("{branch}:base.txt")]);
            lines.push(format!("100644 {id} {stage}\tbase.txt"));
        }
        let lines: Vec<&[u8]> = lines.iter().map(String::as_bytes).collect();
        index_info(root, &lines);
        fs::write(
            root.join("base.txt"),
            "<<<<<<< HEAD\ntheirs\n=======\nours\n>>>>>>> feature\n",
        )
        .expect("write");
        let repository = GixRepository::discover(root).expect("repository");
        assert_eq!(
            tracked_worktree_paths(&repository).expect("list"),
            ["base.txt"]
        );
    }

    #[test]
    fn a_repository_without_a_commit_lists_its_working_tree() {
        let dir = RunFolder::new();
        git(dir.path(), &["init", "-q", "-b", "trunk"]);
        fs::write(dir.path().join("staged.txt"), "s\n").expect("write");
        git(dir.path(), &["add", "staged.txt"]);
        fs::write(dir.path().join("untracked.txt"), "u\n").expect("write");
        assert_eq!(
            all(dir.path(), None).expect("list"),
            ["staged.txt", "untracked.txt"]
        );
    }

    #[test]
    fn a_configured_diff_driver_does_not_hide_the_names() {
        let repo = feature_repo();
        let root = repo.path();
        commit(root, "committed.txt", "c\n");
        let path = root.join(".git/config");
        let config = fs::read_to_string(&path).expect("settings");
        let config = format!("{config}[diff \"demo\"]\n\ttextconv = false\n");
        fs::write(&path, config).expect("settings");
        assert_eq!(all(root, None).expect("list"), ["committed.txt"]);
    }

    #[test]
    fn a_recorded_default_branch_that_is_gone_is_not_replaced_by_main() {
        let repo = feature_repo();
        let root = repo.path();
        let record = root.join(".git/refs/remotes/origin/HEAD");
        fs::create_dir_all(record.parent().expect("folder")).expect("folder");
        fs::write(record, "ref: refs/remotes/origin/gone\n").expect("record");
        assert_eq!(
            all(root, None),
            Err(ChangedFilesError::DefaultBranchUnknown)
        );
    }

    #[test]
    fn a_local_main_does_not_stand_in_for_an_origin_without_one() {
        let repo = feature_repo();
        let root = repo.path();
        git(root, &["update-ref", "refs/remotes/origin/trunk", "HEAD"]);
        commit(root, "committed.txt", "c\n");
        git(root, &["branch", "-f", "main", "HEAD"]);
        assert_eq!(
            all(root, None),
            Err(ChangedFilesError::DefaultBranchUnknown)
        );
        // With no record, `origin/main` still serves.
        git(root, &["update-ref", "refs/remotes/origin/main", "HEAD~1"]);
        assert_eq!(all(root, None).expect("list"), ["committed.txt"]);
    }

    #[test]
    fn a_given_base_is_checked_before_the_first_commit() {
        let repo = feature_repo();
        let root = repo.path();
        git(root, &["checkout", "-q", "--orphan", "unborn"]);
        assert_eq!(
            all(root, Some("absent")),
            Err(ChangedFilesError::BaseNotFound("absent".to_owned()))
        );
        assert_eq!(
            all(root, Some("main")),
            Err(ChangedFilesError::NoMergeBase("main".to_owned()))
        );
        assert_eq!(all(root, None).expect("list"), ["base.txt"]);
    }

    #[test]
    fn a_rename_gives_both_of_its_names() {
        let repo = feature_repo();
        let root = repo.path();
        fs::create_dir_all(root.join("crates/old/src")).expect("directory");
        commit(root, "crates/old/src/lib.rs", "pub fn moved() {}\n");
        git(root, &["branch", "-f", "main", "HEAD"]);
        fs::create_dir(root.join("moved")).expect("directory");
        fs::rename(
            root.join("crates/old/src/lib.rs"),
            root.join("moved/lib.rs"),
        )
        .expect("move");
        git(root, &["add", "-A"]);

        let both = ["crates/old/src/lib.rs", "moved/lib.rs"];
        let repository = GixRepository::discover(root).expect("repository");
        assert_eq!(tracked_worktree_paths(&repository).expect("list"), both);
        assert_eq!(all(root, None).expect("list"), both);

        git(root, &["commit", "-q", "-m", "move"]);
        assert_eq!(committed_paths(&repository, None).expect("list"), both);
        assert_eq!(all(root, None).expect("list"), both);
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_utf8_is_refused_until_its_file_is_gone() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt as _};

        let repo = feature_repo();
        let root = repo.path();
        let refused = Err(ChangedFilesError::NameNotUtf8("bad-\u{fffd}.rs".to_owned()));

        // Not every file system takes such a name. The index and a commit do.
        if fs::write(root.join(OsStr::from_bytes(b"bad-\xff.rs")), "x\n").is_ok() {
            assert_eq!(all(root, None), refused);
            fs::remove_file(root.join(OsStr::from_bytes(b"bad-\xff.rs"))).expect("remove");
        }
        index_info(
            root,
            &[b"100644 df967b96a579e45a18b8251732d16804b2e56a55 0\tbad-\xff.rs"],
        );
        let repository = GixRepository::discover(root).expect("repository");
        assert_eq!(tracked_worktree_paths(&repository), refused);

        git(root, &["commit", "-q", "-m", "bad name"]);
        let committed = committed_paths(&repository, Some("main"));
        assert_eq!(committed, refused);
        let message = committed.expect_err("refused").to_string();
        assert!(message.contains("Rename the file"), "{message}");

        // The branch renames the file that its base holds.
        git(root, &["branch", "-f", "main", "HEAD"]);
        let gone = b"0 0000000000000000000000000000000000000000 0\tbad-\xff.rs";
        index_info(root, &[gone]);
        fs::write(root.join("good.rs"), "x\n").expect("write");
        git(root, &["add", "good.rs"]);
        assert_eq!(tracked_worktree_paths(&repository), refused, "in HEAD");
        git(root, &["commit", "-q", "-m", "rename"]);
        assert_eq!(
            all(root, None).expect("list"),
            ["bad-\u{fffd}.rs", "good.rs"]
        );
        if fs::write(root.join(OsStr::from_bytes(b"bad-\xff.rs")), "x\n").is_ok() {
            assert_eq!(all(root, None), refused);
            let committed = committed_paths(&repository, None);
            assert_eq!(committed, refused, "in the working tree");
        }
    }
}
