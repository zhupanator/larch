//! `larch patch`: a local patched copy of the installed release (#9916).
//!
//! `build` makes a runnable copy of the release with chosen merged fixes in a
//! folder of its own, `use` proves that a copy is unchanged and says how to go
//! on with it, and `list` names the copies this machine keeps. Nothing here
//! changes an installed release, and a copy never supplies release provenance.

mod copy;
#[cfg(test)]
pub mod tests;

use crate::programs::programs;
use crate::{
    github_repository_resolution::parse_github_remote_url,
    implement_epic_commands::{
        Outcome, Verb,
        binding::{Pace, normalize_epic, with_github_forge},
        bindings, emit,
        installation::Side,
        moving,
        version::Release,
    },
    release_assets::{is_semver, sha256_bytes},
    release_build, release_plugin_runtime,
    release_stage::stop_on_signal,
    release_worktree::{Worktrees, has_unchecked, lock, require_private, require_unchanged},
};
use clap::{Args, Subcommand};
use copy::{Base, Change, Copy, EXECUTABLE, Fix, MANIFEST, Manifest, RECEIPT, RUNTIME};
use larch_adapters::{
    GixRepository, RepositoryRoot,
    runtime::{Cancellation, LarchRuntime},
};
use larch_core::{
    GitPath, ObjectId, RELEASE_REPOSITORY, RepositoryRead as _, Revision, StatusOptions,
    implement_epic::installation::Installation,
};
use std::{
    collections::BTreeMap,
    env,
    fmt::Write as _,
    fs,
    os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _},
    path::{Path, PathBuf},
    process::ExitCode,
};

/// More local commits than any set of adapted fixes needs.
const MOST_COMMITS: usize = 200;
/// What a build from scratch (2 GiB measured) and the copy (130 MiB) need, with
/// room to spare.
const BUILD_BYTES: u64 = 4 << 30;
const COPY_BYTES: u64 = 512 << 20;
/// `git cherry-pick -x` writes this line.
const PICKED: &str = "(cherry picked from commit ";
const TEST_LINE: &str = "Regression-test: ";

#[derive(Subcommand)]
pub enum PatchCommand {
    /// Build a copy of the installed release with merged fixes in it.
    Build(BuildArgs),
    /// Verify a copy and print how to go on with it.
    Use(UseArgs),
    /// Name the copies this machine keeps, and what a release has of them.
    List(ListArgs),
}

#[derive(Args)]
pub struct BuildArgs {
    /// A clean clone whose HEAD holds the adapted fixes on the release's
    /// projection commit.
    #[arg(long)]
    source: PathBuf,
    /// A merged commit on larch's default branch, 40 hex digits. Give each one.
    #[arg(long = "fix", required = true)]
    fixes: Vec<String>,
}

#[derive(Args)]
pub struct UseArgs {
    /// The copy's folder, as `build` printed it.
    #[arg(required_unless_present_any = ["undo", "give_up"])]
    folder: Option<PathBuf>,
    /// Move this epic's stopped run to the copy: its full reference.
    #[arg(long)]
    epic: Option<String>,
    /// Take the epic's run back to the installation it had before.
    #[arg(long, requires = "epic", conflicts_with = "folder")]
    undo: bool,
    /// Give up the epic's moved run, whose loop directory is lost, so that a
    /// new run may start.
    #[arg(long, requires_all = ["epic", "words"], conflicts_with_all = ["folder", "undo"])]
    give_up: bool,
    /// The operator's whole typed message: `give up the moved run of
    /// <reference>`, with the epic's full reference.
    #[arg(long, requires = "give_up")]
    words: Option<String>,
}

#[derive(Args)]
pub struct ListArgs {
    /// The release whose history to ask for each fix. The running one if left
    /// out.
    #[arg(long)]
    release: Option<String>,
}

pub fn run(command: PatchCommand) -> ExitCode {
    emit(match command {
        PatchCommand::Build(args) => built(&args),
        PatchCommand::Use(args) => used(&args, &Pace::real()),
        PatchCommand::List(args) => listed(args.release.as_deref()),
    })
}

