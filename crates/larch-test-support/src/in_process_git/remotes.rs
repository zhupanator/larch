//! `clone`, `fetch`, `push` and `remote`, between folders of this machine.

use std::{cell::RefCell, collections::BTreeMap, fmt::Write as _, fs, path::Path};

use git2::{
    AutotagOption, BranchType, Direction, FetchOptions, ObjectType, PushOptions, Remote,
    RemoteCallbacks, Repository, build::CheckoutBuilder,
};

use super::{
    Answer, Call,
    create::{drop_empty_sections, lay_out, quoted},
    current_branch, failed, parse, said, unsupported,
};

/// A path that a command takes for a repository, never an address.
fn local(address: &str) {
    if address.contains("://") || (address.contains(':') && !address.starts_with(['/', '.'])) {
        unsupported("a repository that isn't a folder");
    }
}

impl Call<'_> {
    pub fn remote(&self, rest: &[&str]) -> Answer {
        let parsed = parse("remote", rest, &[], &[]);
        let repository = self.open()?;
        match parsed.all()[..] {
            ["add", name, url] => repository.remote(name, url).map(drop),
            ["set-url", name, url] => {
                repository.find_remote(name).map_err(said)?;
                repository.remote_set_url(name, url)
            }
            ["remove" | "rm", name] => {
                repository.remote_delete(name).map_err(said)?;
                drop_empty_sections(&repository.commondir().join("config"))?;
                Ok(())
            }
            ["get-url", name] => {
                let remote = repository.find_remote(name).map_err(said)?;
                return remote.url().map(str::to_owned).map_err(said);
            }
            _ => unsupported("remote with these arguments"),
        }
        .map_err(said)?;
        Ok(String::new())
    }

    /// The remote of that name, or the folder. A folder is given from the
    /// folder of the command.
    fn remote_of<'r>(&self, repository: &'r Repository, name: &str) -> Result<Remote<'r>, String> {
        if let Ok(remote) = repository.find_remote(name) {
            local(remote.url().map_err(said)?);
            return Ok(remote);
        }
        local(name);
        let folder = self.directory.join(name);
        if !folder.is_dir() {
            return Err(format!("'{name}' does not appear to be a git repository"));
        }
        repository
            .remote_anonymous(&folder.display().to_string())
            .map_err(said)
    }

    pub fn push(&self, rest: &[&str]) -> Answer {
        let parsed = parse("push", rest, &["-f", "-u"], &[]);
        let repository = self.open_to_change()?;
        let names = parsed.all();
        let [name, specs @ ..] = &names[..] else {
            unsupported("push without a remote");
        };
        if specs.is_empty() {
            unsupported("push without a branch");
        }
        let mut remote = self.remote_of(&repository, name)?;
        let served = Repository::open(remote.url().map_err(said)?).map_err(said)?;
        if !served.is_bare() {
            unsupported("push to a repository with a worktree");
        }
        let hooks = served.path().join("hooks");
        if fs::read_dir(hooks).is_ok_and(|mut hooks| {
            hooks.any(|hook| hook.is_ok_and(|hook| hook.path().extension().is_none()))
        }) {
            unsupported("push to a repository with hooks");
        }
        let mut full = Vec::new();
        for spec in specs {
            full.push(whole(&repository, &served, spec, parsed.has("-f"))?);
        }
        let refused = RefCell::new(Vec::new());
        let mut callbacks = RemoteCallbacks::new();
        callbacks.push_update_reference(|name, status| {
            if let Some(status) = status {
                refused.borrow_mut().push(format!("{name}: {status}"));
            }
            Ok(())
        });
        let mut options = PushOptions::new();
        options.remote_callbacks(callbacks);
        remote.push(&full, Some(&mut options)).map_err(said)?;
        drop(options);
        let refused = refused.into_inner();
        if !refused.is_empty() {
            return Err(refused.join(", "));
        }
        if parsed.has("-u") {
            for spec in &full {
                let (from, to) = spec
                    .trim_start_matches('+')
                    .split_once(':')
                    .unwrap_or_default();
                let from = from.trim_start_matches("refs/heads/");
                let to = to.trim_start_matches("refs/heads/");
                repository
                    .find_branch(from, BranchType::Local)
                    .and_then(|mut branch| branch.set_upstream(Some(&format!("{name}/{to}"))))
                    .map_err(said)?;
            }
        }
        Ok(String::new())
    }

    pub fn fetch(&self, rest: &[&str]) -> Answer {
        let parsed = parse("fetch", rest, &["--no-tags", "--tags", "--prune"], &[]);
        let repository = self.open_to_change()?;
        let names = parsed.all();
        let (name, specs) = match &names[..] {
            [] => ("origin", &[][..]),
            [name, specs @ ..] => (*name, specs),
        };
        for spec in specs {
            if !spec.contains(':') {
                unsupported("fetch of a branch into FETCH_HEAD alone");
            }
        }
        let mut remote = self.remote_of(&repository, name)?;
        if specs.is_empty() && remote.name().map_err(said)?.is_none() {
            unsupported("fetch of a folder without refs");
        }
        let mut options = FetchOptions::new();
        options.download_tags(if parsed.has("--no-tags") {
            AutotagOption::None
        } else if parsed.has("--tags") {
            AutotagOption::All
        } else {
            AutotagOption::Auto
        });
        if parsed.has("--prune") {
            options.prune(git2::FetchPrune::On);
        }
        remote
            .fetch(specs, Some(&mut options), None)
            .map_err(said)?;
        Ok(String::new())
    }

    pub fn clone_repository(&self, rest: &[&str]) -> Answer {
        let parsed = parse("clone", rest, &["--bare", "--no-checkout"], &["-b"]);
        let names = parsed.all();
        let [from, to] = names[..] else {
            unsupported("clone without the name of its folder");
        };
        local(from);
        let url = if Path::new(from).is_absolute() {
            from.to_owned()
        } else {
            let folder = self.directory.canonicalize().map_err(failed)?;
            folder.join(from).display().to_string()
        };
        let source = Repository::open(&url).map_err(said)?;
        let directory = self.directory.join(to);
        if directory
            .read_dir()
            .is_ok_and(|mut entries| entries.next().is_some())
        {
            return Err(format!(
                "destination path '{to}' already exists and is not an empty directory."
            ));
        }
        let there = current_branch(&source)?
            .unwrap_or_else(|| unsupported("clone of a repository with a detached HEAD"));
        let head = match parsed.value("-b") {
            Some(branch) => {
                source
                    .find_branch(branch, BranchType::Local)
                    .map_err(|_| format!("Remote branch {branch} not found in upstream origin"))?;
                branch.to_owned()
            }
            None => there.clone(),
        };
        let bare = parsed.has("--bare");
        let made = if bare {
            directory
        } else {
            directory.join(".git")
        };
        let mut more = format!("[remote \"origin\"]\n\turl = {}\n", quoted(&url));
        if !bare {
            let _ = write!(
                more,
                "\tfetch = +refs/heads/*:refs/remotes/origin/*\n\
                 [branch \"{head}\"]\n\tremote = origin\n\tmerge = refs/heads/{head}\n"
            );
        }
        lay_out(&made, bare, &head, &more)?;
        let clone = Call {
            directory: made,
            arguments: &[],
            settings: self.settings.clone(),
        }
        .open()?;
        copy_history(&source, &clone, &url, bare)?;
        if !bare {
            let checkout = !parsed.has("--no-checkout");
            start_branch(&clone, &head, &there, &url, checkout)?;
        }
        Ok(String::new())
    }
}

