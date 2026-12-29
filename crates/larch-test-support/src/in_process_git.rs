//! `git` for the setups of tests, carried out in the test's process by libgit2.
//! It writes real repositories and starts no program. `docs/rust-testing.md`
//! lists what it carries out; `tests/in_process_git.rs` compares each form with
//! the installed `git`.

use std::path::{Path, PathBuf};

use git2::{Config, ConfigLevel, Oid, Repository, RepositoryOpenFlags, Signature, Time};

mod arguments;
mod branches;
mod commits;
mod create;
mod merges;
mod reads;
pub(crate) mod recorded;
mod remotes;

use arguments::{Parsed, parse};
pub use merges::merge_conflicts;

/// The name, address and date of every commit that sets no other.
const NAME: &str = "Larch Fixture";
const EMAIL: &str = "fixture@example.invalid";
/// 2001-02-03T04:05:06Z, as in `GitRepository`. All commits have this one date,
/// so the same setup gives the same ids each time.
const DATE: i64 = 981_173_106;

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
    /// Whether a merge may leave conflicts: only `recorded_git` lets it, which
    /// compares them with those that the installed `git` left.
    leaves_conflicts: bool,
}

impl<'a> Call<'a> {
    fn new(directory: &Path, arguments: &'a [&'a str]) -> Self {
        let mut call = Self {
            directory: directory.to_owned(),
            arguments,
            settings: Vec::new(),
            leaves_conflicts: false,
        };
        while let [flag, value, rest @ ..] = call.arguments {
            match *flag {
                "-C" => call.directory.push(value),
                "-c" => {
                    let (key, value) = value.split_once('=').unwrap_or((value, "true"));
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
            "diff" => self.diff(rest),
            "fetch" => self.fetch(rest),
            "init" => self.init(rest),
            "log" => self.log(rest),
            "ls-remote" => self.ls_remote(rest),
            "ls-files" => self.ls_files(rest),
            "merge" => self.merge(rest),
            "mv" => self.mv(&parse(verb, rest, &[], &[])),
            "push" => self.push(rest),
            "read-tree" => self.read_tree(rest),
            "remote" => self.remote(rest),
            "reset" => self.reset(rest),
            "rev-list" => self.rev_list(rest),
            "rev-parse" => self.rev_parse(rest),
            "rm" => self.rm(&parse(verb, rest, &["--cached", "-f", "-r"], &[])),
            "show" => self.show(rest),
            "stash" => self.stash(rest),
            "status" => self.status(rest),
            "symbolic-ref" => self.symbolic_ref(rest),
            "tag" => self.tag(rest),
            "update-index" => self.update_index(rest),
            "update-ref" => self.update_ref(rest),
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

    /// The repository of the folder, with its own settings and no others.
    fn open(&self) -> Result<Repository, String> {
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
        let config = repository.config().map_err(said)?;
        for (key, what) in [
            ("core.hookspath", "hooks"),
            ("core.fsmonitor", "a file monitor"),
            ("filter.*", "filters"),
            ("merge.*.driver", "merge drivers"),
            ("extensions.*", "extensions of the repository"),
        ] {
            // The null device holds no hook.
            if key == "core.hookspath" && config.get_string(key).as_deref() == Ok("/dev/null") {
                continue;
            }
            let mut entries = config
                .entries(Some(&format!(
                    "^{}$",
                    key.replace('.', "\\.").replace('*', ".*")
                )))
                .map_err(said)?;
            if entries.next().is_some() {
                unsupported(what);
            }
        }
        for key in ["commit.gpgsign", "tag.gpgsign"] {
            if config.get_bool(key).unwrap_or(false) {
                unsupported("signing");
            }
        }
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
        Signature::new(&name, &email, &Time::new(DATE, 0)).map_err(said)
    }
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