fn used(args: &UseArgs, pace: &Pace) -> Verb {
    let epic = args.epic.as_deref().map(full_reference).transpose()?;
    let lines = match (&args.folder, epic) {
        (Some(folder), epic) => {
            let copy = in_place(folder, &copy::patches_dir()?)?;
            let mut lines = use_lines(&copy);
            if let Some(epic) = epic {
                lines.extend(move_to(&epic, &copy, pace)?);
            }
            lines
        }
        (None, Some(epic)) if args.give_up => {
            moving::give_up_here(&epic, args.words.as_deref().unwrap_or_default(), pace)?
        }
        (None, Some(epic)) => moving::undo(&epic, pace)?,
        (None, None) => return Err("name the copy's folder".to_owned()),
    };
    Ok(Outcome::ok(lines))
}

/// The epic `text` names in full. A bare number would name one by the current
/// directory's repository, which need not be the run's.
fn full_reference(text: &str) -> Result<String, String> {
    // The reference is resolved without the blanks around it.
    let text = text.trim();
    let full = text.starts_with("https://")
        || text
            .split_once('#')
            .is_some_and(|(repo, _)| repo.contains('/'))
        || text
            .split_once('&')
            .is_some_and(|(group, _)| !group.is_empty());
    if full {
        normalize_epic(text)
    } else {
        Err(format!(
            "--epic {text} is no full reference: give <owner>/<repo>#<number>, <group>&<number> or the epic's URL"
        ))
    }
}

/// Prepare the move of `epic`'s stopped run to `copy`, a patch of the release
/// the run has now.
pub fn move_to(epic: &str, copy: &Copy, pace: &Pace) -> Result<Vec<String>, String> {
    let to = Side {
        root: copy.folder.clone(),
        patch: Some(copy.manifest.id.clone()),
        pin: None,
    };
    let base = &copy.manifest.base;
    let fits = |own: &Installation| {
        let of_run = match identifier(Path::new(&own.root))? {
            Some(_) => verified(Path::new(&own.root))?.manifest.base,
            None => Base {
                version: own.version.clone(),
                projection: own.projection.clone(),
                source: own.source.clone(),
            },
        };
        if of_run == *base {
            Ok(())
        } else {
            Err(format!(
                "the copy {} is of larch {} ({}), and the run of {epic} has larch {} ({}): build a copy of that release",
                copy.manifest.id, base.version, base.projection, of_run.version, of_run.projection
            ))
        }
    };
    moving::prepare(epic, &to, &fits, pace)
}

/// The verified copy at `root`, in this machine's own place for them.
pub fn verified(root: &Path) -> Result<Copy, String> {
    in_place(root, &copy::patches_dir()?)
}

/// The identifier of the verified copy at `root`; none for a release.
pub fn identifier(root: &Path) -> Result<Option<String>, String> {
    if fs::symlink_metadata(root.join(MANIFEST)).is_err() {
        return Ok(None);
    }
    verified(root).map(|copy| Some(copy.manifest.id))
}

/// The identifier of the copy whose place `root` is, though the copy be gone;
/// none for a release.
pub fn copy_at(root: &Path) -> Result<Option<String>, String> {
    let patches = copy::patches_dir()?;
    let patches = fs::canonicalize(&patches).unwrap_or(patches);
    Ok(root
        .parent()
        .filter(|_| root.file_name() == Some(RUNTIME.as_ref()))
        .filter(|folder| folder.parent() == Some(patches.as_path()))
        .and_then(|folder| folder.file_name()?.to_str())
        .map(str::to_owned))
}

/// What a build needs of the machine.
trait Host {
    /// What is missing to compile larch, if anything.
    fn missing(&self) -> Option<String>;
    /// Free bytes in the file system of `directory`.
    fn free(&self, directory: &Path) -> Result<u64, String>;
    /// Compile larch in `worktree` and return its executable.
    fn compile(&self, worktree: &Path) -> Result<PathBuf, String>;
    /// What `executable` prints when called with `arguments`.
    fn reported(&self, executable: &Path, arguments: &[&str]) -> Result<String, String>;
    /// Whether larch's own default branch has `commit`, by larch's repository
    /// and not by a clone, whose refs anyone can set.
    fn merged(&self, commit: &str) -> Result<bool, String>;
}

struct Machine<'a> {
    cancellation: &'a Cancellation,
}