/// `spec` with whole names on both sides, as `git push` completes it.
fn whole(
    repository: &Repository,
    served: &Repository,
    spec: &str,
    force: bool,
) -> Result<String, String> {
    let (forced, spec) = spec
        .strip_prefix('+')
        .map_or((force, spec), |spec| (true, spec));
    let plus = if forced { "+" } else { "" };
    let (from, to) = spec.split_once(':').unwrap_or((spec, spec));
    let source = match from {
        "" => String::new(),
        "HEAD" => current_branch(repository)?.map_or_else(
            || "HEAD".to_owned(),
            |branch| format!("refs/heads/{branch}"),
        ),
        name => match repository.resolve_reference_from_short_name(name) {
            Ok(reference) => reference.name().map_err(said)?.to_owned(),
            Err(_) => repository
                .revparse_single(name)
                .map_err(|_| format!("src refspec {name} does not match any"))?
                .id()
                .to_string(),
        },
    };
    let target = if to.starts_with("refs/") {
        to.to_owned()
    } else if to == "HEAD" && to == from {
        source.clone()
    } else if let Ok(there) = served.resolve_reference_from_short_name(to) {
        there.name().map_err(said)?.to_owned()
    } else if source.starts_with("refs/tags/") {
        format!("refs/tags/{to}")
    } else if source.starts_with("refs/heads/") {
        format!("refs/heads/{to}")
    } else {
        return Err(format!("The destination {to} is not a full refname"));
    };
    Ok(format!("{plus}{source}:{target}"))
}

