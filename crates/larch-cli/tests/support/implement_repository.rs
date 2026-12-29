//! The repository and the temporary directory of an `/implement` run.

use std::{fs, path::PathBuf};

use larch_test_support::{RunFolder, installed_git, prepared};

pub struct ImplementRepository {
    pub root: RunFolder,
    /// One commit of `README.md` on the branch.
    pub repo: PathBuf,
    /// Empty.
    pub tmpdir: PathBuf,
    pub head: String,
}

pub fn implement_repository(branch: &str) -> ImplementRepository {
    let (root, head) = prepared(branch, |root| {
        let repo = root.join("repo");
        fs::create_dir(&repo).expect("repo");
        fs::create_dir(root.join("tmp")).expect("tmpdir");
        installed_git(&repo, &["init", "--quiet", "-b", branch]);
        installed_git(&repo, &["config", "user.email", "larch@example.invalid"]);
        installed_git(&repo, &["config", "user.name", "larch"]);
        installed_git(&repo, &["config", "commit.gpgsign", "false"]);
        fs::write(repo.join("README.md"), "base\n").expect("readme");
        installed_git(&repo, &["add", "README.md"]);
        installed_git(&repo, &["commit", "--quiet", "-m", "base"]);
        installed_git(&repo, &["rev-parse", "HEAD"])
    });
    let folder = fs::canonicalize(root.path()).expect("canonical folder");
    ImplementRepository {
        root,
        repo: folder.join("repo"),
        tmpdir: folder.join("tmp"),
        head,
    }
}
