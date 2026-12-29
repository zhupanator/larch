//! `HEAD`, branches, tags and other refs: `branch`, `checkout`, `reset`, `tag`
//! and `update-ref`.

use git2::{BranchType, Oid, Repository, ResetType, build::CheckoutBuilder};

use super::{
    Answer, Call, commit_of, commits::head_commit, commits::message_of, current_branch, keep_head,
    log_head, parse, said, unsupported,
};

/// The remote-tracking branch that `start` names, which a new branch follows.
fn followed(repository: &Repository, start: &str) -> Option<String> {
    let name = start.trim_start_matches("refs/remotes/");
    repository
        .find_branch(name, BranchType::Remote)
        .is_ok()
        .then(|| name.to_owned())
}

/// Write the files of `commit` where they differ from those of `HEAD`, and
/// refuse to lose a change.
pub fn switch_files(repository: &Repository, commit: &git2::Commit<'_>) -> Result<(), String> {
    if head_commit(repository)?.is_some_and(|head| head.tree_id() == commit.tree_id())
        && repository
            .index()
            .map_err(said)?
            .path()
            .is_some_and(std::path::Path::exists)
    {
        return Ok(());
    }
    let mut how = CheckoutBuilder::new();
    how.safe();
    // In a clone without files each one is missing, and nobody deleted it.
    let index = repository.index().map_err(said)?;
    if !index.path().is_some_and(std::path::Path::exists) {
        how.recreate_missing(true);
    }
    repository
        .checkout_tree(commit.as_object(), Some(&mut how))
        .map_err(said)?;
    super::check_attributes(repository)
}

