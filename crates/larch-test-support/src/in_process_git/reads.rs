//! What a command reads: `log`, `ls-files`, `rev-list`, `rev-parse`, `show` and
//! `status`.

use std::fmt::Write as _;

use git2::{Commit, Repository, Sort, Status, StatusOptions};

use super::{Answer, Call, commit_of, current_branch, failed, object_of, parse, said, unsupported};

impl Call<'_> {
    pub fn rev_parse(&self, rest: &[&str]) -> Answer {
        let parsed = parse(
            "rev-parse",
            rest,
            &["--verify", "--abbrev-ref", "--show-toplevel"],
            &[],
        );
        let repository = self.open()?;
        if parsed.has("--show-toplevel") {
            let top = repository
                .workdir()
                .ok_or_else(|| "this operation must be run in a work tree".to_owned())?;
            let top = top.canonicalize().map_err(failed)?;
            return Ok(top.display().to_string());
        }
        let names = parsed.all();
        if parsed.has("--abbrev-ref") {
            let ["HEAD"] = names[..] else {
                unsupported("rev-parse --abbrev-ref of another name than HEAD");
            };
            commit_of(&repository, "HEAD")?;
            return Ok(current_branch(&repository)?.unwrap_or_else(|| "HEAD".to_owned()));
        }
        if names.is_empty() {
            unsupported("rev-parse without a name");
        }
        let mut printed = String::new();
        for name in names {
            if name.contains("..") || name.starts_with('^') {
                unsupported("rev-parse of a range");
            }
            let id = object_of(&repository, name)?.id();
            let _ = writeln!(printed, "{id}");
        }
        Ok(printed)
    }

    pub fn rev_list(&self, rest: &[&str]) -> Answer {
        let parsed = parse("rev-list", rest, &["--parents", "--count"], &["-n"]);
        let repository = self.open()?;
        let commits = history(&repository, &parsed.all(), parsed.value("-n"))?;
        if parsed.has("--count") {
            return Ok(commits.len().to_string());
        }
        let mut printed = String::new();
        for commit in commits {
            let _ = write!(printed, "{}", commit.id());
            if parsed.has("--parents") {
                for parent in commit.parent_ids() {
                    let _ = write!(printed, " {parent}");
                }
            }
            printed.push('\n');
        }
        Ok(printed)
    }

    pub fn log(&self, rest: &[&str]) -> Answer {
        let parsed = parse("log", rest, &["-1"], &["--format", "-n"]);
        let repository = self.open()?;
        let most = if parsed.has("-1") {
            Some("1")
        } else {
            parsed.value("-n")
        };
        let mut names = parsed.all();
        if names.is_empty() {
            names.push("HEAD");
        }
        let mut printed = String::new();
        for commit in history(&repository, &names, most)? {
            let line = match parsed.value("--format") {
                Some("%H") => commit.id().to_string(),
                Some("%P") => commit
                    .parent_ids()
                    .map(|parent| parent.to_string())
                    .collect::<Vec<_>>()
                    .join(" "),
                Some("%T") => commit.tree_id().to_string(),
                Some("%s") => commit
                    .summary()
                    .map_err(said)?
                    .unwrap_or_default()
                    .to_owned(),
                Some("%B") => commit.message().map_err(said)?.to_owned(),
                other => unsupported(&format!("log --format={}", other.unwrap_or_default())),
            };
            let _ = writeln!(printed, "{line}");
        }
        Ok(printed)
    }

    pub fn show(&self, rest: &[&str]) -> Answer {
        let parsed = parse("show", rest, &[], &[]);
        let repository = self.open()?;
        let [name] = parsed.all()[..] else {
            unsupported("show of several objects");
        };
        if !name.contains(':') {
            unsupported("show of a commit");
        }
        let object = object_of(&repository, name)?;
        let blob = object
            .peel_to_blob()
            .map_err(|_| format!("{name} is no file"))?;
        String::from_utf8(blob.content().to_vec()).map_err(|error| error.to_string())
    }

    pub fn ls_files(&self, rest: &[&str]) -> Answer {
        let parsed = parse("ls-files", rest, &["-s", "--stage"], &[]);
        let repository = self.open()?;
        if !parsed.all().is_empty() {
            unsupported("ls-files of some paths");
        }
        let mut printed = String::new();
        for entry in repository.index().map_err(said)?.iter() {
            let path = String::from_utf8_lossy(&entry.path).into_owned();
            if parsed.has("-s") || parsed.has("--stage") {
                let stage = entry.flags >> 12 & 3;
                let _ = writeln!(printed, "{:06o} {} {stage}\t{path}", entry.mode, entry.id);
            } else {
                let _ = writeln!(printed, "{path}");
            }
        }
        Ok(printed)
    }

    /// `diff --name-only`: the files that differ from the index.
    pub fn diff(&self, rest: &[&str]) -> Answer {
        let parsed = parse("diff", rest, &["--no-ext-diff", "--name-only"], &[]);
        if !parsed.has("--name-only") || !parsed.all().is_empty() {
            unsupported("diff without --name-only or of something else than the files");
        }
        let repository = self.open_to_change()?;
        let index = repository.index().map_err(said)?;
        let changes = repository
            .diff_index_to_workdir(Some(&index), None)
            .map_err(said)?;
        let mut printed = String::new();
        for change in changes.deltas() {
            let path = change.old_file().path_bytes().unwrap_or_default();
            let path = String::from_utf8_lossy(path).into_owned();
            if path.contains(|character: char| character != ' ' && !character.is_ascii_graphic())
                || path.contains(['"', '\\'])
            {
                unsupported("diff of a path that git quotes");
            }
            let _ = writeln!(printed, "{path}");
        }
        Ok(printed)
    }

    pub fn status(&self, rest: &[&str]) -> Answer {
        let parsed = parse("status", rest, &["--porcelain"], &[]);
        if !parsed.has("--porcelain") || !parsed.all().is_empty() {
            unsupported("status without --porcelain or of some paths");
        }
        let repository = self.open()?;
        let mut options = StatusOptions::new();
        options.include_untracked(true).renames_head_to_index(true);
        let mut tracked = String::new();
        let mut untracked = String::new();
        for entry in repository
            .statuses(Some(&mut options))
            .map_err(said)?
            .iter()
        {
            let status = entry.status();
            let path = String::from_utf8_lossy(entry.path_bytes()).into_owned();
            if path.contains(|character: char| !character.is_ascii_graphic()) {
                unsupported("status of a path that git quotes");
            }
            if status == Status::WT_NEW {
                let _ = writeln!(untracked, "?? {path}");
            } else if status.is_conflicted() {
                unsupported("status of a conflict");
            } else if status.contains(Status::INDEX_RENAMED) {
                let old = entry
                    .head_to_index()
                    .and_then(|delta| delta.old_file().path().map(|old| old.display().to_string()))
                    .unwrap_or_default();
                let new = entry
                    .head_to_index()
                    .and_then(|delta| delta.new_file().path().map(|new| new.display().to_string()))
                    .unwrap_or_default();
                let _ = writeln!(tracked, "R{} {old} -> {new}", in_worktree(status));
            } else if !status.is_ignored() && !status.is_empty() {
                let _ = writeln!(
                    tracked,
                    "{}{} {path}",
                    in_index(status),
                    in_worktree(status)
                );
            }
        }
        Ok(tracked + &untracked)
    }
}

