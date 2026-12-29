//! The index and commits: `add`, `commit` and `update-index`.

use std::path::{Path, PathBuf};

use git2::{IndexAddOption, Repository};

use super::{Answer, Call, Parsed, failed, move_head, parse, said, unsupported};

/// The bits of an index entry, which `git2` gives no name.
const ASSUME_UNCHANGED: u16 = 0x8000;
const EXTENDED: u16 = 0x4000;
const SKIP_WORKTREE: u16 = 0x4000;

/// A command's message, as `git` cleans it up without an editor.
pub fn message_of(parts: &[&str]) -> Result<String, String> {
    git2::message_prettify(parts.join("\n\n"), None).map_err(said)
}

impl Call<'_> {
    /// The path from the top of the repository of `name`, which is given from
    /// the folder of the command.
    pub fn below_top(&self, repository: &Repository, name: &str) -> Result<PathBuf, String> {
        let top = repository
            .workdir()
            .ok_or_else(|| "this operation must be run in a work tree".to_owned())?;
        let top = top.canonicalize().map_err(failed)?;
        let directory = self.directory.canonicalize().map_err(failed)?;
        let name = Path::new(name);
        let below = if name.is_absolute() {
            // Its folder is there even where the file isn't.
            let parent = name.parent().unwrap_or(name).canonicalize();
            parent
                .map_err(failed)?
                .join(name.file_name().unwrap_or_default())
        } else {
            directory.join(name)
        };
        let below = below
            .strip_prefix(&top)
            .map_err(|_| format!("{} is outside the repository", name.display()))?;
        let normal =
            |part: &std::path::Component<'_>| !matches!(part, std::path::Component::CurDir);
        if below
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
        {
            unsupported("a path with ..");
        }
        Ok(below.components().filter(normal).collect())
    }

    pub fn add(&self, parsed: &Parsed<'_>) -> Answer {
        let repository = self.open_to_change()?;
        let mut index = repository.index().map_err(said)?;
        let names = parsed.all();
        let option = if parsed.has("-f") {
            IndexAddOption::FORCE
        } else {
            IndexAddOption::DEFAULT
        };
        if parsed.has("-u") {
            if !names.is_empty() {
                unsupported("add -u of some paths");
            }
            index.update_all(["*"], None).map_err(said)?;
        } else if names.is_empty() && parsed.has("-A") {
            index.add_all(["*"], option, None).map_err(said)?;
        } else if names.is_empty() {
            return Err("nothing specified, nothing added".to_owned());
        }
        for name in names {
            let path = self.below_top(&repository, name)?;
            if path.as_os_str().is_empty() {
                index.add_all(["*"], option, None).map_err(said)?;
                continue;
            }
            let there = self.directory.join(name).symlink_metadata().is_ok();
            let known = index.iter().any(|entry| {
                Path::new(std::str::from_utf8(&entry.path).unwrap_or_default()).starts_with(&path)
            });
            if !there && !known {
                if name.contains(['*', '?', '[']) {
                    unsupported("add with a pattern");
                }
                return Err(format!("pathspec '{name}' did not match any files"));
            }
            if !parsed.has("-f") && !known && repository.is_path_ignored(&path).map_err(said)? {
                return Err(format!("{name} is ignored by one of the .gitignore files"));
            }
            if self
                .directory
                .join(name)
                .symlink_metadata()
                .is_ok_and(|found| found.is_dir())
            {
                index.add_all([&path], option, None).map_err(said)?;
            } else if there {
                index.add_path(&path).map_err(said)?;
            } else {
                index.remove_path(&path).map_err(said)?;
                index.remove_dir(&path, 0).map_err(said)?;
            }
        }
        index.write().map_err(said)?;
        super::check_attributes(&repository)?;
        Ok(String::new())
    }

    pub fn commit(&self, rest: &[&str]) -> Answer {
        let parsed = parse(
            "commit",
            rest,
            &["-q", "-a", "--amend", "--allow-empty", "--no-edit"],
            &["-m"],
        );
        if !parsed.all().is_empty() {
            unsupported("commit of some paths");
        }
        let mut repository = self.open_to_change()?;
        let mut index = repository.index().map_err(said)?;
        if parsed.has("-a") {
            index.update_all(["*"], None).map_err(said)?;
            index.write().map_err(said)?;
        }
        if index.has_conflicts() {
            return Err("Committing is not possible because you have unmerged files.".to_owned());
        }
        let tree = index.write_tree().map_err(said)?;
        let given: Vec<&str> = parsed.values("-m").collect();
        let merging = repository.state() == git2::RepositoryState::Merge;
        let mut merged = Vec::new();
        if merging {
            repository
                .mergehead_foreach(|id| {
                    merged.push(*id);
                    true
                })
                .map_err(said)?;
        } else if repository.state() != git2::RepositoryState::Clean {
            unsupported("commit during another operation");
        }
        let head = head_commit(&repository)?;
        let message = if !given.is_empty() {
            message_of(&given)?
        } else if merging {
            message_of(&[&repository.message().map_err(said)?])?
        } else if parsed.has("--no-edit")
            && let Some(old) = head.as_ref().filter(|_| parsed.has("--amend"))
        {
            old.message().map_err(said)?.to_owned()
        } else {
            unsupported("commit without a message");
        };
        if message.is_empty() {
            return Err("Aborting commit due to empty commit message.".to_owned());
        }
        let mine = self.signature(&repository)?;
        let tree = repository.find_tree(tree).map_err(said)?;
        let subject = message.lines().next().unwrap_or_default();
        let (author, parents, how) = if parsed.has("--amend") {
            let old = head.ok_or_else(|| "You have nothing to amend.".to_owned())?;
            let parents = old.parents().collect::<Vec<_>>();
            if let [parent] = &parents[..]
                && parent.tree_id() == tree.id()
                && !parsed.has("--allow-empty")
            {
                return Err(
                    "You asked to amend the most recent commit, but doing so would make it empty."
                        .to_owned(),
                );
            }
            (old.author().to_owned(), parents, "commit (amend)")
        } else {
            let how = match (&head, merging) {
                (None, _) => "commit (initial)",
                (_, true) => "commit (merge)",
                _ => "commit",
            };
            if !merging && !parsed.has("--allow-empty") {
                let before = head.as_ref().map(git2::Commit::tree_id);
                if before.map_or_else(|| tree.is_empty(), |before| before == tree.id()) {
                    return Err("nothing to commit".to_owned());
                }
            }
            let mut parents: Vec<_> = head.into_iter().collect();
            for id in merged {
                parents.push(repository.find_commit(id).map_err(said)?);
            }
            (mine.clone(), parents, how)
        };
        let id = repository
            .commit(
                None,
                &author,
                &mine,
                &message,
                &tree,
                &parents.iter().collect::<Vec<_>>(),
            )
            .map_err(said)?;
        move_head(&repository, id, &format!("{how}: {subject}"))?;
        if merging {
            repository.cleanup_state().map_err(said)?;
        }
        Ok(String::new())
    }

    pub fn update_index(&self, rest: &[&str]) -> Answer {
        let parsed = parse(
            "update-index",
            rest,
            &[
                "--assume-unchanged",
                "--no-assume-unchanged",
                "--skip-worktree",
                "--no-skip-worktree",
            ],
            &[],
        );
        let [switch] = parsed.switches[..] else {
            unsupported("update-index without one switch");
        };
        let repository = self.open_to_change()?;
        let mut index = repository.index().map_err(said)?;
        for name in parsed.all() {
            let path = self.below_top(&repository, name)?;
            let mut entry = index
                .get_path(&path, 0)
                .ok_or_else(|| format!("Unable to mark file {name}"))?;
            match switch {
                "--assume-unchanged" => entry.flags |= ASSUME_UNCHANGED,
                "--no-assume-unchanged" => entry.flags &= !ASSUME_UNCHANGED,
                "--skip-worktree" => {
                    entry.flags |= EXTENDED;
                    entry.flags_extended |= SKIP_WORKTREE;
                }
                _ => {
                    entry.flags &= !EXTENDED;
                    entry.flags_extended &= !SKIP_WORKTREE;
                }
            }
            index.add(&entry).map_err(said)?;
        }
        index.write().map_err(said)?;
        Ok(String::new())
    }
}

/// The commit of `HEAD`; none on an unborn branch.
pub fn head_commit(repository: &Repository) -> Result<Option<git2::Commit<'_>>, String> {
    match repository.head() {
        Ok(head) => head.peel_to_commit().map(Some).map_err(said),
        Err(error) if error.code() == git2::ErrorCode::UnbornBranch => Ok(None),
        Err(error) => Err(said(error)),
    }
}
