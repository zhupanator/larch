//! `git` for the setups of tests, carried out in the test's process by libgit2.
//! It writes real repositories and starts no program. `docs/rust-testing.md`
//! lists what it carries out; `tests/in_process_git.rs` compares each form with
//! the installed `git`.

use std::{
    collections::BTreeSet,
    ffi::OsStr,
    os::unix::ffi::OsStrExt as _,
    path::{Path, PathBuf},
};

use git2::{Config, ConfigLevel, Oid, Repository, RepositoryOpenFlags, Signature, Time};

mod arguments;
mod branches;
mod commits;
mod create;
mod index_info;
mod larchs;
mod merges;
mod reads;
pub mod recorded;
mod remotes;
mod worktrees;

use arguments::{Parsed, parse};
pub use index_info::index_info;
pub use merges::merge_conflicts;

/// The name, address and date of every commit that sets no other.
const NAME: &str = "Larch Fixture";
const EMAIL: &str = "fixture@example.invalid";
/// 2001-02-03T04:05:06Z, as in `GitRepository`. All commits have this one date,
/// so the same setup gives the same ids each time.
pub const DATE: i64 = 981_173_106;

/// The bit of an index entry for `update-index --skip-worktree`.
const SKIP_WORKTREE: u16 = 0x4000;

/// What a command prints, or why `git` would refuse it.
type Answer = Result<String, String>;

/// Carry out `git <arguments>` in `directory`: what it prints, without the last
/// line's end.
///
/// # Panics
/// When the command fails, and for any form that isn't in the closed list.
#[expect(
    clippy::must_use_candidate,
    reason = "most commands are run for what they change"
)]
#[track_caller]
pub fn git(directory: &Path, arguments: &[&str]) -> String {
    match git_try(directory, arguments) {
        Ok(printed) => printed,
        Err(error) => panic!("git {arguments:?} in {}: {error}", directory.display()),
    }
}

/// [`git`], for a command that may fail.
///
/// # Errors
/// Says why the command fails.
///
/// # Panics
/// For any form that isn't in the closed list.
#[track_caller]
pub fn git_try(directory: &Path, arguments: &[&str]) -> Result<String, String> {
    let call = Call::new(directory, arguments);
    let printed = call.run()?;
    Ok(printed.trim_end_matches('\n').to_owned())
}

/// Commit what is staged as of now, for a test of how old a commit is.
///
/// # Panics
/// When there is nothing to commit.
#[track_caller]
pub fn commit_now(directory: &Path, message: &str) {
    let arguments = ["commit", "-q", "-m", message];
    let mut call = Call::new(directory, &arguments);
    call.date = Signature::now(NAME, EMAIL).map_or(DATE, |now| now.when().seconds());
    call.run().expect("a commit");
}

/// Refuse a form that only the real `git` may carry out.
#[track_caller]
fn unsupported(what: &str) -> ! {
    panic!(
        "the tests' in-process git doesn't carry out {what}: an integration test may run the real \
         git, or add the form with its contract (docs/rust-testing.md)"
    )
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "it is given to `map_err` everywhere"
)]
fn said(error: git2::Error) -> String {
    error.message().to_owned()
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "it is given to `map_err` everywhere"
)]
fn failed(error: std::io::Error) -> String {
    error.to_string()
}

/// One command line.
struct Call<'a> {
    directory: PathBuf,
    /// The verb and what follows it.
    arguments: &'a [&'a str],
    /// The settings of `-c`.
    settings: Vec<(String, &'a str)>,
    /// The date of its commits.
    date: i64,
    /// Whether a merge may leave conflicts: only [`recorded`] lets it, which
    /// compares them with those that the installed `git` left.
    leaves_conflicts: bool,
}