impl Call<'_> {
    pub fn branch(&self, rest: &[&str]) -> Answer {
        let parsed = parse(
            "branch",
            rest,
            &["-q", "-f", "-D", "--show-current"],
            &["--set-upstream-to"],
        );
        let repository = self.open()?;
        let names = parsed.all();
        if parsed.has("--show-current") {
            return Ok(current_branch(&repository)?.unwrap_or_default());
        }
        if let Some(upstream) = parsed.value("--set-upstream-to") {
            let name = match names[..] {
                [] => current_branch(&repository)?.ok_or("HEAD is detached")?,
                [name] => name.to_owned(),
                _ => unsupported("branch of several names"),
            };
            follow(&repository, &name, upstream)?;
            return Ok(String::new());
        }
        if parsed.has("-D") {
            for name in names {
                repository
                    .find_branch(name, BranchType::Local)
                    .and_then(|mut branch| branch.delete())
                    .map_err(said)?;
            }
            return Ok(String::new());
        }
        let (name, start) = match names[..] {
            [name] => (name, "HEAD"),
            [name, start] => (name, start),
            _ => unsupported("branch with these arguments"),
        };
        let commit = commit_of(&repository, start)?;
        if current_branch(&repository)?.as_deref() == Some(name) {
            return Err(format!("cannot force update the current branch '{name}'"));
        }
        new_branch(&repository, name, &commit, start, parsed.has("-f"))?;
        Ok(String::new())
    }

    pub fn checkout(&self, rest: &[&str]) -> Answer {
        let parsed = parse(
            "checkout",
            rest,
            &["-q", "--detach", "-f"],
            &["-b", "-B", "--orphan"],
        );
        let repository = self.open_to_change()?;
        if let Some(paths) = &parsed.paths
            && !paths.is_empty()
        {
            return self.checkout_paths(&repository, &parsed.names, paths);
        }
        if parsed.has("-f") {
            unsupported("checkout -f");
        }
        let start = match parsed.names[..] {
            [] => None,
            ["-"] => Some("@{-1}"),
            [name] => Some(name),
            _ => unsupported("checkout of paths without --"),
        };
        if let Some(name) = parsed.value("--orphan") {
            if start.is_some() {
                unsupported("checkout --orphan from another commit");
            }
            if repository.find_branch(name, BranchType::Local).is_ok() {
                return Err(format!("a branch named '{name}' already exists"));
            }
            repository
                .reference_symbolic("HEAD", &format!("refs/heads/{name}"), true, "")
                .map_err(said)?;
            return Ok(String::new());
        }
        let created = parsed.value("-b").or_else(|| parsed.value("-B"));
        if let Some(name) = created {
            return checkout_new(&repository, name, start, parsed.value("-B").is_some());
        }
        let Some(start) = start else {
            if !parsed.has("--detach") {
                unsupported("checkout without a name");
            }
            let commit = commit_of(&repository, "HEAD")?;
            detach(&repository, &commit, "HEAD")?;
            return Ok(String::new());
        };
        // `-` names the branch that was left, or the commit.
        let left;
        let start = if start == "@{-1}" {
            left = match repository.revparse_ext(start).map_err(said)? {
                (_, Some(reference)) => reference.shorthand().map_err(said)?.to_owned(),
                (object, None) => object.id().to_string(),
            };
            left.as_str()
        } else {
            start
        };
        let branch = repository.find_branch(start, BranchType::Local);
        if !parsed.has("--detach") {
            if branch.is_ok() {
                let commit = commit_of(&repository, &format!("refs/heads/{start}"))?;
                switch_files(&repository, &commit)?;
                repository
                    .set_head(&format!("refs/heads/{start}"))
                    .map_err(said)?;
                return Ok(String::new());
            }
            // A branch that only the remote has is made and followed.
            let there = format!("origin/{start}");
            if repository.revparse_single(start).is_err()
                && repository.find_branch(&there, BranchType::Remote).is_ok()
            {
                for remote in &repository.remotes().map_err(said)? {
                    let other = remote.map_err(said)?;
                    let other = format!("{other}/{start}");
                    if other != there && repository.find_branch(&other, BranchType::Remote).is_ok()
                    {
                        unsupported("checkout of a branch of several remotes");
                    }
                }
                return checkout_new(&repository, start, Some(&there), false);
            }
        }
        let commit = commit_of(&repository, start)?;
        switch_files(&repository, &commit)?;
        detach(&repository, &commit, start)?;
        Ok(String::new())
    }

    fn checkout_paths(&self, repository: &Repository, names: &[&str], paths: &[&str]) -> Answer {
        let mut builder = CheckoutBuilder::new();
        builder.force();
        let mut index = repository.index().map_err(said)?;
        if let [commit] = names {
            let tree = commit_of(repository, commit)?.tree().map_err(said)?;
            for name in paths {
                let path = self.below_top(repository, name)?;
                let entry = tree.get_path(&path).map_err(said)?;
                if entry.kind() != Some(git2::ObjectType::Blob) {
                    unsupported("checkout of a folder from a commit");
                }
                builder.path(path).map_err(said)?;
            }
            return repository
                .checkout_tree(tree.as_object(), Some(&mut builder))
                .map(|()| String::new())
                .map_err(said);
        }
        if !names.is_empty() {
            unsupported("checkout of paths from several commits");
        }
        for name in paths {
            let path = self.below_top(repository, name)?;
            if !index.iter().any(|entry| {
                std::path::Path::new(&*String::from_utf8_lossy(&entry.path)).starts_with(&path)
            }) {
                return Err(format!(
                    "pathspec '{name}' did not match any file(s) known to git"
                ));
            }
            builder.path(path).map_err(said)?;
        }
        repository
            .checkout_index(Some(&mut index), Some(&mut builder))
            .map_err(said)?;
        Ok(String::new())
    }

    pub fn reset(&self, rest: &[&str]) -> Answer {
        let parsed = parse("reset", rest, &["-q", "--hard", "--soft", "--mixed"], &[]);
        let repository = self.open_to_change()?;
        let to = match parsed.names[..] {
            _ if parsed.paths.is_some() => unsupported("reset of paths"),
            [] => "HEAD",
            [to] => to,
            _ => unsupported("reset of paths"),
        };
        let commit = commit_of(&repository, to)?;
        let kind = if parsed.has("--hard") {
            ResetType::Hard
        } else if parsed.has("--soft") {
            ResetType::Soft
        } else {
            ResetType::Mixed
        };
        reset_to(&repository, &commit, kind, to)?;
        Ok(String::new())
    }

    pub fn symbolic_ref(&self, rest: &[&str]) -> Answer {
        let parsed = parse("symbolic-ref", rest, &[], &[]);
        let [name, target] = parsed.only_names() else {
            unsupported("symbolic-ref but to set one");
        };
        let repository = self.open()?;
        if *name == "HEAD" && !target.starts_with("refs/heads/") {
            unsupported("a HEAD that names no branch");
        }
        if name.starts_with("refs/heads/") || named_by(&repository, target)? != *target {
            unsupported("a branch that is a symbolic ref");
        }
        repository
            .reference_symbolic(name, target, true, "")
            .map_err(said)?;
        Ok(String::new())
    }

    pub fn tag(&self, rest: &[&str]) -> Answer {
        let parsed = parse("tag", rest, &["-a", "-f"], &["-m"]);
        let repository = self.open()?;
        let names = parsed.all();
        let (name, start) = match names[..] {
            [name] => (name, "HEAD"),
            [name, start] => (name, start),
            _ => unsupported("tag with these arguments"),
        };
        let object = repository.revparse_single(start).map_err(said)?;
        let messages: Vec<&str> = parsed.values("-m").collect();
        let made = if messages.is_empty() {
            if parsed.has("-a") {
                unsupported("tag -a without a message");
            }
            repository.tag_lightweight(name, &object, parsed.has("-f"))
        } else {
            repository.tag(
                name,
                &object,
                &self.signature(&repository)?,
                &message_of(&messages)?,
                parsed.has("-f"),
            )
        };
        made.map(|_| String::new()).map_err(said)
    }

    pub fn update_ref(&self, rest: &[&str]) -> Answer {
        let parsed = parse("update-ref", rest, &["-d"], &[]);
        let repository = self.open()?;
        let names = parsed.only_names();
        let expected = |old: Option<&&str>, name: &str| -> Result<(), String> {
            let Some(old) = old else { return Ok(()) };
            let now = repository.refname_to_id(name).unwrap_or(Oid::ZERO_SHA1);
            let old = if old.bytes().all(|byte| byte == b'0') {
                Oid::ZERO_SHA1
            } else {
                repository.revparse_single(old).map_err(said)?.id()
            };
            if now == old {
                Ok(())
            } else {
                Err(format!(
                    "cannot lock ref '{name}': is at {now} but expected {old}"
                ))
            }
        };
        if parsed.has("-d") {
            let [name, old @ ..] = names else {
                unsupported("update-ref -d without a ref");
            };
            expected(old.first(), name)?;
            if named_by(&repository, name)? != *name {
                unsupported("update-ref -d of a symbolic ref");
            }
            // A ref that isn't there is deleted already.
            if let Ok(mut reference) = repository.find_reference(name) {
                reference.delete().map_err(said)?;
            }
            return Ok(String::new());
        }
        let [name, value, old @ ..] = names else {
            unsupported("update-ref with these arguments");
        };
        expected(old.first(), name)?;
        let target = repository.revparse_single(value).map_err(said)?;
        let name = named_by(&repository, name)?;
        if target.as_commit().is_none() && (name == "HEAD" || name.starts_with("refs/heads/")) {
            return Err(format!("cannot update '{name}' to what is no commit"));
        }
        repository
            .reference(&name, target.id(), true, "")
            .map_err(said)?;
        Ok(String::new())
    }
}

