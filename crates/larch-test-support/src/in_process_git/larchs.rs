//! The forms that larch itself starts and no setup of a test needs.

use std::{
    ffi::OsStr, fmt::Write as _, fs, io::Write as _, os::unix::ffi::OsStrExt as _, path::Path,
};

use git2::{Delta, Direction, FetchOptions, Oid, Patch, Remote, Repository};

use super::{
    Answer, Call, SKIP_WORKTREE, commit_of, failed, parse,
    remotes::{bring, open_other},
    said, unsupported,
};
use crate::index_stat::holds;

impl Call<'_> {
    /// [`Call::run`], with these forms.
    pub fn run_for_larch(&self) -> Answer {
        let Some((verb, rest)) = self.arguments.split_first() else {
            unsupported("no command");
        };
        let instead = |arguments: &[&str]| {
            Call {
                directory: self.directory.clone(),
                arguments,
                settings: self.settings.clone(),
                date: self.date,
                leaves_conflicts: false,
            }
            .run()
        };
        match (*verb, rest) {
            ("diff", _) => self.diff(rest),
            ("ls-remote", _) => self.ls_remote(rest),
            // A clone that keeps nothing of the one it copied from is like any other.
            ("clone", ["--reference-if-able", _, "--dissociate", from, to]) => {
                instead(&["clone", from, to])
            }
            ("checkout", ["--no-track", "-b", name, start]) => {
                // A branch of a remote is followed by its name alone.
                let start = commit_of(&self.open()?, start)?.id().to_string();
                instead(&["checkout", "-b", name, &start])
            }
            ("add", ["--", path]) if path.starts_with(":(literal)") => {
                let path = path.strip_prefix(":(literal)").unwrap_or(path);
                if !self.directory.join(path).is_file() {
                    unsupported("add of a literal path that is no file");
                }
                instead(&["add", "--", path])
            }
            ("fetch", ["--no-tags", "--quiet", name, spec]) if !spec.starts_with("+refs/") => {
                self.fetch_one(name, spec)
            }
            _ => self.run(),
        }
    }

    /// `+<id>:<ref>`, and `<ref>`, which only `FETCH_HEAD` then names.
    fn fetch_one(&self, name: &str, spec: &str) -> Answer {
        let repository = self.open_to_change()?;
        let mut remote = self.remote_of(&repository, name)?;
        if let Some((id, into)) = spec.trim_start_matches('+').split_once(':') {
            let id = Oid::from_str(id).map_err(said)?;
            fetch_commit(&repository, &remote, id, into)?;
        } else if spec.starts_with("refs/") {
            let served = open_other(remote.url().map_err(said)?)?;
            bring(&served, &repository, &[spec.to_owned()], false)?;
            let mut options = FetchOptions::new();
            options.download_tags(git2::AutotagOption::None);
            remote
                .fetch(&[spec], Some(&mut options), None)
                .map_err(said)?;
        } else {
            unsupported("fetch of a short name");
        }
        Ok(String::new())
    }

    /// `diff --no-ext-diff --name-only`: the files that differ from the index.
    fn diff(&self, rest: &[&str]) -> Answer {
        if matches!(rest, ["--cached", _, "--numstat", "-z", ..]) {
            return self.staged_lines(rest);
        }
        let ["--no-ext-diff", "--name-only"] = rest else {
            unsupported("diff of something else than the files, or with their lines");
        };
        let repository = self.open()?;
        let index = repository.index().map_err(said)?;
        let changes = repository
            .diff_index_to_workdir(Some(&index), None)
            .map_err(said)?;
        let mut printed = String::new();
        for change in changes.deltas() {
            let path = change.old_file().path_bytes().unwrap_or_default();
            // `git` skips a file that the index says to skip, there or not.
            let entry = index.get_path(Path::new(OsStr::from_bytes(path)), 0);
            if entry.is_some_and(|entry| entry.flags_extended & SKIP_WORKTREE != 0) {
                continue;
            }
            let path = String::from_utf8_lossy(path).into_owned();
            if path.contains(|character: char| character != ' ' && !character.is_ascii_graphic())
                || path.contains(['"', '\\'])
            {
                unsupported("diff of a path that git quotes");
            }
            let _ = writeln!(printed, "{path}");
            // A path with a conflict is told again where the file isn't ours.
            if change.status() == Delta::Conflicted
                && let Some(ours) = index.get_path(Path::new(&path), 2)
            {
                let file = repository.workdir().unwrap_or(&self.directory).join(&path);
                if !file.is_file() {
                    unsupported("diff of a file with a conflict that is gone");
                }
                if !holds(&file, &ours).map_err(failed)? {
                    let _ = writeln!(printed, "{path}");
                }
            }
        }
        Ok(printed)
    }

    /// `diff --cached --no-ext-diff --numstat -z -M50%`: the lines that each staged
    /// file gains and loses, of files that no rename can be made of.
    fn staged_lines(&self, rest: &[&str]) -> Answer {
        if rest != ["--cached", "--no-ext-diff", "--numstat", "-z", "-M50%"] {
            unsupported("another form of diff --cached");
        }
        let repository = self.open()?;
        let tree = commit_of(&repository, "HEAD")?.tree().map_err(said)?;
        let staged = repository
            .diff_tree_to_index(Some(&tree), None, None)
            .map_err(said)?;
        let mut printed = String::new();
        for (at, change) in staged.deltas().enumerate() {
            let lines = Patch::from_diff(&staged, at).map_err(said)?;
            let (Delta::Modified, Some(lines)) = (change.status(), lines) else {
                unsupported("diff --cached of more than changed texts");
            };
            if lines.delta().flags().is_binary() {
                unsupported("diff --cached of more than changed texts");
            }
            let (_, gained, lost) = lines.line_stats().map_err(said)?;
            let path = change.new_file().path_bytes().unwrap_or_default();
            let path = std::str::from_utf8(path).map_err(|error| error.to_string())?;
            let _ = write!(printed, "{gained}\t{lost}\t{path}\0");
        }
        Ok(printed)
    }

    /// `ls-remote <remote> <pattern>`: the refs that a pattern with one `*` at
    /// its end finds, tags with what they name.
    fn ls_remote(&self, rest: &[&str]) -> Answer {
        let parsed = parse("ls-remote", rest, &[], &[]);
        let [name, pattern] = parsed.all()[..] else {
            unsupported("ls-remote without one pattern");
        };
        let Some(prefix) = pattern
            .strip_suffix('*')
            .filter(|prefix| prefix.starts_with("refs/") && !prefix.contains(['*', '?', '[']))
        else {
            unsupported("ls-remote with another pattern");
        };
        let repository = self.open()?;
        let mut remote = self.remote_of(&repository, name)?;
        let connection = remote
            .connect_auth(Direction::Fetch, None, None)
            .map_err(said)?;
        let mut printed = String::new();
        for head in connection.list().map_err(said)? {
            if head.name().starts_with(prefix) {
                let _ = writeln!(printed, "{}\t{}", head.oid(), head.name());
            }
        }
        Ok(printed)
    }
}