impl Host for Machine<'_> {
    fn missing(&self) -> Option<String> {
        release_build::missing_tool()
    }

    fn free(&self, directory: &Path) -> Result<u64, String> {
        let stat = nix::sys::statvfs::statvfs(directory)
            .map_err(|error| format!("{}: {error}", directory.display()))?;
        // The block count is 32 bits wide on macOS and 64 on Linux.
        let free = u128::from(stat.blocks_available()) * u128::from(stat.fragment_size());
        Ok(u64::try_from(free).unwrap_or(u64::MAX))
    }

    fn compile(&self, worktree: &Path) -> Result<PathBuf, String> {
        release_build::patched(worktree, self.cancellation)
    }

    fn reported(&self, executable: &Path, arguments: &[&str]) -> Result<String, String> {
        release_build::reported(executable, arguments)
    }

    fn merged(&self, commit: &str) -> Result<bool, String> {
        // GitHub's `HEAD` is the default branch.
        larch_has(commit, "HEAD").map(|found| found == Some(true))
    }
}

/// The plugin root this larch runs from.
fn running_root() -> Result<PathBuf, String> {
    let root = bindings::env("CLAUDE_PLUGIN_ROOT").ok_or("CLAUDE_PLUGIN_ROOT is not set")?;
    fs::canonicalize(&root).map_err(|error| format!("{root}: {error}"))
}

/// The verified copy this larch runs from, or `None` for a release.
pub fn running_copy() -> Result<Option<Manifest>, String> {
    let root = running_root()?;
    if fs::symlink_metadata(root.join(MANIFEST)).is_err() {
        return Ok(None);
    }
    in_place(&root, &copy::patches_dir()?).map(|copy| Some(copy.manifest))
}

/// The release a new copy starts from: the one whose commits this executable
/// was stamped with, or the base of the copy it runs from.
fn base() -> Result<Base, String> {
    if let Some(manifest) = running_copy()? {
        return Ok(manifest.base);
    }
    let release = Release::built();
    match (release.projection, release.source) {
        (Some(projection), Some(source)) => Ok(Base {
            version: larch_adapters::build_metadata().version().to_owned(),
            projection,
            source,
        }),
        _ => Err("this larch names no release commit, so no copy of it can be built".to_owned()),
    }
}

fn built(args: &BuildArgs) -> Verb {
    let base = base()?;
    let runtime = LarchRuntime::new().map_err(|error| error.to_string())?;
    let cancellation = Cancellation::new();
    stop_on_signal(&runtime, &cancellation)?;
    let runner = programs();
    let source = fs::canonicalize(&args.source)
        .map_err(|error| format!("{}: {error}", args.source.display()))?;
    let worktrees = Worktrees {
        repo_root: &source,
        runtime: &runtime,
        cancellation: &cancellation,
        runner: &runner,
    };
    let host = Machine {
        cancellation: &cancellation,
    };
    let copy = build(&worktrees, base, &args.fixes, &copy::patches_dir()?, &host)?;
    let mut lines = named(&copy.manifest);
    lines.push(format!("folder\t{}", copy.folder.display()));
    Ok(Outcome::ok(lines))
}

fn commit_id(repository: &GixRepository, name: &str) -> Result<ObjectId, String> {
    repository
        .resolve_revision(&Revision::new(format!("{name}^{{commit}}").into_bytes()))
        .map_err(|_| format!("the source has no commit {name}"))
}

/// Refuse a clone whose `origin` is not larch's own repository.
fn require_larch_origin(repository: &GixRepository) -> Result<(), String> {
    let origin = repository
        .remotes()
        .map_err(|error| error.to_string())?
        .into_iter()
        .find(|remote| remote.name == b"origin")
        .and_then(|remote| remote.fetch_url)
        .and_then(|url| parse_github_remote_url(&String::from_utf8_lossy(&url)));
    if origin.is_some_and(|project| project.eq_ignore_ascii_case(RELEASE_REPOSITORY)) {
        Ok(())
    } else {
        Err(format!(
            "the source's `origin` is not {RELEASE_REPOSITORY} on GitHub"
        ))
    }
}