const fn in_index(status: Status) -> char {
    if status.contains(Status::INDEX_NEW) {
        'A'
    } else if status.contains(Status::INDEX_MODIFIED) {
        'M'
    } else if status.contains(Status::INDEX_DELETED) {
        'D'
    } else if status.contains(Status::INDEX_TYPECHANGE) {
        'T'
    } else {
        ' '
    }
}

const fn in_worktree(status: Status) -> char {
    if status.contains(Status::WT_MODIFIED) {
        'M'
    } else if status.contains(Status::WT_DELETED) {
        'D'
    } else if status.contains(Status::WT_TYPECHANGE) {
        'T'
    } else {
        ' '
    }
}

/// The commits that `names` reach, at most `most`, children first.
fn history<'r>(
    repository: &'r Repository,
    names: &[&str],
    most: Option<&str>,
) -> Result<Vec<Commit<'r>>, String> {
    let mut walk = repository.revwalk().map_err(said)?;
    walk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME)
        .map_err(said)?;
    for name in names {
        if let Some(hidden) = name.strip_prefix('^') {
            walk.hide(commit_of(repository, hidden)?.id())
                .map_err(said)?;
        } else if name.contains("...") {
            unsupported("a symmetric range");
        } else if let Some((from, to)) = name.split_once("..") {
            let of = |end: &str| {
                let end = if end.is_empty() { "HEAD" } else { end };
                commit_of(repository, end).map(|commit| commit.id())
            };
            walk.hide(of(from)?).map_err(said)?;
            walk.push(of(to)?).map_err(said)?;
        } else {
            walk.push(commit_of(repository, name)?.id()).map_err(said)?;
        }
    }
    let most = most.map_or(Ok(usize::MAX), |most| {
        most.parse::<usize>().map_err(|error| error.to_string())
    })?;
    walk.take(most)
        .map(|id| id.and_then(|id| repository.find_commit(id)).map_err(said))
        .collect()
}