impl<'a> Call<'a> {
    fn new(directory: &Path, arguments: &'a [&'a str]) -> Self {
        let mut call = Self {
            directory: directory.to_owned(),
            arguments,
            settings: Vec::new(),
            date: DATE,
            leaves_conflicts: false,
        };
        while let [flag, value, rest @ ..] = call.arguments {
            match *flag {
                "-C" => call.directory.push(value),
                "-c" => {
                    let option = *value;
                    let (key, value) = option.split_once('=').unwrap_or((option, "true"));
                    let key = key.to_ascii_lowercase();
                    match (key.as_str(), value) {
                        ("user.name" | "user.email" | "init.defaultbranch", _)
                        | (
                            "commit.gpgsign"
                            | "tag.gpgsign"
                            | "maintenance.auto"
                            | "advice.detachedhead",
                            "false",
                        )
                        | ("gc.auto", "0") => {}
                        _ => unsupported(&format!("-c {key}={value}")),
                    }
                    call.settings.push((key, value));
                }
                _ => break,
            }
            call.arguments = rest;
        }
        call
    }

    fn run(&self) -> Answer {
        let Some((verb, rest)) = self.arguments.split_first() else {
            unsupported("no command");
        };
        match *verb {
            "add" => self.add(&parse(verb, rest, &["-A", "-f", "-u"], &[])),
            "branch" => self.branch(rest),
            "checkout" => self.checkout(rest),
            "clone" => self.clone_repository(rest),
            "commit" => self.commit(rest),
            "config" => self.config(rest),
            "fetch" => self.fetch(rest),
            "init" => self.init(rest),
            "ls-files" => self.ls_files(rest),
            "merge" => self.merge(rest),
            "push" => self.push(rest),
            "remote" => self.remote(rest),
            "reset" => self.reset(rest),
            "rev-parse" => self.rev_parse(rest),
            "status" => self.status(rest),
            "symbolic-ref" => self.symbolic_ref(rest),
            "tag" => self.tag(rest),
            "update-index" => self.update_index(rest),
            "update-ref" => self.update_ref(rest),
            "worktree" => self.worktree(rest),
            other => unsupported(other),
        }
    }

    fn setting(&self, key: &str) -> Option<&str> {
        self.settings
            .iter()
            .rev()
            .find(|(name, _)| name == key)
            .map(|(_, value)| *value)
    }

    /// The repository of the folder, with its own settings and no others. It is
    /// refused when one of them, or an attribute, might change what a command does.
    fn open(&self) -> Result<Repository, String> {
        let repository = self.open_unchecked()?;
        check_settings(&repository.config().map_err(said)?)?;
        check_attributes(&repository)?;
        Ok(repository)
    }

    fn open_unchecked(&self) -> Result<Repository, String> {
        let nowhere: [&str; 0] = [];
        let repository =
            Repository::open_ext(&self.directory, RepositoryOpenFlags::empty(), nowhere)
                .map_err(said)?;
        let mut config = Config::new().map_err(said)?;
        config
            .add_file(
                &repository.commondir().join("config"),
                ConfigLevel::Local,
                false,
            )
            .map_err(said)?;
        repository.set_config(&config).map_err(said)?;
        Ok(repository)
    }

    /// [`Call::open`] for a command that changes commits or files: one that
    /// would run a program of the repository is refused.
    fn open_to_change(&self) -> Result<Repository, String> {
        let repository = self.open()?;
        check_skipped(&repository)?;
        if let Ok(hooks) = repository.commondir().join("hooks").read_dir() {
            for hook in hooks {
                let name = hook.map_err(failed)?.file_name();
                if !name.to_string_lossy().ends_with(".sample") {
                    unsupported("hooks");
                }
            }
        }
        Ok(repository)
    }

    fn identity(&self, config: &Config) -> (String, String) {
        let of = |key: &str, otherwise: &str| {
            self.setting(key)
                .map(str::to_owned)
                .or_else(|| config.get_string(key).ok())
                .unwrap_or_else(|| otherwise.to_owned())
        };
        (of("user.name", NAME), of("user.email", EMAIL))
    }

    fn signature(&self, repository: &Repository) -> Result<Signature<'static>, String> {
        let (name, email) = self.identity(&repository.config().map_err(said)?);
        Signature::new(&name, &email, &Time::new(self.date, 0)).map_err(said)
    }
}