/// The merged `fixes`, each on larch's default branch and not in the base.
fn named_fixes(
    repository: &GixRepository,
    base: &Base,
    fixes: &[String],
    host: &dyn Host,
) -> Result<Vec<Fix>, String> {
    require_larch_origin(repository)?;
    let released = commit_id(repository, &base.source)?;
    let mut mapping = Vec::new();
    for merged in fixes {
        if merged.len() != 40
            || !merged
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(format!("--fix {merged} is not a full commit ID"));
        }
        if mapping.iter().any(|fix: &Fix| fix.merged == *merged) {
            return Err(format!("--fix {merged} is given twice"));
        }
        let id = commit_id(repository, merged)?;
        if repository
            .is_ancestor(&id, &released)
            .map_err(|error| error.to_string())?
        {
            return Err(format!("{} has {merged} already", base.version));
        }
        if !host.merged(merged)? {
            return Err(format!(
                "{merged} is not merged into the default branch of {RELEASE_REPOSITORY}"
            ));
        }
        mapping.push(Fix {
            merged: merged.clone(),
            commits: Vec::new(),
            regression_test: String::new(),
        });
    }
    Ok(mapping)
}

/// The commits after the base's projection up to `head`, newest first.
fn local_commits(
    repository: &GixRepository,
    base: &Base,
    head: &ObjectId,
) -> Result<Vec<ObjectId>, String> {
    let unbased = || {
        format!(
            "the source is not based on the installed release {}: its history must be local commits straight after {}",
            base.version, base.projection
        )
    };
    let mut local = Vec::new();
    let mut at = head.clone();
    while at.to_hex() != base.projection {
        let found = repository
            .walk_commits(&at, 1)
            .map_err(|error| error.to_string())?;
        let [commit] = found.as_slice() else {
            return Err(unbased());
        };
        let [parent] = commit.parents.as_slice() else {
            return Err(unbased());
        };
        if local.len() == MOST_COMMITS {
            return Err(unbased());
        }
        local.push(at);
        at = parent.clone();
    }
    Ok(local)
}

/// The complete mapping from the merged `fixes` to the local commits after the
/// base, or why the source cannot be built from.
fn mapped(
    repository: &GixRepository,
    base: &Base,
    fixes: &[String],
    host: &dyn Host,
) -> Result<(String, Vec<Fix>), String> {
    let status = repository
        .local_status(&StatusOptions {
            pathspecs: Vec::new(),
            include_untracked: true,
            include_ignored: false,
        })
        .map_err(|error| error.to_string())?;
    if status.is_dirty() {
        return Err("the source has uncommitted or untracked files".to_owned());
    }
    if has_unchecked(&status) {
        return Err(
            "the source has files that Git does not check for changes (`git ls-files -v`)"
                .to_owned(),
        );
    }
    let mut mapping = named_fixes(repository, base, fixes, host)?;
    let head = commit_id(repository, "HEAD")?;
    let local = local_commits(repository, base, &head)?;
    let tree = |commit: &str| {
        repository
            .resolve_revision(&Revision::new(format!("{commit}^{{tree}}").into_bytes()))
            .map_err(|error| error.to_string())
    };
    let released = tree(&base.projection)?;
    for id in local.iter().rev() {
        let hex = id.to_hex();
        // `changed` compares the new projection with the release's own there.
        let projected = |path: &GitPath| {
            path.as_bytes() == b"plugin" || path.as_bytes().starts_with(b"plugin/")
        };
        if repository
            .tree_changed_names(&released, &tree(&hex)?)
            .map_err(|error| error.to_string())?
            .iter()
            .any(projected)
        {
            return Err(format!(
                "local commit {hex} changes `plugin/`, which the build generates itself: leave it as the release has it"
            ));
        }
        let object = repository
            .object(id)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("the source has no commit {hex}"))?;
        let text = String::from_utf8_lossy(&object.data);
        let message = text.split_once("\n\n").map_or("", |(_, message)| message);
        let mut explained = false;
        for merged in message
            .lines()
            .filter_map(|line| line.trim().strip_prefix(PICKED)?.strip_suffix(')'))
        {
            let fix = mapping
                .iter_mut()
                .find(|fix| fix.merged == merged)
                .ok_or_else(|| {
                    format!("local commit {hex} adapts {merged}, which no --fix names")
                })?;
            explained = true;
            if fix.commits.last() != Some(&hex) {
                fix.commits.push(hex.clone());
            }
            for test in message
                .lines()
                .filter_map(|line| line.trim().strip_prefix(TEST_LINE))
            {
                if !fix.regression_test.is_empty() {
                    fix.regression_test.push_str("; ");
                }
                fix.regression_test
                    .push_str(&test.trim().replace(char::is_control, " "));
            }
        }
        if !explained {
            return Err(format!(
                "local commit {hex} is unexplained: its message needs a line `{PICKED}<merged commit>)`"
            ));
        }
    }
    for fix in &mapping {
        if fix.commits.is_empty() {
            return Err(format!("no local commit adapts {}", fix.merged));
        }
        if fix.regression_test.is_empty() {
            return Err(format!(
                "no local commit of {} has a line `{TEST_LINE}<what to run>`",
                fix.merged
            ));
        }
    }
    Ok((head.to_hex(), mapping))
}