/// The ref that `name` leads to, there or not, when it is a symbolic one.
fn named_by(repository: &Repository, name: &str) -> Result<String, String> {
    let mut name = name.to_owned();
    if name != "HEAD" && !name.starts_with("refs/") {
        unsupported("update-ref of a short name");
    }
    // As many as `git` follows.
    for _ in 0..5 {
        let Ok(reference) = repository.find_reference(&name) else {
            return Ok(name);
        };
        match reference.symbolic_target().map_err(said)? {
            Some(target) => target.clone_into(&mut name),
            None => return Ok(name),
        }
    }
    Err(format!("{name}: too many symbolic refs"))
}

/// Point `HEAD` itself at `commit`, which `name` named.
fn detach(repository: &Repository, commit: &git2::Commit<'_>, name: &str) -> Result<(), String> {
    let left = match current_branch(repository)? {
        Some(branch) => branch,
        None => commit_of(repository, "HEAD")?.id().to_string(),
    };
    let message = format!("checkout: moving from {left} to {name}");
    repository
        .reference("HEAD", commit.id(), true, &message)
        .map(drop)
        .map_err(said)
}

/// Reset to `commit`, which `name` named, and log it as `git` does.
fn reset_to(
    repository: &Repository,
    commit: &git2::Commit<'_>,
    kind: ResetType,
    name: &str,
) -> Result<(), String> {
    let before = commit_of(repository, "HEAD")?.id();
    keep_head(repository)?;
    repository
        .reset(commit.as_object(), kind, None)
        .map_err(said)?;
    if before != commit.id() {
        // libgit2 logged the id in place of the name.
        let mut log = repository.reflog("HEAD").map_err(said)?;
        log.remove(0, false).map_err(said)?;
        log.write().map_err(said)?;
    }
    log_head(repository, &format!("reset: moving to {name}"))
}