/// Refuse a setting that isn't known to change nothing, or to be followed.
#[track_caller]
fn check_settings(config: &Config) -> Result<(), String> {
    let mut entries = config.entries(None).map_err(said)?;
    while let Some(entry) = entries.next() {
        let entry = entry.map_err(said)?;
        let name = entry.name().map_err(said)?;
        let value = entry.value().unwrap_or("true");
        // `<section>.<the middle>.<key>`; the middle may hold dots.
        let (section, rest) = name.split_once('.').unwrap_or((name, ""));
        let (middle, key) = rest.rsplit_once('.').unwrap_or(("", rest));
        let known = match (section, middle.is_empty(), key) {
            ("core", true, "repositoryformatversion") | ("gc" | "maintenance", true, "auto") => {
                matches!(value, "0" | "false")
            }
            ("core", true, "filemode") => value == "true",
            // The null device holds no hook.
            ("core", true, "hookspath") => value == "/dev/null",
            ("core", true, "autocrlf")
            | ("commit" | "tag", true, "gpgsign")
            | ("rerere", true, "enabled") => value == "false",
            (
                "core",
                true,
                "bare" | "logallrefupdates" | "ignorecase" | "precomposeunicode",
            )
            | ("user", true, "name" | "email")
            | ("init", true, "defaultbranch")
            | ("remote", false, "url" | "fetch" | "pushurl")
            | ("branch", false, "remote" | "merge")
            // What a server allows a client to ask for, and larch's own.
            | (
                "uploadpack",
                true,
                "allowanysha1inwant" | "allowreachablesha1inwant" | "allowtipsha1inwant" | "allowfilter",
            )
            | ("larch", ..) => true,
            _ => false,
        };
        if !known {
            unsupported(&format!("a command under the setting {name}={value}"));
        }
    }
    Ok(())
}

/// The attributes that larch's own repository has. They change no byte of a file
/// that has no carriage return.
const LINE_ENDINGS: &[u8] = b"* text=auto eol=lf\n";