/// Make, verify and publish one copy below `patches`, or return the one that
/// was made from the same source. A failure leaves no folder.
fn build(
    worktrees: &Worktrees<'_>,
    base: Base,
    fixes: &[String],
    patches: &Path,
    host: &dyn Host,
) -> Result<Copy, String> {
    let repository = GixRepository::open(worktrees.repo_root).map_err(|error| error.to_string())?;
    let (source, fixes) = mapped(&repository, &base, fixes, host)?;
    require_private(patches)?;
    let patches = fs::canonicalize(patches).map_err(|error| error.to_string())?;
    for (name, copy) in kept(&patches)? {
        match copy {
            Ok(copy) if copy.manifest.base == base && copy.manifest.source == source => {
                return Ok(copy);
            }
            // The new copy would get its identifier, and never replaces it.
            Err(error) if copy::claims(&patches.join(&name).join(RUNTIME), &base, &source) => {
                return Err(format!(
                    "the operator must first remove the unusable copy {} ({error})",
                    patches.join(name).display()
                ));
            }
            Ok(_) | Err(_) => {}
        }
    }
    if let Some(missing) = host.missing() {
        return Err(missing);
    }
    for (directory, needed) in [
        (env::temp_dir(), BUILD_BYTES),
        (patches.clone(), COPY_BYTES),
    ] {
        let free = host.free(&directory)?;
        if free < needed {
            return Err(format!(
                "too little disk: {} has {} MiB free, and the build needs {} MiB there",
                directory.display(),
                free >> 20,
                needed >> 20
            ));
        }
    }
    worktrees.with_temporary(&source, "larch-patch-build-", |worktree| {
        let unchanged = |when: &str| {
            require_unchanged(worktree, &source)
                .map_err(|error| format!("the build's worktree changed {when}: {error}"))
        };
        unchanged("at its checkout")?;
        let executable = host.compile(worktree)?;
        // What the copy's launcher asks of it before each call.
        let target = larch_adapters::build_metadata().target();
        for (arguments, wanted) in [
            (&["--version"][..], format!("larch {}", base.version)),
            (
                &["bootstrap", "self-check"][..],
                larch_core::bootstrap_self_check_of(&base.version, target),
            ),
        ] {
            let reported = host.reported(&executable, arguments)?;
            if reported != wanted {
                return Err(format!(
                    "the built executable answers `{}` with `{reported}`, not `{wanted}`",
                    arguments.join(" ")
                ));
            }
        }
        unchanged("during the build")?;
        publish(worktree, &executable, base, source.clone(), fixes, &patches)
    })
}

