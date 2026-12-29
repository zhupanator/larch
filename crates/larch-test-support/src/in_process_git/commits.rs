//! The index and commits: `add`, `rm`, `mv`, `commit`, `read-tree`,
//! `update-index` and `stash`.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use git2::{Index, IndexAddOption, IndexEntry, ObjectType, Oid, Repository, StashFlags};

use super::{
    Answer, Call, Parsed, failed, keep_head, log_head, move_head, parse, said, unsupported,
};
use crate::index_stat::{Stat, holds};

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

    pub fn rm(&self, parsed: &Parsed<'_>) -> Answer {
        let repository = self.open_to_change()?;
        let mut index = repository.index().map_err(said)?;
        let head = head_commit(&repository)?
            .map(|head| head.tree())
            .transpose()
            .map_err(said)?;
        let top = repository
            .workdir()
            .ok_or_else(|| "this operation must be run in a work tree".to_owned())?;
        let mut all = Vec::new();
        for name in parsed.all() {
            let path = self.below_top(&repository, name)?;
            let pattern = git2::Pathspec::new([&path]).map_err(said)?;
            let gone: Vec<PathBuf> = index
                .iter()
                .map(|entry| PathBuf::from(String::from_utf8_lossy(&entry.path).into_owned()))
                .filter(|entry| {
                    pattern.matches_path(entry, git2::PathspecFlags::DEFAULT)
                        || (parsed.has("-r") && entry.starts_with(&path))
                })
                .collect();
            if gone.is_empty() {
                return Err(format!("pathspec '{name}' did not match any files"));
            }
            let below = |entry: &PathBuf| entry != &path && entry.starts_with(&path);
            if !parsed.has("-r") && gone.iter().any(below) {
                return Err(format!("not removing '{name}' recursively without -r"));
            }
            all.extend(gone);
        }
        // Nothing goes when `git` would keep one of them.
        for path in &all {
            let file = top.join(path);
            if parsed.has("-f") || file.symlink_metadata().is_err() {
                continue;
            }
            let entry = entry_at(&index, path).ok_or("a path with a conflict")?;
            let committed = head.as_ref().and_then(|tree| tree.get_path(path).ok());
            let staged = committed.is_none_or(|committed| {
                committed.id() != entry.id || committed.filemode().cast_unsigned() != entry.mode
            });
            let changed = !holds(&file, &entry).map_err(failed)?;
            if staged && changed || !parsed.has("--cached") && (staged || changed) {
                return Err(format!("{} has changes (use -f)", path.display()));
            }
        }
        for path in all {
            index.remove_path(&path).map_err(said)?;
            if !parsed.has("--cached") {
                remove_with_empty_parents(top, &path).map_err(failed)?;
            }
        }
        index.write().map_err(said)?;
        Ok(String::new())
    }

    pub fn mv(&self, parsed: &Parsed<'_>) -> Answer {
        let repository = self.open_to_change()?;
        let mut index = repository.index().map_err(said)?;
        let names = parsed.all();
        let [from, to] = names[..] else {
            unsupported("mv of several files");
        };
        let target = self.directory.join(to);
        let target = if target.is_dir() {
            target.join(Path::new(from).file_name().unwrap_or_default())
        } else {
            target
        };
        if target.symlink_metadata().is_ok() {
            return Err("destination exists".to_owned());
        }
        let old = self.below_top(&repository, from)?;
        let new = self.below_top(&repository, &target.to_string_lossy())?;
        let Some(mut entry) = index.get_path(&old, 0) else {
            unsupported("mv of a folder or an untracked file");
        };
        let stat = |path: &Path| Stat::of(path).map_err(failed);
        let unchanged = stat(&self.directory.join(from))?.is_of(&entry);
        fs::rename(self.directory.join(from), &target).map_err(failed)?;
        if unchanged {
            // A rename gives a file another date of change on Linux.
            stat(&target)?.write(&mut entry);
        }
        index.remove_path(&old).map_err(said)?;
        entry.path = new.to_string_lossy().into_owned().into_bytes();
        index.add(&entry).map_err(said)?;
        index.write().map_err(said)?;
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

    pub fn read_tree(&self, rest: &[&str]) -> Answer {
        let parsed = parse("read-tree", rest, &["--empty"], &[]);
        let repository = self.open_to_change()?;
        let mut index = repository.index().map_err(said)?;
        match parsed.all()[..] {
            [] if parsed.has("--empty") => index.clear().map_err(said)?,
            [tree] if !parsed.has("--empty") => {
                let object = repository.revparse_single(tree).map_err(said)?;
                index
                    .read_tree(&object.peel_to_tree().map_err(said)?)
                    .map_err(said)?;
            }
            _ => unsupported("read-tree with these arguments"),
        }
        index.write().map_err(said)?;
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
                "--chmod=+x",
                "--chmod=-x",
            ],
            &[],
        );
        let repository = self.open_to_change()?;
        let mut index = repository.index().map_err(said)?;
        let modes = parsed.has("--chmod=+x") || parsed.has("--chmod=-x");
        if !CHANGES.iter().any(|(switch, _)| parsed.has(switch)) {
            unsupported("update-index without a switch");
        }
        for name in parsed.all() {
            let path = self.below_top(&repository, name)?;
            let mut entry =
                entry_at(&index, &path).ok_or_else(|| format!("Unable to mark file {name}"))?;
            let file = self.directory.join(name);
            if modes && Oid::hash_file(ObjectType::Blob, &file).map_err(said)? != entry.id {
                unsupported("update-index --chmod of a changed file");
            }
            for (switch, change) in CHANGES {
                if parsed.has(switch) {
                    change(&mut entry);
                }
            }
            index.add(&entry).map_err(said)?;
        }
        index.write().map_err(said)?;
        Ok(String::new())
    }

    pub fn stash(&self, rest: &[&str]) -> Answer {
        let parsed = parse("stash", rest, &["-q", "-u"], &[]);
        if !matches!(parsed.all()[..], [] | ["push"]) {
            unsupported("stash with these arguments");
        }
        let mut repository = self.open_to_change()?;
        let mine = self.signature(&repository)?;
        let flags = if parsed.has("-u") {
            StashFlags::INCLUDE_UNTRACKED
        } else {
            StashFlags::DEFAULT
        };
        match repository.stash_save2(&mine, None, Some(flags)) {
            // `git` too calls it no failure that nothing was changed.
            Err(error) if error.code() == git2::ErrorCode::NotFound => Ok(String::new()),
            Err(error) => Err(said(error)),
            Ok(id) => {
                as_git_words_it(&repository, id)?;
                keep_head(&repository)?;
                log_head(&repository, "reset: moving to HEAD")?;
                Ok(String::new())
            }
        }
    }
}