/// `checkout -b` or, with `reset`, `-B`.
fn checkout_new(repository: &Repository, name: &str, start: Option<&str>, reset: bool) -> Answer {
    let full = format!("refs/heads/{name}");
    if head_commit(repository)?.is_none() && start.is_none() {
        repository
            .reference_symbolic("HEAD", &full, true, "")
            .map_err(said)?;
        return Ok(String::new());
    }
    let from = start.unwrap_or("HEAD");
    let commit = commit_of(repository, from)?;
    if !reset && repository.find_reference(&full).is_ok() {
        return Err(format!("a branch named '{name}' already exists"));
    }
    switch_files(repository, &commit)?;
    if current_branch(repository)?.as_deref() == Some(name) {
        let message = format!("branch: Reset to {from}");
        repository
            .reference(&full, commit.id(), true, &message)
            .map_err(said)?;
        log_head(repository, &message)?;
        log_head(
            repository,
            &format!("checkout: moving from {name} to {name}"),
        )?;
        return Ok(String::new());
    }
    new_branch(repository, name, &commit, from, reset)?;
    repository.set_head(&full).map_err(said)?;
    Ok(String::new())
}

/// Make `name` at `commit`, which `start` named, and let it follow a
/// remote-tracking branch it starts from.
fn new_branch(
    repository: &Repository,
    name: &str,
    commit: &git2::Commit<'_>,
    start: &str,
    force: bool,
) -> Result<(), String> {
    let full = format!("refs/heads/{name}");
    let there = repository.find_reference(&full).is_ok();
    if there && !force {
        return Err(format!("a branch named '{name}' already exists"));
    }
    if !git2::Branch::name_is_valid(name).map_err(said)? {
        return Err(format!("'{name}' is not a valid branch name"));
    }
    let how = if there { "Reset to" } else { "Created from" };
    repository
        .reference(&full, commit.id(), force, &format!("branch: {how} {start}"))
        .map_err(said)?;
    if let Some(upstream) = followed(repository, start) {
        follow(repository, name, &upstream)?;
    }
    Ok(())
}

fn follow(repository: &Repository, name: &str, upstream: &str) -> Result<(), String> {
    repository
        .find_branch(name, BranchType::Local)
        .and_then(|mut branch| branch.set_upstream(Some(upstream)))
        .map_err(said)
}
