//! What a command reads: `ls-files`, `rev-parse` and `status`.

use std::fmt::Write as _;

use git2::{Status, StatusOptions};

use super::{Answer, Call, failed, object_of, parse, said, unsupported};

impl Call<'_> {
    pub fn rev_parse(&self, rest: &[&str]) -> Answer {
        let parsed = parse("rev-parse", rest, &["-q", "--verify"], &[]);
        let repository = self.open()?;
        let names = parsed.only_names();
        if names.is_empty() || parsed.has("-q") && !parsed.has("--verify") {
            unsupported("rev-parse with these arguments");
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
            let path = plain(&entry.path);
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
            let path = plain(entry.path_bytes());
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

/// A path that `git` prints as it is.
#[track_caller]
fn plain(path: &[u8]) -> &str {
    match std::str::from_utf8(path) {
        Ok(path) if !path.contains(|c: char| !c.is_ascii_graphic() || "\"\\".contains(c)) => path,
        _ => unsupported("a path that git quotes"),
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