/// Write the commits of the stash `id` again with the messages of `git`, which
/// end with one line's end less. So their ids are those of `git` too.
fn as_git_words_it(repository: &Repository, id: Oid) -> Result<(), String> {
    let again = |old: &git2::Commit<'_>, end: &str, parents: &[&git2::Commit<'_>]| {
        let message = old.message()?.trim_end().to_owned() + end;
        let tree = old.tree()?;
        let (author, committer) = (old.author(), old.committer());
        let id = repository.commit(None, &author, &committer, &message, &tree, parents)?;
        repository.find_commit(id)
    };
    let rewrite = || {
        let old = repository.find_commit(id)?;
        let mut parents = vec![old.parent(0)?];
        let index = again(&old.parent(1)?, "\n", &[&parents[0]])?;
        parents.push(index);
        if let Ok(untracked) = old.parent(2) {
            parents.push(again(&untracked, "\n", &[])?);
        }
        let new = again(&old, "", &parents.iter().collect::<Vec<_>>())?;
        let mut log = repository.reflog("refs/stash")?;
        log.remove(0, true)?;
        log.append(new.id(), &old.committer(), old.summary()?)?;
        log.write()?;
        Ok(new.id())
    };
    let new = rewrite().map_err(said)?;
    // Written by hand, since a ref that libgit2 moves gets another line in its log.
    fs::write(
        repository.commondir().join("refs/stash"),
        format!("{new}\n"),
    )
    .map_err(failed)
}

type Change = (&'static str, fn(&mut IndexEntry));

/// What each switch of `update-index` does to an entry.
const CHANGES: [Change; 6] = [
    ("--assume-unchanged", |entry| {
        entry.flags |= ASSUME_UNCHANGED;
    }),
    ("--no-assume-unchanged", |entry| {
        entry.flags &= !ASSUME_UNCHANGED;
    }),
    ("--skip-worktree", |entry| {
        entry.flags |= EXTENDED;
        entry.flags_extended |= SKIP_WORKTREE;
    }),
    ("--no-skip-worktree", |entry| {
        entry.flags &= !EXTENDED;
        entry.flags_extended &= !SKIP_WORKTREE;
    }),
    ("--chmod=+x", |entry| entry.mode = 0o100_755),
    ("--chmod=-x", |entry| entry.mode = 0o100_644),
];

fn entry_at(index: &Index, path: &Path) -> Option<IndexEntry> {
    index.get_path(path, 0)
}

/// The commit of `HEAD`; none on an unborn branch.
pub fn head_commit(repository: &Repository) -> Result<Option<git2::Commit<'_>>, String> {
    match repository.head() {
        Ok(head) => head.peel_to_commit().map(Some).map_err(said),
        Err(error) if error.code() == git2::ErrorCode::UnbornBranch => Ok(None),
        Err(error) => Err(said(error)),
    }
}

fn remove_with_empty_parents(top: &Path, path: &Path) -> io::Result<()> {
    match fs::remove_file(top.join(path)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    for parent in path.ancestors().skip(1) {
        if parent.as_os_str().is_empty() || fs::remove_dir(top.join(parent)).is_err() {
            break;
        }
    }
    Ok(())
}