/// Fetch the commit `id`, which no ref need name, into the ref `into`.
fn fetch_commit(
    repository: &Repository,
    remote: &Remote<'_>,
    id: Oid,
    into: &str,
) -> Result<(), String> {
    let served = open_other(remote.url().map_err(said)?)?;
    let id_text = id.to_string();
    if commit_of(&served, &id_text).is_err() {
        return Err(format!("remote error: upload-pack: not our ref {id}"));
    }
    if commit_of(repository, &id_text).is_err() {
        let mut walk = served.revwalk().map_err(said)?;
        walk.push(id).map_err(said)?;
        let mut pack = served.packbuilder().map_err(said)?;
        pack.insert_walk(&mut walk).map_err(said)?;
        let odb = repository.odb().map_err(said)?;
        let mut writer = odb.packwriter().map_err(said)?;
        pack.foreach(|part| writer.write_all(part).is_ok())
            .map_err(said)?;
        writer.commit().map_err(said)?;
    }
    let url = remote.url().map_err(said)?;
    let url = url.strip_suffix(".git").unwrap_or(url);
    fs::write(
        repository.path().join("FETCH_HEAD"),
        format!("{id}\t\t'{id}' of {url}\n"),
    )
    .map_err(failed)?;
    repository
        .reference(into, id, true, "fetch")
        .map(drop)
        .map_err(said)
}
