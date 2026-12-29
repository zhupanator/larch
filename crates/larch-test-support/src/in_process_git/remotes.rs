//! `clone`, `fetch`, `push` and `remote`, between folders of this machine.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
    path::Path,
};

use git2::{
    AutotagOption, BranchType, FetchOptions, ObjectType, PushOptions, Remote, RemoteCallbacks,
    Repository, build::CheckoutBuilder,
};

use super::{
    Answer, Call,
    create::{drop_empty_sections, lay_out, needs_quotes, quoted},
    current_branch, failed, parse, said, unsupported,
};

/// A path that a command takes for a repository, never an address.
#[track_caller]
fn local(address: &str) {
    if address.contains("://") || (address.contains(':') && !address.starts_with(['/', '.'])) {
        unsupported("a repository that isn't a folder");
    }
}

/// The repository on the other side, whose settings count as well.
#[track_caller]
pub fn open_other(folder: &str) -> Result<Repository, String> {
    // Never the repository that a wrong path happens to be in.
    Repository::open(folder).map_err(said)?;
    Call::new(Path::new(folder), &[]).open()
}

/// Refuse a remote with several addresses: `git` fetches from the first and
/// pushes to all, and libgit2 takes the last.
fn one_address(repository: &Repository, name: &str) -> Result<(), String> {
    let config = repository.config().map_err(said)?;
    let mut addresses = 0;
    config
        .multivar(&format!("remote.{name}.url"), None)
        .and_then(|found| found.for_each(|_| addresses += 1))
        .map_err(said)?;
    if addresses > 1 {
        unsupported("a remote with several addresses");
    }
    Ok(())
}

/// Refuse to move or remove a remote where libgit2 would touch another one's
/// settings, or leave some of its own.
fn usual(repository: &Repository, name: &str, renamed: bool) -> Result<(), String> {
    let remote = repository.find_remote(name).map_err(said)?;
    let specs = format!("+refs/heads/*:refs/remotes/{name}/*");
    let fetched = remote.fetch_refspecs().map_err(said)?;
    if fetched.len() != 1 || fetched.get(0).map_err(said)? != Some(&specs) {
        unsupported("a change of a remote that fetches elsewhere");
    }
    let config = repository.config().map_err(said)?;
    let mut settings = config.entries(None).map_err(said)?;
    let mut seen = BTreeSet::new();
    while let Some(setting) = settings.next() {
        let setting = setting.map_err(said)?;
        let key = setting.name().map_err(said)?;
        // libgit2 looks for this anywhere in a key.
        let section = format!("remote.{name}.");
        if !key.contains(&section) {
            continue;
        }
        if !seen.insert(key.to_owned()) {
            unsupported("a change of a remote with a repeated setting");
        }
        if key
            .strip_prefix(&section)
            .is_none_or(|key| key.contains('.'))
        {
            unsupported("a change of a remote beside one of its name and a dot");
        }
        if renamed && needs_quotes(setting.value().map_err(said)?) {
            unsupported("remote rename with a setting that needs quotes");
        }
    }
    Ok(())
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
            ["remove", name] => {
                // Where libgit2 would delete more than `git`, or leave a setting.
                usual(&repository, name, false)?;
                let config = repository.config().map_err(said)?;
                let mut dotted = config
                    .entries(Some("^branch\\..*\\..*\\.remote$"))
                    .map_err(said)?;
                if dotted.next().is_some() {
                    unsupported("remote remove beside a branch with a dot");
                }
                repository.remote_delete(name).map_err(said)?;
                drop_empty_sections(&repository.commondir().join("config"))?;
                Ok(())
            }
            ["rename", from, to] => {
                usual(&repository, from, true)?;
                repository.remote_rename(from, to).map_err(said)?;
                drop_empty_sections(&repository.commondir().join("config"))?;
                Ok(())
            }
            ["get-url", name] => {
                one_address(&repository, name)?;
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
    pub fn remote_of<'r>(
        &self,
        repository: &'r Repository,
        name: &str,
    ) -> Result<Remote<'r>, String> {
        if let Ok(remote) = repository.find_remote(name) {
            one_address(repository, name)?;
            let url = remote.url().map_err(said)?;
            local(url);
            if !Path::new(url).is_absolute() {
                unsupported("a remote with a relative path");
            }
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
        let parsed = parse("push", rest, &["-q", "-f", "-u"], &[]);
        let repository = self.open_to_change()?;
        let names = parsed.all();
        let [name, specs @ ..] = &names[..] else {
            unsupported("push without a remote");
        };
        if specs.is_empty() {
            unsupported("push without a branch");
        }
        let mut remote = self.remote_of(&repository, name)?;
        if remote.pushurl().map_err(said)?.is_some() {
            unsupported("push to a pushurl");
        }
        let served = open_other(remote.url().map_err(said)?)?;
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
            if full
                .iter()
                .any(|spec| !spec.trim_start_matches('+').starts_with("refs/heads/"))
            {
                unsupported("push -u of anything but a branch");
            }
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
        let parsed = parse("fetch", rest, &["-q", "--no-tags"], &[]);
        let repository = self.open_to_change()?;
        let names = parsed.all();
        let current = current_branch(&repository)?;
        let (name, specs) = match &names[..] {
            [] => {
                let config = repository.config().map_err(said)?;
                let followed = current
                    .as_ref()
                    .and_then(|branch| config.get_string(&format!("branch.{branch}.remote")).ok());
                if followed.is_some_and(|remote| remote != "origin") {
                    unsupported("fetch without the name of a remote other than origin");
                }
                ("origin", &[][..])
            }
            [name, specs @ ..] => (*name, specs),
        };
        let onto = current.as_deref().filter(|_| !repository.is_bare());
        for spec in specs {
            check_fetched(spec, onto);
        }
        let mut remote = self.remote_of(&repository, name)?;
        if specs.is_empty() && remote.name().map_err(said)?.is_none() {
            unsupported("fetch of a folder without refs");
        }
        let served = open_other(remote.url().map_err(said)?)?;
        let mut followed = Vec::new();
        for spec in &remote.fetch_refspecs().map_err(said)? {
            let spec = spec.map_err(said)?;
            check_fetched(spec, onto);
            followed.push(spec.to_owned());
        }
        let wanted = specs.iter().map(|spec| (*spec).to_owned());
        let wanted: Vec<_> = if specs.is_empty() {
            followed
        } else {
            wanted.collect()
        };
        if wanted.is_empty() {
            unsupported("fetch from a remote that names no refs to fetch");
        }
        bring(&served, &repository, &wanted, !parsed.has("--no-tags"))?;
        let mut options = FetchOptions::new();
        options.download_tags(if parsed.has("--no-tags") {
            AutotagOption::None
        } else {
            AutotagOption::Auto
        });
        remote
            .fetch(specs, Some(&mut options), None)
            .map_err(said)?;
        Ok(String::new())
    }

    pub fn clone_repository(&self, rest: &[&str]) -> Answer {
        let parsed = parse(
            "clone",
            rest,
            &["-q", "--bare", "--no-checkout", "--shared"],
            &["-b"],
        );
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
        let source = open_other(&url)?;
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
        let made_objects = made.join("objects");
        let clone = Call {
            date: self.date,
            leaves_conflicts: false,
            directory: made,
            arguments: &[],
            settings: self.settings.clone(),
        }
        .open()?;
        let objects = source.commondir().join("objects");
        if parsed.has("--shared") {
            let objects = objects.canonicalize().map_err(failed)?;
            let list = made_objects.join("info");
            fs::write(list.join("alternates"), format!("{}\n", objects.display()))
                .map_err(failed)?;
        } else {
            copy_objects(&objects, &made_objects)?;
        }
        copy_refs(&source, &clone, bare)?;
        if !bare {
            let checkout = !parsed.has("--no-checkout");
            start_branch(&clone, &head, &there, &url, checkout)?;
        }
        Ok(String::new())
    }
}

