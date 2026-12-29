//! `merge`, of histories that don't conflict.

use std::{fmt::Write as _, path::Path};

use git2::{Oid, Repository, build::CheckoutBuilder};

use super::{
    Answer, Call, branches::switch_files, commit_of, commits::message_of, current_branch,
    keep_head, move_head, parse, said, unsupported,
};

/// Whether a merge of the commits `ours` and `theirs` conflicts. It changes no file.
///
/// [`super::git`] doesn't carry out such a merge. A test that needs its result
/// runs `merge -s ours --no-commit`, writes the files as they were resolved, and
/// commits them.
///
/// # Panics
/// When one of them isn't there, or they have no common history.
#[must_use]
#[track_caller]
pub fn merge_conflicts(directory: &Path, ours: &str, theirs: &str) -> bool {
    let find = || {
        let repository = Call::new(directory, &[]).open()?;
        let (ours, theirs) = (
            commit_of(&repository, ours)?,
            commit_of(&repository, theirs)?,
        );
        // Without a common commit there is none to compare with.
        repository
            .merge_base(ours.id(), theirs.id())
            .map_err(said)?;
        let merged = repository
            .merge_commits(&ours, &theirs, None)
            .map_err(said)?;
        Ok(merged.has_conflicts())
    };
    find().unwrap_or_else(|error: String| panic!("merge of {ours} and {theirs}: {error}"))
}

/// The tree of a merge, with its conflicts in the files as `git merge-tree` writes
/// them. Only `recorded_git` calls this, which knows the id that it must have.
pub fn tree_with_conflicts(
    repository: &Repository,
    ours: &str,
    theirs: &str,
) -> Result<git2::Oid, String> {
    let (one, other) = (commit_of(repository, ours)?, commit_of(repository, theirs)?);
    let mut merged = repository.merge_commits(&one, &other, None).map_err(said)?;
    let mut settled = Vec::new();
    for conflict in merged.conflicts().map_err(said)? {
        let conflict = conflict.map_err(said)?;
        let (Some(mine), Some(its)) = (conflict.our, conflict.their) else {
            unsupported("merge-tree of a file that one side deleted");
        };
        // Where both sides added the file, it was empty before.
        let base = match conflict.ancestor {
            Some(base) => base,
            None => git2::IndexEntry {
                id: repository.blob(b"").map_err(said)?,
                path: mine.path.clone(),
                ..mine
            },
        };
        let mut options = git2::MergeFileOptions::new();
        options.our_label(ours).map_err(said)?;
        options.their_label(theirs).map_err(said)?;
        let file = repository
            .merge_file_from_index(&base, &mine, &its, Some(&mut options))
            .map_err(said)?;
        let id = repository.blob(file.content()).map_err(said)?;
        settled.push(git2::IndexEntry {
            id,
            // Stage 0.
            flags: mine.flags & 0x0fff,
            ..mine
        });
    }
    for entry in settled {
        merged
            .remove_path(Path::new(&*String::from_utf8_lossy(&entry.path)))
            .map_err(said)?;
        merged.add(&entry).map_err(said)?;
    }
    merged.write_tree_to(repository).map_err(said)
}

impl Call<'_> {
    pub fn merge(&self, rest: &[&str]) -> Answer {
        let parsed = parse(
            "merge",
            rest,
            &["-q", "--no-ff", "--no-edit", "--no-commit"],
            &["-m", "-s"],
        );
        let repository = self.open_to_change()?;
        let [name] = parsed.all()[..] else {
            unsupported("merge of several commits");
        };
        if repository.state() != git2::RepositoryState::Clean {
            return Err("You have not concluded your merge.".to_owned());
        }
        let ours = commit_of(&repository, "HEAD")?;
        let theirs = commit_of(&repository, name)?;
        let named = repository.revparse_single(name).map_err(said)?;
        if named.as_tag().is_some() {
            unsupported("merge of an annotated tag, whose message git takes over");
        }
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
        if base == Some(theirs.id()) {
            return Ok("Already up to date.".to_owned());
        }
        let index = repository.index().map_err(said)?;
        let staged = repository
            .diff_tree_to_index(Some(&ours.tree().map_err(said)?), Some(&index), None)
            .map_err(said)?;
        if staged.deltas().len() != 0 {
            unsupported("a merge over staged changes");
        }
        if base == Some(ours.id()) && !no_ff {
            switch_files(&repository, &theirs)?;
            let message = format!("merge {name}: Fast-forward");
            move_head(&repository, theirs.id(), &message)?;
            return Ok(String::new());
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
                .merge_commits(&ours, &theirs, None)
                .map_err(said)?;
            if merged.has_conflicts() {
                if !self.leaves_conflicts {
                    unsupported("a merge with conflicts");
                }
                // `git` calls what it fetched by its id.
                let id = theirs.id().to_string();
                let label = if name == "FETCH_HEAD" { &id } else { name };
                return leave_conflicts(&repository, &theirs, label, &message);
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

/// Leave the merge of `theirs` open, with the conflicts in the index and the files.
fn leave_conflicts(
    repository: &Repository,
    theirs: &git2::Commit<'_>,
    name: &str,
    message: &str,
) -> Answer {
    let theirs = repository
        .find_annotated_commit(theirs.id())
        .map_err(said)?;
    let mut checkout = CheckoutBuilder::new();
    checkout
        .safe()
        .allow_conflicts(true)
        .conflict_style_merge(true);
    checkout
        .our_label("HEAD")
        .and_then(|checkout| checkout.their_label(name))
        .map_err(said)?;
    repository
        .merge(&[&theirs], None, Some(&mut checkout))
        .map_err(said)?;
    let index = repository.index().map_err(said)?;
    let mut listed = format!("{}\n\n# Conflicts:\n", message.trim_end());
    let mut paths: Vec<_> = index
        .iter()
        .filter(|entry| entry.flags >> 12 & 3 != 0)
        .map(|entry| String::from_utf8_lossy(&entry.path).into_owned())
        .collect();
    paths.dedup();
    for path in &paths {
        let _ = writeln!(listed, "#\t{path}");
    }
    std::fs::write(repository.path().join("MERGE_MSG"), listed).map_err(super::failed)?;
    Err(format!("the merge conflicts in {}", paths.join(", ")))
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
