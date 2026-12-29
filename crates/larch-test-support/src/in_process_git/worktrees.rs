//! `worktree`: detached linked worktrees, made, listed and removed.

use std::{
    fmt::Write as _,
    fs, io,
    path::{Path, PathBuf},
};

use git2::{Oid, Repository, build::CheckoutBuilder};

use super::{
    Answer, Call, check_attributes, commit_of, current_branch, failed, log_head, parse, said,
    unsupported,
};

/// The folder of a repository that keeps what is its linked worktrees' own.
const KEPT: &str = "worktrees";

impl Call<'_> {
    pub fn worktree(&self, rest: &[&str]) -> Answer {
        let Some((what, rest)) = rest.split_first() else {
            unsupported("worktree without a command");
        };
        // A hook changes nothing about a list.
        let repository = if *what == "list" {
            self.open()?
        } else {
            self.open_to_change()?
        };
        match *what {
            "add" => {
                let parsed = parse("worktree add", rest, &["--detach"], &[]);
                match parsed.all()[..] {
                    [path, commit] if parsed.has("--detach") => {
                        self.add_worktree(&repository, Path::new(path), commit)
                    }
                    _ => unsupported("worktree add without --detach, a path and a commit"),
                }
            }
            "remove" => {
                let parsed = parse("worktree remove", rest, &["-f"], &[]);
                match parsed.all()[..] {
                    [path] if parsed.has("-f") => self.remove_worktree(&repository, path),
                    _ => unsupported("worktree remove without --force and one path"),
                }
            }
            "list" => {
                let parsed = parse("worktree list", rest, &["--porcelain"], &[]);
                if !parsed.has("--porcelain") || !parsed.all().is_empty() {
                    unsupported("worktree list without --porcelain");
                }
                list(&repository)
            }
            other => unsupported(&format!("worktree {other}")),
        }
    }

    fn add_worktree(&self, repository: &Repository, path: &Path, commit: &str) -> Answer {
        let commit = commit_of(repository, commit)?;
        let path = self.directory.join(path);
        let shown = path.display();
        let taken = real_path(&path);
        if linked(repository)?.iter().any(|other| other.path == taken) {
            return Err(format!("'{shown}' is already registered as a worktree"));
        }
        match fs::read_dir(&path).map(Iterator::count) {
            Ok(0) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::create_dir_all(&path).map_err(failed)?;
            }
            _ => return Err(format!("'{shown}' already exists")),
        }
        let path = path.canonicalize().map_err(failed)?;
        let common = repository.commondir().canonicalize().map_err(failed)?;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        fs::create_dir_all(common.join(KEPT)).map_err(failed)?;
        // `<name>`, `<name>1`, `<name>2`: the first that is free.
        let mut number = 0;
        let own = loop {
            let mut own = name.clone().into_owned();
            if number > 0 {
                let _ = write!(own, "{number}");
            }
            let own = common.join(KEPT).join(own);
            match fs::create_dir(&own) {
                Ok(()) => break own,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => number += 1,
                Err(error) => return Err(failed(error)),
            }
        };
        let write = |file: PathBuf, text: String| fs::write(file, text + "\n").map_err(failed);
        write(own.join("HEAD"), commit.id().to_string())?;
        write(own.join("ORIG_HEAD"), commit.id().to_string())?;
        write(own.join("commondir"), "../..".to_owned())?;
        let dot_git = path.join(".git");
        write(own.join("gitdir"), dot_git.display().to_string())?;
        write(dot_git, format!("gitdir: {}", own.display()))?;
        let linked = Call {
            date: self.date,
            leaves_conflicts: false,
            directory: path,
            arguments: &[],
            settings: self.settings.clone(),
        }
        .open_unchecked()?;
        let files = commit_of(&linked, "HEAD")?;
        linked
            .checkout_tree(files.as_object(), Some(CheckoutBuilder::new().force()))
            .map_err(said)?;
        check_attributes(&linked)?;
        log_head(&linked, "")?;
        Ok(String::new())
    }

    fn remove_worktree(&self, repository: &Repository, path: &str) -> Answer {
        let path = self.directory.join(path);
        let real = real_path(&path);
        let Some(found) = linked(repository)?
            .into_iter()
            .find(|found| found.path == real)
        else {
            return Err(format!("'{}' is not a working tree", real.display()));
        };
        if found.is_locked() {
            return Err(format!("'{}' is locked", real.display()));
        }
        if found.path.exists() {
            let link = fs::read_to_string(found.path.join(".git")).unwrap_or_default();
            let own = link.trim_end().strip_prefix("gitdir: ").map(Path::new);
            if own.map(Path::canonicalize).and_then(Result::ok) != found.own.canonicalize().ok() {
                return Err(format!("'{}' is no longer that worktree", real.display()));
            }
            fs::remove_dir_all(&found.path).map_err(failed)?;
        }
        fs::remove_dir_all(&found.own).map_err(failed)?;
        // Goes with its last one.
        let _ = fs::remove_dir(repository.commondir().join(KEPT));
        Ok(String::new())
    }
}

/// `path` without links, also where nothing is. The folder that it is in must be there.
fn real_path(path: &Path) -> PathBuf {
    match (path.parent().map(Path::canonicalize), path.file_name()) {
        (Some(Ok(parent)), Some(name)) => parent.join(name),
        _ => path.to_owned(),
    }
}

struct Linked {
    path: PathBuf,
    own: PathBuf,
}

impl Linked {
    fn is_locked(&self) -> bool {
        self.own.join("locked").exists()
    }
}

/// The linked worktrees by their paths, also those whose folder is gone.
fn linked(repository: &Repository) -> Result<Vec<Linked>, String> {
    let entries = match fs::read_dir(repository.commondir().join(KEPT)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failed(error)),
    };
    let mut found = Vec::new();
    for entry in entries {
        let own = entry.map_err(failed)?.path();
        let dot_git = fs::read_to_string(own.join("gitdir")).map_err(failed)?;
        let path = Path::new(dot_git.trim_end()).with_file_name("");
        // Without the slash that an empty file name leaves.
        let path = path.components().collect();
        found.push(Linked { path, own });
    }
    found.sort_by(|one, other| one.path.cmp(&other.path));
    Ok(found)
}

fn list(repository: &Repository) -> Answer {
    let common = repository.commondir().canonicalize().map_err(failed)?;
    let main = Repository::open(&common).map_err(said)?;
    let mut text = String::new();
    if let Some(top) = main.workdir() {
        let top: PathBuf = top.components().collect();
        let head = main.refname_to_id("HEAD").unwrap_or(Oid::ZERO_SHA1);
        let at = current_branch(&main)?.map_or_else(
            || "detached".to_owned(),
            |branch| format!("branch refs/heads/{branch}"),
        );
        let _ = write!(text, "worktree {}\nHEAD {head}\n{at}\n\n", top.display());
    } else {
        let _ = write!(text, "worktree {}\nbare\n\n", common.display());
    }
    for found in linked(repository)? {
        if found.is_locked() {
            unsupported("worktree list with a locked one");
        }
        let Linked { path, own } = found;
        let head = fs::read_to_string(own.join("HEAD")).map_err(failed)?;
        let head = head.trim_end();
        if head.starts_with("ref: ") {
            unsupported("worktree list of a branch in a linked worktree");
        }
        let _ = writeln!(text, "worktree {}\nHEAD {head}\ndetached", path.display());
        if !path.join(".git").exists() {
            text += "prunable gitdir file points to non-existent location\n";
        }
        text.push('\n');
    }
    Ok(text)
}