/// The repository that `repository` borrows objects from, if any.
#[track_caller]
fn lender_of(repository: &Repository) -> Result<Option<Repository>, String> {
    let list = repository.commondir().join("objects/info/alternates");
    let text = match fs::read_to_string(&list) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failed(error)),
    };
    let objects = Path::new(text.strip_suffix('\n').unwrap_or(&text));
    let folder = objects.parent().filter(|_| {
        !text.trim_end().contains('\n') && objects.is_absolute() && objects.ends_with("objects")
    });
    let Some(lender) = folder.and_then(|folder| Repository::open_bare(folder).ok()) else {
        unsupported("alternates but the objects of one repository");
    };
    Ok(Some(lender))
}

/// Bring the objects of the refs that `specs` name, as `git` would, which leaves
/// out what a ref here or of a lender of objects reaches, and with `tags` those of
/// the tags on them. The fetch then finds all there: by itself
/// libgit2 takes from a folder what any ref of it reaches.
pub fn bring(
    served: &Repository,
    repository: &Repository,
    specs: &[String],
    tags: bool,
) -> Result<(), String> {
    let mut walk = served.revwalk().map_err(said)?;
    for spec in specs {
        let from = spec.trim_start_matches('+').split(':').next();
        let from = from.unwrap_or_default();
        if let Some(folder) = from.strip_suffix('*') {
            for found in served
                .references_glob(&format!("{folder}*"))
                .map_err(said)?
            {
                let found = found.and_then(|found| found.peel_to_commit());
                walk.push(found.map_err(said)?.id()).map_err(said)?;
            }
        } else {
            // libgit2 says nothing of a ref that isn't there.
            let found = served.find_reference(from);
            let found = found.map_err(|_| format!("couldn't find remote ref {from}"))?;
            let found = found.peel_to_commit().map_err(said)?;
            walk.push(found.id()).map_err(said)?;
        }
    }
    let near = lender_of(repository)?;
    for near in near.iter().chain([repository]) {
        for here in near.references().map_err(said)? {
            // What a commit here reaches is here too.
            if let Ok(here) = here.and_then(|here| here.peel_to_commit())
                && served.find_commit(here.id()).is_ok()
            {
                walk.hide(here.id()).map_err(said)?;
            }
        }
    }
    let mut builder = served.packbuilder().map_err(said)?;
    builder.insert_walk(&mut walk).map_err(said)?;
    if builder.object_count() > 0 {
        let folder = repository.commondir().join("objects/pack");
        builder.write(&folder, 0o444).map_err(said)?;
    }
    if tags {
        let (from, to) = (served.odb().map_err(said)?, repository.odb().map_err(said)?);
        to.refresh().map_err(said)?;
        for tag in served.references_glob("refs/tags/*").map_err(said)? {
            let tag = tag.map_err(said)?;
            let object = tag.peel(ObjectType::Any).map_err(said)?;
            if let Some(id) = tag.target().filter(|_| to.exists(object.id())) {
                let tag = from.read(id).map_err(said)?;
                to.write(tag.kind(), tag.data()).map_err(said)?;
            }
        }
    }
    Ok(())
}