/// Whether the only attributes that `top` has at its own level are
/// [`LINE_ENDINGS`], in the file and in the index, and nothing that the index
/// names has a carriage return.
fn plain_line_endings(repository: &Repository, top: &Path) -> Result<bool, String> {
    // The bytes of a plain file; none where there is no file.
    let read = |path: &Path| match path.symlink_metadata() {
        Ok(found) if found.is_file() => std::fs::read(path).map(Some).map_err(failed),
        Ok(_) => Err(format!("{} is no plain file", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(failed(error)),
    };
    let own = top.join(".gitattributes");
    if !own.is_file() || read(&own).ok().flatten().as_deref() != Some(LINE_ENDINGS) {
        return Ok(false);
    }
    for entry in repository.index().map_err(said)?.iter() {
        let blob = repository.find_blob(entry.id).map_err(said)?;
        if entry.path == b".gitattributes" && blob.content() != LINE_ENDINGS {
            return Ok(false);
        }
        let file = top.join(OsStr::from_bytes(&entry.path));
        let Ok(text) = read(&file) else {
            return Ok(false);
        };
        let returns = |text: &[u8]| text.contains(&b'\r');
        if returns(blob.content()) || text.is_some_and(|text| returns(&text)) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Refuse attributes, which may change the bytes of a file, beside or above any
/// file of the index: all but [`plain_line_endings`].
#[track_caller]
fn check_attributes(repository: &Repository) -> Result<(), String> {
    let mut there = repository.commondir().join("info/attributes").exists();
    if let Some(top) = repository.workdir() {
        let plain = plain_line_endings(repository, top)?;
        let mut folders = BTreeSet::from([PathBuf::new()]);
        for entry in repository.index().map_err(said)?.iter() {
            let path = PathBuf::from(OsStr::from_bytes(&entry.path));
            there |=
                path.ends_with(".gitattributes") && !(plain && path == Path::new(".gitattributes"));
            folders.extend(path.ancestors().skip(1).map(Path::to_owned));
        }
        there |= folders.iter().any(|folder| {
            !(plain && folder == Path::new("")) && top.join(folder).join(".gitattributes").exists()
        });
    }
    if there {
        unsupported("a command under attributes");
    }
    Ok(())
}

/// Refuse to look for changes where a file is missing that the index says to skip:
/// libgit2 takes it for deleted, and `git` doesn't.
#[track_caller]
fn check_skipped(repository: &Repository) -> Result<(), String> {
    let Some(top) = repository.workdir() else {
        return Ok(());
    };
    for entry in repository.index().map_err(said)?.iter() {
        let path = top.join(String::from_utf8_lossy(&entry.path).as_ref());
        if entry.flags_extended & SKIP_WORKTREE != 0 && path.symlink_metadata().is_err() {
            unsupported("a look for changes where a skipped file is missing");
        }
    }
    Ok(())
}

/// Keep where `HEAD` was, as `git` does before it moves it far.
fn keep_head(repository: &Repository) -> Result<(), String> {
    let head = commit_of(repository, "HEAD")?.id();
    std::fs::write(repository.path().join("ORIG_HEAD"), format!("{head}\n")).map_err(failed)
}

/// The commit that `revision` names.
fn commit_of<'r>(repository: &'r Repository, revision: &str) -> Result<git2::Commit<'r>, String> {
    repository
        .revparse_single(revision)
        .and_then(|object| object.peel_to_commit())
        .map_err(|error| format!("{revision}: {}", error.message()))
}

/// The object that `name` names; `:<path>` and `:<stage>:<path>` are in the index.
fn object_of<'r>(repository: &'r Repository, name: &str) -> Result<git2::Object<'r>, String> {
    let not_there = |error: git2::Error| format!("{name}: {}", error.message());
    if name.contains(":.") && !name.contains(":.git") {
        unsupported("a path from the folder of the command");
    }
    let Some(path) = name.strip_prefix(':') else {
        return repository.revparse_single(name).map_err(not_there);
    };
    let (stage, path) = match path.split_once(':') {
        Some((stage @ ("0" | "1" | "2" | "3"), path)) => (stage.parse().unwrap_or(0), path),
        _ => (0, path),
    };
    let entry = repository
        .index()
        .map_err(said)?
        .get_path(Path::new(path), stage)
        .ok_or_else(|| format!("{name} is not in the index"))?;
    repository.find_object(entry.id, None).map_err(not_there)
}

/// Add `message` to the log of `HEAD`, which `git` does even where `HEAD` stays.
fn log_head(repository: &Repository, message: &str) -> Result<(), String> {
    let head = commit_of(repository, "HEAD")?.id();
    let who = Signature::now(NAME, EMAIL).map_err(said)?;
    let mut log = repository.reflog("HEAD").map_err(said)?;
    log.append(head, &who, Some(message)).map_err(said)?;
    log.write().map_err(said)
}

/// The branch that `HEAD` names, born or not; none when it is detached.
fn current_branch(repository: &Repository) -> Result<Option<String>, String> {
    let head = repository.find_reference("HEAD").map_err(said)?;
    Ok(head
        .symbolic_target()
        .map_err(said)?
        .map(|name| name.trim_start_matches("refs/heads/").to_owned()))
}

/// Point what `HEAD` names, or a detached `HEAD` itself, at `target`.
fn move_head(repository: &Repository, target: Oid, message: &str) -> Result<(), String> {
    let name = current_branch(repository)?.map_or_else(
        || "HEAD".to_owned(),
        |branch| format!("refs/heads/{branch}"),
    );
    repository
        .reference(&name, target, true, message)
        .map(drop)
        .map_err(said)
}