/// Generate the runtime from `worktree`, and put it, its executable and its
/// receipt in place with one rename.
fn publish(
    worktree: &Path,
    executable: &Path,
    base: Base,
    source: String,
    fixes: Vec<Fix>,
    patches: &Path,
) -> Result<Copy, String> {
    let text = |error: std::io::Error| error.to_string();
    let _held = lock(patches)?.ok_or("another build is publishing its copy; run this again")?;
    // Under the lock, a staging directory is one that a killed build left.
    for entry in fs::read_dir(patches).map_err(text)? {
        let entry = entry.map_err(text)?;
        if entry.file_name().to_string_lossy().starts_with(STAGING) {
            fs::remove_dir_all(entry.path()).map_err(text)?;
        }
    }
    let staging = tempfile::Builder::new()
        .prefix(STAGING)
        .tempdir_in(patches)
        .map_err(text)?;
    let runtime = staging.path().join(RUNTIME);
    let root = RepositoryRoot::resolve(Some(worktree)).map_err(|error| error.to_string())?;
    release_plugin_runtime::generate_projection(&root, &runtime)?;
    let changed = changed(&worktree.join("plugin"), &runtime)?;
    let version = manifest_version(&runtime)?;
    if version != base.version {
        return Err(format!(
            "the source's plugin version is {version}, not {}",
            base.version
        ));
    }
    let binary = runtime.join(EXECUTABLE);
    fs::create_dir(runtime.join("bin")).map_err(text)?;
    fs::copy(executable, &binary).map_err(text)?;
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).map_err(text)?;
    let (projected, _) = copy::inventory(&runtime)?;
    let executable = projected[EXECUTABLE].sha256.clone();
    let manifest = Manifest::new(
        base,
        source,
        fixes,
        larch_adapters::build_metadata().target().to_owned(),
        projected,
        changed,
    )?;
    let folder = patches.join(&manifest.id).join(RUNTIME);
    let bytes = manifest.to_bytes()?;
    fs::write(runtime.join(MANIFEST), &bytes).map_err(text)?;
    let digest = sha256_bytes(&bytes);
    let mut receipt = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(staging.path().join(RECEIPT))
        .map_err(text)?;
    std::io::Write::write_all(
        &mut receipt,
        copy::receipt(&folder, &digest, &executable)?.as_bytes(),
    )
    .map_err(text)?;
    let copy = copy::verify(&runtime, &folder)?;
    let published = patches.join(&copy.manifest.id);
    if fs::symlink_metadata(&published).is_ok() {
        return Err(format!(
            "{} is there already and is never replaced; if `patch list` calls it unusable, the operator must first remove it",
            published.display()
        ));
    }
    fs::rename(staging.path(), &published).map_err(text)?;
    Ok(copy)
}

const STAGING: &str = ".staging-";

fn manifest_version(root: &Path) -> Result<String, String> {
    let path = root.join(".claude-plugin/plugin.json");
    let text = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    serde_json::from_slice::<serde_json::Value>(&text)
        .ok()
        .and_then(|value| Some(value.get("version")?.as_str()?.to_owned()))
        .ok_or_else(|| "the plugin manifest names no version".to_owned())
}

/// Where the plugin names the scripts that Claude Code runs as hooks.
const HOOKS: &str = "hooks/hooks.json";

/// What differs between the release's own projection and the new one.
fn changed(released: &Path, new: &Path) -> Result<BTreeMap<String, Change>, String> {
    let (old, _) = copy::inventory(released)?;
    let (new_files, _) = copy::inventory(new)?;
    // The text is enough: a script that is only mentioned there does no harm.
    let hooks =
        [released, new].map(|root| fs::read_to_string(root.join(HOOKS)).unwrap_or_default());
    let mut changed = BTreeMap::new();
    for name in old.keys().chain(new_files.keys()) {
        let (before, after) = (old.get(name), new_files.get(name));
        if before.map(|file| &file.sha256) == after.map(|file| &file.sha256) {
            continue;
        }
        let loaded_at_start = [".claude-plugin/", "hooks/", "agents/"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
            // Hooks run these from the plugin root they were loaded with.
            || name.starts_with("scripts/")
            || hooks
                .iter()
                .any(|text| text.contains(&format!("${{CLAUDE_PLUGIN_ROOT}}/{name}")))
            || (name.ends_with("/SKILL.md")
                && frontmatter(&released.join(name)) != frontmatter(&new.join(name)));
        let change = if loaded_at_start {
            Change::Restart
        } else {
            Change::Read
        };
        changed.insert(name.clone(), change);
    }
    Ok(changed)
}

/// The frontmatter of a skill, or `None` when there is no such file.
fn frontmatter(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    Some(
        text.strip_prefix("---\n")
            .and_then(|rest| rest.split_once("\n---\n"))
            .map_or(String::new(), |(front, _)| front.to_owned()),
    )
}

/// A copy's directory name, and the copy or why it is unusable.
type Kept = (String, Result<Copy, String>);

/// Every entry of `patches` that is meant to be a copy, verified by its real
/// path, which its receipt names.
fn kept(patches: &Path) -> Result<Vec<Kept>, String> {
    let failed = |error: std::io::Error| format!("{}: {error}", patches.display());
    let patches = match fs::canonicalize(patches) {
        Ok(patches) => patches,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failed(error)),
    };
    let entries = fs::read_dir(&patches).map_err(failed)?;
    let mut found = Vec::new();
    for entry in entries {
        let name = entry
            .map_err(|error| error.to_string())?
            .file_name()
            .to_string_lossy()
            .into_owned();
        if name.starts_with("patch-") {
            let folder = patches.join(&name).join(RUNTIME);
            found.push((name, copy::verify(&folder, &folder)));
        }
    }
    found.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(found)
}