/// Refuse a fetch that `git` may refuse: libgit2 passes over such an update and
/// says nothing. `onto` is the branch whose files are there.
#[track_caller]
fn check_fetched(spec: &str, onto: Option<&str>) {
    let Some((_, to)) = spec
        .strip_prefix('+')
        .and_then(|spec| spec.split_once(':'))
        .filter(|(from, to)| {
            // A `*` ends both or neither. Tags have rules of their own.
            let plain = |name: &str| {
                let name = name.strip_suffix("/*").unwrap_or(name);
                name.starts_with("refs/") && !name.starts_with("refs/tags") && !name.contains('*')
            };
            plain(from) && plain(to) && from.ends_with('*') == to.ends_with('*')
        })
    else {
        unsupported("fetch of anything but +refs/<there>:refs/<here>");
    };
    if onto.is_some_and(|branch| {
        let branch = format!("refs/heads/{branch}");
        to.strip_suffix('*')
            .map_or(to == branch, |to| branch.starts_with(to))
    }) {
        unsupported("fetch onto the current branch");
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
    // One ref of `there` that the short `name` may mean; `git` refuses two.
    let one = |there: &Repository, name: &str| {
        let mut found = ["refs/heads/", "refs/tags/", "refs/remotes/"]
            .iter()
            .map(|kind| format!("{kind}{name}"))
            .filter(|full| there.find_reference(full).is_ok());
        let first = found.next();
        if found.next().is_some() {
            unsupported("push of a name that is a branch and a tag");
        }
        first
    };
    let (from, to) = spec
        .split_once(':')
        .map_or((spec, None), |(from, to)| (from, Some(to)));
    let source = match from {
        "" => String::new(),
        "HEAD" => current_branch(repository)?.map_or_else(
            || "HEAD".to_owned(),
            |branch| format!("refs/heads/{branch}"),
        ),
        name if name.starts_with("refs/") => name.to_owned(),
        name => match one(repository, name) {
            Some(full) => full,
            None => repository
                .revparse_single(name)
                .map_err(|_| format!("src refspec {name} does not match any"))?
                .id()
                .to_string(),
        },
    };
    let kind = ["refs/heads/", "refs/tags/"]
        .into_iter()
        .find(|kind| source.starts_with(kind));
    let target = match to {
        // Without another name it is the same one there.
        None if source.starts_with("refs/") => source.clone(),
        Some(to) if to.starts_with("refs/") => to.to_owned(),
        Some(to) if !to.is_empty() => match (one(served, to), kind) {
            (Some(full), _) => full,
            (None, Some(kind)) => format!("{kind}{to}"),
            (None, None) => return Err(format!("The destination {to} is not a full refname")),
        },
        _ => return Err(format!("{spec} names no destination")),
    };
    if source.is_empty() && served.find_reference(&target).is_err() {
        return Err(format!(
            "unable to delete '{target}': remote ref does not exist"
        ));
    }
    if target.starts_with("refs/heads/")
        && !source.is_empty()
        && repository
            .revparse_single(&source)
            .map_err(said)?
            .as_commit()
            .is_none()
    {
        return Err(format!("{target} may only be a commit"));
    }
    if target.starts_with("refs/tags/") && !forced && served.find_reference(&target).is_ok() {
        unsupported("push to a tag that is there");
    }
    Ok(format!("{plus}{source}:{target}"))
}

/// Give a clone all objects of the repository, as `git` does on one machine:
/// also those that no ref reaches, and each as a hard link.
fn copy_objects(from: &Path, to: &Path) -> Result<(), String> {
    if from.join("info/alternates").exists() {
        unsupported("clone of a repository that borrows objects");
    }
    for entry in fs::read_dir(from).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let (path, target) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type().map_err(failed)?.is_dir() {
            fs::create_dir_all(&target).map_err(failed)?;
            copy_objects(&path, &target)?;
        } else if fs::hard_link(&path, &target).is_err() {
            fs::copy(&path, &target).map_err(failed)?;
        }
    }
    Ok(())
}

/// Write the refs of a clone in one file, as `git clone` does.
fn copy_refs(source: &Repository, clone: &Repository, bare: bool) -> Result<(), String> {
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
