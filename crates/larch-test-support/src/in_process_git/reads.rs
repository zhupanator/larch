//! What a command reads: `log`, `ls-files`, `rev-list`, `rev-parse`, `show` and
//! `status`.

use std::{collections::HashSet, fmt::Write as _};

use git2::{Commit, Repository, Status, StatusOptions};

use super::{Answer, Call, commit_of, current_branch, failed, object_of, parse, said, unsupported};

impl Call<'_> {
    pub fn rev_parse(&self, rest: &[&str]) -> Answer {
        let parsed = parse(
            "rev-parse",
            rest,
            &["-q", "--verify", "--abbrev-ref", "--show-toplevel"],
            &[],
        );
        let repository = self.open()?;
        let names = parsed.only_names();
        let ways = ["--verify", "--abbrev-ref", "--show-toplevel"];
        if ways.iter().filter(|way| parsed.has(way)).count() > 1
            || parsed.has("-q") && !parsed.has("--verify")
        {
            unsupported("rev-parse with these switches together");
        }
        if parsed.has("--show-toplevel") {
            if !names.is_empty() {
                unsupported("rev-parse --show-toplevel with a name");
            }
            let top = repository
                .workdir()
                .ok_or_else(|| "this operation must be run in a work tree".to_owned())?;
            let top = top.canonicalize().map_err(failed)?;
            return Ok(top.display().to_string());
        }
        if parsed.has("--abbrev-ref") {
            let ["HEAD"] = names else {
                unsupported("rev-parse --abbrev-ref of another name than HEAD");
            };
            commit_of(&repository, "HEAD")?;
            return Ok(current_branch(&repository)?.unwrap_or_else(|| "HEAD".to_owned()));
        }
        if names.is_empty() {
            unsupported("rev-parse without a name");
        }
        if parsed.has("--verify") && names.len() > 1 {
            return Err("Needed a single revision".to_owned());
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
        let commits = history(&repository, parsed.only_names(), parsed.value("-n"))?;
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
        let names = match parsed.only_names() {
            [] => &["HEAD"],
            names => names,
        };
        let mut printed = String::new();
        for commit in history(&repository, names, most)? {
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
        let [name] = parsed.only_names()[..] else {
            unsupported("show of several objects");
        };
        if !name.contains(':') {
            unsupported("show of a commit");
        }
        let object = object_of(&repository, name)?;
        let Ok(blob) = object.peel_to_blob() else {
            unsupported("show of what is no file");
        };
        String::from_utf8(blob.content().to_vec()).map_err(|error| error.to_string())
    }

    pub fn ls_files(&self, rest: &[&str]) -> Answer {
        let parsed = parse("ls-files", rest, &["-s", "--stage"], &[]);
        let repository = self.open()?;
        if !parsed.all().is_empty() {
            unsupported("ls-files of some paths");
        }
        let top = repository.workdir().map(std::path::Path::canonicalize);
        let here = self.directory.canonicalize().map_err(failed)?;
        if top.transpose().map_err(failed)? != Some(here) {
            unsupported("ls-files below the top of a worktree");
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
            } else if !status.is_ignored() && status != Status::CURRENT {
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

/// The commits that `names` reach, at most `most`, in the order of `git`: the
/// latest first, and of one date the one that was found first.
fn history<'r>(
    repository: &'r Repository,
    names: &[&str],
    most: Option<&str>,
) -> Result<Vec<Commit<'r>>, String> {
    let (mut shown, mut hidden) = (Vec::new(), Vec::new());
    for name in names {
        if let Some(name) = name.strip_prefix('^') {
            hidden.push(commit_of(repository, name)?);
        } else if name.contains("...") {
            unsupported("a symmetric range");
        } else if let Some((from, to)) = name.split_once("..") {
            let of = |end: &str| commit_of(repository, if end.is_empty() { "HEAD" } else { end });
            hidden.push(of(from)?);
            shown.push(of(to)?);
        } else {
            shown.push(commit_of(repository, name)?);
        }
    }
    let mut seen = HashSet::new();
    while let Some(commit) = hidden.pop() {
        if seen.insert(commit.id()) {
            hidden.extend(commit.parents());
        }
    }
    let most = most.map_or(Ok(usize::MAX), |most| {
        most.parse::<usize>().map_err(|error| error.to_string())
    })?;
    let mut next = Vec::new();
    let mut find = |next: &mut Vec<Commit<'r>>, commit: Commit<'r>| {
        if seen.insert(commit.id()) {
            let date = commit.time().seconds();
            let at = next.partition_point(|other| other.time().seconds() >= date);
            next.insert(at, commit);
        }
    };
    for commit in shown {
        find(&mut next, commit);
    }
    let mut found = Vec::new();
    while found.len() < most && !next.is_empty() {
        let commit = next.remove(0);
        for parent in commit.parents() {
            find(&mut next, parent);
        }
        found.push(commit);
    }
    Ok(found)
}
