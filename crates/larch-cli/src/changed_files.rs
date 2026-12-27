//! The one owner of "which files did this change touch" (#9970).
//!
//! A list from here is complete. Whatever keeps Git from establishing it is an
//! error with its reason and its remedy, so that no caller can take "unknown"
//! for "nothing changed".

use std::{collections::BTreeSet, fmt};

use larch_adapters::GixRepository;
use larch_core::{
    GitPath, Head, ObjectId, RepositoryErrorKind, RepositoryRead, RepositoryStatus, Revision,
    StatusOptions,
};

const RECORDED_DEFAULT: &str = "refs/remotes/origin/HEAD";
/// Tried in order when the clone records no default branch.
const UNRECORDED_DEFAULTS: [&str; 2] = ["refs/remotes/origin/main", "refs/heads/main"];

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
    paths.extend(tracked_names(&status));
    paths.extend(status.untracked.iter().map(text));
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
    Ok(tracked_names(&status)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect())
}

fn text(path: &GitPath) -> String {
    String::from_utf8_lossy(path.as_bytes()).into_owned()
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

fn tracked_names(status: &RepositoryStatus) -> impl Iterator<Item = String> + '_ {
    status
        .tree_to_index
        .paths()
        .chain(status.index_to_worktree.paths())
        .chain(status.unmerged.iter().map(|entry| &entry.path))
        .map(text)
}

fn committed_names(
    repository: &GixRepository,
    base: Option<&str>,
) -> Result<BTreeSet<String>, ChangedFilesError> {
    let head = match repository.head().map_err(|_| ChangedFilesError::Head)? {
        Head::Symbolic { target, .. } | Head::Detached { target } => target,
        // No commit yet, so none beyond any base.
        Head::Unborn { .. } => return Ok(BTreeSet::new()),
    };
    let (base_name, base_id) = resolve_base(repository, base)?;
    let merge_base = repository
        .merge_base(&base_id, &head)
        .map_err(|_| ChangedFilesError::NoMergeBase(base_name))?;
    let old = commit_tree(repository, &merge_base)?;
    let new = commit_tree(repository, &head)?;
    match repository.tree_changes(&old, &new) {
        Ok(changes) => Ok(changes.paths().map(text).collect()),
        // The repository configures a diff driver. The names don't need it.
        Err(error) if error.kind() == RepositoryErrorKind::UnsupportedSemantics => repository
            .tree_changed_names(&old, &new)
            .map(|names| names.iter().map(text).collect())
            .map_err(|_| ChangedFilesError::TreeComparison),
        Err(_) => Err(ChangedFilesError::TreeComparison),
    }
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
    let recorded = repository
        .references()
        .map_err(|_| ChangedFilesError::DefaultBranchUnknown)?
        .iter()
        .any(|reference| reference.name.as_bytes() == RECORDED_DEFAULT.as_bytes());
    if recorded {
        return Err(ChangedFilesError::DefaultBranchUnknown);
    }
    UNRECORDED_DEFAULTS
        .iter()
        .find_map(|name| resolve(name).ok())
        .ok_or(ChangedFilesError::DefaultBranchUnknown)
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path, process::Command};

    use tempfile::TempDir;

    use super::*;

    fn try_git(repo: &Path, args: &[&str]) -> bool {
        Command::new("git") // lint-subprocess-via-runner: ok test fixture builds a throwaway repo
            .args(["-c", "user.email=t@example.invalid", "-c", "user.name=T"])
            .args(args)
            .current_dir(repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .expect("git runs")
            .status
            .success()
    }

    fn git(repo: &Path, args: &[&str]) {
        assert!(try_git(repo, args), "git {args:?} failed");
    }

    fn commit(repo: &Path, name: &str, content: &str) {
        fs::write(repo.join(name), content).expect("write");
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "-q", "-m", name]);
    }

    /// `main` with one commit, and `feature` checked out at it.
    fn feature_repo() -> TempDir {
        let dir = TempDir::new().expect("repo");
        git(dir.path(), &["init", "-q", "-b", "main"]);
        commit(dir.path(), "base.txt", "base\n");
        git(dir.path(), &["checkout", "-q", "-b", "feature"]);
        dir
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
        assert!(!try_git(root, &["merge", "-q", "feature"]), "conflict");
        let repository = GixRepository::discover(root).expect("repository");
        assert_eq!(
            tracked_worktree_paths(&repository).expect("list"),
            ["base.txt"]
        );
    }

    #[test]
    fn a_repository_without_a_commit_lists_its_working_tree() {
        let dir = TempDir::new().expect("repo");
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
        git(root, &["config", "diff.demo.textconv", "false"]);
        commit(root, "committed.txt", "c\n");
        assert_eq!(all(root, None).expect("list"), ["committed.txt"]);
    }

    #[test]
    fn a_recorded_default_branch_that_is_gone_is_not_replaced_by_main() {
        let repo = feature_repo();
        let root = repo.path();
        git(
            root,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/gone",
            ],
        );
        assert_eq!(
            all(root, None),
            Err(ChangedFilesError::DefaultBranchUnknown)
        );
    }
}