/// Verify the copy at `folder`, which must lie in `patches`, this machine's own
/// place for them.
fn in_place(folder: &Path, patches: &Path) -> Result<Copy, String> {
    let real =
        fs::canonicalize(folder).map_err(|error| format!("{}: {error}", folder.display()))?;
    let patches =
        fs::canonicalize(patches).map_err(|error| format!("{}: {error}", patches.display()))?;
    if real.file_name() != Some(RUNTIME.as_ref())
        || real.parent().and_then(Path::parent) != Some(patches.as_path())
    {
        return Err(format!(
            "{} is no copy in {}",
            real.display(),
            patches.display()
        ));
    }
    copy::verify(&real, &real)
}

fn named(manifest: &Manifest) -> Vec<String> {
    let mut lines = vec![
        format!("patch\t{}", manifest.id),
        format!(
            "base\t{}\t{}",
            manifest.base.version, manifest.base.projection
        ),
        format!("source\t{}", manifest.source),
    ];
    lines.extend(manifest.fixes.iter().map(|fix| {
        format!(
            "fix\t{}\t{}\t{}",
            fix.merged,
            fix.commits.join(","),
            fix.regression_test
        )
    }));
    lines
}

/// One word for a POSIX shell.
fn quoted(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', r"'\''"))
}

/// How to go on with a verified copy.
fn use_lines(copy: &Copy) -> Vec<String> {
    let folder = quoted(&copy.folder);
    let mut lines = named(&copy.manifest);
    lines.push(format!("folder\t{}", copy.folder.display()));
    lines.push(format!(
        "run\tenv -u LARCH_BINARY CLAUDE_PLUGIN_ROOT={folder} {folder}/scripts/larch.sh"
    ));
    for (name, change) in &copy.manifest.changed {
        let path = copy.folder.join(name);
        let mut line = match change {
            Change::Read => "read".to_owned(),
            Change::Restart => "loaded-at-start".to_owned(),
        };
        let _ = write!(line, "\t{}", path.display());
        if !copy.manifest.files.contains_key(name) {
            line.push_str("\tremoved");
        }
        lines.push(line);
    }
    // Always: no file shows that a fix in the executable changes what a hook does.
    lines.push(format!("restart\tclaude --plugin-dir {folder}"));
    lines
}

/// Whether the history of `reference` in larch's own repository has `commit`.
/// `None`: the two have no known common commit.
fn larch_has(commit: &str, reference: &str) -> Result<Option<bool>, String> {
    with_github_forge(async |forge, _| {
        forge
            .merge_base(RELEASE_REPOSITORY, commit, reference)
            .await
            .map_err(|error| error.to_string())
    })
    .map(|base| base.map(|found| found == commit))
    .map_err(|error| format!("{RELEASE_REPOSITORY} could not be asked for {commit}: {error}"))
}

/// Whether `release`'s own history has the merged commit. `None`: not known.
fn included(release: &str, merged: &str) -> Option<bool> {
    larch_has(merged, &format!("v{release}")).ok().flatten()
}

fn listed(release: Option<&str>) -> Verb {
    let release = match release {
        Some(release) if is_semver(release) => release.to_owned(),
        Some(release) => return Err(format!("--release {release} is no release version")),
        None => larch_adapters::build_metadata().version().to_owned(),
    };
    list_lines(&copy::patches_dir()?, &|merged| included(&release, merged)).map(Outcome::ok)
}

fn list_lines(
    patches: &Path,
    included: &dyn Fn(&str) -> Option<bool>,
) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    for (name, copy) in kept(patches)? {
        match copy {
            Err(error) => lines.push(format!("unusable\t{name}\t{error}")),
            Ok(copy) => {
                lines.push(format!(
                    "patch\t{name}\t{}\t{}",
                    copy.manifest.base.version,
                    copy.folder.display()
                ));
                for fix in &copy.manifest.fixes {
                    // Another commit may carry the same repair, so a history
                    // without this one proves nothing.
                    let known = if included(&fix.merged) == Some(true) {
                        "included"
                    } else {
                        "unknown"
                    };
                    lines.push(format!(
                        "fix\t{}\t{known}\t{}",
                        fix.merged, fix.regression_test
                    ));
                }
            }
        }
    }
    Ok(lines)
}
