//! The repository that the tests of the architectural commands assess.

use std::{fs, path::PathBuf};

use larch_test_support::{RunFolder, git, prepared};

/// A folder with `repo` in it: one commit on `main`, which `origin` and
/// `upstream` have too. No remote is set up.
pub fn based_repository() -> (RunFolder, PathBuf) {
    let (folder, ()) = prepared("", |folder| {
        let repo = folder.join("repo");
        fs::create_dir(&repo).expect("repo");
        git(&repo, &["init", "-b", "main"]);
        git(&repo, &["config", "user.name", "Larch Test"]);
        git(&repo, &["config", "user.email", "larch@example.invalid"]);
        fs::write(repo.join("README.md"), "base\n").expect("readme");
        git(&repo, &["add", "README.md"]);
        git(&repo, &["commit", "-m", "base"]);
        for remote in ["origin", "upstream"] {
            let base = format!("refs/remotes/{remote}/main");
            git(&repo, &["update-ref", &base, "HEAD"]);
        }
    });
    let repo = folder.path().join("repo");
    let repo = repo.canonicalize().expect("canonical repo");
    (folder, repo)
}