/// Copy the commits of all branches and tags, and write the refs in one file,
/// as `git clone` does.
fn copy_history(
    source: &Repository,
    clone: &Repository,
    url: &str,
    bare: bool,
) -> Result<(), String> {
    let under = if bare {
        "refs/heads/"
    } else {
        "refs/remotes/origin/"
    };
    let mut refs = BTreeMap::new();
    for reference in source.references().map_err(said)? {
        let reference = reference.map_err(said)?;
        let name = reference.name().map_err(said)?;
        let name = if let Some(branch) = name.strip_prefix("refs/heads/") {
            format!("{under}{branch}")
        } else if name.starts_with("refs/tags/") {
            name.to_owned()
        } else {
            continue;
        };
        let object = reference.resolve().and_then(|found| {
            let id = found.target().unwrap_or(git2::Oid::ZERO_SHA1);
            source.find_object(id, None)
        });
        let object = object.map_err(said)?;
        let mut line = format!("{} {name}\n", object.id());
        if object.kind() == Some(ObjectType::Tag) {
            let peeled = object.peel(ObjectType::Any).map_err(said)?;
            let _ = writeln!(line, "^{}", peeled.id());
        }
        refs.insert(name, line);
    }
    if refs.is_empty() {
        return Ok(());
    }
    let mut remote = clone.remote_anonymous(url).map_err(said)?;
    let mut connection = remote
        .connect_auth(Direction::Fetch, None, None)
        .map_err(said)?;
    let mut options = FetchOptions::new();
    options
        .download_tags(AutotagOption::All)
        .update_fetchhead(false);
    connection
        .remote()
        .download(
            &["+refs/heads/*:refs/heads/*", "+refs/tags/*:refs/tags/*"],
            Some(&mut options),
        )
        .map_err(said)?;
    drop(connection);
    let mut packed = "# pack-refs with: peeled fully-peeled sorted \n".to_owned();
    packed.extend(refs.into_values());
    fs::write(clone.path().join("packed-refs"), packed).map_err(failed)
}

/// Give a new clone its own branch `head`, and its files. `there` is the branch
/// of the served repository's `HEAD`.
fn start_branch(
    clone: &Repository,
    head: &str,
    there: &str,
    url: &str,
    checkout: bool,
) -> Result<(), String> {
    let followed = format!("refs/remotes/origin/{head}");
    let Ok(start) = clone.find_reference(&followed) else {
        // A clone of an empty repository.
        return Ok(());
    };
    let commit = start.peel_to_commit().map_err(said)?;
    let message = format!("clone: from {url}");
    clone
        .reference_symbolic(
            "refs/remotes/origin/HEAD",
            &format!("refs/remotes/origin/{there}"),
            true,
            &message,
        )
        .map_err(said)?;
    clone
        .reference(&format!("refs/heads/{head}"), commit.id(), true, &message)
        .map_err(said)?;
    if checkout {
        clone
            .checkout_tree(commit.as_object(), Some(CheckoutBuilder::new().force()))
            .map_err(said)?;
    }
    Ok(())
}
