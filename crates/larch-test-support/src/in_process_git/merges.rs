//! `merge`, of histories that don't conflict.

use std::path::Path;

use git2::{FileFavor, MergeOptions, Oid, Repository, build::CheckoutBuilder};

use super::{
    Answer, Call,
    branches::{reset_to, switch_files},
    commit_of,
    commits::message_of,
    current_branch, keep_head, move_head, parse, said, unsupported,
};

/// Whether a merge of the commits `ours` and `theirs` conflicts. It changes no file.
///
/// [`super::git`] doesn't carry out such a merge. A test that needs its result
/// runs `merge -s ours --no-commit`, writes the files as they were resolved, and
/// commits them.
///
/// # Panics
/// When one of them isn't there.
#[must_use]
#[track_caller]
pub fn merge_conflicts(directory: &Path, ours: &str, theirs: &str) -> bool {
    let find = || {
        let repository = Call::new(directory, &[]).open()?;
        let (ours, theirs) = (
            commit_of(&repository, ours)?,
            commit_of(&repository, theirs)?,
        );
        let merged = repository
            .merge_commits(&ours, &theirs, None)
            .map_err(said)?;
        Ok(merged.has_conflicts())
    };
    find().unwrap_or_else(|error: String| panic!("merge of {ours} and {theirs}: {error}"))
}

impl Call<'_> {
    pub fn merge(&self, rest: &[&str]) -> Answer {
        let parsed = parse(
            "merge",
            rest,
            &[
                "-q",
                "--no-ff",
                "--ff-only",
                "--no-edit",
                "--no-commit",
                "--abort",
            ],
            &["-m", "-s", "-X"],
        );
        let repository = self.open_to_change()?;
        if parsed.has("--abort") {
            return abort(&repository);
        }
        let [name] = parsed.all()[..] else {
            unsupported("merge of several commits");
        };
        if repository.state() != git2::RepositoryState::Clean {
            return Err("You have not concluded your merge.".to_owned());
        }
        let ours = commit_of(&repository, "HEAD")?;
        let theirs = commit_of(&repository, name)?;
        keep_head(&repository)?;
        let base = match repository.merge_base(ours.id(), theirs.id()) {
            Err(error) if error.code() == git2::ErrorCode::NotFound => {
                return Err("refusing to merge unrelated histories".to_owned());
            }
            base => Some(base.map_err(said)?),
        };
        let keep_ours = match parsed.value("-s") {
            None | Some("ort") => false,
            Some("ours") => true,
            Some(other) => unsupported(&format!("merge -s {other}")),
        };
        // `git` never fast-forwards with this strategy.
        let no_ff = parsed.has("--no-ff") || keep_ours;
        if no_ff && parsed.has("--ff-only") {
            unsupported("merge --ff-only that may not fast-forward");
        }
        if base == Some(theirs.id()) {
            return Ok("Already up to date.".to_owned());
        }
        if base == Some(ours.id()) && !no_ff {
            switch_files(&repository, &theirs)?;
            let message = format!("merge {name}: Fast-forward");
            move_head(&repository, theirs.id(), &message)?;
            return Ok(String::new());
        }
        if parsed.has("--ff-only") {
            return Err("Not possible to fast-forward, aborting.".to_owned());
        }
        let mut options = MergeOptions::new();
        match parsed.value("-X") {
            None => {}
            Some("ours") => {
                options.file_favor(FileFavor::Ours);
            }
            Some("theirs") => {
                options.file_favor(FileFavor::Theirs);
            }
            Some(other) => unsupported(&format!("merge -X {other}")),
        }
        let given: Vec<&str> = parsed.values("-m").collect();
        let message = if given.is_empty() {
            title(&repository, name)?
        } else {
            message_of(&given)?
        };
        let tree = if keep_ours {
            ours.tree_id()
        } else {
            let mut merged = repository
                .merge_commits(&ours, &theirs, Some(&options))
                .map_err(said)?;
            if merged.has_conflicts() {
                unsupported("a merge with conflicts");
            }
            merged.write_tree_to(&repository).map_err(said)?
        };
        let tree = repository.find_tree(tree).map_err(said)?;
        if tree.id() != ours.tree_id() {
            repository
                .checkout_tree(tree.as_object(), Some(CheckoutBuilder::new().safe()))
                .map_err(said)?;
        }
        if parsed.has("--no-commit") {
            return prepare_commit(&repository, &message, no_ff, theirs.id());
        }
        let mine = self.signature(&repository)?;
        let id = repository
            .commit(None, &mine, &mine, &message, &tree, &[&ours, &theirs])
            .map_err(said)?;
        let strategy = if keep_ours { "ours" } else { "ort" };
        let message = format!("merge {name}: Merge made by the '{strategy}' strategy.");
        move_head(&repository, id, &message)?;
        Ok(String::new())
    }
}

/// Leave the merge of `theirs` for a commit.
fn prepare_commit(repository: &Repository, message: &str, no_ff: bool, theirs: Oid) -> Answer {
    let folder = repository.path();
    for (file, text) in [
        ("MERGE_MSG", message),
        ("MERGE_MODE", if no_ff { "no-ff" } else { "" }),
        ("MERGE_HEAD", &format!("{theirs}\n")),
    ] {
        std::fs::write(folder.join(file), text).map_err(super::failed)?;
    }
    Ok(String::new())
}

/// The message that `git` gives the merge of `name`.
fn title(repository: &Repository, name: &str) -> Result<String, String> {
    let has = |prefix: &str| {
        repository
            .find_reference(&format!("{prefix}{name}"))
            .is_ok()
    };
    let what = if has("refs/heads/") {
        "branch"
    } else if has("refs/tags/") {
        "tag"
    } else if has("refs/remotes/") {
        "remote-tracking branch"
    } else {
        "commit"
    };
    let into = match current_branch(repository)? {
        Some(branch) if branch == "main" || branch == "master" => String::new(),
        Some(branch) => format!(" into {branch}"),
        None => " into HEAD".to_owned(),
    };
    Ok(format!("Merge {what} '{name}'{into}\n"))
}

fn abort(repository: &Repository) -> Answer {
    if repository.state() != git2::RepositoryState::Merge {
        return Err("There is no merge to abort (MERGE_HEAD missing).".to_owned());
    }
    // `git` keeps what the merge didn't touch; this doesn't tell them apart.
    let mut options = git2::StatusOptions::new();
    options.include_untracked(false).include_ignored(false);
    for entry in repository
        .statuses(Some(&mut options))
        .map_err(said)?
        .iter()
    {
        if entry.status().bits() & (git2::Status::WT_MODIFIED | git2::Status::WT_DELETED).bits()
            != 0
        {
            unsupported("merge --abort over changed files");
        }
    }
    let head = commit_of(repository, "HEAD")?;
    reset_to(repository, &head, git2::ResetType::Hard, "HEAD")?;
    repository.cleanup_state().map_err(said)?;
    Ok(String::new())
}
