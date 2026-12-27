//! `larch patch`: a local patched copy of the installed release (#9916).
//!
//! `build` makes a runnable copy of the release with chosen merged fixes in a
//! folder of its own, `use` proves that a copy is unchanged and says how to go
//! on with it, and `list` names the copies this machine keeps. Nothing here
//! changes an installed release, and a copy never supplies release provenance.

mod copy;
#[cfg(test)]
mod tests;

use crate::{
    implement_epic_commands::{
        Outcome, Verb, binding::with_github_forge, bindings, emit, version::Release,
    },
    release_assets::{is_semver, sha256_bytes},
    release_build, release_plugin_runtime,
    release_stage::stop_on_signal,
    release_worktree::{Worktrees, lock, require_private},
};
use clap::{Args, Subcommand};
use copy::{Base, Change, Copy, EXECUTABLE, Fix, MANIFEST, Manifest, RECEIPT, RUNTIME};
use larch_adapters::{
    GixRepository, RepositoryRoot, TokioProcessRunner,
    runtime::{Cancellation, LarchRuntime},
};
use larch_core::{ObjectId, RepositoryRead as _, Revision, StatusOptions};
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
const LARCH: &str = "zhupanov/larch";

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
    folder: PathBuf,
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
        PatchCommand::Use(args) => copy::patches_dir()
            .and_then(|patches| in_place(&args.folder, &patches))
            .map(|copy| Outcome::ok(use_lines(&copy))),
        PatchCommand::List(args) => listed(args.release.as_deref()),
    })
}

/// What a build needs of the machine.
trait Host {
    /// What is missing to compile larch, if anything.
    fn missing(&self) -> Option<String>;
    /// Free bytes in the file system of `directory`.
    fn free(&self, directory: &Path) -> Result<u64, String>;
    /// Compile larch in `worktree` and return its executable.
    fn compile(&self, worktree: &Path) -> Result<PathBuf, String>;
    /// What `executable --version` prints.
    fn version(&self, executable: &Path) -> Result<String, String>;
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

    fn version(&self, executable: &Path) -> Result<String, String> {
        release_build::reported_version(executable)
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
    let runner = TokioProcessRunner::default();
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

/// The merged `fixes`, each on larch's default branch and not in the base.
fn named_fixes(
    repository: &GixRepository,
    base: &Base,
    fixes: &[String],
) -> Result<Vec<Fix>, String> {
    let released = commit_id(repository, &base.source)?;
    let merged_tip = ["refs/remotes/origin/HEAD", "refs/remotes/origin/main"]
        .iter()
        .find_map(|name| commit_id(repository, name).ok())
        .ok_or("the source has no default branch of `origin`")?;
    let reaches = |old: &ObjectId, new: &ObjectId| {
        repository
            .is_ancestor(old, new)
            .map_err(|error| error.to_string())
    };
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
        if !reaches(&id, &merged_tip)? {
            return Err(format!(
                "{merged} is not merged into larch's default branch"
            ));
        }
        if reaches(&id, &released)? {
            return Err(format!("{} has {merged} already", base.version));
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
    let mut mapping = named_fixes(repository, base, fixes)?;
    let head = commit_id(repository, "HEAD")?;
    let local = local_commits(repository, base, &head)?;
    for id in local.iter().rev() {
        let hex = id.to_hex();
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
    let (source, fixes) = mapped(&repository, &base, fixes)?;
    require_private(patches)?;
    let patches = fs::canonicalize(patches).map_err(|error| error.to_string())?;
    for copy in kept(&patches)?
        .into_iter()
        .filter_map(|(_, copy)| copy.ok())
    {
        if copy.manifest.base == base && copy.manifest.source == source {
            return Ok(copy);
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
        let executable = host.compile(worktree)?;
        let reported = host.version(&executable)?;
        if reported != format!("larch {}", base.version) {
            return Err(format!(
                "the built executable calls itself `{reported}`, not `larch {}`",
                base.version
            ));
        }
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
            "{} is there already and is never replaced",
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

/// What differs between the release's own projection and the new one.
fn changed(released: &Path, new: &Path) -> Result<BTreeMap<String, Change>, String> {
    let (old, _) = copy::inventory(released)?;
    let (new_files, _) = copy::inventory(new)?;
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

/// Every entry of `patches` that is meant to be a copy, verified.
fn kept(patches: &Path) -> Result<Vec<Kept>, String> {
    let entries = match fs::read_dir(patches) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("{}: {error}", patches.display())),
    };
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
    let mut restart = false;
    for (name, change) in &copy.manifest.changed {
        let path = copy.folder.join(name);
        let mut line = match change {
            Change::Read => "read".to_owned(),
            Change::Restart => {
                restart = true;
                "loaded-at-start".to_owned()
            }
        };
        let _ = write!(line, "\t{}", path.display());
        if !copy.manifest.files.contains_key(name) {
            line.push_str("\tremoved");
        }
        lines.push(line);
    }
    if restart {
        lines.push(format!("restart\tclaude --plugin-dir {folder}"));
    }
    lines
}

/// Whether `release`'s own history has the merged commit. `None`: not known.
fn included(release: &str, merged: &str) -> Option<bool> {
    let tag = format!("v{release}");
    with_github_forge(async |forge, _| {
        forge
            .merge_base(LARCH, merged, &tag)
            .await
            .map_err(|error| error.to_string())
    })
    .ok()
    .flatten()
    .map(|found| found == merged)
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
